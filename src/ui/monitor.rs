//! Unified Monitor Window (`Overview`, `Network`, and `Hardware` tabs)
//! reverse-engineered from `netspeedtray.views.monitor`.

use crate::config::{format_data_size, format_speed, get_appdata_folder, AppConfig};
use crate::constants::{palette, TimelinePeriod};
use crate::database::Database;
use crate::exporter::export_bundle;
use crate::latency::{LatencySnapshot, LatencyVerdict};
use crate::stats::LiveTelemetrySnapshot;
use crate::summaries::{compute_period_statistics, PeriodStatistics};
use crate::ui::{
    draw_dual_sparkline, draw_hardware_history_chart, draw_sparkline, draw_speed_history_chart,
    render_stat_detail_sheet, DetailSheetTarget,
};
use chrono::Utc;
use egui::{Color32, Context, RichText, Rounding, Stroke, Ui, Vec2};
use std::collections::HashSet;

pub struct MonitorUiState {
    pub active_tab: usize, // 0 = Overview, 1 = Network, 2 = Hardware
    pub period: TimelinePeriod,
    pub selected_interface: String, // "all" or specific NIC
    pub selected_app_for_detail: Option<String>,
    pub detail_sheet_target: Option<DetailSheetTarget>,
    pub cached_stats: PeriodStatistics,
    pub last_stats_compute: std::time::Instant,
    pub export_status_banner: Option<(String, std::time::Instant)>,
    pub expanded_apps: HashSet<String>,
    pub show_active_blocks_modal: bool,
    pub pinned_items: HashSet<String>,
    pub flat_subcat_view: bool,
}

impl Default for MonitorUiState {
    fn default() -> Self {
        Self {
            active_tab: 0,
            period: TimelinePeriod::Session,
            selected_interface: "all".to_string(),
            selected_app_for_detail: None,
            detail_sheet_target: None,
            cached_stats: PeriodStatistics::default(),
            last_stats_compute: std::time::Instant::now() - std::time::Duration::from_secs(10),
            export_status_banner: None,
            expanded_apps: HashSet::new(),
            show_active_blocks_modal: false,
            pinned_items: HashSet::new(),
            flat_subcat_view: false,
        }
    }
}

pub enum MonitorAction {
    OpenSettings,
    ResetDataCapCycle,
    ConfigChanged,
    BlockApp { exe_path: String, display_name: String },
    UnblockApp { exe_path: String, display_name: String },
    BlockIp { ip: String },
    UnblockIp { ip: String },
}

impl MonitorUiState {
    pub fn is_pinned(&self, key: &str) -> bool {
        self.pinned_items.contains(key)
    }

    pub fn toggle_pin(&mut self, key: &str) {
        if self.pinned_items.contains(key) {
            self.pinned_items.remove(key);
        } else {
            self.pinned_items.insert(key.to_string());
        }
    }
    pub fn render(
        &mut self,
        ctx: &Context,
        ui: &mut Ui,
        cfg: &mut AppConfig,
        db: &Database,
        snap: &LiveTelemetrySnapshot,
        latency: &LatencySnapshot,
        session_start_ts: i64,
        boot_ts: i64,
    ) -> Option<MonitorAction> {
        let mut action = None;
        let now_ts = Utc::now().timestamp();
        let (start_ts, end_ts) = self.period.resolve_bounds(now_ts, session_start_ts, boot_ts);
        let nic_filter = if self.selected_interface == "all" {
            None
        } else {
            Some(self.selected_interface.as_str())
        };

        // Recompute period statistics every 2 seconds or when detail sheet is open
        if self.last_stats_compute.elapsed().as_secs() >= 2 || self.detail_sheet_target.is_some() {
            self.last_stats_compute = std::time::Instant::now();
            self.cached_stats = compute_period_statistics(
                db,
                self.period.cli_key(),
                start_ts,
                end_ts,
                nic_filter,
            );
        }

        // Top Navigation Bar: Tab Switcher + Timeline Selector + Export + Settings
        ui.horizontal(|ui| {
            for (idx, label) in ["Overview", "Network", "Hardware"].iter().enumerate() {
                let selected = self.active_tab == idx;
                if ui
                    .selectable_label(
                        selected,
                        RichText::new(*label).size(14.5).strong(),
                    )
                    .clicked()
                {
                    self.active_tab = idx;
                    cfg.monitor_active_tab = idx;
                    action = Some(MonitorAction::ConfigChanged);
                }
                ui.add_space(4.0);
            }

            ui.separator();

            // Timeline pill bar
            ui.label(RichText::new("Window:").size(12.0));
            for &p in TimelinePeriod::ALL_PERIODS {
                if ui
                    .selectable_label(self.period == p, RichText::new(p.label()).size(11.5))
                    .clicked()
                {
                    self.period = p;
                    self.last_stats_compute =
                        std::time::Instant::now() - std::time::Duration::from_secs(10);
                }
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("⚙ Settings").clicked() {
                    action = Some(MonitorAction::OpenSettings);
                }
                if ui.button("⬇ Export…").clicked() {
                    let export_dir = get_appdata_folder().join("exports");
                    match export_bundle(
                        db,
                        self.period,
                        session_start_ts,
                        boot_ts,
                        nic_filter,
                        &export_dir,
                        None,
                    ) {
                        Ok(res) => {
                            self.export_status_banner = Some((
                                format!(
                                    "Exported {} rows to {}",
                                    res.row_count,
                                    res.summary_csv.display()
                                ),
                                std::time::Instant::now(),
                            ));
                        }
                        Err(e) => {
                            self.export_status_banner = Some((
                                format!("Export error: {e}"),
                                std::time::Instant::now(),
                            ));
                        }
                    }
                }
                let pause_label = if cfg.paused { "▶ Resume" } else { "⏸ Live" };
                if ui.button(pause_label).clicked() {
                    cfg.paused = !cfg.paused;
                    action = Some(MonitorAction::ConfigChanged);
                }
            });
        });

        if let Some((msg, ts)) = &self.export_status_banner {
            if ts.elapsed().as_secs() < 8 {
                ui.add_space(4.0);
                egui::Frame::none()
                    .fill(Color32::from_rgba_unmultiplied(0x00, 0x78, 0xD4, 38))
                    .rounding(Rounding::same(6.0))
                    .inner_margin(6.0)
                    .show(ui, |ui| {
                        ui.label(RichText::new(msg).size(12.0));
                    });
            } else {
                self.export_status_banner = None;
            }
        }

        ui.add_space(6.0);
        ui.separator();
        ui.add_space(6.0);

        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| match self.active_tab {
                0 => {
                    if let Some(a) = self.render_overview_tab(
                        ui,
                        cfg,
                        snap,
                        latency,
                        session_start_ts,
                        start_ts,
                        end_ts,
                        db,
                    ) {
                        action = Some(a);
                    }
                }
                1 => {
                    if let Some(a) = self.render_network_tab(ui, cfg, db, snap, start_ts, end_ts) {
                        action = Some(a);
                    }
                }
                _ => {
                    if let Some(a) = self.render_hardware_tab(ui, cfg, db, snap, start_ts, end_ts) {
                        action = Some(a);
                    }
                }
            });

        render_stat_detail_sheet(ctx, &mut self.detail_sheet_target, &self.cached_stats, cfg);

        action
    }

    #[allow(clippy::too_many_arguments)]
    fn render_overview_tab(
        &mut self,
        ui: &mut Ui,
        cfg: &AppConfig,
        snap: &LiveTelemetrySnapshot,
        latency: &LatencySnapshot,
        session_start_ts: i64,
        start_ts: i64,
        end_ts: i64,
        db: &Database,
    ) -> Option<MonitorAction> {
        let mut action = None;
        let card_bg = if cfg.dark_mode {
            palette::DARK_CARD
        } else {
            palette::LIGHT_CARD
        };
        let border_col = if cfg.dark_mode {
            palette::DARK_BORDER
        } else {
            palette::LIGHT_BORDER
        };

        // 1. Network Hero Card (clickable -> opens Network Detail Sheet)
        let hero_frame = egui::Frame::none()
            .fill(card_bg)
            .stroke(Stroke::new(1.0_f32, border_col))
            .rounding(Rounding::same(8.0))
            .inner_margin(14.0);

        hero_frame.show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(
                        RichText::new("NETWORK THROUGHPUT")
                            .size(11.0)
                            .color(palette::DARK_SUBTEXT),
                    );
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.colored_label(
                            palette::DOWNLOAD_CYAN,
                            RichText::new(format!("↓ {}", format_speed(snap.download_bps, cfg)))
                                .size(24.0)
                                .strong(),
                        );
                        ui.add_space(18.0);
                        ui.colored_label(
                            palette::UPLOAD_GREEN,
                            RichText::new(format!("↑ {}", format_speed(snap.upload_bps, cfg)))
                                .size(24.0)
                                .strong(),
                        );
                    });
                    ui.add_space(4.0);
                    let peak_dl = format_speed(self.cached_stats.download.max, cfg);
                    let avg_dl = format_speed(self.cached_stats.download.avg, cfg);
                    let peak_ul = format_speed(self.cached_stats.upload.max, cfg);
                    let avg_ul = format_speed(self.cached_stats.upload.avg, cfg);
                    let nic_badge = snap
                        .active_primary_nic
                        .as_deref()
                        .unwrap_or("All Physical NICs");
                    ui.label(
                        RichText::new(format!(
                            "Active Route: {nic_badge}   ·   Period Avg: ↓ {avg_dl}  ↑ {avg_ul}   ·   Peak: ↓ {peak_dl}  ↑ {peak_ul}"
                        ))
                        .size(12.0)
                        .color(palette::DARK_SUBTEXT),
                    );
                });

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("📊 Distributions").clicked() {
                        self.detail_sheet_target = Some(DetailSheetTarget::Network);
                    }

                    // Inline Connection Quality / Latency Verdict Badge
                    let v_color = match latency.verdict {
                        LatencyVerdict::Good => palette::VERDICT_GOOD,
                        LatencyVerdict::Ok => palette::VERDICT_OK,
                        LatencyVerdict::Slow | LatencyVerdict::Offline => palette::VERDICT_SLOW,
                        LatencyVerdict::Idle => palette::DARK_SUBTEXT,
                    };
                    let gw_str = latency
                        .gateway_rtt_ms
                        .map(|ms| format!("{ms:.0}ms"))
                        .unwrap_or_else(|| "—".to_string());
                    let anc_str = latency
                        .anchor_rtt_ms
                        .map(|ms| format!("{ms:.0}ms"))
                        .unwrap_or_else(|| "—".to_string());

                    if ui
                        .button(
                            RichText::new(format!(
                                "● {}  (GW {} · 1.1.1.1 {})",
                                latency.verdict.label(),
                                gw_str,
                                anc_str
                            ))
                            .color(v_color),
                        )
                        .clicked()
                    {
                        self.detail_sheet_target = Some(DetailSheetTarget::Latency);
                    }
                });
            });

            if cfg.show_mini_graph {
                ui.add_space(8.0);
                draw_dual_sparkline(
                    ui,
                    &snap.mini_graph_history,
                    Vec2::new(ui.available_width(), 52.0),
                );
            }
        });

        ui.add_space(8.0);

        // 2. Context Strip (Session Uptime · Period Total · System Power / Outages)
        let uptime_sec = (Utc::now().timestamp() - session_start_ts).max(0);
        let up_h = uptime_sec / 3600;
        let up_m = (uptime_sec % 3600) / 60;
        let up_s = uptime_sec % 60;
        let (p_up, p_down) = db.get_total_bandwidth_for_period(start_ts, end_ts, None);

        egui::Frame::none()
            .fill(card_bg)
            .stroke(Stroke::new(1.0_f32, border_col))
            .rounding(Rounding::same(6.0))
            .inner_margin(10.0)
            .show(ui, |ui| {
                ui.columns(3, |cols| {
                    cols[0].horizontal(|ui| {
                        ui.label(
                            RichText::new("Session Uptime:").color(palette::DARK_SUBTEXT),
                        );
                        ui.strong(format!("{up_h:02}:{up_m:02}:{up_s:02}"));
                    });
                    cols[1].horizontal(|ui| {
                        ui.label(
                            RichText::new(format!("{} Total:", self.period.label()))
                                .color(palette::DARK_SUBTEXT),
                        );
                        ui.strong(format!(
                            "↓ {}  ·  ↑ {}",
                            format_data_size(p_down),
                            format_data_size(p_up)
                        ));
                    });
                    cols[2].horizontal(|ui| {
                        if let Some(sys_w) = snap.system_power_w {
                            ui.label(
                                RichText::new("Est. System Power:").color(palette::DARK_SUBTEXT),
                            );
                            ui.strong(format!("{sys_w:.0} W"));
                        } else {
                            ui.label(
                                RichText::new("Gateway Outages:").color(palette::DARK_SUBTEXT),
                            );
                            ui.strong(format!("{}", self.cached_stats.outage_count));
                        }
                    });
                });
            });

        ui.add_space(10.0);

        // 3. Hardware StatTiles Row (CPU, GPU, RAM, VRAM)
        if cfg.show_system_resources {
            let show_vram = snap.vram_total_gb >= 0.05;
            let num_tiles = if show_vram { 4 } else { 3 };
            ui.columns(num_tiles, |cols| {
                // CPU Tile
                let cpu_sub = format!(
                    "{:.2} GHz{}{}",
                    snap.cpu_freq_ghz,
                    snap.cpu_temp_c
                        .map(|t| format!(" · {t:.0}°C"))
                        .unwrap_or_default(),
                    snap.cpu_power_w
                        .map(|w| format!(" · {w:.0}W"))
                        .unwrap_or_default()
                );
                if render_stat_tile(
                    &mut cols[0],
                    "CPU",
                    &format!("{:.0}%", snap.cpu_util),
                    &cpu_sub,
                    &snap.cpu_sparkline,
                    palette::CPU_BLUE,
                    card_bg,
                    border_col,
                ) {
                    self.detail_sheet_target = Some(DetailSheetTarget::Cpu);
                }

                // GPU Tile
                let gpu_sub = format!(
                    "Graphics{}{}",
                    snap.gpu_temp_c
                        .map(|t| format!(" · {t:.0}°C"))
                        .unwrap_or_default(),
                    snap.gpu_power_w
                        .map(|w| format!(" · {w:.0}W"))
                        .unwrap_or_default()
                );
                if render_stat_tile(
                    &mut cols[1],
                    "GPU",
                    &format!("{:.0}%", snap.gpu_util),
                    &gpu_sub,
                    &snap.gpu_sparkline,
                    palette::GPU_AMBER,
                    card_bg,
                    border_col,
                ) {
                    self.detail_sheet_target = Some(DetailSheetTarget::Gpu);
                }

                // RAM Tile
                let ram_sub = format!("{:.1} / {:.1} GB", snap.ram_used_gb, snap.ram_total_gb);
                if render_stat_tile(
                    &mut cols[2],
                    "RAM",
                    &format!("{:.0}%", snap.ram_util),
                    &ram_sub,
                    &snap.ram_sparkline,
                    palette::RAM_PURPLE,
                    card_bg,
                    border_col,
                ) {
                    self.detail_sheet_target = Some(DetailSheetTarget::Ram);
                }

                // VRAM Tile (hidden if < 0.05 GB)
                if show_vram && cols.len() >= 4 {
                    let vram_sub =
                        format!("{:.1} / {:.1} GB", snap.vram_used_gb, snap.vram_total_gb);
                    if render_stat_tile(
                        &mut cols[3],
                        "VRAM",
                        &format!("{:.0}%", snap.vram_util),
                        &vram_sub,
                        &snap.vram_sparkline,
                        palette::VRAM_CORAL,
                        card_bg,
                        border_col,
                    ) {
                        self.detail_sheet_target = Some(DetailSheetTarget::Vram);
                    }
                }
            });
            ui.add_space(10.0);
        }

        // 4. Bottom Row: Data Usage & Cap Odometer Card + Busiest Apps Card
        ui.columns(2, |cols| {
            egui::Frame::none()
                .fill(card_bg)
                .stroke(Stroke::new(1.0_f32, border_col))
                .rounding(Rounding::same(8.0))
                .inner_margin(12.0)
                .show(&mut cols[0], |ui| {
                    ui.label(
                        RichText::new("DATA USAGE & CAP ODOMETER")
                            .size(11.0)
                            .color(palette::DARK_SUBTEXT),
                    );
                    ui.add_space(6.0);

                    let today_tot = snap.today_upload_bytes + snap.today_download_bytes;
                    let month_tot = snap.month_upload_bytes + snap.month_download_bytes;

                    egui::Grid::new("overview_usage_grid")
                        .num_columns(4)
                        .spacing([14.0, 6.0])
                        .show(ui, |ui| {
                            ui.label(RichText::new("Window").color(palette::DARK_SUBTEXT));
                            ui.label(RichText::new("Download").color(palette::DOWNLOAD_CYAN));
                            ui.label(RichText::new("Upload").color(palette::UPLOAD_GREEN));
                            ui.label(RichText::new("Total").strong());
                            ui.end_row();

                            ui.label("Today:");
                            ui.label(format_data_size(snap.today_download_bytes));
                            ui.label(format_data_size(snap.today_upload_bytes));
                            ui.strong(format_data_size(today_tot));
                            ui.end_row();

                            ui.label("This Month:");
                            ui.label(format_data_size(snap.month_download_bytes));
                            ui.label(format_data_size(snap.month_upload_bytes));
                            ui.strong(format_data_size(month_tot));
                            ui.end_row();

                            ui.label("This Session:");
                            ui.label(format_data_size(snap.session_download_bytes));
                            ui.label(format_data_size(snap.session_upload_bytes));
                            ui.strong(format_data_size(
                                snap.session_download_bytes + snap.session_upload_bytes,
                            ));
                            ui.end_row();
                        });

                    if cfg.data_cap_enabled {
                        ui.add_space(8.0);
                        ui.separator();
                        let cap_bytes = (cfg.data_cap_gb * 1_073_741_824.0).max(1.0);
                        let frac = (snap.cap_cycle_used_bytes / cap_bytes).clamp(0.0, 1.0) as f32;
                        let bar_color = if frac >= 1.0 {
                            palette::VERDICT_SLOW
                        } else if frac >= 0.8 {
                            palette::VERDICT_OK
                        } else {
                            palette::ACCENT_BLUE
                        };
                        ui.horizontal(|ui| {
                            ui.label(format!(
                                "Data Cap ({}): {} / {:.1} GB ({:.1}%)",
                                cfg.data_cap_cycle,
                                format_data_size(snap.cap_cycle_used_bytes),
                                cfg.data_cap_gb,
                                frac * 100.0
                            ));
                            if ui.small_button("Reset Cycle").clicked() {
                                action = Some(MonitorAction::ResetDataCapCycle);
                            }
                        });
                        ui.add(
                            egui::ProgressBar::new(frac)
                                .fill(bar_color)
                                .desired_height(8.0),
                        );
                    }
                });

            egui::Frame::none()
                .fill(card_bg)
                .stroke(Stroke::new(1.0_f32, border_col))
                .rounding(Rounding::same(8.0))
                .inner_margin(12.0)
                .show(&mut cols[1], |ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("BUSIEST NETWORK PROCESSES")
                                .size(11.0)
                                .color(palette::DARK_SUBTEXT),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.small_button("Inspect All →").clicked() {
                                self.active_tab = 1;
                            }
                        });
                    });
                    ui.add_space(6.0);
                    if snap.app_network_activity.is_empty() {
                        ui.label(
                            RichText::new("Scanning active TCP/UDP sockets…")
                                .color(palette::DARK_SUBTEXT),
                        );
                    } else {
                        egui::Grid::new("overview_busiest_apps")
                            .num_columns(6)
                            .spacing([12.0, 5.0])
                            .show(ui, |ui| {
                                ui.label(RichText::new("Process").color(palette::DARK_SUBTEXT));
                                ui.label(RichText::new("Speed (↓ / ↑)").color(palette::DARK_SUBTEXT));
                                ui.label(RichText::new("Estab.").color(palette::DARK_SUBTEXT));
                                ui.label(RichText::new("Total").color(palette::DARK_SUBTEXT));
                                ui.label(RichText::new("Remotes").color(palette::DARK_SUBTEXT));
                                ui.label(RichText::new("Firewall").color(palette::DARK_SUBTEXT));
                                ui.end_row();

                                let mut apps: Vec<&crate::stats::AppNetworkActivity> =
                                    snap.app_network_activity.iter().collect();
                                apps.sort_by(|a, b| {
                                    let a_pinned = self.is_pinned(&a.process_name);
                                    let b_pinned = self.is_pinned(&b.process_name);
                                    match (a_pinned, b_pinned) {
                                        (true, false) => std::cmp::Ordering::Less,
                                        (false, true) => std::cmp::Ordering::Greater,
                                        _ => {
                                            let speed_a = a.download_bps + a.upload_bps;
                                            let speed_b = b.download_bps + b.upload_bps;
                                            speed_b
                                                .partial_cmp(&speed_a)
                                                .unwrap_or(std::cmp::Ordering::Equal)
                                                .then_with(|| b.established_count.cmp(&a.established_count))
                                        }
                                    }
                                });

                                for app in apps.into_iter().take(6) {
                                    let is_pinned = self.is_pinned(&app.process_name);
                                    ui.horizontal(|ui| {
                                        let pin_btn = egui::Button::new(
                                            RichText::new(if is_pinned { "📌" } else { "📍" })
                                                .size(11.0)
                                                .color(if is_pinned {
                                                    palette::DOWNLOAD_CYAN
                                                } else {
                                                    palette::DARK_SUBTEXT
                                                }),
                                        )
                                        .frame(false);
                                        if ui
                                            .add(pin_btn)
                                            .on_hover_text(if is_pinned {
                                                "Unpin from top"
                                            } else {
                                                "Stick to top"
                                            })
                                            .clicked()
                                        {
                                            self.toggle_pin(&app.process_name);
                                        }

                                        let p_text = RichText::new(&app.process_name);
                                        let p_styled = if app.is_blocked {
                                            p_text.color(palette::VERDICT_SLOW).strong()
                                        } else if is_pinned {
                                            p_text.color(palette::DOWNLOAD_CYAN).strong()
                                        } else {
                                            p_text
                                        };
                                        if ui
                                            .small_button(p_styled)
                                            .on_hover_text(if is_pinned {
                                                "Click to unpin from top"
                                            } else {
                                                "Click to stick to top"
                                            })
                                            .clicked()
                                        {
                                            self.toggle_pin(&app.process_name);
                                        }
                                    });
                                    if app.download_bps > 10.0 || app.upload_bps > 10.0 {
                                        ui.horizontal(|ui| {
                                            if app.download_bps > 10.0 {
                                                ui.colored_label(
                                                    palette::DOWNLOAD_CYAN,
                                                    format!("↓ {}", format_speed(app.download_bps, cfg)),
                                                );
                                            }
                                            if app.upload_bps > 10.0 {
                                                ui.colored_label(
                                                    palette::UPLOAD_GREEN,
                                                    format!("↑ {}", format_speed(app.upload_bps, cfg)),
                                                );
                                            }
                                        });
                                    } else {
                                        ui.label(RichText::new("-").color(palette::DARK_SUBTEXT));
                                    }
                                    ui.colored_label(
                                        palette::VERDICT_GOOD,
                                        format!("{}", app.established_count),
                                    );
                                    ui.label(format!("{}", app.total_connections));
                                    ui.label(format!("{}", app.unique_remotes));

                                    let exe_path = app
                                        .exe_path
                                        .clone()
                                        .unwrap_or_else(|| app.process_name.clone());
                                    if app.is_blocked {
                                        let btn = egui::Button::new(
                                            RichText::new("⛔ Blocked")
                                                .color(Color32::WHITE)
                                                .strong()
                                                .size(11.0),
                                        )
                                        .fill(palette::VERDICT_SLOW)
                                        .rounding(Rounding::same(4.0));
                                        if ui
                                            .add(btn)
                                            .on_hover_text(
                                                "Application is blocked. Click to unblock via Windows Firewall.",
                                            )
                                            .clicked()
                                        {
                                            action = Some(MonitorAction::UnblockApp {
                                                exe_path: exe_path.clone(),
                                                display_name: app.process_name.clone(),
                                            });
                                            self.export_status_banner = Some((
                                                format!(
                                                    "✓ Unblocked {} via Windows Firewall (UAC prompt may appear)",
                                                    app.process_name
                                                ),
                                                std::time::Instant::now(),
                                            ));
                                        }
                                    } else {
                                        let btn = egui::Button::new(
                                            RichText::new("🛡 Block").size(11.0),
                                        )
                                        .rounding(Rounding::same(4.0));
                                        if ui
                                            .add(btn)
                                            .on_hover_text(
                                                "Block all network traffic for this application with Windows Firewall",
                                            )
                                            .clicked()
                                        {
                                            action = Some(MonitorAction::BlockApp {
                                                exe_path: exe_path.clone(),
                                                display_name: app.process_name.clone(),
                                            });
                                            self.export_status_banner = Some((
                                                format!(
                                                    "✓ Blocked {} via Windows Firewall (UAC prompt may appear)",
                                                    app.process_name
                                                ),
                                                std::time::Instant::now(),
                                            ));
                                        }
                                    }

                                    ui.end_row();
                                }
                            });
                    }
                });
        });

        action
    }

    fn render_network_tab(
        &mut self,
        ui: &mut Ui,
        cfg: &AppConfig,
        db: &Database,
        snap: &LiveTelemetrySnapshot,
        start_ts: i64,
        end_ts: i64,
    ) -> Option<MonitorAction> {
        let mut action = None;

        ui.horizontal(|ui| {
            ui.heading("Bandwidth History");
            ui.add_space(12.0);
            ui.label("Interface Filter:");
            egui::ComboBox::from_id_salt("net_tab_nic_filter")
                .selected_text(if self.selected_interface == "all" {
                    "All Monitored Interfaces"
                } else {
                    &self.selected_interface
                })
                .show_ui(ui, |ui| {
                    ui.selectable_value(
                        &mut self.selected_interface,
                        "all".to_string(),
                        "All Monitored Interfaces",
                    );
                    for nic in &snap.available_interfaces {
                        ui.selectable_value(&mut self.selected_interface, nic.clone(), nic);
                    }
                    for nic in db.get_distinct_interfaces() {
                        if !snap.available_interfaces.contains(&nic) {
                            ui.selectable_value(&mut self.selected_interface, nic.clone(), &nic);
                        }
                    }
                });

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("📊 Period Distributions").clicked() {
                    self.detail_sheet_target = Some(DetailSheetTarget::Network);
                }
                ui.colored_label(palette::UPLOAD_GREEN, "■ Upload");
                ui.add_space(8.0);
                ui.colored_label(palette::DOWNLOAD_CYAN, "■ Download");
            });
        });

        ui.add_space(6.0);
        let nic_filter = if self.selected_interface == "all" {
            None
        } else {
            Some(self.selected_interface.as_str())
        };
        let samples = db.get_speed_history(start_ts, end_ts, nic_filter, 480, false);
        draw_speed_history_chart(ui, &samples, cfg, 220.0);

        ui.add_space(12.0);
        ui.separator();
        ui.add_space(6.0);

        ui.horizontal(|ui| {
            ui.heading("Per-Application Active Network Connections");
            ui.label(
                RichText::new("(Click any application row to inspect its live TCP/UDP sockets)")
                    .size(12.0)
                    .color(palette::DARK_SUBTEXT),
            );

            let multi_proc_apps: Vec<&str> = snap
                .app_network_activity
                .iter()
                .filter(|a| a.sub_processes.len() > 1)
                .map(|a| a.process_name.as_str())
                .collect();
            let all_expanded = !multi_proc_apps.is_empty()
                && multi_proc_apps.iter().all(|name| self.expanded_apps.contains(*name));

            let blocked_rules = crate::firewall::FirewallManager::get_all_blocked_rules(db);
            let block_count = blocked_rules.len();

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let block_btn_text = format!("🛡 Active Blocks ({block_count})");
                let block_btn = if block_count > 0 {
                    egui::Button::new(
                        RichText::new(block_btn_text)
                            .color(Color32::WHITE)
                            .strong()
                            .size(12.0),
                    )
                    .fill(palette::VERDICT_SLOW)
                    .rounding(Rounding::same(4.0))
                } else {
                    egui::Button::new(RichText::new(block_btn_text).size(12.0))
                        .rounding(Rounding::same(4.0))
                };
                if ui
                    .add(block_btn)
                    .on_hover_text("View and manage all active Windows Firewall block rules")
                    .clicked()
                {
                    self.show_active_blocks_modal = !self.show_active_blocks_modal;
                }

                ui.add_space(8.0);

                if !self.flat_subcat_view {
                    let toggle_label = if all_expanded {
                        "[⊟ Collapse All]"
                    } else {
                        "[⊞ Expand All]"
                    };
                    if ui.button(toggle_label).clicked() {
                        if all_expanded {
                            self.expanded_apps.clear();
                        } else {
                            for name in &multi_proc_apps {
                                self.expanded_apps.insert(name.to_string());
                            }
                        }
                    }
                    ui.add_space(8.0);
                }

                // View Mode Switcher
                let flat_btn = ui.selectable_label(self.flat_subcat_view, "📋 Flat Sub-Categories");
                if flat_btn
                    .on_hover_text("Show every sub-process and extension as a first-class table row")
                    .clicked()
                {
                    self.flat_subcat_view = true;
                }
                let grouped_btn = ui.selectable_label(!self.flat_subcat_view, "📂 Grouped by App");
                if grouped_btn
                    .on_hover_text("Group sub-processes under their parent application")
                    .clicked()
                {
                    self.flat_subcat_view = false;
                }
            });
        });
        ui.add_space(6.0);

        ui.columns(
            if self.selected_app_for_detail.is_some() {
                2
            } else {
                1
            },
            |cols| {
                egui::Grid::new("network_app_activity_table")
                    .num_columns(9)
                    .striped(true)
                    .spacing([14.0, 6.0])
                    .show(&mut cols[0], |ui| {
                        if self.flat_subcat_view {
                            ui.strong("Process / Sub-Category");
                            ui.strong("PID");
                            ui.strong("Download");
                            ui.strong("Upload");
                            ui.strong("Sockets");
                            ui.strong("Memory / CPU");
                            ui.strong("Parent / Target");
                            ui.strong("Firewall");
                            ui.strong("Inspect");
                        } else {
                            ui.strong("Process");
                            ui.strong("PID");
                            ui.strong("Download");
                            ui.strong("Upload");
                            ui.strong("Established");
                            ui.strong("TCP / UDP");
                            ui.strong("Remote IPs");
                            ui.strong("Firewall");
                            ui.strong("Inspect");
                        }
                        ui.end_row();

                        if self.flat_subcat_view {
                            struct FlatRow<'a> {
                                key: String,
                                badge_label: &'static str,
                                badge_color: Color32,
                                title: String,
                                pid_str: String,
                                download_bps: f64,
                                upload_bps: f64,
                                socket_count: usize,
                                col6_str: String,
                                parent_str: &'a str,
                                exe_path: Option<&'a str>,
                                is_blocked: bool,
                                tooltip: String,
                            }

                            let mut flat_rows: Vec<FlatRow> = Vec::new();
                            for app in &snap.app_network_activity {
                                let exe_path_ref = app.exe_path.as_deref();
                                if app.sub_processes.is_empty() || app.sub_processes.len() == 1 {
                                    flat_rows.push(FlatRow {
                                        key: app.process_name.clone(),
                                        badge_label: "📁 Application",
                                        badge_color: palette::DARK_TEXT,
                                        title: app.process_name.clone(),
                                        pid_str: format!("{}", app.pid),
                                        download_bps: app.download_bps,
                                        upload_bps: app.upload_bps,
                                        socket_count: app.established_count,
                                        col6_str: format!("{} / {}", app.tcp_count, app.udp_count),
                                        parent_str: &app.process_name,
                                        exe_path: exe_path_ref,
                                        is_blocked: app.is_blocked,
                                        tooltip: app.exe_path.clone().unwrap_or_else(|| app.process_name.clone()),
                                    });
                                } else {
                                    flat_rows.push(FlatRow {
                                        key: app.process_name.clone(),
                                        badge_label: "📁 Parent App",
                                        badge_color: palette::DARK_SUBTEXT,
                                        title: format!("{} (all {} procs)", app.process_name, app.pid_count),
                                        pid_str: format!("{} (+{})", app.pid, app.pid_count - 1),
                                        download_bps: app.download_bps,
                                        upload_bps: app.upload_bps,
                                        socket_count: app.established_count,
                                        col6_str: format!("{} / {}", app.tcp_count, app.udp_count),
                                        parent_str: &app.process_name,
                                        exe_path: exe_path_ref,
                                        is_blocked: app.is_blocked,
                                        tooltip: format!("Parent application with {} child processes", app.pid_count),
                                    });

                                    for sp in &app.sub_processes {
                                        let (b_label, b_color) = get_subprocess_category_badge(&sp.role_name);
                                        flat_rows.push(FlatRow {
                                            key: format!("{}:{}", app.process_name, sp.pid),
                                            badge_label: b_label,
                                            badge_color: b_color,
                                            title: sp.role_name.clone(),
                                            pid_str: format!("{}", sp.pid),
                                            download_bps: sp.download_bps,
                                            upload_bps: sp.upload_bps,
                                            socket_count: sp.socket_count,
                                            col6_str: format!("{:.1} MB · {:.0}% CPU", sp.memory_mb, sp.cpu_percent),
                                            parent_str: &app.process_name,
                                            exe_path: exe_path_ref,
                                            is_blocked: app.is_blocked,
                                            tooltip: if !sp.cmd_line.is_empty() {
                                                sp.cmd_line.clone()
                                            } else {
                                                format!("Child process {} of {}", sp.pid, app.process_name)
                                            },
                                        });
                                    }
                                }
                            }

                            flat_rows.sort_by(|a, b| {
                                let a_pin = self.is_pinned(&a.key);
                                let b_pin = self.is_pinned(&b.key);
                                match (a_pin, b_pin) {
                                    (true, false) => std::cmp::Ordering::Less,
                                    (false, true) => std::cmp::Ordering::Greater,
                                    _ => {
                                        let speed_a = a.download_bps + a.upload_bps;
                                        let speed_b = b.download_bps + b.upload_bps;
                                        speed_b
                                            .partial_cmp(&speed_a)
                                            .unwrap_or(std::cmp::Ordering::Equal)
                                            .then_with(|| b.socket_count.cmp(&a.socket_count))
                                    }
                                }
                            });

                            for row in &flat_rows {
                                let is_pinned = self.is_pinned(&row.key);
                                let is_sel = self.selected_app_for_detail.as_deref() == Some(row.parent_str);

                                ui.horizontal(|ui| {
                                    let pin_btn = egui::Button::new(
                                        RichText::new(if is_pinned { "📌" } else { "📍" })
                                            .size(11.0)
                                            .color(if is_pinned {
                                                palette::DOWNLOAD_CYAN
                                            } else {
                                                palette::DARK_SUBTEXT
                                            }),
                                    )
                                    .frame(false);
                                    if ui
                                        .add(pin_btn)
                                        .on_hover_text(if is_pinned {
                                            "Unpin from top"
                                        } else {
                                            "Stick to top"
                                        })
                                        .clicked()
                                    {
                                        self.toggle_pin(&row.key);
                                    }

                                    ui.label(RichText::new(row.badge_label).size(11.0).color(row.badge_color));

                                    let title_text = RichText::new(&row.title);
                                    let title_styled = if row.is_blocked {
                                        title_text.color(palette::VERDICT_SLOW).strong()
                                    } else if is_pinned {
                                        title_text.color(palette::DOWNLOAD_CYAN).strong()
                                    } else {
                                        title_text
                                    };

                                    let lbl = ui.selectable_label(is_sel, title_styled);
                                    if !row.tooltip.is_empty() {
                                        lbl.clone().on_hover_text(&row.tooltip);
                                    }
                                    if lbl.clicked() {
                                        self.toggle_pin(&row.key);
                                        self.selected_app_for_detail = Some(row.parent_str.to_string());
                                    }
                                });

                                ui.label(RichText::new(&row.pid_str).color(palette::DARK_SUBTEXT));

                                if row.download_bps > 10.0 {
                                    ui.colored_label(
                                        palette::DOWNLOAD_CYAN,
                                        format!("↓ {}", format_speed(row.download_bps, cfg)),
                                    );
                                } else {
                                    ui.label(RichText::new("-").color(palette::DARK_SUBTEXT));
                                }

                                if row.upload_bps > 10.0 {
                                    ui.colored_label(
                                        palette::UPLOAD_GREEN,
                                        format!("↑ {}", format_speed(row.upload_bps, cfg)),
                                    );
                                } else {
                                    ui.label(RichText::new("-").color(palette::DARK_SUBTEXT));
                                }

                                if row.socket_count > 0 {
                                    ui.colored_label(palette::VERDICT_GOOD, format!("{}", row.socket_count));
                                } else {
                                    ui.label(RichText::new("-").color(palette::DARK_SUBTEXT));
                                }

                                ui.label(RichText::new(&row.col6_str).color(palette::DARK_SUBTEXT));
                                ui.label(RichText::new(row.parent_str).color(palette::DARK_SUBTEXT));

                                let exe_str = row
                                    .exe_path
                                    .map(|s| s.to_string())
                                    .unwrap_or_else(|| row.parent_str.to_string());
                                if row.is_blocked {
                                    let btn = egui::Button::new(
                                        RichText::new("⛔ Blocked")
                                            .color(Color32::WHITE)
                                            .strong()
                                            .size(11.0),
                                    )
                                    .fill(palette::VERDICT_SLOW)
                                    .rounding(Rounding::same(4.0));
                                    if ui
                                        .add(btn)
                                        .on_hover_text("Application is blocked from network. Click to unblock.")
                                        .clicked()
                                    {
                                        action = Some(MonitorAction::UnblockApp {
                                            exe_path: exe_str.clone(),
                                            display_name: row.parent_str.to_string(),
                                        });
                                        self.export_status_banner = Some((
                                            format!(
                                                "✓ Unblocked {} via Windows Firewall (UAC prompt may appear)",
                                                row.parent_str
                                            ),
                                            std::time::Instant::now(),
                                        ));
                                    }
                                } else {
                                    let btn = egui::Button::new(RichText::new("🛡 Block").size(11.0))
                                        .rounding(Rounding::same(4.0));
                                    if ui
                                        .add(btn)
                                        .on_hover_text(
                                            "Block all network traffic for this application with Windows Firewall",
                                        )
                                        .clicked()
                                    {
                                        action = Some(MonitorAction::BlockApp {
                                            exe_path: exe_str.clone(),
                                            display_name: row.parent_str.to_string(),
                                        });
                                        self.export_status_banner = Some((
                                            format!(
                                                "✓ Blocked {} via Windows Firewall (UAC prompt may appear)",
                                                row.parent_str
                                            ),
                                            std::time::Instant::now(),
                                        ));
                                    }
                                }

                                if ui.small_button("Sockets →").clicked() {
                                    self.selected_app_for_detail = Some(row.parent_str.to_string());
                                }
                                ui.end_row();
                            }
                        } else {
                            // Grouped Hierarchical Tree View
                            let mut apps: Vec<&crate::stats::AppNetworkActivity> =
                                snap.app_network_activity.iter().collect();
                            apps.sort_by(|a, b| {
                                let a_app_pin = self.is_pinned(&a.process_name);
                                let a_sub_pin = a
                                    .sub_processes
                                    .iter()
                                    .any(|sp| self.is_pinned(&format!("{}:{}", a.process_name, sp.pid)));
                                let a_has_pin = a_app_pin || a_sub_pin;

                                let b_app_pin = self.is_pinned(&b.process_name);
                                let b_sub_pin = b
                                    .sub_processes
                                    .iter()
                                    .any(|sp| self.is_pinned(&format!("{}:{}", b.process_name, sp.pid)));
                                let b_has_pin = b_app_pin || b_sub_pin;

                                match (a_has_pin, b_has_pin) {
                                    (true, false) => std::cmp::Ordering::Less,
                                    (false, true) => std::cmp::Ordering::Greater,
                                    _ => {
                                        let speed_a = a.download_bps + a.upload_bps;
                                        let speed_b = b.download_bps + b.upload_bps;
                                        speed_b
                                            .partial_cmp(&speed_a)
                                            .unwrap_or(std::cmp::Ordering::Equal)
                                            .then_with(|| b.established_count.cmp(&a.established_count))
                                            .then_with(|| b.total_connections.cmp(&a.total_connections))
                                    }
                                }
                            });

                            for app in apps {
                                let is_sel = self
                                    .selected_app_for_detail
                                    .as_deref()
                                    == Some(app.process_name.as_str());
                                let has_subs = app.sub_processes.len() > 1;
                                let is_expanded = has_subs && self.expanded_apps.contains(&app.process_name);
                                let is_app_pinned = self.is_pinned(&app.process_name);

                                ui.horizontal(|ui| {
                                    let pin_btn = egui::Button::new(
                                        RichText::new(if is_app_pinned { "📌" } else { "📍" })
                                            .size(11.0)
                                            .color(if is_app_pinned {
                                                palette::DOWNLOAD_CYAN
                                            } else {
                                                palette::DARK_SUBTEXT
                                            }),
                                    )
                                    .frame(false);
                                    if ui
                                        .add(pin_btn)
                                        .on_hover_text(if is_app_pinned {
                                            "Unpin application from top"
                                        } else {
                                            "Stick application to top"
                                        })
                                        .clicked()
                                    {
                                        self.toggle_pin(&app.process_name);
                                    }

                                    if has_subs {
                                        let icon = if is_expanded { "▼" } else { "▶" };
                                        if ui.small_button(icon).clicked() {
                                            if is_expanded {
                                                self.expanded_apps.remove(&app.process_name);
                                            } else {
                                                self.expanded_apps.insert(app.process_name.clone());
                                            }
                                        }
                                    }
                                    let p_text = RichText::new(&app.process_name);
                                    let p_styled = if app.is_blocked {
                                        p_text.color(palette::VERDICT_SLOW).strong()
                                    } else if is_app_pinned {
                                        p_text.color(palette::DOWNLOAD_CYAN).strong()
                                    } else {
                                        p_text
                                    };
                                    if ui
                                        .selectable_label(is_sel, p_styled)
                                        .on_hover_text(if is_app_pinned {
                                            "Click to unpin from top"
                                        } else {
                                            "Click to stick to top"
                                        })
                                        .clicked()
                                    {
                                        self.toggle_pin(&app.process_name);
                                        self.selected_app_for_detail = Some(app.process_name.clone());
                                    }
                                });

                                if app.pid_count > 1 {
                                    ui.label(format!("{} (+{})", app.pid, app.pid_count - 1));
                                } else {
                                    ui.label(format!("{}", app.pid));
                                }
                                if app.download_bps > 10.0 {
                                    ui.colored_label(
                                        palette::DOWNLOAD_CYAN,
                                        format!("↓ {}", format_speed(app.download_bps, cfg)),
                                    );
                                } else {
                                    ui.label(RichText::new("-").color(palette::DARK_SUBTEXT));
                                }
                                if app.upload_bps > 10.0 {
                                    ui.colored_label(
                                        palette::UPLOAD_GREEN,
                                        format!("↑ {}", format_speed(app.upload_bps, cfg)),
                                    );
                                } else {
                                    ui.label(RichText::new("-").color(palette::DARK_SUBTEXT));
                                }
                                ui.colored_label(
                                    palette::VERDICT_GOOD,
                                    format!("{}", app.established_count),
                                );
                                ui.label(format!("{} / {}", app.tcp_count, app.udp_count));
                                ui.label(format!("{}", app.unique_remotes));

                                let exe_path = app
                                    .exe_path
                                    .clone()
                                    .unwrap_or_else(|| app.process_name.clone());
                                if app.is_blocked {
                                    let btn = egui::Button::new(
                                        RichText::new("⛔ Blocked")
                                            .color(Color32::WHITE)
                                            .strong()
                                            .size(11.0),
                                    )
                                    .fill(palette::VERDICT_SLOW)
                                    .rounding(Rounding::same(4.0));
                                    if ui
                                        .add(btn)
                                        .on_hover_text("Application is blocked from network. Click to unblock.")
                                        .clicked()
                                    {
                                        action = Some(MonitorAction::UnblockApp {
                                            exe_path: exe_path.clone(),
                                            display_name: app.process_name.clone(),
                                        });
                                        self.export_status_banner = Some((
                                            format!(
                                                "✓ Unblocked {} via Windows Firewall (UAC prompt may appear)",
                                                app.process_name
                                            ),
                                            std::time::Instant::now(),
                                        ));
                                    }
                                } else {
                                    let btn = egui::Button::new(
                                        RichText::new("🛡 Block")
                                            .size(11.0),
                                    )
                                    .rounding(Rounding::same(4.0));
                                    if ui
                                        .add(btn)
                                        .on_hover_text(
                                            "Block all network traffic for this application with Windows Firewall",
                                        )
                                        .clicked()
                                    {
                                        action = Some(MonitorAction::BlockApp {
                                            exe_path: exe_path.clone(),
                                            display_name: app.process_name.clone(),
                                        });
                                        self.export_status_banner = Some((
                                            format!(
                                                "✓ Blocked {} via Windows Firewall (UAC prompt may appear)",
                                                app.process_name
                                            ),
                                            std::time::Instant::now(),
                                        ));
                                    }
                                }

                                if ui.small_button("Sockets →").clicked() {
                                    self.selected_app_for_detail = Some(app.process_name.clone());
                                }
                                ui.end_row();

                                if is_expanded {
                                    let mut subs: Vec<&crate::stats::SubProcessActivity> =
                                        app.sub_processes.iter().collect();
                                    subs.sort_by(|a, b| {
                                        let a_key = format!("{}:{}", app.process_name, a.pid);
                                        let b_key = format!("{}:{}", app.process_name, b.pid);
                                        let a_pin = self.is_pinned(&a_key);
                                        let b_pin = self.is_pinned(&b_key);
                                        match (a_pin, b_pin) {
                                            (true, false) => std::cmp::Ordering::Less,
                                            (false, true) => std::cmp::Ordering::Greater,
                                            _ => {
                                                let speed_a = a.download_bps + a.upload_bps;
                                                let speed_b = b.download_bps + b.upload_bps;
                                                speed_b
                                                    .partial_cmp(&speed_a)
                                                    .unwrap_or(std::cmp::Ordering::Equal)
                                                    .then_with(|| b.socket_count.cmp(&a.socket_count))
                                                    .then_with(|| a.pid.cmp(&b.pid))
                                            }
                                        }
                                    });

                                    for sp in subs {
                                        let sp_key = format!("{}:{}", app.process_name, sp.pid);
                                        let sp_pinned = self.is_pinned(&sp_key);
                                        let role_color = get_subprocess_role_color(&sp.role_name);

                                        ui.horizontal(|ui| {
                                            ui.add_space(14.0);
                                            let pin_btn = egui::Button::new(
                                                RichText::new(if sp_pinned { "📌" } else { "📍" })
                                                    .size(10.5)
                                                    .color(if sp_pinned {
                                                        palette::DOWNLOAD_CYAN
                                                    } else {
                                                        palette::DARK_SUBTEXT
                                                    }),
                                            )
                                            .frame(false);
                                            if ui
                                                .add(pin_btn)
                                                .on_hover_text(if sp_pinned {
                                                    "Unpin sub-process from top"
                                                } else {
                                                    "Stick sub-process to top"
                                                })
                                                .clicked()
                                            {
                                                self.toggle_pin(&sp_key);
                                            }

                                            let sp_btn = egui::Button::new(
                                                RichText::new(format!("└─ {}", sp.role_name))
                                                    .color(if sp_pinned {
                                                        palette::DOWNLOAD_CYAN
                                                    } else {
                                                        role_color
                                                    })
                                                    .size(11.5),
                                            )
                                            .frame(false);
                                            let r = ui.add(sp_btn);
                                            if !sp.cmd_line.is_empty() {
                                                r.clone().on_hover_text(&sp.cmd_line);
                                            }
                                            if r.clicked() {
                                                self.toggle_pin(&sp_key);
                                            }
                                        });

                                        ui.label(
                                            RichText::new(format!("{}", sp.pid)).color(palette::DARK_SUBTEXT),
                                        );

                                        if sp.download_bps > 10.0 {
                                            ui.colored_label(
                                                palette::DOWNLOAD_CYAN,
                                                format!("↓ {}", format_speed(sp.download_bps, cfg)),
                                            );
                                        } else {
                                            ui.label(RichText::new("-").color(palette::DARK_SUBTEXT));
                                        }

                                        if sp.upload_bps > 10.0 {
                                            ui.colored_label(
                                                palette::UPLOAD_GREEN,
                                                format!("↑ {}", format_speed(sp.upload_bps, cfg)),
                                            );
                                        } else {
                                            ui.label(RichText::new("-").color(palette::DARK_SUBTEXT));
                                        }

                                        if sp.socket_count > 0 {
                                            ui.colored_label(
                                                palette::VERDICT_GOOD,
                                                format!("{} skt", sp.socket_count),
                                            );
                                        } else {
                                            ui.label(RichText::new("-").color(palette::DARK_SUBTEXT));
                                        }

                                        ui.label(
                                            RichText::new(format!(
                                                "{:.1} MB · {:.0}% CPU",
                                                sp.memory_mb, sp.cpu_percent
                                            ))
                                            .size(11.0)
                                            .color(palette::DARK_SUBTEXT),
                                        );

                                        ui.label(
                                            RichText::new(&app.process_name)
                                                .size(11.0)
                                                .color(palette::DARK_SUBTEXT),
                                        );

                                        if app.is_blocked {
                                            let btn = egui::Button::new(
                                                RichText::new("⛔ Blocked")
                                                    .color(Color32::WHITE)
                                                    .strong()
                                                    .size(10.0),
                                            )
                                            .fill(palette::VERDICT_SLOW)
                                            .rounding(Rounding::same(3.0));
                                            if ui.add(btn).clicked() {
                                                action = Some(MonitorAction::UnblockApp {
                                                    exe_path: exe_path.clone(),
                                                    display_name: app.process_name.clone(),
                                                });
                                                self.export_status_banner = Some((
                                                    format!(
                                                        "✓ Unblocked {} via Windows Firewall (UAC prompt may appear)",
                                                        app.process_name
                                                    ),
                                                    std::time::Instant::now(),
                                                ));
                                            }
                                        } else {
                                            let btn = egui::Button::new(RichText::new("🛡 Block").size(10.0))
                                                .rounding(Rounding::same(3.0));
                                            if ui.add(btn).clicked() {
                                                action = Some(MonitorAction::BlockApp {
                                                    exe_path: exe_path.clone(),
                                                    display_name: app.process_name.clone(),
                                                });
                                                self.export_status_banner = Some((
                                                    format!(
                                                        "✓ Blocked {} via Windows Firewall (UAC prompt may appear)",
                                                        app.process_name
                                                    ),
                                                    std::time::Instant::now(),
                                                ));
                                            }
                                        }

                                        if ui.small_button("Sockets →").clicked() {
                                            self.selected_app_for_detail = Some(app.process_name.clone());
                                        }
                                        ui.end_row();
                                    }
                                }
                            }
                        }
                    });

                if cols.len() >= 2 {
                    if let Some(sel_name) = &self.selected_app_for_detail.clone() {
                        let col = &mut cols[1];
                        let app_detail = snap
                            .app_network_activity
                            .iter()
                            .find(|a| &a.process_name == sel_name);

                        col.horizontal(|ui| {
                            ui.heading(format!("Sockets: {sel_name}"));
                            if let Some(app) = app_detail {
                                if app.download_bps > 10.0 {
                                    ui.colored_label(
                                        palette::DOWNLOAD_CYAN,
                                        format!("↓ {}", format_speed(app.download_bps, cfg)),
                                    );
                                }
                                if app.upload_bps > 10.0 {
                                    ui.colored_label(
                                        palette::UPLOAD_GREEN,
                                        format!("↑ {}", format_speed(app.upload_bps, cfg)),
                                    );
                                }
                            }
                            if ui.small_button("✕ Close").clicked() {
                                self.selected_app_for_detail = None;
                            }
                        });
                        col.separator();
                        if let Some(app) = app_detail {
                            let exe_path = app
                                .exe_path
                                .clone()
                                .unwrap_or_else(|| app.process_name.clone());

                            // Glasswire-style Firewall Hero Card
                            let hero_bg = if app.is_blocked {
                                Color32::from_rgba_unmultiplied(0x45, 0x15, 0x15, 200)
                            } else {
                                Color32::from_rgba_unmultiplied(0x10, 0x2A, 0x18, 180)
                            };
                            let hero_stroke = if app.is_blocked {
                                palette::VERDICT_SLOW
                            } else {
                                palette::VERDICT_GOOD
                            };

                            egui::Frame::none()
                                .fill(hero_bg)
                                .stroke(Stroke::new(1.5_f32, hero_stroke))
                                .rounding(Rounding::same(8.0))
                                .inner_margin(12.0)
                                .show(col, |ui| {
                                    ui.horizontal(|ui| {
                                        ui.vertical(|ui| {
                                            if app.is_blocked {
                                                ui.label(
                                                    RichText::new("⛔ APPLICATION BLOCKED FROM NETWORK")
                                                        .color(palette::VERDICT_SLOW)
                                                        .size(13.0)
                                                        .strong(),
                                                );
                                            } else {
                                                ui.label(
                                                    RichText::new("🛡 Application Allowed")
                                                        .color(palette::VERDICT_GOOD)
                                                        .size(13.0)
                                                        .strong(),
                                                );
                                            }
                                            let path_disp = app.exe_path.as_deref().unwrap_or(app.process_name.as_str());
                                            ui.label(
                                                RichText::new(path_disp)
                                                    .size(11.0)
                                                    .color(palette::DARK_SUBTEXT),
                                            );
                                        });

                                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                            if app.is_blocked {
                                                let btn = egui::Button::new(
                                                    RichText::new("✓ Unblock Application")
                                                        .color(Color32::WHITE)
                                                        .strong()
                                                        .size(12.0),
                                                )
                                                .fill(Color32::from_rgb(0x23, 0x86, 0x36))
                                                .rounding(Rounding::same(6.0));
                                                if ui.add(btn).clicked() {
                                                    action = Some(MonitorAction::UnblockApp {
                                                        exe_path: exe_path.clone(),
                                                        display_name: app.process_name.clone(),
                                                    });
                                                    self.export_status_banner = Some((
                                                        format!(
                                                            "✓ Unblocked {} via Windows Firewall (UAC prompt may appear)",
                                                            app.process_name
                                                        ),
                                                        std::time::Instant::now(),
                                                    ));
                                                }
                                            } else {
                                                let btn = egui::Button::new(
                                                    RichText::new("⛔ Block Application")
                                                        .color(Color32::WHITE)
                                                        .strong()
                                                        .size(12.0),
                                                )
                                                .fill(palette::VERDICT_SLOW)
                                                .rounding(Rounding::same(6.0));
                                                if ui.add(btn).clicked() {
                                                    action = Some(MonitorAction::BlockApp {
                                                        exe_path: exe_path.clone(),
                                                        display_name: app.process_name.clone(),
                                                    });
                                                    self.export_status_banner = Some((
                                                        format!(
                                                            "✓ Blocked {} via Windows Firewall (UAC prompt may appear)",
                                                            app.process_name
                                                        ),
                                                        std::time::Instant::now(),
                                                    ));
                                                }
                                            }
                                        });
                                    });
                                });
                            col.add_space(8.0);

                            if app.sub_processes.len() > 1 {
                                col.strong(format!("Sub-Processes & Extensions ({})", app.sub_processes.len()));
                                col.add_space(2.0);
                                egui::ScrollArea::vertical()
                                    .max_height(160.0)
                                    .id_salt("inspect_sub_processes_scroll")
                                    .show(col, |ui| {
                                        egui::Grid::new("inspect_sub_processes_grid")
                                            .num_columns(6)
                                            .striped(true)
                                            .spacing([10.0, 4.0])
                                            .show(ui, |ui| {
                                                ui.strong("PID");
                                                ui.strong("Role / Extension");
                                                ui.strong("Download");
                                                ui.strong("Upload");
                                                ui.strong("RAM");
                                                ui.strong("Command Line");
                                                ui.end_row();

                                                for sp in &app.sub_processes {
                                                    ui.label(format!("{}", sp.pid));
                                                    let role_color = get_subprocess_role_color(&sp.role_name);
                                                    ui.colored_label(role_color, &sp.role_name);
                                                    if sp.download_bps > 10.0 {
                                                        ui.colored_label(
                                                            palette::DOWNLOAD_CYAN,
                                                            format!("↓ {}", format_speed(sp.download_bps, cfg)),
                                                        );
                                                    } else {
                                                        ui.label(RichText::new("-").color(palette::DARK_SUBTEXT));
                                                    }
                                                    if sp.upload_bps > 10.0 {
                                                        ui.colored_label(
                                                            palette::UPLOAD_GREEN,
                                                            format!("↑ {}", format_speed(sp.upload_bps, cfg)),
                                                        );
                                                    } else {
                                                        ui.label(RichText::new("-").color(palette::DARK_SUBTEXT));
                                                    }
                                                    ui.label(format!("{:.1} MB", sp.memory_mb));

                                                    let cmd_display = if sp.cmd_line.len() > 36 {
                                                        format!("{}…", &sp.cmd_line[..34])
                                                    } else if sp.cmd_line.is_empty() {
                                                        "-".to_string()
                                                    } else {
                                                        sp.cmd_line.clone()
                                                    };
                                                    ui.label(RichText::new(cmd_display).size(11.0).color(palette::DARK_SUBTEXT))
                                                        .on_hover_text(&sp.cmd_line);
                                                    ui.end_row();
                                                }
                                            });
                                    });
                                col.add_space(8.0);
                                col.separator();
                                col.add_space(4.0);
                            }

                            col.strong(format!("Active Sockets ({})", app.connections.len()));
                            col.add_space(2.0);
                            egui::ScrollArea::vertical()
                                .max_height(220.0)
                                .id_salt("inspect_sockets_scroll")
                                .show(col, |ui| {
                                    egui::Grid::new("socket_detail_grid")
                                        .num_columns(4)
                                        .striped(true)
                                        .spacing([10.0, 4.0])
                                        .show(ui, |ui| {
                                            ui.strong("Proto");
                                            ui.strong("Local Address");
                                            ui.strong("Remote Address");
                                            ui.strong("State");
                                            ui.end_row();

                                            for conn in app.connections.iter().take(60) {
                                                ui.label(conn.protocol);
                                                ui.label(&conn.local_addr);
                                                ui.horizontal(|ui| {
                                                    let clean_ip = clean_ip_address(&conn.remote_addr);
                                                    let is_ext = is_external_ip_addr(&clean_ip);
                                                    let is_blocked = conn.is_blocked;

                                                    let addr_color = if is_blocked {
                                                        palette::VERDICT_SLOW
                                                    } else {
                                                        ui.visuals().text_color()
                                                    };
                                                    ui.label(RichText::new(&conn.remote_addr).color(addr_color));

                                                    if is_ext && !clean_ip.is_empty() {
                                                        if is_blocked {
                                                            let unblock_btn = egui::Button::new(
                                                                RichText::new("✓ Unblock")
                                                                    .color(palette::VERDICT_GOOD)
                                                                    .size(10.5),
                                                            )
                                                            .rounding(Rounding::same(3.0));
                                                            if ui.add(unblock_btn).on_hover_text(format!("Unblock remote IP {clean_ip}")).clicked() {
                                                                action = Some(MonitorAction::UnblockIp {
                                                                    ip: clean_ip.clone(),
                                                                });
                                                                self.export_status_banner = Some((
                                                                    format!("✓ Unblocked IP {clean_ip} via Windows Firewall (UAC prompt may appear)"),
                                                                    std::time::Instant::now(),
                                                                ));
                                                            }
                                                        } else {
                                                            let block_btn = egui::Button::new(
                                                                RichText::new("🚫 Block")
                                                                    .color(palette::VERDICT_SLOW)
                                                                    .size(10.5),
                                                            )
                                                            .rounding(Rounding::same(3.0));
                                                            if ui.add(block_btn).on_hover_text(format!("Block all traffic to/from IP {clean_ip} with Windows Firewall")).clicked() {
                                                                action = Some(MonitorAction::BlockIp {
                                                                    ip: clean_ip.clone(),
                                                                });
                                                                self.export_status_banner = Some((
                                                                    format!("✓ Blocked IP {clean_ip} via Windows Firewall (UAC prompt may appear)"),
                                                                    std::time::Instant::now(),
                                                                ));
                                                            }
                                                        }
                                                    }
                                                });
                                                ui.label(conn.state);
                                                ui.end_row();
                                            }
                                        });
                                });
                        }
                    }
                }
            },
        );

        if self.show_active_blocks_modal {
            let mut show_modal = self.show_active_blocks_modal;
            let blocked_rules = crate::firewall::FirewallManager::get_all_blocked_rules(db);

            egui::Window::new("🛡 Active Firewall Blocks")
                .open(&mut show_modal)
                .resizable(true)
                .default_width(540.0)
                .default_height(340.0)
                .show(ui.ctx(), |ui| {
                    ui.horizontal(|ui| {
                        ui.heading(format!("Active Blocks ({})", blocked_rules.len()));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui
                                .button("↻ Sync Firewall")
                                .on_hover_text(
                                    "Synchronize database rules with Windows Defender Firewall rules",
                                )
                                .clicked()
                            {
                                crate::firewall::FirewallManager::sync_rules(db);
                            }
                        });
                    });
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(
                            "Applications and IP addresses blocked from network traffic via Windows Defender Firewall.",
                        )
                        .size(11.5)
                        .color(palette::DARK_SUBTEXT),
                    );
                    ui.separator();
                    ui.add_space(4.0);

                    if blocked_rules.is_empty() {
                        ui.vertical_centered(|ui| {
                            ui.add_space(20.0);
                            ui.label(
                                RichText::new("✓ No applications or IP addresses are currently blocked.")
                                    .color(palette::VERDICT_GOOD)
                                    .size(13.0),
                            );
                            ui.add_space(10.0);
                            ui.label(
                                RichText::new(
                                    "Click 🛡 Block on any process or external IP in the Network table to block traffic.",
                                )
                                .color(palette::DARK_SUBTEXT)
                                .size(11.5),
                            );
                        });
                    } else {
                        egui::ScrollArea::vertical()
                            .max_height(260.0)
                            .show(ui, |ui| {
                                egui::Grid::new("active_blocks_modal_grid")
                                    .num_columns(5)
                                    .striped(true)
                                    .spacing([12.0, 6.0])
                                    .show(ui, |ui| {
                                        ui.strong("Type");
                                        ui.strong("Target / Name");
                                        ui.strong("Rule Name");
                                        ui.strong("Created");
                                        ui.strong("Action");
                                        ui.end_row();

                                        for rule in &blocked_rules {
                                            if rule.target_type == "app" {
                                                ui.colored_label(palette::VERDICT_SLOW, "⛔ App");
                                                let name_cell = ui.label(RichText::new(&rule.display_name).strong());
                                                if !rule.target_value.is_empty() {
                                                    name_cell.on_hover_text(&rule.target_value);
                                                }
                                            } else {
                                                ui.colored_label(palette::CPU_BLUE, "🚫 IP");
                                                ui.label(RichText::new(&rule.target_value).strong());
                                            }

                                            ui.label(RichText::new(&rule.rule_name).size(11.0).color(palette::DARK_SUBTEXT));

                                            let dt = chrono::DateTime::from_timestamp(rule.created_ts, 0)
                                                .map(|t| t.format("%Y-%m-%d %H:%M").to_string())
                                                .unwrap_or_else(|| "-".to_string());
                                            ui.label(RichText::new(dt).size(11.0).color(palette::DARK_SUBTEXT));

                                            let unblock_btn = egui::Button::new(
                                                RichText::new("✓ Unblock")
                                                    .color(Color32::WHITE)
                                                    .strong()
                                                    .size(11.0),
                                            )
                                            .fill(Color32::from_rgb(0x23, 0x86, 0x36))
                                            .rounding(Rounding::same(4.0));

                                            if ui.add(unblock_btn).clicked() {
                                                if rule.target_type == "app" {
                                                    action = Some(MonitorAction::UnblockApp {
                                                        exe_path: rule.target_value.clone(),
                                                        display_name: rule.display_name.clone(),
                                                    });
                                                    self.export_status_banner = Some((
                                                        format!(
                                                            "✓ Unblocked {} via Windows Firewall (UAC prompt may appear)",
                                                            rule.display_name
                                                        ),
                                                        std::time::Instant::now(),
                                                    ));
                                                } else {
                                                    action = Some(MonitorAction::UnblockIp {
                                                        ip: rule.target_value.clone(),
                                                    });
                                                    self.export_status_banner = Some((
                                                        format!(
                                                            "✓ Unblocked IP {} via Windows Firewall (UAC prompt may appear)",
                                                            rule.target_value
                                                        ),
                                                        std::time::Instant::now(),
                                                    ));
                                                }
                                            }

                                            ui.end_row();
                                        }
                                    });
                            });
                    }
                });
            self.show_active_blocks_modal = show_modal;
        }

        action
    }

    fn render_hardware_tab(
        &mut self,
        ui: &mut Ui,
        cfg: &mut AppConfig,
        db: &Database,
        snap: &LiveTelemetrySnapshot,
        start_ts: i64,
        end_ts: i64,
    ) -> Option<MonitorAction> {
        let mut action = None;

        // Live Telemetry Strip
        ui.horizontal_wrapped(|ui| {
            ui.strong(format!(
                "CPU: {:.1}% ({:.2} GHz)",
                snap.cpu_util, snap.cpu_freq_ghz
            ));
            if let Some(t) = snap.cpu_temp_c {
                ui.label(format!("· {t:.0}°C"));
            }
            if let Some(w) = snap.cpu_power_w {
                ui.label(format!("· {w:.0}W"));
            }
            ui.separator();
            ui.strong(format!("GPU: {:.1}%", snap.gpu_util));
            if let Some(t) = snap.gpu_temp_c {
                ui.label(format!("· {t:.0}°C"));
            }
            if let Some(w) = snap.gpu_power_w {
                ui.label(format!("· {w:.0}W"));
            }
            ui.separator();
            ui.strong(format!(
                "RAM: {:.1} / {:.1} GB ({:.0}%)",
                snap.ram_used_gb, snap.ram_total_gb, snap.ram_util
            ));
            if snap.vram_total_gb >= 0.05 {
                ui.separator();
                ui.strong(format!(
                    "VRAM: {:.1} / {:.1} GB ({:.0}%)",
                    snap.vram_used_gb, snap.vram_total_gb, snap.vram_util
                ));
            }
        });

        ui.add_space(8.0);

        // Graph mode controls (`combined`, `separate`, `toggle`, smoothing, axis mode)
        ui.horizontal(|ui| {
            ui.label("Graph Mode:");
            for (id, label) in [
                ("combined", "Combined"),
                ("separate", "Separate"),
                ("toggle", "Single"),
            ] {
                if ui
                    .selectable_label(cfg.hardware_graph_mode == id, label)
                    .clicked()
                {
                    cfg.hardware_graph_mode = id.to_string();
                    action = Some(MonitorAction::ConfigChanged);
                }
            }
            if cfg.hardware_graph_mode == "toggle" {
                ui.separator();
                for (id, label) in [("cpu", "CPU"), ("gpu", "GPU")] {
                    if ui
                        .selectable_label(cfg.hardware_active_graph == id, label)
                        .clicked()
                    {
                        cfg.hardware_active_graph = id.to_string();
                        action = Some(MonitorAction::ConfigChanged);
                    }
                }
            }
            ui.separator();
            ui.label("Smoothing:");
            for &(samples, label) in &[(1usize, "Raw"), (5, "5-pt"), (15, "15-pt")] {
                if ui
                    .selectable_label(cfg.hardware_graph_smoothing == samples, label)
                    .clicked()
                {
                    cfg.hardware_graph_smoothing = samples;
                    action = Some(MonitorAction::ConfigChanged);
                }
            }
            ui.separator();
            if ui
                .selectable_label(cfg.hardware_axis_mode == "fixed", "0–100% Axis")
                .clicked()
            {
                cfg.hardware_axis_mode = "fixed".to_string();
                action = Some(MonitorAction::ConfigChanged);
            }
            if ui
                .selectable_label(cfg.hardware_axis_mode == "auto", "Auto Zoom Axis")
                .clicked()
            {
                cfg.hardware_axis_mode = "auto".to_string();
                action = Some(MonitorAction::ConfigChanged);
            }
        });

        ui.add_space(6.0);
        let cpu_hist = db.get_hardware_history("cpu_util", start_ts, end_ts, 360);
        let gpu_hist = db.get_hardware_history("gpu_util", start_ts, end_ts, 360);

        if cfg.hardware_graph_mode == "separate" {
            ui.label(RichText::new("CPU Utilization (%)").color(palette::CPU_BLUE).strong());
            draw_hardware_history_chart(ui, &cpu_hist, &[], cfg, 130.0);
            ui.add_space(6.0);
            ui.label(RichText::new("GPU Utilization (%)").color(palette::GPU_AMBER).strong());
            draw_hardware_history_chart(ui, &[], &gpu_hist, cfg, 130.0);
        } else {
            draw_hardware_history_chart(ui, &cpu_hist, &gpu_hist, cfg, 210.0);
        }

        ui.add_space(12.0);
        ui.separator();
        ui.add_space(6.0);

        ui.heading("Top Processes by CPU & Memory Usage");
        ui.add_space(6.0);
        egui::Grid::new("hw_top_processes_grid")
            .num_columns(4)
            .striped(true)
            .spacing([24.0, 6.0])
            .show(ui, |ui| {
                ui.strong("Process Name");
                ui.strong("PID");
                ui.strong("CPU %");
                ui.strong("Memory (MB)");
                ui.end_row();

                for p in &snap.top_processes {
                    ui.label(&p.name);
                    ui.label(format!("{}", p.pid));
                    ui.colored_label(palette::CPU_BLUE, format!("{:.1}%", p.cpu_percent));
                    ui.label(format!("{:.1} MB", p.memory_mb));
                    ui.end_row();
                }
            });

        action
    }
}

#[allow(clippy::too_many_arguments)]
fn render_stat_tile(
    ui: &mut Ui,
    title: &str,
    headline: &str,
    subline: &str,
    sparkline: &[f64],
    accent: Color32,
    card_bg: Color32,
    border_col: Color32,
) -> bool {
    let mut clicked = false;
    egui::Frame::none()
        .fill(card_bg)
        .stroke(Stroke::new(1.0_f32, border_col))
        .rounding(Rounding::same(8.0))
        .inner_margin(10.0)
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.colored_label(accent, RichText::new(title).size(12.0).strong());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button("⋯").on_hover_text("View Percentile Distribution").clicked() {
                        clicked = true;
                    }
                });
            });
            ui.strong(RichText::new(headline).size(21.0));
            ui.label(
                RichText::new(subline)
                    .size(11.0)
                    .color(palette::DARK_SUBTEXT),
            );
            ui.add_space(4.0);
            draw_sparkline(
                ui,
                sparkline,
                accent,
                Vec2::new(ui.available_width(), 32.0),
                true,
            );
        });
    clicked
}

fn get_subprocess_role_color(role: &str) -> Color32 {
    let lower = role.to_ascii_lowercase();
    if lower.contains("extension") {
        palette::RAM_PURPLE
    } else if lower.contains("network") || lower.contains("dns") || lower.contains("socket") {
        palette::DOWNLOAD_CYAN
    } else if lower.contains("gpu") {
        palette::GPU_AMBER
    } else if lower.contains("storage") || lower.contains("audio") || lower.contains("host") {
        palette::CPU_BLUE
    } else if lower.contains("tab") || lower.contains("web") || lower.contains("renderer") {
        Color32::from_rgb(0x38, 0xBD, 0xF8)
    } else if lower.contains("update") || lower.contains("delivery") {
        palette::VERDICT_OK
    } else {
        palette::DARK_TEXT
    }
}

fn get_subprocess_category_badge(role: &str) -> (&'static str, Color32) {
    let lower = role.to_ascii_lowercase();
    if lower.contains("extension") {
        ("🧩 Extension", palette::RAM_PURPLE)
    } else if lower.contains("network") || lower.contains("dns") || lower.contains("socket") {
        ("🌐 Network", palette::DOWNLOAD_CYAN)
    } else if lower.contains("tab") || lower.contains("web") || lower.contains("renderer") {
        ("📄 Tab", Color32::from_rgb(0x38, 0xBD, 0xF8))
    } else if lower.contains("gpu") {
        ("⚡ GPU", palette::GPU_AMBER)
    } else if lower.contains("service") || lower.contains("host") || lower.contains("audio") || lower.contains("storage") {
        ("⚙️ Service", palette::CPU_BLUE)
    } else if lower.contains("update") || lower.contains("delivery") {
        ("🔄 Update", palette::VERDICT_OK)
    } else {
        ("📦 Sub-Proc", palette::DARK_TEXT)
    }
}

fn clean_ip_address(addr: &str) -> String {
    let s = addr.trim();
    if s.starts_with('[') {
        if let Some(end) = s.find(']') {
            return s[1..end].to_string();
        }
    }
    if let Some((host, _port)) = s.rsplit_once(':') {
        if !host.contains(':') {
            return host.trim().to_string();
        }
    }
    s.trim_end_matches(']').to_string()
}

fn is_external_ip_addr(ip_str: &str) -> bool {
    if let Ok(ip) = ip_str.parse::<std::net::IpAddr>() {
        match ip {
            std::net::IpAddr::V4(ipv4) => {
                !ipv4.is_loopback()
                    && !ipv4.is_private()
                    && !ipv4.is_unspecified()
                    && !ipv4.is_link_local()
                    && !ipv4.is_broadcast()
            }
            std::net::IpAddr::V6(ipv6) => {
                !ipv6.is_loopback() && !ipv6.is_unspecified()
            }
        }
    } else {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_monitor_pinning_toggle() {
        let mut state = MonitorUiState::default();
        let app_key = "chrome.exe";
        let sub_key = "chrome.exe:1234";

        assert!(!state.is_pinned(app_key));
        assert!(!state.is_pinned(sub_key));

        // Click to pin
        state.toggle_pin(app_key);
        state.toggle_pin(sub_key);
        assert!(state.is_pinned(app_key));
        assert!(state.is_pinned(sub_key));

        // Click again to unpin and go back to normal
        state.toggle_pin(app_key);
        assert!(!state.is_pinned(app_key));
        assert!(state.is_pinned(sub_key));

        state.toggle_pin(sub_key);
        assert!(!state.is_pinned(sub_key));
    }

    #[test]
    fn test_subprocess_category_badge_mapping() {
        let (ext_badge, _) = get_subprocess_category_badge("Extension: uBlock Origin");
        assert!(ext_badge.contains("Extension"));

        let (net_badge, _) = get_subprocess_category_badge("Network Service");
        assert!(net_badge.contains("Network"));

        let (tab_badge, _) = get_subprocess_category_badge("Tab: YouTube");
        assert!(tab_badge.contains("Tab"));

        let (svc_badge, _) = get_subprocess_category_badge("Service: AudioSrv");
        assert!(svc_badge.contains("Service"));
    }
}
