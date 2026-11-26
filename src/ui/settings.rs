//! Six-page Settings Dialog (`General`, `Widget`, `Appearance`, `Hardware`, `Network`, `Advanced`)
//! with live bottom `PreviewWidget`, reverse-engineered from `netspeedtray.views.settings`.

use crate::config::{format_speed, get_appdata_folder, AppConfig};
use crate::constants::{palette, ARROW_PRESETS};
use crate::database::Database;
use crate::startup::StartupManager;
use crate::stats::LiveTelemetrySnapshot;
use egui::{Color32, RichText, Rounding, Stroke, Ui};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsPage {
    General,
    Widget,
    Appearance,
    Hardware,
    Network,
    Advanced,
}

impl SettingsPage {
    pub const ALL: &'static [SettingsPage] = &[
        SettingsPage::General,
        SettingsPage::Widget,
        SettingsPage::Appearance,
        SettingsPage::Hardware,
        SettingsPage::Network,
        SettingsPage::Advanced,
    ];

    pub fn label(self) -> &'static str {
        match self {
            SettingsPage::General => "⚙  General",
            SettingsPage::Widget => "📊  Taskbar Widget",
            SettingsPage::Appearance => "🎨  Appearance",
            SettingsPage::Hardware => "🖥  Hardware",
            SettingsPage::Network => "🌐  Network & Data Cap",
            SettingsPage::Advanced => "🛠  Storage & Advanced",
        }
    }
}

pub enum SettingsEvent {
    Saved,
    Closed,
    ResetDataCapCycle,
}

pub struct SettingsUiState {
    pub active_page: SettingsPage,
    pub status_message: Option<String>,
}

impl Default for SettingsUiState {
    fn default() -> Self {
        Self {
            active_page: SettingsPage::General,
            status_message: None,
        }
    }
}

impl SettingsUiState {
    pub fn render(
        &mut self,
        ui: &mut Ui,
        cfg: &mut AppConfig,
        db: &Database,
        snap: &LiveTelemetrySnapshot,
    ) -> Option<SettingsEvent> {
        let mut event = None;

        ui.horizontal(|ui| {
            ui.heading("NetSpeedTray Settings");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("← Back to Monitor").clicked() {
                    event = Some(SettingsEvent::Closed);
                }
                if ui.button("💾 Save & Apply").clicked() {
                    cfg.validate();
                    StartupManager::synchronize(cfg.start_with_windows);
                    self.status_message = Some("Settings saved and applied.".to_string());
                    event = Some(SettingsEvent::Saved);
                }
                if ui.button("Reset to Defaults").clicked() {
                    *cfg = AppConfig::default();
                    StartupManager::synchronize(cfg.start_with_windows);
                    self.status_message = Some("Restored default settings.".to_string());
                    event = Some(SettingsEvent::Saved);
                }
            });
        });

        if let Some(msg) = &self.status_message {
            ui.colored_label(palette::VERDICT_GOOD, msg);
        }

        ui.separator();

        // Live Taskbar Widget Preview Bar (mirrors `PreviewWidget` in `netspeedtray.views.settings.dialog`)
        render_live_widget_preview(ui, cfg, snap);
        ui.add_space(6.0);
        ui.separator();

        egui::SidePanel::left("settings_sidebar_panel")
            .resizable(false)
            .exact_width(185.0)
            .show_inside(ui, |ui| {
                ui.add_space(6.0);
                for &page in SettingsPage::ALL {
                    if ui
                        .selectable_label(
                            self.active_page == page,
                            RichText::new(page.label()).size(13.5),
                        )
                        .clicked()
                    {
                        self.active_page = page;
                    }
                    ui.add_space(4.0);
                }
            });

        egui::CentralPanel::default().show_inside(ui, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| match self.active_page {
                SettingsPage::General => {
                    if render_general_page(ui, cfg) {
                        event = Some(SettingsEvent::Saved);
                    }
                }
                SettingsPage::Widget => {
                    if render_widget_page(ui, cfg) {
                        event = Some(SettingsEvent::Saved);
                    }
                }
                SettingsPage::Appearance => {
                    if render_appearance_page(ui, cfg) {
                        event = Some(SettingsEvent::Saved);
                    }
                }
                SettingsPage::Hardware => {
                    if render_hardware_page(ui, cfg) {
                        event = Some(SettingsEvent::Saved);
                    }
                }
                SettingsPage::Network => {
                    if let Some(ev) = render_network_page(ui, cfg, snap) {
                        event = Some(ev);
                    }
                }
                SettingsPage::Advanced => {
                    if render_advanced_page(ui, cfg, db, &mut self.status_message) {
                        event = Some(SettingsEvent::Saved);
                    }
                }
            });
        });

        event
    }
}

fn render_live_widget_preview(ui: &mut Ui, cfg: &AppConfig, snap: &LiveTelemetrySnapshot) {
    let (up_arrow, down_arrow) = cfg.arrows();
    let sample_up = if snap.upload_bps > 100.0 {
        snap.upload_bps
    } else {
        1_850_000.0
    };
    let sample_down = if snap.download_bps > 100.0 {
        snap.download_bps
    } else {
        9_420_000.0
    };

    let up_str = if cfg.hide_arrows {
        format_speed(sample_up, cfg)
    } else {
        format!("{up_arrow} {}", format_speed(sample_up, cfg))
    };
    let down_str = if cfg.hide_arrows {
        format_speed(sample_down, cfg)
    } else {
        format!("{down_arrow} {}", format_speed(sample_down, cfg))
    };

    let (line1, line2) = if cfg.swap_upload_download {
        (down_str, up_str)
    } else {
        (up_str, down_str)
    };

    egui::Frame::none()
        .fill(if cfg.dark_mode {
            Color32::from_rgb(0x1E, 0x1E, 0x24)
        } else {
            Color32::from_rgb(0xE8, 0xE8, 0xEE)
        })
        .stroke(Stroke::new(1.0_f32, palette::ACCENT_BLUE))
        .rounding(Rounding::same(6.0))
        .inner_margin(8.0)
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("LIVE TASKBAR WIDGET PREVIEW:")
                        .size(11.0)
                        .color(palette::DARK_SUBTEXT),
                );
                ui.add_space(12.0);
                egui::Frame::none()
                    .fill(Color32::from_rgb(0x14, 0x14, 0x18))
                    .rounding(Rounding::same(5.0))
                    .inner_margin(6.0)
                    .show(ui, |ui| {
                        ui.vertical(|ui| {
                            if cfg.widget_display_mode == "side_by_side" {
                                ui.label(
                                    RichText::new(format!("{line1}   CPU {:.0}%", snap.cpu_util))
                                        .size(cfg.font_size as f32 + 2.0)
                                        .color(Color32::WHITE)
                                        .strong(),
                                );
                                ui.label(
                                    RichText::new(format!("{line2}   GPU {:.0}%", snap.gpu_util))
                                        .size(cfg.font_size as f32 + 2.0)
                                        .color(Color32::WHITE)
                                        .strong(),
                                );
                            } else {
                                ui.label(
                                    RichText::new(line1)
                                        .size(cfg.font_size as f32 + 2.0)
                                        .color(Color32::WHITE)
                                        .strong(),
                                );
                                ui.label(
                                    RichText::new(line2)
                                        .size(cfg.font_size as f32 + 2.0)
                                        .color(Color32::WHITE)
                                        .strong(),
                                );
                            }
                        });
                    });
            });
        });
}

fn render_general_page(ui: &mut Ui, cfg: &mut AppConfig) -> bool {
    let mut changed = false;
    ui.heading("General Settings");
    ui.add_space(8.0);

    if ui
        .checkbox(
            &mut cfg.start_with_windows,
            "Start NetSpeedTray automatically when Windows signs in",
        )
        .changed()
    {
        StartupManager::synchronize(cfg.start_with_windows);
        changed = true;
    }

    #[cfg(windows)]
    if StartupManager::is_disabled_by_task_manager() {
        ui.colored_label(
            palette::VERDICT_OK,
            "⚠ Note: NetSpeedTray startup is currently disabled in Windows Task Manager → Startup Apps.",
        );
    }

    ui.add_space(6.0);
    if ui
        .checkbox(&mut cfg.dark_mode, "Use Dark Fluent Theme (Monitor & Taskbar)")
        .changed()
    {
        changed = true;
    }

    if ui
        .checkbox(
            &mut cfg.dynamic_update_enabled,
            "Adaptive polling rate when network is idle",
        )
        .changed()
    {
        changed = true;
    }

    if ui
        .checkbox(
            &mut cfg.show_pause_in_menu,
            "Show 'Pause / Resume Telemetry' item in taskbar context menu",
        )
        .changed()
    {
        changed = true;
    }

    ui.add_space(8.0);
    ui.horizontal(|ui| {
        ui.label("Telemetry Refresh Interval (seconds):");
        if ui
            .add(egui::Slider::new(&mut cfg.update_rate, 0.5..=10.0).step_by(0.5))
            .changed()
        {
            changed = true;
        }
    });

    changed
}

fn render_widget_page(ui: &mut Ui, cfg: &mut AppConfig) -> bool {
    let mut changed = false;
    ui.heading("Taskbar Widget Layout & Formatting");
    ui.add_space(8.0);

    ui.horizontal_wrapped(|ui| {
        ui.label("Widget Display Mode:");
        for (id, label) in [
            ("network_only", "Network Only"),
            ("side_by_side", "Side-by-Side (Net + CPU/GPU)"),
            ("cycle", "Auto-Cycle (Net → CPU → GPU)"),
        ] {
            if ui
                .selectable_label(cfg.widget_display_mode == id, label)
                .clicked()
            {
                cfg.widget_display_mode = id.to_string();
                changed = true;
            }
        }
    });

    ui.add_space(8.0);
    ui.horizontal_wrapped(|ui| {
        ui.label("Speed Unit Type:");
        for (id, label) in [
            ("bits_decimal", "Bits (Kbps / Mbps)"),
            ("bytes_decimal", "Bytes (KB/s / MB/s)"),
            ("bits_binary", "Bits Binary (Kibps / Mibps)"),
            ("bytes_binary", "Bytes Binary (KiB/s / MiB/s)"),
        ] {
            if ui.selectable_label(cfg.unit_type == id, label).clicked() {
                cfg.unit_type = id.to_string();
                changed = true;
            }
        }
    });

    ui.add_space(6.0);
    ui.horizontal_wrapped(|ui| {
        ui.label("Speed Scaling (Kbps / Mbps):");
        for (id, label) in [
            ("auto", "Auto (Kbps ↔ Mbps)"),
            ("always_kbps", "Always Kbps / KB/s"),
            ("always_mbps", "Always Mbps / MB/s"),
        ] {
            if ui
                .selectable_label(cfg.speed_display_mode == id, label)
                .clicked()
            {
                cfg.speed_display_mode = id.to_string();
                changed = true;
            }
        }
    });

    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.label("Decimal Places:");
        for dp in 0..=2usize {
            if ui
                .selectable_label(cfg.decimal_places == dp, format!("{dp}"))
                .clicked()
            {
                cfg.decimal_places = dp;
                changed = true;
            }
        }
    });

    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.label("Arrow Style Preset:");
        egui::ComboBox::from_id_salt("settings_arrow_preset")
            .selected_text(&cfg.arrow_style)
            .show_ui(ui, |ui| {
                for p in ARROW_PRESETS {
                    if ui
                        .selectable_value(&mut cfg.arrow_style, p.id.to_string(), p.label)
                        .changed()
                    {
                        changed = true;
                    }
                }
            });
    });

    ui.add_space(6.0);
    changed |= ui
        .checkbox(&mut cfg.force_decimals, "Keep trailing zeros (e.g. 10.00)")
        .changed();
    changed |= ui
        .checkbox(
            &mut cfg.short_unit_labels,
            "Use compact unit labels (Mb / MB instead of Mbps / MB/s)",
        )
        .changed();
    changed |= ui
        .checkbox(&mut cfg.hide_unit_suffix, "Hide unit suffix on taskbar widget")
        .changed();
    changed |= ui
        .checkbox(&mut cfg.hide_arrows, "Hide directional arrows (↑ ↓)")
        .changed();
    changed |= ui
        .checkbox(
            &mut cfg.swap_upload_download,
            "Swap Upload & Download row order (Download on top)",
        )
        .changed();
    changed |= ui
        .checkbox(
            &mut cfg.free_move,
            "Unlock Free-Float Positioning (allow dragging anywhere on screen)",
        )
        .changed();

    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.label("System Tray Left Offset (px):");
        changed |= ui
            .add(egui::Slider::new(&mut cfg.tray_offset_x, 0..=250))
            .changed();
        if ui.small_button("Reset Dragged Slot").clicked() {
            cfg.position_x = None;
            cfg.position_y = None;
            changed = true;
        }
    });

    changed
}

fn render_appearance_page(ui: &mut Ui, cfg: &mut AppConfig) -> bool {
    let mut changed = false;
    ui.heading("Typography, Color Coding & Mini-Graph");
    ui.add_space(8.0);

    ui.horizontal(|ui| {
        ui.label("Font Family:");
        for family in ["Segoe UI", "Cascadia Code", "Consolas", "Arial"] {
            if ui
                .selectable_label(cfg.font_family == family, family)
                .clicked()
            {
                cfg.font_family = family.to_string();
                changed = true;
            }
        }
    });

    ui.horizontal(|ui| {
        ui.label("Font Size (pt):");
        changed |= ui
            .add(egui::Slider::new(&mut cfg.font_size, 7..=14))
            .changed();
    });

    ui.horizontal(|ui| {
        ui.label("Font Weight:");
        for (w, label) in [(400u32, "Regular (400)"), (600, "SemiBold (600)"), (700, "Bold (700)")]
        {
            if ui.selectable_label(cfg.font_weight == w, label).clicked() {
                cfg.font_weight = w;
                changed = true;
            }
        }
    });

    ui.separator();
    changed |= ui
        .checkbox(
            &mut cfg.color_coding,
            "Enable dynamic speed threshold color coding on taskbar widget",
        )
        .changed();

    if cfg.color_coding {
        ui.horizontal(|ui| {
            ui.label("High Speed Threshold (Mbps):");
            changed |= ui
                .add(egui::Slider::new(&mut cfg.high_speed_threshold, 1.0..=500.0))
                .changed();
            ui.label("Hex:");
            changed |= ui.text_edit_singleline(&mut cfg.high_speed_color).changed();
        });
        ui.horizontal(|ui| {
            ui.label("Low Speed Threshold (Mbps):");
            changed |= ui
                .add(egui::Slider::new(&mut cfg.low_speed_threshold, 0.1..=100.0))
                .changed();
            ui.label("Hex:");
            changed |= ui.text_edit_singleline(&mut cfg.low_speed_color).changed();
        });
    }

    ui.separator();
    changed |= ui
        .checkbox(
            &mut cfg.graph_enabled,
            "Render live mini-sparkline behind taskbar widget text",
        )
        .changed();
    ui.horizontal(|ui| {
        ui.label("Taskbar Widget Background Opacity (%):");
        changed |= ui
            .add(egui::Slider::new(&mut cfg.graph_opacity, 15..=95))
            .changed();
    });

    changed
}

fn render_hardware_page(ui: &mut Ui, cfg: &mut AppConfig) -> bool {
    let mut changed = false;
    ui.heading("Hardware Monitoring & Sensors");
    ui.add_space(8.0);

    changed |= ui
        .checkbox(&mut cfg.show_system_resources, "Show Hardware StatTiles on Overview tab")
        .changed();
    changed |= ui
        .checkbox(&mut cfg.monitor_cpu_enabled, "Monitor CPU Utilization & Frequency")
        .changed();
    changed |= ui
        .checkbox(&mut cfg.monitor_gpu_enabled, "Monitor GPU Utilization")
        .changed();
    changed |= ui
        .checkbox(&mut cfg.monitor_ram_enabled, "Monitor System RAM Usage")
        .changed();
    changed |= ui
        .checkbox(&mut cfg.monitor_vram_enabled, "Monitor Dedicated GPU VRAM Usage")
        .changed();
    changed |= ui
        .checkbox(&mut cfg.hardware_show_temps, "Display CPU & GPU Temperatures (°C)")
        .changed();
    changed |= ui
        .checkbox(&mut cfg.hardware_show_power, "Display Estimated Power Draw (W)")
        .changed();

    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.label("Hardware Sensor Poll Interval (s):");
        changed |= ui
            .add(egui::Slider::new(&mut cfg.hardware_poll_interval, 0.5..=10.0).step_by(0.5))
            .changed();
    });

    changed
}

fn render_network_page(
    ui: &mut Ui,
    cfg: &mut AppConfig,
    snap: &LiveTelemetrySnapshot,
) -> Option<SettingsEvent> {
    let mut event = None;
    ui.heading("Network Interface Filtering & Data Cap Odometer");
    ui.add_space(8.0);

    ui.horizontal(|ui| {
        ui.label("Interface Aggregation Mode:");
        for (id, label) in [
            ("auto", "Auto (Primary Routed NIC)"),
            ("all_physical", "All Physical NICs"),
            ("all_virtual", "All Interfaces (incl. VPN/Virtual)"),
            ("selected", "Selected Interfaces Only"),
        ] {
            if ui
                .selectable_label(cfg.interface_mode == id, label)
                .clicked()
            {
                cfg.interface_mode = id.to_string();
                event = Some(SettingsEvent::Saved);
            }
        }
    });

    if cfg.interface_mode == "selected" {
        ui.add_space(4.0);
        ui.label("Select network interfaces to monitor:");
        for nic in &snap.available_interfaces {
            let mut checked = cfg.selected_interfaces.contains(nic);
            if ui.checkbox(&mut checked, nic).changed() {
                if checked {
                    cfg.selected_interfaces.push(nic.clone());
                } else {
                    cfg.selected_interfaces.retain(|x| x != nic);
                }
                event = Some(SettingsEvent::Saved);
            }
        }
    }

    ui.separator();
    if ui
        .checkbox(
            &mut cfg.enable_ping,
            "Enable background ICMP latency probe (Default Gateway + 1.1.1.1 every 3s)",
        )
        .changed()
    {
        event = Some(SettingsEvent::Saved);
    }

    if ui
        .checkbox(
            &mut cfg.show_app_activity,
            "Enable per-application TCP/UDP socket inspection",
        )
        .changed()
    {
        event = Some(SettingsEvent::Saved);
    }

    if ui
        .checkbox(
            &mut cfg.show_subprocess_breakdown,
            "Sub-Process & Extension Breakdown: Display individual child processes and browser extensions in network activity tables",
        )
        .changed()
    {
        event = Some(SettingsEvent::Saved);
    }

    ui.separator();
    ui.heading("Data Cap Odometer");
    if ui
        .checkbox(&mut cfg.data_cap_enabled, "Enable Data Cap Odometer & Progress Bar")
        .changed()
    {
        event = Some(SettingsEvent::Saved);
    }

    if cfg.data_cap_enabled {
        ui.horizontal(|ui| {
            ui.label("Cycle Quota (GB):");
            if ui
                .add(egui::Slider::new(&mut cfg.data_cap_gb, 1.0..=5000.0))
                .changed()
            {
                event = Some(SettingsEvent::Saved);
            }
        });
        ui.horizontal(|ui| {
            ui.label("Billing Cycle:");
            for (id, label) in [
                ("daily", "Daily"),
                ("weekly", "Weekly"),
                ("monthly", "Monthly"),
                ("custom", "Custom Days"),
            ] {
                if ui
                    .selectable_label(cfg.data_cap_cycle == id, label)
                    .clicked()
                {
                    cfg.data_cap_cycle = id.to_string();
                    event = Some(SettingsEvent::Saved);
                }
            }
        });
        if cfg.data_cap_cycle == "monthly" {
            ui.horizontal(|ui| {
                ui.label("Monthly Reset Day (1–28):");
                if ui
                    .add(egui::Slider::new(&mut cfg.data_cap_reset_day, 1..=28))
                    .changed()
                {
                    event = Some(SettingsEvent::Saved);
                }
            });
        } else if cfg.data_cap_cycle == "custom" {
            ui.horizontal(|ui| {
                ui.label("Custom Cycle Length (days):");
                if ui
                    .add(egui::Slider::new(&mut cfg.data_cap_custom_days, 1..=365))
                    .changed()
                {
                    event = Some(SettingsEvent::Saved);
                }
            });
        }
        if ui.button("Reset Current Cycle Usage Counter to Zero").clicked() {
            event = Some(SettingsEvent::ResetDataCapCycle);
        }
    }

    event
}

fn render_advanced_page(
    ui: &mut Ui,
    cfg: &mut AppConfig,
    db: &Database,
    status_msg: &mut Option<String>,
) -> bool {
    let mut changed = false;
    ui.heading("SQLite 3-Tier Database & Retention");
    ui.add_space(8.0);

    ui.label(
        "NetSpeedTray stores 1-second raw samples for 24 hours, rolls them up to 1-minute buckets \
         for 30 days, and retains 1-hour aggregates up to your configured retention period.",
    );
    ui.add_space(6.0);

    ui.horizontal(|ui| {
        ui.label("Maximum History Retention:");
        for &(days, label) in &[
            (7i64, "7 Days"),
            (30, "30 Days"),
            (90, "90 Days"),
            (180, "180 Days"),
            (365, "1 Year (365d)"),
            (730, "2 Years (730d)"),
        ] {
            if ui.selectable_label(cfg.keep_data == days, label).clicked() {
                cfg.keep_data = days;
                changed = true;
            }
        }
    });

    ui.add_space(8.0);
    if ui
        .button("Run Immediate 3-Tier Rollup & Prune Maintenance Now")
        .clicked()
    {
        match db.run_maintenance(cfg.keep_data, true) {
            Ok(()) => {
                *status_msg = Some("Database 3-tier rollup and pruning completed.".to_string());
            }
            Err(e) => {
                *status_msg = Some(format!("Maintenance error: {e}"));
            }
        }
    }

    ui.add_space(10.0);
    ui.separator();
    ui.label(format!(
        "AppData Directory: {}",
        get_appdata_folder().display()
    ));
    ui.label(format!("SQLite Database:   {}", db.db_path.display()));

    changed
}
