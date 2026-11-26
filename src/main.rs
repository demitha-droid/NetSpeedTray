//! NetSpeedTray v2.1.7 — Native Rust Remake
//!
//! Entry point combining:
//! - Headless `--export-csv` CLI mode (`src/exporter.rs`)
//! - Named single-instance mutex `Global\NetSpeedTray_SingleInstanceMutex` (`src/startup.rs`)
//! - 3-tier SQLite v7 persistence (`src/database.rs`)
//! - Real-time network + hardware telemetry & spike filter (`src/stats.rs`)
//! - Background ICMP latency probe (`src/latency.rs`)
//! - Win32 taskbar overlay widget (`GWLP_HWNDPARENT` -> `Shell_TrayWnd`) & tray icon (`src/taskbar.rs`)
//! - Unified Monitor & Settings UI (`src/ui/`)

#![cfg_attr(not(test), windows_subsystem = "windows")]

pub mod config;
pub mod constants;
pub mod database;
pub mod exporter;
pub mod firewall;
pub mod latency;
pub mod process_info;
pub mod startup;
pub mod stats;
pub mod summaries;
pub mod taskbar;
pub mod ui;

use crate::config::{AppConfig, ConfigManager};
use crate::constants::{APP_NAME, VERSION};
use crate::database::Database;
use crate::exporter::maybe_run_export_cli;
use crate::latency::LatencyProbeController;
use crate::startup::{system_boot_timestamp, SingleInstanceGuard, StartupManager};
use crate::stats::TelemetryCollector;
use crate::taskbar::{
    apply_win11_dwm_chrome, init_shared_state, set_main_window_visibility,
    spawn_taskbar_and_telemetry_thread, RequestedView, SharedAppState,
};
use crate::ui::apply_fluent_theme;
use crate::ui::monitor::{MonitorAction, MonitorUiState};
use crate::ui::settings::{SettingsEvent, SettingsUiState};
use chrono::Utc;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActiveView {
    Monitor,
    Settings,
}

pub struct NetSpeedTrayApp {
    config_mgr: ConfigManager,
    config: AppConfig,
    db: Database,
    shared: Arc<Mutex<SharedAppState>>,
    stop_flag: Arc<AtomicBool>,
    latency_probe: LatencyProbeController,
    monitor_ui: MonitorUiState,
    settings_ui: SettingsUiState,
    active_view: ActiveView,
    session_start_ts: i64,
    boot_ts: i64,
    last_maintenance_tick: Instant,
    dwm_initialized: bool,
}

impl NetSpeedTrayApp {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        config_mgr: ConfigManager,
        config: AppConfig,
        db: Database,
        shared: Arc<Mutex<SharedAppState>>,
        stop_flag: Arc<AtomicBool>,
        latency_probe: LatencyProbeController,
        session_start_ts: i64,
        boot_ts: i64,
    ) -> Self {
        let mut monitor_ui = MonitorUiState::default();
        monitor_ui.active_tab = config.monitor_active_tab.min(2);

        Self {
            config_mgr,
            config,
            db,
            shared,
            stop_flag,
            latency_probe,
            monitor_ui,
            settings_ui: SettingsUiState::default(),
            active_view: ActiveView::Monitor,
            session_start_ts,
            boot_ts,
            last_maintenance_tick: Instant::now(),
            dwm_initialized: false,
        }
    }

    fn sync_config_to_shared(&self) {
        if let Ok(mut st) = self.shared.lock() {
            st.config = self.config.clone();
        }
        let _ = self.config_mgr.save(&self.config);
        self.latency_probe.set_enabled(self.config.enable_ping);
    }
}

impl eframe::App for NetSpeedTrayApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if !self.dwm_initialized {
            self.dwm_initialized = true;
            if let Ok(mut st) = self.shared.lock() {
                st.egui_ctx = Some(ctx.clone());
            }
            apply_win11_dwm_chrome(self.config.dark_mode);
        }

        // Pull latest snapshot, config changes from context menu, and view requests from the background taskbar thread
        let (snapshot, exit_requested, window_visible) = if let Ok(mut st) = self.shared.lock() {
            if st.egui_ctx.is_none() {
                st.egui_ctx = Some(ctx.clone());
            }
            // Sync any quick-toggle changes made via the taskbar right-click menu
            self.config = st.config.clone();
            if let Some(req_view) = st.requested_view.take() {
                self.active_view = match req_view {
                    RequestedView::Monitor => ActiveView::Monitor,
                    RequestedView::Settings => ActiveView::Settings,
                };
            }
            (st.snapshot.clone(), st.exit_requested, st.window_visible)
        } else {
            return;
        };

        if exit_requested {
            self.stop_flag.store(true, Ordering::Relaxed);
            self.latency_probe.stop();
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }

        // Intercept window close button (`X`): close the window cleanly for good while the taskbar widget continues running
        if ctx.input(|i| i.viewport().close_requested()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            if let Ok(mut st) = self.shared.lock() {
                st.window_visible = false;
            }
            set_main_window_visibility(false);
            return;
        }

        // When the dashboard is closed/hidden, completely stop rendering and repainting to save CPU!
        if !window_visible {
            #[cfg(windows)]
            {
                use windows_sys::Win32::UI::WindowsAndMessaging::{FindWindowW, IsWindowVisible};
                let title = format!("{APP_NAME} v{VERSION} — Network & Hardware Monitor\0");
                let wide: Vec<u16> = title.encode_utf16().collect();
                let hwnd = unsafe { FindWindowW(std::ptr::null(), wide.as_ptr()) };
                if !hwnd.is_null() && unsafe { IsWindowVisible(hwnd) } != 0 {
                    if let Ok(mut st) = self.shared.lock() {
                        st.window_visible = true;
                    }
                } else {
                    ctx.request_repaint_after(Duration::from_millis(250));
                    std::thread::sleep(Duration::from_millis(50));
                    return;
                }
            }
            #[cfg(not(windows))]
            {
                ctx.request_repaint_after(Duration::from_millis(250));
                std::thread::sleep(Duration::from_millis(50));
                return;
            }
        }

        apply_fluent_theme(ctx, self.config.dark_mode);

        // Periodic SQLite 3-tier maintenance every 30 minutes
        if self.last_maintenance_tick.elapsed().as_secs() >= 1800 {
            self.last_maintenance_tick = Instant::now();
            let _ = self.db.run_maintenance(self.config.keep_data, false);
        }

        let latency_snap = self.latency_probe.get_snapshot();

        egui::CentralPanel::default().show(ctx, |ui| match self.active_view {
            ActiveView::Monitor => {
                if let Some(action) = self.monitor_ui.render(
                    ctx,
                    ui,
                    &mut self.config,
                    &self.db,
                    &snapshot,
                    &latency_snap,
                    self.session_start_ts,
                    self.boot_ts,
                ) {
                    match action {
                        MonitorAction::OpenSettings => {
                            self.active_view = ActiveView::Settings;
                        }
                        MonitorAction::ResetDataCapCycle => {
                            if let Ok(mut st) = self.shared.lock() {
                                st.reset_data_cap_requested = true;
                            }
                        }
                        MonitorAction::ConfigChanged => {
                            self.sync_config_to_shared();
                        }
                        MonitorAction::BlockApp { exe_path, display_name } => {
                            let _ = crate::firewall::FirewallManager::block_app(&exe_path, &display_name, &self.db);
                        }
                        MonitorAction::UnblockApp { exe_path, .. } => {
                            let _ = crate::firewall::FirewallManager::unblock_app(&exe_path, &self.db);
                        }
                        MonitorAction::BlockIp { ip } => {
                            let _ = crate::firewall::FirewallManager::block_ip(&ip, &self.db);
                        }
                        MonitorAction::UnblockIp { ip } => {
                            let _ = crate::firewall::FirewallManager::unblock_ip(&ip, &self.db);
                        }
                    }
                }
            }
            ActiveView::Settings => {
                if let Some(ev) =
                    self.settings_ui
                        .render(ui, &mut self.config, &self.db, &snapshot)
                {
                    match ev {
                        SettingsEvent::Saved => {
                            self.sync_config_to_shared();
                            apply_win11_dwm_chrome(self.config.dark_mode);
                        }
                        SettingsEvent::Closed => {
                            self.active_view = ActiveView::Monitor;
                        }
                        SettingsEvent::ResetDataCapCycle => {
                            if let Ok(mut st) = self.shared.lock() {
                                st.reset_data_cap_requested = true;
                            }
                        }
                    }
                }
            }
        });

        ctx.request_repaint_after(Duration::from_millis(500));
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.stop_flag.store(true, Ordering::Relaxed);
        self.latency_probe.stop();
        let _ = self.config_mgr.save(&self.config);
    }
}

fn load_embedded_icon() -> Option<egui::IconData> {
    let icon_bytes = include_bytes!("../assets/NetSpeedTray.ico");
    let img = image::load_from_memory(icon_bytes).ok()?.into_rgba8();
    let (width, height) = img.dimensions();
    Some(egui::IconData {
        rgba: img.into_raw(),
        width,
        height,
    })
}

fn main() {
    let session_start_ts = Utc::now().timestamp();
    let boot_ts = system_boot_timestamp();

    let args: Vec<String> = std::env::args().collect();
    if let Some(exit_code) = maybe_run_export_cli(&args, session_start_ts, boot_ts) {
        std::process::exit(exit_code);
    }

    let _single_instance = match SingleInstanceGuard::try_acquire() {
        Some(guard) => guard,
        None => {
            // If already running, bring the existing Monitor window to the front!
            set_main_window_visibility(true);
            std::process::exit(0);
        }
    };

    let config_mgr = ConfigManager::new();
    let config = config_mgr.load();
    StartupManager::synchronize(config.start_with_windows);

    let db = match Database::open_default() {
        Ok(d) => d,
        Err(e) => {
            eprintln!("Fatal: could not initialize SQLite database: {e}");
            std::process::exit(1);
        }
    };
    let _ = db.run_maintenance(config.keep_data, false);

    let collector = TelemetryCollector::new(&db);
    let shared = init_shared_state(config.clone(), collector.snapshot.clone());
    let stop_flag = Arc::new(AtomicBool::new(false));
    let latency_probe = LatencyProbeController::start(db.clone(), config.enable_ping);

    spawn_taskbar_and_telemetry_thread(
        Arc::clone(&shared),
        ConfigManager::new(),
        db.clone(),
        collector,
        session_start_ts,
        boot_ts,
        Arc::clone(&stop_flag),
    );

    let mut viewport = egui::ViewportBuilder::default()
        .with_title(format!("{APP_NAME} v{VERSION} — Network & Hardware Monitor"))
        .with_inner_size([980.0, 660.0])
        .with_min_inner_size([760.0, 500.0])
        .with_visible(false);

    if let Some(icon) = load_embedded_icon() {
        viewport = viewport.with_icon(std::sync::Arc::new(icon));
    }

    let native_options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    let _ = eframe::run_native(
        APP_NAME,
        native_options,
        Box::new(move |_cc| {
            Ok(Box::new(NetSpeedTrayApp::new(
                config_mgr,
                config,
                db,
                shared,
                stop_flag,
                latency_probe,
                session_start_ts,
                boot_ts,
            )))
        }),
    );
}
