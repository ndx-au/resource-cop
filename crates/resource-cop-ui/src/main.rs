mod ipc_client;
mod model;
mod prefs;
mod views;

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use clap::Parser;
use eframe::egui;

use crate::ipc_client::{fetch_incidents, fetch_status};
use crate::model::{ActiveTab, UiState};

#[derive(Debug, Parser)]
#[command(
    name = "resource-cop-ui",
    version,
    about = "On-demand native Rust egui control panel for resource-cop",
    after_help = "Documentation: https://github.com/ndx-au/resource-cop/wiki"
)]
struct Args {
    /// Override daemon Unix socket path.
    #[arg(long)]
    socket: Option<PathBuf>,

    /// Telemetry refresh interval in milliseconds (while open).
    #[arg(long, default_value_t = 2000)]
    refresh_ms: u64,

    /// Optional explicit path to `tmog` binary/AppImage.
    #[arg(long)]
    tmog_path: Option<PathBuf>,

    /// Optional initial tab (`overview`, `processes`, `toolchains`, `storage`, `audit`, `preferences`).
    #[arg(long)]
    tab: Option<String>,

    /// Optional auto-close timeout in milliseconds (for automated Xvfb smoke tests).
    #[arg(long)]
    smoke_exit_ms: Option<u64>,
}

struct ResourceCopApp {
    state: UiState,
    refresh_interval: Duration,
    last_refresh: Instant,
    started_at: Instant,
    smoke_exit_after: Option<Duration>,
    base_pixels_per_point: Option<f32>,
}

impl ResourceCopApp {
    fn new(args: &Args) -> Self {
        let mut state = UiState::with_paths(args.socket.clone(), args.tmog_path.clone());
        if let Some(ref tab) = args.tab {
            state.active_tab = match tab.to_ascii_lowercase().as_str() {
                "processes" => ActiveTab::Processes,
                "toolchains" => ActiveTab::Toolchains,
                "storage" => ActiveTab::Storage,
                "audit" => ActiveTab::Audit,
                "preferences" | "prefs" => ActiveTab::Preferences,
                _ => ActiveTab::Overview,
            };
        }
        state.apply_status(fetch_status(state.socket_override.as_deref()));
        if let Ok(inc) = fetch_incidents(state.socket_override.as_deref(), 20) {
            state.incidents = inc.incidents;
        }
        Self {
            state,
            refresh_interval: Duration::from_millis(args.refresh_ms.max(500)),
            last_refresh: Instant::now(),
            started_at: Instant::now(),
            smoke_exit_after: args.smoke_exit_ms.map(Duration::from_millis),
            base_pixels_per_point: None,
        }
    }

    fn poll_if_due(&mut self) {
        if self.last_refresh.elapsed() < self.refresh_interval {
            return;
        }
        self.last_refresh = Instant::now();
        self.state
            .apply_status(fetch_status(self.state.socket_override.as_deref()));
        if matches!(self.state.active_tab, ActiveTab::Processes) {
            self.state.refresh_processes();
        }
        if matches!(self.state.active_tab, ActiveTab::Audit) {
            if let Ok(inc) = fetch_incidents(self.state.socket_override.as_deref(), 20) {
                self.state.incidents = inc.incidents;
            }
        }
    }
}

impl eframe::App for ResourceCopApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let base_ppp = *self
            .base_pixels_per_point
            .get_or_insert_with(|| ui.ctx().native_pixels_per_point().unwrap_or(1.0));
        let desired_ppp = base_ppp * self.state.prefs.clamped_scale();
        if (ui.ctx().pixels_per_point() - desired_ppp).abs() > 0.01 {
            ui.ctx().set_pixels_per_point(desired_ppp);
        }

        self.state.poll_background_tasks();
        self.poll_if_due();

        if let Some(limit) = self.smoke_exit_after {
            if self.started_at.elapsed() >= limit {
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }

        ui.ctx().request_repaint_after(self.refresh_interval);

        egui::Panel::top("top_nav").show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.strong("Resource Cop");
                ui.separator();
                for tab in ActiveTab::ALL {
                    let selected = self.state.active_tab == *tab;
                    if ui.selectable_label(selected, tab.label()).clicked() {
                        self.state.active_tab = *tab;
                    }
                }
            });
        });

        if let Some(banner) = self.state.action_banner.clone() {
            egui::Panel::bottom("action_banner").show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(&banner);
                    if ui.small_button("Dismiss").clicked() {
                        self.state.action_banner = None;
                    }
                });
            });
        }

        egui::CentralPanel::default().show(ui, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| match self.state.active_tab {
                ActiveTab::Overview => views::overview::render(ui, &mut self.state),
                ActiveTab::Processes => views::processes::render(ui, &mut self.state),
                ActiveTab::Toolchains => views::toolchains::render(ui, &mut self.state),
                ActiveTab::Storage => views::storage::render(ui, &mut self.state),
                ActiveTab::Audit => views::audit::render(ui, &mut self.state),
                ActiveTab::Preferences => views::preferences::render(ui, &mut self.state),
            });
        });
    }
}

fn main() -> ExitCode {
    let args = Args::parse();
    let native_options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1120.0, 740.0])
            .with_min_inner_size([760.0, 500.0]),
        ..Default::default()
    };

    let app = ResourceCopApp::new(&args);
    match eframe::run_native(
        "Resource Cop",
        native_options,
        Box::new(|_cc| Ok(Box::new(app))),
    ) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: resource-cop-ui failed: {err}");
            ExitCode::FAILURE
        }
    }
}
