use std::io::{BufReader, BufWriter};
#[cfg(unix)]
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use std::thread;
use std::time::Duration;

#[cfg(target_os = "linux")]
use ksni::blocking::TrayMethods;
#[cfg(target_os = "linux")]
use ksni::menu::{CheckmarkItem, StandardItem, SubMenu};
#[cfg(target_os = "linux")]
use ksni::{Icon, MenuItem, Status, ToolTip, Tray};
use rcop_core::{launch_tmog, GovernorLevel, ProfileName};
#[cfg(target_os = "linux")]
use rcop_core::{TmogLaunchOutcome, TMOG_INSTALL_URL};
use rcop_ipc::{
    read_frame_line, resolve_user_socket_path, write_frame, IpcRequest, IpcResponse, RpcMethod,
    StatusResult, SYSTEM_SOCKET_PATH,
};
#[cfg(target_os = "linux")]
use rcop_ipc::{FreezeThawRequest, FreezeThawResult, SetProfileRequest, SetProfileResult};
use serde::de::DeserializeOwned;

const ICON_SIZE: i32 = 22;
const GIB: f64 = 1024.0 * 1024.0 * 1024.0;

#[derive(Debug)]
struct Args {
    socket: Option<PathBuf>,
    poll_ms: u64,
    ui_bin: Option<PathBuf>,
    tmog_path: Option<PathBuf>,
}

impl Args {
    fn parse() -> Result<Option<Self>, String> {
        let mut args = Self {
            socket: None,
            poll_ms: 2000,
            ui_bin: None,
            tmog_path: None,
        };
        let mut it = std::env::args().skip(1);
        while let Some(flag) = it.next() {
            match flag.as_str() {
                "--help" | "-h" => {
                    println!(
                        "resource-cop-tray {}\n\nUsage: resource-cop-tray [--socket PATH] [--poll-ms MS] [--ui-bin PATH] [--tmog-path PATH]\n\nDocumentation: https://github.com/ndx-au/resource-cop/wiki",
                        env!("CARGO_PKG_VERSION")
                    );
                    return Ok(None);
                }
                "--version" | "-V" => {
                    println!("resource-cop-tray {}", env!("CARGO_PKG_VERSION"));
                    return Ok(None);
                }
                "--socket" => {
                    let Some(val) = it.next() else {
                        return Err("missing path after --socket".to_string());
                    };
                    args.socket = Some(PathBuf::from(val));
                }
                "--poll-ms" => {
                    let Some(raw) = it.next() else {
                        return Err("missing milliseconds after --poll-ms".to_string());
                    };
                    let parsed = raw
                        .parse::<u64>()
                        .map_err(|_| format!("invalid --poll-ms value '{raw}'"))?;
                    args.poll_ms = parsed;
                }
                "--ui-bin" => {
                    let Some(val) = it.next() else {
                        return Err("missing path after --ui-bin".to_string());
                    };
                    args.ui_bin = Some(PathBuf::from(val));
                }
                "--tmog-path" => {
                    let Some(val) = it.next() else {
                        return Err("missing path after --tmog-path".to_string());
                    };
                    args.tmog_path = Some(PathBuf::from(val));
                }
                other => return Err(format!("unknown argument '{other}'")),
            }
        }
        Ok(Some(args))
    }
}

#[derive(Debug, Clone)]
struct TrayConfig {
    socket_override: Option<PathBuf>,
    ui_bin: Option<PathBuf>,
    tmog_path: Option<PathBuf>,
}

#[derive(Debug, Clone, Default)]
pub struct TrayState {
    pub online: bool,
    pub status: Option<StatusResult>,
    pub pulse_phase: bool,
    pub tmog_note: Option<String>,
    pub action_note: Option<String>,
}

#[cfg(any(target_os = "linux", test))]
#[allow(dead_code)]
struct ResourceCopTray {
    cfg: Arc<TrayConfig>,
    state: Arc<Mutex<TrayState>>,
    shutdown: Arc<AtomicBool>,
}

#[cfg(any(target_os = "linux", test))]
#[allow(dead_code)]
impl ResourceCopTray {
    fn snapshot(&self) -> TrayState {
        self.state.lock().map(|g| g.clone()).unwrap_or_default()
    }

    fn set_note(&self, note: String) {
        if let Ok(mut g) = self.state.lock() {
            g.action_note = Some(note);
        }
    }

    fn set_tmog_note(&self, note: String) {
        if let Ok(mut g) = self.state.lock() {
            g.tmog_note = Some(note);
        }
    }
}

#[cfg(target_os = "linux")]
impl Tray for ResourceCopTray {
    fn id(&self) -> String {
        "resource-cop".to_string()
    }

    fn title(&self) -> String {
        let snap = self.snapshot();
        tray_title_for_state(&snap)
    }

    fn status(&self) -> Status {
        let snap = self.snapshot();
        if !snap.online {
            // Keep Active so GNOME AppIndicators still renders the gray "Daemon Offline" shield.
            return Status::Active;
        }
        match snap.status.as_ref().map(|s| s.governor_level) {
            Some(GovernorLevel::L2Containment | GovernorLevel::L3SurgicalEmergency) => {
                Status::NeedsAttention
            }
            _ => Status::Active,
        }
    }

    fn icon_pixmap(&self) -> Vec<Icon> {
        let snap = self.snapshot();
        let level = if snap.online {
            snap.status.as_ref().map(|s| s.governor_level)
        } else {
            None
        };
        vec![render_shield_icon(level, snap.pulse_phase)]
    }

    fn tool_tip(&self) -> ToolTip {
        let snap = self.snapshot();
        let description = if !snap.online {
            "resource-copd is offline (waiting for socket)".to_string()
        } else if let Some(ref st) = snap.status {
            format_summary_line(st)
        } else {
            "Waiting for telemetry...".to_string()
        };
        ToolTip {
            title: self.title(),
            description,
            icon_name: String::new(),
            icon_pixmap: Vec::new(),
        }
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let snap = self.snapshot();
        let mut items: Vec<MenuItem<Self>> = Vec::new();

        if !snap.online {
            items.push(MenuItem::Standard(StandardItem {
                label: "Daemon Offline (reconnecting...)".to_string(),
                enabled: false,
                ..Default::default()
            }));
        } else if let Some(ref st) = snap.status {
            items.push(MenuItem::Standard(StandardItem {
                label: format_summary_line(st),
                enabled: false,
                ..Default::default()
            }));
            items.push(MenuItem::Standard(StandardItem {
                label: format!("{} build lease(s) active", st.active_leases.len()),
                enabled: false,
                ..Default::default()
            }));
        }

        if let Some(ref note) = snap.tmog_note {
            items.push(MenuItem::Standard(StandardItem {
                label: note.clone(),
                enabled: false,
                ..Default::default()
            }));
        }
        if let Some(ref note) = snap.action_note {
            items.push(MenuItem::Standard(StandardItem {
                label: note.clone(),
                enabled: false,
                ..Default::default()
            }));
        }

        items.push(MenuItem::Separator);

        items.push(MenuItem::Standard(StandardItem {
            label: "Open Resource Cop UI".to_string(),
            activate: Box::new(|tray: &mut Self| {
                match spawn_ui_detached_with_tab(
                    tray.cfg.ui_bin.as_deref(),
                    tray.cfg.socket_override.as_deref(),
                    None,
                ) {
                    Ok(path) => tray.set_note(format!("Launched UI ({})", path.display())),
                    Err(err) => tray.set_note(format!("UI launch failed: {err}")),
                }
            }),
            ..Default::default()
        }));

        items.push(MenuItem::Standard(StandardItem {
            label: "Preferences...".to_string(),
            activate: Box::new(|tray: &mut Self| {
                match spawn_ui_detached_with_tab(
                    tray.cfg.ui_bin.as_deref(),
                    tray.cfg.socket_override.as_deref(),
                    Some("preferences"),
                ) {
                    Ok(path) => tray.set_note(format!("Launched Preferences ({})", path.display())),
                    Err(err) => tray.set_note(format!("Preferences launch failed: {err}")),
                }
            }),
            ..Default::default()
        }));

        items.push(MenuItem::Standard(StandardItem {
            label: "Open TMOG".to_string(),
            activate: Box::new(|tray: &mut Self| {
                match launch_tmog(tray.cfg.tmog_path.as_deref()) {
                    TmogLaunchOutcome::Launched { path, .. } => {
                        tray.set_tmog_note(format!("TMOG launched ({})", path.display()));
                    }
                    TmogLaunchOutcome::NotInstalled { install_url } => {
                        tray.set_tmog_note(format!("TMOG not installed — {install_url}"));
                    }
                    TmogLaunchOutcome::SpawnFailed { error, .. } => {
                        tray.set_tmog_note(format!(
                            "TMOG launch failed ({error}) — {TMOG_INSTALL_URL}"
                        ));
                    }
                }
            }),
            ..Default::default()
        }));

        items.push(MenuItem::Separator);

        let active_profile = snap.status.as_ref().map(|s| s.active_profile);
        let profile_items = [
            (ProfileName::Balanced, "Balanced"),
            (ProfileName::AgentSwarm, "Agent Swarm"),
            (ProfileName::BuildSprint, "Build Sprint"),
            (ProfileName::QuietBattery, "Quiet / Battery"),
        ]
        .into_iter()
        .map(|(profile, label)| {
            MenuItem::Checkmark(CheckmarkItem {
                label: label.to_string(),
                checked: active_profile == Some(profile),
                enabled: snap.online,
                activate: Box::new(move |tray: &mut Self| {
                    let req = match IpcRequest::with_params(
                        10,
                        RpcMethod::SetProfile,
                        &SetProfileRequest { profile },
                    ) {
                        Ok(r) => r,
                        Err(err) => {
                            tray.set_note(format!("Profile request error: {err}"));
                            return;
                        }
                    };
                    match send_ipc_request::<SetProfileResult>(
                        tray.cfg.socket_override.as_deref(),
                        &req,
                    ) {
                        Ok(res) => {
                            if let Ok(mut g) = tray.state.lock() {
                                if let Some(ref mut st) = g.status {
                                    st.active_profile = res.active_profile;
                                }
                                g.action_note = Some(format!(
                                    "Profile switched to {}",
                                    res.active_profile.as_str()
                                ));
                            }
                        }
                        Err(err) => tray.set_note(format!("Profile switch failed: {err}")),
                    }
                }),
                ..Default::default()
            })
        })
        .collect();

        items.push(MenuItem::SubMenu(SubMenu {
            label: "Profile".to_string(),
            submenu: profile_items,
            ..Default::default()
        }));

        let frozen_count = snap
            .status
            .as_ref()
            .map(|s| s.active_frozen_scopes)
            .unwrap_or(0);
        let top_target = snap
            .status
            .as_ref()
            .and_then(|s| s.top_memory_groups.first())
            .map(|g| g.name.clone());

        items.push(MenuItem::SubMenu(SubMenu {
            label: "Emergency Actions".to_string(),
            submenu: vec![
                MenuItem::Standard(StandardItem {
                    label: "Freeze Idle Agents & MCPs".to_string(),
                    enabled: snap.online && top_target.is_some(),
                    activate: Box::new(move |tray: &mut Self| {
                        let Some(ref target) = top_target else {
                            tray.set_note("No eligible target group to freeze".to_string());
                            return;
                        };
                        let req = match IpcRequest::with_params(
                            11,
                            RpcMethod::Freeze,
                            &FreezeThawRequest {
                                target: target.clone(),
                            },
                        ) {
                            Ok(r) => r,
                            Err(err) => {
                                tray.set_note(format!("Freeze error: {err}"));
                                return;
                            }
                        };
                        match send_ipc_request::<FreezeThawResult>(
                            tray.cfg.socket_override.as_deref(),
                            &req,
                        ) {
                            Ok(res) => {
                                tray.set_note(res.message.unwrap_or_else(|| {
                                    format!("Freeze {} ok={}", res.target, res.ok)
                                }))
                            }
                            Err(err) => tray.set_note(format!("Freeze failed: {err}")),
                        }
                    }),
                    ..Default::default()
                }),
                MenuItem::Standard(StandardItem {
                    label: format!("Thaw All ({frozen_count})"),
                    enabled: snap.online,
                    activate: Box::new(|tray: &mut Self| {
                        let req = match IpcRequest::with_params(
                            12,
                            RpcMethod::Thaw,
                            &FreezeThawRequest {
                                target: "all".to_string(),
                            },
                        ) {
                            Ok(r) => r,
                            Err(err) => {
                                tray.set_note(format!("Thaw error: {err}"));
                                return;
                            }
                        };
                        match send_ipc_request::<FreezeThawResult>(
                            tray.cfg.socket_override.as_deref(),
                            &req,
                        ) {
                            Ok(_) => tray.set_note("Thawed all scopes".to_string()),
                            Err(err) => tray.set_note(format!("Thaw failed: {err}")),
                        }
                    }),
                    ..Default::default()
                }),
                MenuItem::Standard(StandardItem {
                    label: "Quick Safe Clean (/tmp & Caches)".to_string(),
                    activate: Box::new(|tray: &mut Self| match spawn_rcop_clean_dry_run() {
                        Ok(()) => tray.set_note("Launched safe cache dry-run scan".to_string()),
                        Err(err) => tray.set_note(format!("Clean launch failed: {err}")),
                    }),
                    ..Default::default()
                }),
            ],
            ..Default::default()
        }));

        items.push(MenuItem::Separator);

        items.push(MenuItem::Standard(StandardItem {
            label: "Quit".to_string(),
            activate: Box::new(|tray: &mut Self| {
                tray.shutdown.store(true, Ordering::SeqCst);
            }),
            ..Default::default()
        }));

        items
    }
}

/// Returns the human-readable tray title for the current [`TrayState`].
pub fn tray_title_for_state(snap: &TrayState) -> String {
    if !snap.online {
        return "Resource Cop — Daemon Offline".to_string();
    }
    match snap.status.as_ref().map(|s| s.governor_level) {
        Some(GovernorLevel::L0Healthy) => "Resource Cop — L0 Healthy".to_string(),
        Some(GovernorLevel::L1Advisory) => "Resource Cop — L1 Advisory".to_string(),
        Some(GovernorLevel::L2Containment) => "Resource Cop — L2 Containment".to_string(),
        Some(GovernorLevel::L3SurgicalEmergency) => "Resource Cop — L3 Emergency".to_string(),
        None => "Resource Cop — Daemon Offline".to_string(),
    }
}

/// Formats the one-line telemetry summary shown at the top of the tray menu.
pub fn format_summary_line(status: &StatusResult) -> String {
    let Some(ref tel) = status.telemetry else {
        return format!(
            "Profile: {} | Telemetry pending",
            status.active_profile.as_str()
        );
    };
    let ram_used_g = tel.memory.used_bytes as f64 / GIB;
    let ram_total_g = tel.memory.total_bytes as f64 / GIB;
    let (zram_g, zram_ratio) = tel
        .zram
        .as_ref()
        .map(|z| (z.orig_data_bytes as f64 / GIB, z.compression_ratio))
        .unwrap_or((0.0, 0.0));
    let psi_pct = tel.psi.memory.as_ref().map(|p| p.some.avg10).unwrap_or(0.0);
    let root_pct = status
        .root_fs
        .as_ref()
        .map(|fs| fs.used_percent)
        .unwrap_or(0.0);

    format!(
        "RAM {ram_used_g:.1}/{ram_total_g:.1}G | Zram {zram_g:.1}G ({zram_ratio:.1}x) | PSI {psi_pct:.1}% | / {root_pct:.0}%"
    )
}

/// Renders a crisp 22x22 RGBA32 shield icon for the given governor level (`None` = Daemon Offline).
pub fn render_shield_rgba(level: Option<GovernorLevel>, pulse_phase: bool) -> Vec<u8> {
    let (r, g, b) = match level {
        None => (100u8, 116u8, 139u8), // Slate grey: Daemon Offline
        Some(GovernorLevel::L0Healthy) => (16u8, 185u8, 129u8), // Emerald green
        Some(GovernorLevel::L1Advisory) => (245u8, 158u8, 11u8), // Amber
        Some(GovernorLevel::L2Containment) => (239u8, 68u8, 68u8), // Red
        Some(GovernorLevel::L3SurgicalEmergency) => {
            if pulse_phase {
                (220u8, 38u8, 38u8)
            } else {
                (252u8, 165u8, 165u8)
            }
        }
    };

    let w = ICON_SIZE as usize;
    let h = ICON_SIZE as usize;
    let mut data = vec![0u8; w * h * 4];

    for y in 0..h {
        for x in 0..w {
            let nx = (x as f32 - 10.5) / 8.5;
            let ny = y as f32 / (h as f32 - 1.0);
            let inside = if !(0.12..=0.92).contains(&ny) {
                false
            } else if ny < 0.55 {
                nx.abs() <= 0.82
            } else {
                let taper = 0.82 * (1.0 - (ny - 0.55) / 0.37);
                nx.abs() <= taper
            };

            if inside {
                let idx = (y * w + x) * 4;
                data[idx] = r;
                data[idx + 1] = g;
                data[idx + 2] = b;
                data[idx + 3] = 255;
            }
        }
    }

    data
}

/// Renders a crisp 22x22 ARGB32 shield icon for `ksni` on Linux.
#[cfg(target_os = "linux")]
pub fn render_shield_icon(level: Option<GovernorLevel>, pulse_phase: bool) -> Icon {
    let rgba = render_shield_rgba(level, pulse_phase);
    let mut data = Vec::with_capacity(rgba.len());
    for i in (0..rgba.len()).step_by(4) {
        // ARGB32 in network byte order (big-endian: A, R, G, B)
        data.push(rgba[i + 3]);
        data.push(rgba[i]);
        data.push(rgba[i + 1]);
        data.push(rgba[i + 2]);
    }
    Icon {
        width: ICON_SIZE,
        height: ICON_SIZE,
        data,
    }
}

#[cfg_attr(not(unix), allow(dead_code))]
fn resolve_socket_candidates(override_path: Option<&Path>) -> Vec<PathBuf> {
    if let Some(p) = override_path {
        return vec![p.to_path_buf()];
    }
    let mut out = Vec::with_capacity(2);
    if let Ok(user_sock) = resolve_user_socket_path() {
        out.push(user_sock);
    }
    out.push(PathBuf::from(SYSTEM_SOCKET_PATH));
    out
}

fn send_ipc_request<T: DeserializeOwned>(
    socket_override: Option<&Path>,
    req: &IpcRequest,
) -> Result<T, String> {
    #[cfg(unix)]
    {
        let candidates = resolve_socket_candidates(socket_override);
        let mut last_err = "no socket candidates".to_string();
        for sock in candidates {
            match UnixStream::connect(&sock) {
                Ok(stream) => {
                    let _ = stream.set_read_timeout(Some(Duration::from_millis(800)));
                    let _ = stream.set_write_timeout(Some(Duration::from_millis(800)));
                    let writer_stream = stream.try_clone().map_err(|e| e.to_string())?;
                    let mut reader = BufReader::new(stream);
                    let mut writer = BufWriter::new(writer_stream);
                    write_frame(&mut writer, req).map_err(|e| e.to_string())?;
                    let line = read_frame_line(&mut reader).map_err(|e| e.to_string())?;
                    let resp: IpcResponse<T> =
                        serde_json::from_str(&line).map_err(|e| e.to_string())?;
                    if let Some(err) = resp.error {
                        return Err(format!("IPC {}: {}", err.code, err.message));
                    }
                    return resp
                        .result
                        .ok_or_else(|| "missing IPC result payload".to_string());
                }
                Err(err) => last_err = err.to_string(),
            }
        }
        Err(last_err)
    }
    #[cfg(target_os = "windows")]
    {
        let pipe_name = socket_override
            .map(|p| p.to_string_lossy().to_string())
            .filter(|s| s.starts_with(r"\\.\pipe\"))
            .unwrap_or_else(|| {
                rcop_windows::service::live::current_user_sid_string()
                    .map(|sid| rcop_windows::service::resolve_windows_pipe_name(Some(&sid)))
                    .unwrap_or_else(|_| rcop_windows::service::WINDOWS_NAMED_PIPE_PATH.to_string())
            });
        let pipe_file = rcop_windows::service::live::connect_named_pipe_client(&pipe_name)
            .map_err(|e| e.to_string())?;
        let writer_file = pipe_file.try_clone().map_err(|e| e.to_string())?;
        let mut reader = BufReader::new(pipe_file);
        let mut writer = BufWriter::new(writer_file);
        write_frame(&mut writer, req).map_err(|e| e.to_string())?;
        let line = read_frame_line(&mut reader).map_err(|e| e.to_string())?;
        let resp: IpcResponse<T> = serde_json::from_str(&line).map_err(|e| e.to_string())?;
        if let Some(err) = resp.error {
            return Err(format!("IPC {}: {}", err.code, err.message));
        }
        resp.result
            .ok_or_else(|| "missing IPC result payload".to_string())
    }
}

fn spawn_ui_detached_with_tab(
    ui_bin: Option<&Path>,
    socket_override: Option<&Path>,
    tab: Option<&str>,
) -> Result<PathBuf, String> {
    let bin = if let Some(explicit) = ui_bin {
        explicit.to_path_buf()
    } else if let Ok(exe) = std::env::current_exe() {
        let sibling = exe.with_file_name("resource-cop-ui");
        if sibling.is_file() {
            sibling
        } else {
            PathBuf::from("resource-cop-ui")
        }
    } else {
        PathBuf::from("resource-cop-ui")
    };

    let mut cmd = Command::new(&bin);
    if let Some(sock) = socket_override {
        cmd.arg("--socket").arg(sock);
    }
    if let Some(tab_name) = tab {
        cmd.arg("--tab").arg(tab_name);
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| e.to_string())?;
    Ok(bin)
}

fn spawn_rcop_clean_dry_run() -> Result<(), String> {
    let bin = if let Ok(exe) = std::env::current_exe() {
        let sibling = exe.with_file_name("rcop");
        if sibling.is_file() {
            sibling
        } else {
            PathBuf::from("rcop")
        }
    } else {
        PathBuf::from("rcop")
    };
    Command::new(bin)
        .args(["clean", "--safe", "--dry-run"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
mod macos_tray {
    use super::*;
    use rcop_ipc::{FreezeThawRequest, FreezeThawResult, SetProfileRequest, SetProfileResult};
    use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem, Submenu};
    use tray_icon::{Icon, TrayIconBuilder};

    pub fn run(args: Args) -> ExitCode {
        let cfg = Arc::new(TrayConfig {
            socket_override: args.socket,
            ui_bin: args.ui_bin,
            tmog_path: args.tmog_path,
        });
        let state = Arc::new(Mutex::new(TrayState::default()));
        let shutdown = Arc::new(AtomicBool::new(false));

        let menu = Menu::new();
        let summary_item = MenuItem::new("Resource Cop — Daemon Offline", false, None);
        let open_ui_item = MenuItem::new("Open Resource Cop UI", true, None);
        let prefs_item = MenuItem::new("Preferences...", true, None);
        let open_tmog_item = MenuItem::new("Open in TMOG", true, None);
        let clean_item = MenuItem::new("Clean Safe Caches (Dry-Run)", true, None);
        let quit_item = MenuItem::new("Quit", true, None);

        let prof_balanced = CheckMenuItem::new("Balanced", true, true, None);
        let prof_swarm = CheckMenuItem::new("Agent Swarm", true, false, None);
        let prof_sprint = CheckMenuItem::new("Build Sprint", true, false, None);
        let prof_quiet = CheckMenuItem::new("Quiet / Battery", true, false, None);
        let profile_submenu = Submenu::with_items(
            "Switch Profile",
            true,
            &[&prof_balanced, &prof_swarm, &prof_sprint, &prof_quiet],
        )
        .expect("build profile submenu");

        let freeze_item = MenuItem::new("Freeze Top Offender", true, None);
        let thaw_item = MenuItem::new("Thaw All Frozen", true, None);

        let _ = menu.append_items(&[
            &summary_item,
            &PredefinedMenuItem::separator(),
            &open_ui_item,
            &prefs_item,
            &open_tmog_item,
            &PredefinedMenuItem::separator(),
            &profile_submenu,
            &freeze_item,
            &thaw_item,
            &clean_item,
            &PredefinedMenuItem::separator(),
            &quit_item,
        ]);

        let rgba = render_shield_rgba(None, false);
        let icon = Icon::from_rgba(rgba, ICON_SIZE as u32, ICON_SIZE as u32)
            .expect("valid 22x22 RGBA icon");
        let tray_icon = match TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_tooltip("Resource Cop — Daemon Offline")
            .with_icon(icon)
            .build()
        {
            Ok(t) => t,
            Err(err) => {
                eprintln!("error: failed to create macOS NSStatusItem tray icon: {err}");
                return ExitCode::FAILURE;
            }
        };

        let poll_interval = Duration::from_millis(args.poll_ms.max(200));
        let cfg_bg = Arc::clone(&cfg);
        let state_bg = Arc::clone(&state);
        let shutdown_bg = Arc::clone(&shutdown);
        thread::spawn(move || {
            while !shutdown_bg.load(Ordering::SeqCst) {
                let req = IpcRequest::new(1, RpcMethod::Status);
                let status_res =
                    send_ipc_request::<StatusResult>(cfg_bg.socket_override.as_deref(), &req);
                if let Ok(mut g) = state_bg.lock() {
                    g.pulse_phase = !g.pulse_phase;
                    match status_res {
                        Ok(st) => {
                            g.online = true;
                            g.status = Some(st);
                        }
                        Err(_) => {
                            g.online = false;
                            g.status = None;
                        }
                    }
                }
                thread::sleep(poll_interval);
            }
        });

        let menu_rx = MenuEvent::receiver();
        while !shutdown.load(Ordering::SeqCst) {
            while let Ok(event) = menu_rx.try_recv() {
                if event.id == quit_item.id() {
                    shutdown.store(true, Ordering::SeqCst);
                } else if event.id == open_ui_item.id() {
                    let _ = spawn_ui_detached_with_tab(
                        cfg.ui_bin.as_deref(),
                        cfg.socket_override.as_deref(),
                        None,
                    );
                } else if event.id == prefs_item.id() {
                    let _ = spawn_ui_detached_with_tab(
                        cfg.ui_bin.as_deref(),
                        cfg.socket_override.as_deref(),
                        Some("preferences"),
                    );
                } else if event.id == open_tmog_item.id() {
                    let _ = launch_tmog(cfg.tmog_path.as_deref());
                } else if event.id == clean_item.id() {
                    let _ = spawn_rcop_clean_dry_run();
                } else if event.id == thaw_item.id() {
                    if let Ok(req) = IpcRequest::with_params(
                        2,
                        RpcMethod::Thaw,
                        &FreezeThawRequest {
                            target: "all".to_string(),
                        },
                    ) {
                        let _ = send_ipc_request::<FreezeThawResult>(
                            cfg.socket_override.as_deref(),
                            &req,
                        );
                    }
                } else if event.id == freeze_item.id() {
                    if let Ok(g) = state.lock() {
                        if let Some(target) = g
                            .status
                            .as_ref()
                            .and_then(|s| s.top_memory_groups.first())
                            .map(|grp| grp.name.clone())
                        {
                            if let Ok(req) = IpcRequest::with_params(
                                3,
                                RpcMethod::Freeze,
                                &FreezeThawRequest { target },
                            ) {
                                let _ = send_ipc_request::<FreezeThawResult>(
                                    cfg.socket_override.as_deref(),
                                    &req,
                                );
                            }
                        }
                    }
                } else {
                    let selected_profile = if event.id == prof_balanced.id() {
                        Some(ProfileName::Balanced)
                    } else if event.id == prof_swarm.id() {
                        Some(ProfileName::AgentSwarm)
                    } else if event.id == prof_sprint.id() {
                        Some(ProfileName::BuildSprint)
                    } else if event.id == prof_quiet.id() {
                        Some(ProfileName::QuietBattery)
                    } else {
                        None
                    };
                    if let Some(p) = selected_profile {
                        if let Ok(req) = IpcRequest::with_params(
                            4,
                            RpcMethod::SetProfile,
                            &SetProfileRequest { profile: p },
                        ) {
                            let _ = send_ipc_request::<SetProfileResult>(
                                cfg.socket_override.as_deref(),
                                &req,
                            );
                        }
                    }
                }
            }

            if let Ok(g) = state.lock() {
                let title = tray_title_for_state(&g);
                let _ = tray_icon.set_tooltip(Some(&title));
                let summary = match g.status.as_ref() {
                    Some(st) if g.online => format_summary_line(st),
                    _ => "Daemon Offline — waiting for socket".to_string(),
                };
                summary_item.set_text(&summary);
                let level = if g.online {
                    g.status.as_ref().map(|s| s.governor_level)
                } else {
                    None
                };
                if let Ok(new_icon) = Icon::from_rgba(
                    render_shield_rgba(level, g.pulse_phase),
                    ICON_SIZE as u32,
                    ICON_SIZE as u32,
                ) {
                    let _ = tray_icon.set_icon(Some(new_icon));
                }
            }

            thread::sleep(Duration::from_millis(100));
        }

        ExitCode::SUCCESS
    }
}

fn main() -> ExitCode {
    let args = match Args::parse() {
        Ok(Some(args)) => args,
        Ok(None) => return ExitCode::SUCCESS,
        Err(msg) => {
            eprintln!("error: {msg}");
            eprintln!("usage: resource-cop-tray [--socket PATH] [--poll-ms MS] [--ui-bin PATH] [--tmog-path PATH]");
            eprintln!("example: resource-cop-tray --poll-ms 2000");
            eprintln!("https://github.com/ndx-au/resource-cop/wiki");
            return ExitCode::FAILURE;
        }
    };
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    {
        macos_tray::run(args)
    }
    #[cfg(target_os = "linux")]
    {
        run_linux_tray(args)
    }
}

#[cfg(target_os = "linux")]
fn run_linux_tray(args: Args) -> ExitCode {
    let cfg = Arc::new(TrayConfig {
        socket_override: args.socket,
        ui_bin: args.ui_bin,
        tmog_path: args.tmog_path,
    });
    let state = Arc::new(Mutex::new(TrayState::default()));
    let shutdown = Arc::new(AtomicBool::new(false));

    let tray = ResourceCopTray {
        cfg: Arc::clone(&cfg),
        state: Arc::clone(&state),
        shutdown: Arc::clone(&shutdown),
    };

    let handle = match tray.assume_sni_available(true).spawn() {
        Ok(h) => h,
        Err(err) => {
            eprintln!("error: failed to register StatusNotifierItem on D-Bus: {err}");
            return ExitCode::FAILURE;
        }
    };

    let poll_interval = Duration::from_millis(args.poll_ms.max(200));
    while !shutdown.load(Ordering::SeqCst) {
        let req = IpcRequest::new(1, RpcMethod::Status);
        let status_res = send_ipc_request::<StatusResult>(cfg.socket_override.as_deref(), &req);

        handle.update(|t| {
            if let Ok(mut g) = t.state.lock() {
                g.pulse_phase = !g.pulse_phase;
                match status_res {
                    Ok(st) => {
                        g.online = true;
                        g.status = Some(st);
                    }
                    Err(_) => {
                        g.online = false;
                        g.status = None;
                    }
                }
            }
        });

        thread::sleep(poll_interval);
    }

    handle.shutdown();
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use rcop_core::{
        ContainerCapability, CpuIoCapability, FreezeCapability, HostHardware, MemoryCapCapability,
        MemoryTelemetry, PlatformCapabilities, PressureSignalCapability, PsiMetric, PsiStall,
        PsiTelemetry, SwapTelemetry, TelemetrySnapshot, TmpfsCapability, TrayCapability,
        ZramTelemetry,
    };
    use rcop_ipc::{DaemonMode, IPC_SCHEMA_VERSION};

    #[test]
    fn shield_icon_has_expected_dimensions_and_distinct_offline_color() {
        let offline = render_shield_rgba(None, false);
        let healthy = render_shield_rgba(Some(GovernorLevel::L0Healthy), false);
        assert_eq!(offline.len(), (ICON_SIZE * ICON_SIZE * 4) as usize);
        assert_ne!(offline, healthy);

        #[cfg(target_os = "linux")]
        {
            let icon = render_shield_icon(None, false);
            assert_eq!(icon.width, ICON_SIZE);
            assert_eq!(icon.height, ICON_SIZE);
            assert_eq!(icon.data.len(), (ICON_SIZE * ICON_SIZE * 4) as usize);
        }
    }

    #[test]
    fn tray_reports_daemon_offline_title_when_socket_unreachable() {
        let tray = ResourceCopTray {
            cfg: Arc::new(TrayConfig {
                socket_override: None,
                ui_bin: None,
                tmog_path: None,
            }),
            state: Arc::new(Mutex::new(TrayState::default())),
            shutdown: Arc::new(AtomicBool::new(false)),
        };
        assert_eq!(
            tray_title_for_state(&tray.snapshot()),
            "Resource Cop — Daemon Offline"
        );
        #[cfg(target_os = "linux")]
        {
            assert_eq!(tray.title(), "Resource Cop — Daemon Offline");
            assert_eq!(tray.status(), Status::Active);
        }
    }

    #[test]
    fn format_summary_line_includes_ram_zram_psi_and_root() {
        let st = StatusResult {
            schema_version: IPC_SCHEMA_VERSION,
            daemon_version: "0.1.0".to_string(),
            mode: DaemonMode::User,
            active_profile: ProfileName::Balanced,
            socket_path: "/tmp/test.sock".to_string(),
            hardware: HostHardware {
                ram_bytes: 32 * 1024 * 1024 * 1024,
                cpu_cores: 16,
            },
            capabilities: PlatformCapabilities {
                platform: "linux".to_string(),
                pressure_signals: PressureSignalCapability {
                    psi_epoll: true,
                    cgroup_memory_pressure: true,
                    mechanism: "PSI epoll".to_string(),
                },
                memory_caps: MemoryCapCapability {
                    hard_cap: true,
                    soft_throttle: true,
                    mechanism: "cgroups v2".to_string(),
                },
                cpu_io_restraint: CpuIoCapability {
                    cpu_quota: true,
                    cpu_weight: true,
                    io_weight: true,
                    nice: true,
                    ionice: true,
                    mechanism: "cgroups v2".to_string(),
                },
                freeze_thaw: FreezeCapability {
                    cgroup_freeze: true,
                    process_group_signal: true,
                    mechanism: "cgroup.freeze".to_string(),
                },
                container_caps: ContainerCapability {
                    dedicated_slice: true,
                    vm_config_audit: false,
                    mechanism: "systemd slice".to_string(),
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
            governor_level: GovernorLevel::L0Healthy,
            telemetry: Some(TelemetrySnapshot {
                timestamp_unix_ms: 0,
                memory: MemoryTelemetry {
                    total_bytes: 32 * 1024 * 1024 * 1024,
                    available_bytes: 16 * 1024 * 1024 * 1024,
                    free_bytes: 8 * 1024 * 1024 * 1024,
                    buffers_bytes: 0,
                    cached_bytes: 0,
                    swap_total_bytes: 0,
                    swap_free_bytes: 0,
                    used_bytes: 16 * 1024 * 1024 * 1024,
                    used_percent: 50.0,
                },
                zram: Some(ZramTelemetry {
                    orig_data_bytes: 4 * 1024 * 1024 * 1024,
                    compr_data_bytes: 2 * 1024 * 1024 * 1024,
                    mem_used_total_bytes: 2 * 1024 * 1024 * 1024,
                    compression_ratio: 2.0,
                }),
                swap: SwapTelemetry::default(),
                psi: PsiTelemetry {
                    memory: Some(PsiStall {
                        some: PsiMetric {
                            avg10: 1.5,
                            avg60: 1.0,
                            avg300: 0.5,
                            total_us: 0,
                        },
                        full: None,
                    }),
                    io: None,
                    cpu: None,
                    cgroup_memory: None,
                },
                tmpfs: None,
            }),
            root_fs: None,
            hardening: None,
            active_throttled_scopes: 0,
            active_frozen_scopes: 0,
            active_leases: Vec::new(),
            frozen_scopes: Vec::new(),
            top_memory_groups: Vec::new(),
            incidents_recorded: 0,
            evidence: None,
            cost_telemetry: None,
        };
        let line = format_summary_line(&st);
        assert!(line.contains("RAM 16.0/32.0G"));
        assert!(line.contains("Zram 4.0G (2.0x)"));
        assert!(line.contains("PSI 1.5%"));
    }
}
