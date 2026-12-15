use std::io::{self, Stdout};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::backend::{Backend, CrosstermBackend};
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, List, ListItem, ListState, Paragraph, Wrap};
use ratatui::{Frame, Terminal};
use rcop_core::GovernorLevel;
use rcop_ipc::{
    FreezeThawRequest, FreezeThawResult, IncidentsRequest, IncidentsResult, RpcMethod, StatusResult,
};

use crate::{resolve_socket, send_rpc, send_rpc_with_params};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FocusPane {
    MemoryGroups,
    FrozenScopes,
}

pub struct TuiState {
    status: Option<StatusResult>,
    incidents: IncidentsResult,
    last_error: Option<String>,
    action_message: Option<String>,
    focus: FocusPane,
    mem_group_state: ListState,
    frozen_state: ListState,
}

impl TuiState {
    pub fn new() -> Self {
        Self {
            status: None,
            incidents: IncidentsResult {
                schema_version: rcop_ipc::IPC_SCHEMA_VERSION,
                incidents: Vec::new(),
            },
            last_error: None,
            action_message: None,
            focus: FocusPane::MemoryGroups,
            mem_group_state: ListState::default(),
            frozen_state: ListState::default(),
        }
    }

    fn refresh(&mut self, socket_path: &Path) {
        let sock_buf = socket_path.to_path_buf();
        match send_rpc::<StatusResult>(&sock_buf, RpcMethod::Status) {
            Ok(status) => {
                let mem_len = status.top_memory_groups.len();
                let frozen_len = status.frozen_scopes.len();
                self.status = Some(status);
                self.last_error = None;
                clamp_selection(&mut self.mem_group_state, mem_len);
                clamp_selection(&mut self.frozen_state, frozen_len);
            }
            Err(err) => {
                self.last_error = Some(err);
            }
        }

        match send_rpc_with_params::<IncidentsRequest, IncidentsResult>(
            &sock_buf,
            RpcMethod::Incidents,
            &IncidentsRequest { last: 8 },
        ) {
            Ok(incidents) => {
                self.incidents = incidents;
            }
            Err(err) => {
                if self.last_error.is_none() {
                    self.last_error = Some(err);
                }
            }
        }
    }

    fn selected_target(&self) -> Option<String> {
        let status = self.status.as_ref()?;
        match self.focus {
            FocusPane::MemoryGroups => self
                .mem_group_state
                .selected()
                .and_then(|idx| status.top_memory_groups.get(idx))
                .map(|g| g.name.clone()),
            FocusPane::FrozenScopes => self
                .frozen_state
                .selected()
                .and_then(|idx| status.frozen_scopes.get(idx))
                .cloned(),
        }
    }

    fn move_selection(&mut self, delta: isize) {
        let Some(status) = self.status.as_ref() else {
            return;
        };
        match self.focus {
            FocusPane::MemoryGroups => {
                shift_list_state(
                    &mut self.mem_group_state,
                    status.top_memory_groups.len(),
                    delta,
                );
            }
            FocusPane::FrozenScopes => {
                shift_list_state(&mut self.frozen_state, status.frozen_scopes.len(), delta);
            }
        }
    }

    fn toggle_focus(&mut self) {
        self.focus = match self.focus {
            FocusPane::MemoryGroups => FocusPane::FrozenScopes,
            FocusPane::FrozenScopes => FocusPane::MemoryGroups,
        };
    }

    fn trigger_freeze_thaw(&mut self, socket_path: &Path, freeze: bool) {
        let Some(target) = self.selected_target() else {
            self.action_message = Some("no target selected".to_string());
            return;
        };
        let sock_buf = socket_path.to_path_buf();
        let method = if freeze {
            RpcMethod::Freeze
        } else {
            RpcMethod::Thaw
        };
        match send_rpc_with_params::<FreezeThawRequest, FreezeThawResult>(
            &sock_buf,
            method,
            &FreezeThawRequest {
                target: target.clone(),
            },
        ) {
            Ok(res) => {
                if res.ok {
                    self.action_message = Some(format!(
                        "{} succeeded: {} ({})",
                        res.action, res.target, res.resolved_cgroup
                    ));
                    self.refresh(socket_path);
                } else {
                    self.action_message = Some(format!(
                        "{} rejected for {}: {}",
                        res.action,
                        res.target,
                        res.message.as_deref().unwrap_or("failed")
                    ));
                }
            }
            Err(err) => {
                self.action_message = Some(format!("RPC error: {err}"));
            }
        }
    }
}

fn clamp_selection(state: &mut ListState, len: usize) {
    if len == 0 {
        state.select(None);
    } else {
        let idx = state.selected().unwrap_or(0).min(len - 1);
        state.select(Some(idx));
    }
}

fn shift_list_state(state: &mut ListState, len: usize, delta: isize) {
    if len == 0 {
        state.select(None);
        return;
    }
    let current = state.selected().unwrap_or(0) as isize;
    let next = (current + delta).clamp(0, (len - 1) as isize) as usize;
    state.select(Some(next));
}

struct TerminalGuard {
    restored: bool,
}

impl TerminalGuard {
    fn enter() -> io::Result<(Self, Terminal<CrosstermBackend<Stdout>>)> {
        enable_raw_mode()?;
        let mut stdout = io::stdout();
        if let Err(err) = execute!(stdout, EnterAlternateScreen) {
            let _ = disable_raw_mode();
            return Err(err);
        }
        let backend = CrosstermBackend::new(stdout);
        match Terminal::new(backend) {
            Ok(terminal) => Ok((Self { restored: false }, terminal)),
            Err(err) => {
                let _ = disable_raw_mode();
                let mut out = io::stdout();
                let _ = execute!(out, LeaveAlternateScreen);
                Err(err)
            }
        }
    }

    fn restore(&mut self) {
        if self.restored {
            return;
        }
        self.restored = true;
        let _ = disable_raw_mode();
        let mut stdout = io::stdout();
        let _ = execute!(stdout, LeaveAlternateScreen);
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        self.restore();
    }
}

pub fn run_tui(socket_override: Option<PathBuf>, interval_ms: u64) -> ExitCode {
    let sock = match resolve_socket(socket_override) {
        Ok(p) => p,
        Err(msg) => {
            eprintln!("error: {msg}");
            return ExitCode::FAILURE;
        }
    };

    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = disable_raw_mode();
        let mut stdout = io::stdout();
        let _ = execute!(stdout, LeaveAlternateScreen);
        default_hook(info);
    }));

    let (mut guard, mut terminal) = match TerminalGuard::enter() {
        Ok(pair) => pair,
        Err(err) => {
            eprintln!("error: failed to initialize terminal UI: {err}");
            return ExitCode::FAILURE;
        }
    };

    let result = run_event_loop(
        &mut terminal,
        &sock,
        Duration::from_millis(interval_ms.max(200)),
    );
    let _ = terminal.show_cursor();
    guard.restore();

    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: TUI exited with I/O error: {err}");
            ExitCode::FAILURE
        }
    }
}

fn run_event_loop<B: Backend>(
    terminal: &mut Terminal<B>,
    socket_path: &Path,
    poll_interval: Duration,
) -> io::Result<()> {
    let mut state = TuiState::new();
    state.refresh(socket_path);
    let mut last_refresh = Instant::now();

    loop {
        terminal.draw(|frame| draw_tui(frame, &mut state))?;

        let timeout = poll_interval.saturating_sub(last_refresh.elapsed());
        if event::poll(timeout)? {
            if let Event::Key(key) = event::read()? {
                if handle_key_event(&mut state, key, socket_path) {
                    return Ok(());
                }
            }
        }

        if last_refresh.elapsed() >= poll_interval {
            state.refresh(socket_path);
            last_refresh = Instant::now();
        }
    }
}

fn handle_key_event(state: &mut TuiState, key: KeyEvent, socket_path: &Path) -> bool {
    if key.kind != KeyEventKind::Press {
        return false;
    }
    if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
        return true;
    }
    match key.code {
        KeyCode::Char('q') | KeyCode::Esc => return true,
        KeyCode::Up | KeyCode::Char('k') => state.move_selection(-1),
        KeyCode::Down | KeyCode::Char('j') => state.move_selection(1),
        KeyCode::Tab => state.toggle_focus(),
        KeyCode::Char('f') => state.trigger_freeze_thaw(socket_path, true),
        KeyCode::Char('t') => state.trigger_freeze_thaw(socket_path, false),
        KeyCode::Char('r') => {
            state.action_message = Some("refreshed".to_string());
            state.refresh(socket_path);
        }
        _ => {}
    }
    false
}

pub fn draw_tui(frame: &mut Frame<'_>, state: &mut TuiState) {
    let root = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Length(7),
            Constraint::Min(7),
            Constraint::Length(6),
            Constraint::Length(1),
        ])
        .split(frame.area());

    render_header(frame, root[0], state);
    render_telemetry(frame, root[1], state);
    render_middle(frame, root[2], state);
    render_incidents(frame, root[3], state);
    render_footer(frame, root[4], state);
}

fn render_header(frame: &mut Frame<'_>, area: Rect, state: &TuiState) {
    let line = if let Some(ref status) = state.status {
        let (level_label, level_color) = governor_badge(status.governor_level);
        Line::from(vec![
            Span::styled(
                " resource-cop TUI ",
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw(" | "),
            Span::styled(
                format!(" {level_label} "),
                Style::default()
                    .fg(Color::Black)
                    .bg(level_color)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw(format!(
                " | profile: {} | mode: {:?} | daemon {}",
                status.active_profile.as_str(),
                status.mode,
                status.daemon_version
            )),
        ])
    } else {
        Line::from(vec![
            Span::styled(
                " resource-cop TUI ",
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw(" | "),
            Span::styled(
                " OFFLINE ",
                Style::default()
                    .fg(Color::White)
                    .bg(Color::Red)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw(" | waiting for resource-copd"),
        ])
    };

    let block = Paragraph::new(line).block(Block::default().borders(Borders::ALL).title("Status"));
    frame.render_widget(block, area);
}

fn render_telemetry(frame: &mut Frame<'_>, area: Rect, state: &TuiState) {
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(55), Constraint::Percentage(45)])
        .split(area);

    let (left_lines, right_lines) = if let Some(ref status) = state.status {
        let mut left = Vec::new();
        let mut right = Vec::new();
        if let Some(ref tel) = status.telemetry {
            let ram_total_mib = tel.memory.total_bytes / (1024 * 1024);
            let ram_avail_mib = tel.memory.available_bytes / (1024 * 1024);
            left.push(Line::from(format!(
                "RAM:   {:.1}% used ({} MiB avail / {} MiB)",
                tel.memory.used_percent, ram_avail_mib, ram_total_mib
            )));
            if let Some(ref zram) = tel.zram {
                left.push(Line::from(format!(
                    "Zram:  {} MiB orig -> {} MiB mem ({:.2}x)",
                    zram.orig_data_bytes / (1024 * 1024),
                    zram.mem_used_total_bytes / (1024 * 1024),
                    zram.compression_ratio
                )));
            } else {
                left.push(Line::from("Zram:  not configured"));
            }
            left.push(Line::from(format!(
                "Swap:  {} / {} MiB ({:+.1} MiB/min)",
                tel.swap.used_bytes / (1024 * 1024),
                tel.swap.total_bytes / (1024 * 1024),
                tel.swap.delta_mib_per_min
            )));
            if let Some(ref tmp) = tel.tmpfs {
                left.push(Line::from(format!(
                    "/tmp:  {:.1}% used ({} MiB avail)",
                    tmp.used_percent,
                    tmp.available_bytes / (1024 * 1024)
                )));
            }

            if let Some(ref psi) = tel.psi.memory {
                right.push(Line::from(format!(
                    "PSI mem: some={:.2}% full={:.2}%",
                    psi.some.avg10,
                    psi.full.map(|f| f.avg10).unwrap_or(0.0)
                )));
            } else {
                right.push(Line::from("PSI mem: unavailable"));
            }
            if let Some(ref psi) = tel.psi.io {
                right.push(Line::from(format!(
                    "PSI io:  some={:.2}% full={:.2}%",
                    psi.some.avg10,
                    psi.full.map(|f| f.avg10).unwrap_or(0.0)
                )));
            }
            if let Some(ref psi) = tel.psi.cpu {
                right.push(Line::from(format!("PSI cpu: some={:.2}%", psi.some.avg10)));
            }
        } else {
            left.push(Line::from("Telemetry unavailable"));
        }

        right.push(Line::from(format!(
            "Scopes:  throttled={} frozen={} incidents={}",
            status.active_throttled_scopes, status.active_frozen_scopes, status.incidents_recorded
        )));
        (left, right)
    } else {
        (
            vec![Line::from("No daemon telemetry available")],
            vec![Line::from("Waiting for socket connection...")],
        )
    };

    frame.render_widget(
        Paragraph::new(left_lines)
            .block(Block::default().borders(Borders::ALL).title("Headroom"))
            .wrap(Wrap { trim: true }),
        cols[0],
    );
    frame.render_widget(
        Paragraph::new(right_lines)
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .title("PSI & Governor"),
            )
            .wrap(Wrap { trim: true }),
        cols[1],
    );
}

fn render_middle(frame: &mut Frame<'_>, area: Rect, state: &mut TuiState) {
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage(40),
            Constraint::Percentage(30),
            Constraint::Percentage(30),
        ])
        .split(area);

    let mem_items: Vec<ListItem<'_>> = state
        .status
        .as_ref()
        .map(|s| {
            s.top_memory_groups
                .iter()
                .map(|g| {
                    ListItem::new(format!(
                        "{} ({}p) {} MiB",
                        g.name,
                        g.process_count,
                        g.total_bytes / (1024 * 1024)
                    ))
                })
                .collect()
        })
        .unwrap_or_default();

    let mem_title = if state.focus == FocusPane::MemoryGroups {
        "Top Memory Groups [focused]"
    } else {
        "Top Memory Groups"
    };
    let mem_list = List::new(mem_items)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(mem_title)
                .border_style(focus_border(state.focus == FocusPane::MemoryGroups)),
        )
        .highlight_style(Style::default().add_modifier(Modifier::REVERSED));
    frame.render_stateful_widget(mem_list, cols[0], &mut state.mem_group_state);

    let frozen_items: Vec<ListItem<'_>> = state
        .status
        .as_ref()
        .map(|s| {
            if s.frozen_scopes.is_empty() {
                vec![ListItem::new("(none)")]
            } else {
                s.frozen_scopes
                    .iter()
                    .map(|c| ListItem::new(c.clone()))
                    .collect()
            }
        })
        .unwrap_or_default();

    let frozen_title = if state.focus == FocusPane::FrozenScopes {
        "Frozen Scopes [focused]"
    } else {
        "Frozen Scopes"
    };
    let frozen_list = List::new(frozen_items)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(frozen_title)
                .border_style(focus_border(state.focus == FocusPane::FrozenScopes)),
        )
        .highlight_style(Style::default().add_modifier(Modifier::REVERSED));
    frame.render_stateful_widget(frozen_list, cols[1], &mut state.frozen_state);

    let lease_items: Vec<ListItem<'_>> = state
        .status
        .as_ref()
        .map(|s| {
            if s.active_leases.is_empty() {
                vec![ListItem::new("(no active leases)")]
            } else {
                s.active_leases
                    .iter()
                    .map(|l| {
                        ListItem::new(format!(
                            "{} slot={} pid={} ttl={}s",
                            l.owner, l.slot, l.pid, l.ttl_s
                        ))
                    })
                    .collect()
            }
        })
        .unwrap_or_default();
    let lease_list = List::new(lease_items).block(
        Block::default()
            .borders(Borders::ALL)
            .title("Active Leases"),
    );
    frame.render_widget(lease_list, cols[2]);
}

fn render_incidents(frame: &mut Frame<'_>, area: Rect, state: &TuiState) {
    let items: Vec<ListItem<'_>> = if state.incidents.incidents.is_empty() {
        vec![ListItem::new("No recent Black-Box incidents recorded.")]
    } else {
        state
            .incidents
            .incidents
            .iter()
            .map(|inc| {
                ListItem::new(format!(
                    "[{}] {} trigger={} action={} target={}",
                    inc.timestamp_unix_ms, inc.level, inc.trigger, inc.action, inc.target
                ))
            })
            .collect()
    };
    let list = List::new(items).block(
        Block::default()
            .borders(Borders::ALL)
            .title("Recent Black-Box Incidents"),
    );
    frame.render_widget(list, area);
}

fn render_footer(frame: &mut Frame<'_>, area: Rect, state: &TuiState) {
    let msg = if let Some(ref err) = state.last_error {
        format!("OFFLINE: {err} | q/Ctrl-C: quit | r: retry")
    } else if let Some(ref action) = state.action_message {
        format!("{action} | q/Ctrl-C: quit | Tab: pane | j/k: select | f: freeze | t: thaw | r: refresh")
    } else {
        "q/Ctrl-C: quit | Tab: switch pane | j/k/arrows: select | f: freeze | t: thaw | r: refresh"
            .to_string()
    };
    frame.render_widget(
        Paragraph::new(msg).style(Style::default().fg(Color::DarkGray)),
        area,
    );
}

fn governor_badge(level: GovernorLevel) -> (&'static str, Color) {
    match level {
        GovernorLevel::L0Healthy => ("L0 Healthy", Color::Green),
        GovernorLevel::L1Advisory => ("L1 Advisory", Color::Yellow),
        GovernorLevel::L2Containment => ("L2 Containment", Color::LightRed),
        GovernorLevel::L3SurgicalEmergency => ("L3 Emergency", Color::Red),
    }
}

fn focus_border(focused: bool) -> Style {
    if focused {
        Style::default().fg(Color::Cyan)
    } else {
        Style::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::TestBackend;
    use rcop_core::{
        ContainerCapability, CpuIoCapability, FreezeCapability, HostHardware, MemoryCapCapability,
        MemoryTelemetry, PlatformCapabilities, PressureSignalCapability, ProfileName, PsiMetric,
        PsiStall, PsiTelemetry, SwapTelemetry, TelemetrySnapshot, TmpfsCapability, TrayCapability,
    };
    use rcop_ipc::{DaemonMode, LeaseSummary, MemoryGroupSummary};

    fn sample_status() -> StatusResult {
        StatusResult {
            schema_version: 1,
            daemon_version: "0.1.0".to_string(),
            mode: DaemonMode::User,
            active_profile: ProfileName::Balanced,
            socket_path: "/run/user/1000/resource-cop/daemon.sock".to_string(),
            hardware: HostHardware {
                ram_bytes: 16 * 1024 * 1024 * 1024,
                cpu_cores: 8,
            },
            capabilities: PlatformCapabilities {
                platform: "linux".to_string(),
                pressure_signals: PressureSignalCapability {
                    psi_epoll: true,
                    cgroup_memory_pressure: true,
                    mechanism: "psi".to_string(),
                },
                memory_caps: MemoryCapCapability {
                    hard_cap: true,
                    soft_throttle: true,
                    mechanism: "cgroupv2".to_string(),
                },
                cpu_io_restraint: CpuIoCapability {
                    cpu_quota: true,
                    cpu_weight: true,
                    io_weight: true,
                    nice: true,
                    ionice: true,
                    mechanism: "cgroupv2".to_string(),
                },
                freeze_thaw: FreezeCapability {
                    cgroup_freeze: true,
                    process_group_signal: true,
                    mechanism: "cgroup.freeze".to_string(),
                },
                container_caps: ContainerCapability {
                    dedicated_slice: true,
                    vm_config_audit: false,
                    mechanism: "slice".to_string(),
                },
                tmpfs_monitoring: TmpfsCapability {
                    statvfs_available: true,
                    open_fd_check: true,
                    mechanism: "statvfs".to_string(),
                },
                tray_support: TrayCapability {
                    status_notifier_item: true,
                    menu_bar: false,
                    notification_area: false,
                    mechanism: "ksni".to_string(),
                },
            },
            governor_level: GovernorLevel::L1Advisory,
            telemetry: Some(TelemetrySnapshot {
                timestamp_unix_ms: 1_700_000_000_000,
                memory: MemoryTelemetry {
                    total_bytes: 16 * 1024 * 1024 * 1024,
                    available_bytes: 4 * 1024 * 1024 * 1024,
                    used_percent: 75.0,
                    ..Default::default()
                },
                zram: None,
                swap: SwapTelemetry {
                    total_bytes: 2 * 1024 * 1024 * 1024,
                    used_bytes: 256 * 1024 * 1024,
                    delta_mib_per_min: 1.5,
                },
                psi: PsiTelemetry {
                    memory: Some(PsiStall {
                        some: PsiMetric {
                            avg10: 12.5,
                            ..Default::default()
                        },
                        full: Some(PsiMetric {
                            avg10: 3.2,
                            ..Default::default()
                        }),
                    }),
                    ..Default::default()
                },
                tmpfs: None,
            }),
            root_fs: None,
            hardening: None,
            active_throttled_scopes: 1,
            active_frozen_scopes: 1,
            active_leases: vec![LeaseSummary {
                id: "lease-1".to_string(),
                slot: "build".to_string(),
                owner: "cargo-test".to_string(),
                pid: 4242,
                ttl_s: 300,
            }],
            frozen_scopes: vec!["/sys/fs/cgroup/user.slice/bad.scope".to_string()],
            top_memory_groups: vec![MemoryGroupSummary {
                name: "rustc".to_string(),
                total_bytes: 1024 * 1024 * 1024,
                process_count: 4,
            }],
            incidents_recorded: 1,
            evidence: None,
            cost_telemetry: None,
        }
    }

    #[test]
    fn tui_renders_live_telemetry_leases_and_incidents_on_test_backend() {
        let backend = TestBackend::new(140, 30);
        let mut terminal = Terminal::new(backend).unwrap();
        let mut state = TuiState::new();
        state.status = Some(sample_status());
        state.mem_group_state.select(Some(0));

        terminal.draw(|f| draw_tui(f, &mut state)).unwrap();
        let buffer = terminal.backend().buffer().clone();
        let rendered: String = buffer
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect::<Vec<_>>()
            .join("");

        assert!(rendered.contains("L1 Advisory"));
        assert!(rendered.contains("rustc"));
        assert!(rendered.contains("cargo-test"));
        assert!(rendered.contains("bad.scope"));
    }

    #[test]
    fn key_handler_quits_on_q_and_ctrl_c() {
        let mut state = TuiState::new();
        let dummy = PathBuf::from("/tmp/nonexistent.sock");

        assert!(handle_key_event(
            &mut state,
            KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE),
            &dummy
        ));
        assert!(handle_key_event(
            &mut state,
            KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
            &dummy
        ));
        assert!(!handle_key_event(
            &mut state,
            KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE),
            &dummy
        ));
        assert_eq!(state.focus, FocusPane::FrozenScopes);
    }
}
