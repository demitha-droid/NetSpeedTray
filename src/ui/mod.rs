//! Shared Fluent UI theme, sparklines, interactive time-series charts, and the
//! Statistics Detail Sheet reverse-engineered from `netspeedtray.views.monitor`.

pub mod monitor;
pub mod settings;

use crate::config::{format_data_size, format_speed, AppConfig};
use crate::constants::palette;
use crate::database::{HardwareSample, SpeedSample};
use crate::summaries::{PeriodStatistics, StatDistribution};
use chrono::{Local, TimeZone};
use egui::{Color32, Context, Pos2, Rect, Rounding, Sense, Stroke, Ui, Vec2, Visuals};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DetailSheetTarget {
    Network,
    Cpu,
    Gpu,
    Ram,
    Vram,
    Latency,
}

/// Applies the Windows 11 Fluent dark or light visual theme to `egui::Context`.
pub fn apply_fluent_theme(ctx: &Context, dark_mode: bool) {
    let mut visuals = if dark_mode {
        Visuals::dark()
    } else {
        Visuals::light()
    };

    if dark_mode {
        visuals.panel_fill = palette::DARK_BG;
        visuals.window_fill = palette::DARK_CARD;
        visuals.extreme_bg_color = Color32::from_rgb(0x12, 0x12, 0x15);
        visuals.widgets.noninteractive.bg_fill = palette::DARK_CARD;
        visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, palette::DARK_BORDER);
        visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, palette::DARK_TEXT);
        visuals.widgets.inactive.bg_fill = Color32::from_rgb(0x28, 0x28, 0x2E);
        visuals.widgets.hovered.bg_fill = palette::DARK_CARD_HOVER;
        visuals.selection.bg_fill = palette::ACCENT_BLUE;
    } else {
        visuals.panel_fill = palette::LIGHT_BG;
        visuals.window_fill = palette::LIGHT_CARD;
        visuals.extreme_bg_color = Color32::from_rgb(0xE9, 0xE9, 0xEE);
        visuals.widgets.noninteractive.bg_fill = palette::LIGHT_CARD;
        visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, palette::LIGHT_BORDER);
        visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, palette::LIGHT_TEXT);
        visuals.selection.bg_fill = palette::ACCENT_BLUE;
    }

    visuals.window_rounding = Rounding::same(8.0);
    visuals.widgets.noninteractive.rounding = Rounding::same(6.0);
    visuals.widgets.inactive.rounding = Rounding::same(6.0);
    visuals.widgets.hovered.rounding = Rounding::same(6.0);
    visuals.widgets.active.rounding = Rounding::same(6.0);
    ctx.set_visuals(visuals);
}

/// Renders a smooth dynamic-range sparkline with translucent gradient fill
/// matching `StatTile._paint_sparkline` in `netspeedtray.views.monitor.overview.tiles`.
pub fn draw_sparkline(
    ui: &mut Ui,
    values: &[f64],
    color: Color32,
    desired_size: Vec2,
    fixed_percent_scale: bool,
) {
    let (rect, _) = ui.allocate_exact_size(desired_size, Sense::hover());
    let painter = ui.painter_at(rect);

    if values.len() < 2 {
        return;
    }

    let (min_v, max_v) = if fixed_percent_scale {
        let mut lo = f64::MAX;
        let mut hi = f64::MIN;
        for &v in values {
            lo = lo.min(v);
            hi = hi.max(v);
        }
        // Dynamic 15% span floor from `StatTile` so steady metrics still show subtle texture
        if (hi - lo) < 15.0 {
            let mid = ((hi + lo) * 0.5).clamp(7.5, 92.5);
            (mid - 7.5, mid + 7.5)
        } else {
            ((lo - 3.0).max(0.0), (hi + 3.0).min(100.0))
        }
    } else {
        let hi = values
            .iter()
            .copied()
            .fold(1024.0_f64, f64::max);
        (0.0, hi * 1.1)
    };

    let span = (max_v - min_v).max(1e-6);
    let n = values.len();
    let mut pts = Vec::with_capacity(n);
    for (i, &v) in values.iter().enumerate() {
        let t = (i as f32) / ((n - 1).max(1) as f32);
        let x = rect.left() + t * rect.width();
        let norm = ((v - min_v) / span).clamp(0.0, 1.0) as f32;
        let y = rect.bottom() - 2.0 - norm * (rect.height() - 4.0);
        pts.push(Pos2::new(x, y));
    }

    // Soft vertical column fill under sparkline
    let fill_col = Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 32);
    for window in pts.windows(2) {
        let p0 = window[0];
        let p1 = window[1];
        let col_rect = Rect::from_min_max(
            Pos2::new(p0.x, p0.y.min(p1.y)),
            Pos2::new(p1.x, rect.bottom()),
        );
        painter.rect_filled(col_rect, 0.0, fill_col);
    }

    painter.add(egui::Shape::line(pts, Stroke::new(1.75_f32, color)));
}

/// Renders a dual-series mini sparkline (Download Cyan + Upload Green) for the hero card.
pub fn draw_dual_sparkline(
    ui: &mut Ui,
    history: &[(f64, f64)], // (upload_bps, download_bps)
    desired_size: Vec2,
) {
    let (rect, _) = ui.allocate_exact_size(desired_size, Sense::hover());
    let painter = ui.painter_at(rect);

    if history.len() < 2 {
        return;
    }

    let mut hi = 10_000.0_f64;
    for &(u, d) in history {
        hi = hi.max(u).max(d);
    }
    let max_v = hi * 1.10;

    let n = history.len();
    let mut down_pts = Vec::with_capacity(n);
    let mut up_pts = Vec::with_capacity(n);

    for (i, &(u, d)) in history.iter().enumerate() {
        let t = (i as f32) / ((n - 1).max(1) as f32);
        let x = rect.left() + t * rect.width();

        let norm_d = (d / max_v).clamp(0.0, 1.0) as f32;
        let yd = rect.bottom() - 2.0 - norm_d * (rect.height() - 4.0);
        down_pts.push(Pos2::new(x, yd));

        let norm_u = (u / max_v).clamp(0.0, 1.0) as f32;
        let yu = rect.bottom() - 2.0 - norm_u * (rect.height() - 4.0);
        up_pts.push(Pos2::new(x, yu));
    }

    // Soft fill under download sparkline
    let fill_col = Color32::from_rgba_unmultiplied(
        palette::DOWNLOAD_CYAN.r(),
        palette::DOWNLOAD_CYAN.g(),
        palette::DOWNLOAD_CYAN.b(),
        24,
    );
    for window in down_pts.windows(2) {
        let p0 = window[0];
        let p1 = window[1];
        let col_rect = Rect::from_min_max(
            Pos2::new(p0.x, p0.y.min(p1.y)),
            Pos2::new(p1.x, rect.bottom()),
        );
        painter.rect_filled(col_rect, 0.0, fill_col);
    }

    painter.add(egui::Shape::line(
        down_pts,
        Stroke::new(1.75_f32, palette::DOWNLOAD_CYAN),
    ));
    painter.add(egui::Shape::line(
        up_pts,
        Stroke::new(1.5_f32, palette::UPLOAD_GREEN),
    ));
}

/// Renders an interactive dual-series network speed history graph (Download + Upload)
/// with hover crosshair tooltip.
pub fn draw_speed_history_chart(
    ui: &mut Ui,
    samples: &[SpeedSample],
    cfg: &AppConfig,
    height: f32,
) {
    let avail_w = ui.available_width().max(240.0);
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(avail_w, height), Sense::click_and_drag());
    let painter = ui.painter_at(rect);

    let bg = if cfg.dark_mode {
        Color32::from_rgb(0x16, 0x16, 0x1A)
    } else {
        Color32::from_rgb(0xF8, 0xF8, 0xFA)
    };
    let border = if cfg.dark_mode {
        palette::DARK_BORDER
    } else {
        palette::LIGHT_BORDER
    };
    painter.rect(rect, Rounding::same(6.0), bg, Stroke::new(1.0_f32, border));

    let pad_left = 68.0;
    let pad_right = 14.0;
    let pad_top = 14.0;
    let pad_bot = 24.0;
    let plot = Rect::from_min_max(
        Pos2::new(rect.left() + pad_left, rect.top() + pad_top),
        Pos2::new(rect.right() - pad_right, rect.bottom() - pad_bot),
    );

    if samples.is_empty() {
        painter.text(
            plot.center(),
            egui::Align2::CENTER_CENTER,
            "Collecting bandwidth history samples…",
            egui::FontId::proportional(13.0),
            palette::DARK_SUBTEXT,
        );
        return;
    }

    let max_bps = samples
        .iter()
        .fold(10_000.0_f64, |acc, s| {
            acc.max(s.download_avg)
                .max(s.upload_avg)
                .max(s.download_max)
                .max(s.upload_max)
        })
        * 1.12;

    // Horizontal grid lines & Y-axis labels
    let grid_stroke = Stroke::new(
        1.0_f32,
        if cfg.dark_mode {
            Color32::from_rgba_unmultiplied(255, 255, 255, 18)
        } else {
            Color32::from_rgba_unmultiplied(0, 0, 0, 18)
        },
    );
    let subtext = if cfg.dark_mode {
        palette::DARK_SUBTEXT
    } else {
        palette::LIGHT_SUBTEXT
    };

    for step in 0..=4 {
        let frac = step as f32 / 4.0;
        let y = plot.bottom() - frac * plot.height();
        painter.line_segment(
            [Pos2::new(plot.left(), y), Pos2::new(plot.right(), y)],
            grid_stroke,
        );
        let val_bps = max_bps * (frac as f64);
        let label = format_speed(val_bps, cfg);
        painter.text(
            Pos2::new(plot.left() - 6.0, y),
            egui::Align2::RIGHT_CENTER,
            label,
            egui::FontId::proportional(10.5),
            subtext,
        );
    }

    let t_min = samples.first().map(|s| s.timestamp).unwrap_or(0);
    let t_max = samples.last().map(|s| s.timestamp).unwrap_or(1).max(t_min + 1);
    let t_span = (t_max - t_min).max(1) as f32;

    let mut down_pts = Vec::with_capacity(samples.len());
    let mut up_pts = Vec::with_capacity(samples.len());

    for s in samples {
        let tx = ((s.timestamp - t_min) as f32 / t_span).clamp(0.0, 1.0);
        let x = plot.left() + tx * plot.width();
        let dy = (s.download_avg / max_bps).clamp(0.0, 1.0) as f32;
        let uy = (s.upload_avg / max_bps).clamp(0.0, 1.0) as f32;
        down_pts.push(Pos2::new(x, plot.bottom() - dy * plot.height()));
        up_pts.push(Pos2::new(x, plot.bottom() - uy * plot.height()));
    }

    if down_pts.len() >= 2 {
        painter.add(egui::Shape::line(
            down_pts,
            Stroke::new(2.0_f32, palette::DOWNLOAD_CYAN),
        ));
    }
    if up_pts.len() >= 2 {
        painter.add(egui::Shape::line(
            up_pts,
            Stroke::new(2.0_f32, palette::UPLOAD_GREEN),
        ));
    }

    // X-axis start/end timestamps
    for &(ts, align, x) in &[
        (t_min, egui::Align2::LEFT_TOP, plot.left()),
        ((t_min + t_max) / 2, egui::Align2::CENTER_TOP, plot.center().x),
        (t_max, egui::Align2::RIGHT_TOP, plot.right()),
    ] {
        if let Some(dt) = Local.timestamp_opt(ts, 0).single() {
            let fmt = if t_max - t_min > 86_400 {
                dt.format("%b %d %H:%M").to_string()
            } else {
                dt.format("%H:%M:%S").to_string()
            };
            painter.text(
                Pos2::new(x, plot.bottom() + 4.0),
                align,
                fmt,
                egui::FontId::proportional(10.5),
                subtext,
            );
        }
    }

    // Hover crosshair & live sample readout
    if let Some(hover_pos) = response.hover_pos() {
        if plot.contains(hover_pos) {
            let rel_x = ((hover_pos.x - plot.left()) / plot.width()).clamp(0.0, 1.0);
            let hover_ts = t_min + (rel_x * t_span) as i64;
            if let Some(nearest) = samples
                .iter()
                .min_by_key(|s| (s.timestamp - hover_ts).abs())
            {
                let nx = plot.left()
                    + (((nearest.timestamp - t_min) as f32) / t_span).clamp(0.0, 1.0)
                        * plot.width();
                painter.line_segment(
                    [Pos2::new(nx, plot.top()), Pos2::new(nx, plot.bottom())],
                    Stroke::new(1.0_f32, palette::ACCENT_BLUE),
                );
                let ts_str = Local
                    .timestamp_opt(nearest.timestamp, 0)
                    .single()
                    .map(|dt| dt.format("%Y-%m-%d %H:%M:%S").to_string())
                    .unwrap_or_default();
                let tip_text = format!(
                    "{}   ↓ {}   ↑ {}",
                    ts_str,
                    format_speed(nearest.download_avg, cfg),
                    format_speed(nearest.upload_avg, cfg)
                );
                painter.text(
                    Pos2::new(plot.left() + 8.0, plot.top() + 4.0),
                    egui::Align2::LEFT_TOP,
                    tip_text,
                    egui::FontId::proportional(11.5),
                    if cfg.dark_mode {
                        palette::DARK_TEXT
                    } else {
                        palette::LIGHT_TEXT
                    },
                );
            }
        }
    }
}

/// Renders the Hardware utilization history chart (`combined`, `separate`, or `toggle` mode,
/// with EMA smoothing and fixed `0-100%` vs `auto` Y-axis scaling).
pub fn draw_hardware_history_chart(
    ui: &mut Ui,
    cpu_samples: &[HardwareSample],
    gpu_samples: &[HardwareSample],
    cfg: &AppConfig,
    height: f32,
) {
    let avail_w = ui.available_width().max(240.0);
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(avail_w, height), Sense::click_and_drag());
    let painter = ui.painter_at(rect);

    let bg = if cfg.dark_mode {
        Color32::from_rgb(0x16, 0x16, 0x1A)
    } else {
        Color32::from_rgb(0xF8, 0xF8, 0xFA)
    };
    let border = if cfg.dark_mode {
        palette::DARK_BORDER
    } else {
        palette::LIGHT_BORDER
    };
    painter.rect(rect, Rounding::same(6.0), bg, Stroke::new(1.0_f32, border));

    let plot = Rect::from_min_max(
        Pos2::new(rect.left() + 46.0, rect.top() + 14.0),
        Pos2::new(rect.right() - 14.0, rect.bottom() - 22.0),
    );

    if cpu_samples.is_empty() && gpu_samples.is_empty() {
        painter.text(
            plot.center(),
            egui::Align2::CENTER_CENTER,
            "Collecting CPU & GPU utilization history…",
            egui::FontId::proportional(13.0),
            palette::DARK_SUBTEXT,
        );
        return;
    }

    let max_y = if cfg.hardware_axis_mode == "auto" {
        let peak = cpu_samples
            .iter()
            .chain(gpu_samples.iter())
            .fold(15.0_f64, |acc, s| acc.max(s.avg_value).max(s.max_value));
        (peak * 1.15).clamp(15.0, 100.0)
    } else {
        100.0
    };

    let subtext = if cfg.dark_mode {
        palette::DARK_SUBTEXT
    } else {
        palette::LIGHT_SUBTEXT
    };
    let grid_stroke = Stroke::new(
        1.0_f32,
        if cfg.dark_mode {
            Color32::from_rgba_unmultiplied(255, 255, 255, 18)
        } else {
            Color32::from_rgba_unmultiplied(0, 0, 0, 18)
        },
    );

    for step in 0..=4 {
        let frac = step as f32 / 4.0;
        let y = plot.bottom() - frac * plot.height();
        painter.line_segment(
            [Pos2::new(plot.left(), y), Pos2::new(plot.right(), y)],
            grid_stroke,
        );
        painter.text(
            Pos2::new(plot.left() - 6.0, y),
            egui::Align2::RIGHT_CENTER,
            format!("{:.0}%", max_y * (frac as f64)),
            egui::FontId::proportional(10.5),
            subtext,
        );
    }

    let smoothing = cfg.hardware_graph_smoothing.max(1);
    let draw_series = |series: &[HardwareSample], color: Color32| {
        if series.len() < 2 {
            return;
        }
        let t_min = series.first().map(|s| s.timestamp).unwrap_or(0);
        let t_max = series.last().map(|s| s.timestamp).unwrap_or(1).max(t_min + 1);
        let t_span = (t_max - t_min).max(1) as f32;

        let smoothed = smooth_hardware_series(series, smoothing);
        let pts: Vec<Pos2> = series
            .iter()
            .zip(smoothed.iter())
            .map(|(s, &val)| {
                let tx = ((s.timestamp - t_min) as f32 / t_span).clamp(0.0, 1.0);
                let ty = (val / max_y).clamp(0.0, 1.0) as f32;
                Pos2::new(
                    plot.left() + tx * plot.width(),
                    plot.bottom() - ty * plot.height(),
                )
            })
            .collect();
        painter.add(egui::Shape::line(pts, Stroke::new(2.0_f32, color)));
    };

    match cfg.hardware_graph_mode.as_str() {
        "toggle" => {
            if cfg.hardware_active_graph == "gpu" {
                draw_series(gpu_samples, palette::GPU_AMBER);
            } else {
                draw_series(cpu_samples, palette::CPU_BLUE);
            }
        }
        _ => {
            draw_series(cpu_samples, palette::CPU_BLUE);
            draw_series(gpu_samples, palette::GPU_AMBER);
        }
    }

    if let Some(hover_pos) = response.hover_pos() {
        if plot.contains(hover_pos) && !cpu_samples.is_empty() {
            let t_min = cpu_samples.first().map(|s| s.timestamp).unwrap_or(0);
            let t_max = cpu_samples.last().map(|s| s.timestamp).unwrap_or(1).max(t_min + 1);
            let rel_x = ((hover_pos.x - plot.left()) / plot.width()).clamp(0.0, 1.0);
            let target_ts = t_min + (rel_x * ((t_max - t_min) as f32)) as i64;
            let c_val = cpu_samples
                .iter()
                .min_by_key(|s| (s.timestamp - target_ts).abs())
                .map(|s| s.avg_value)
                .unwrap_or(0.0);
            let g_val = gpu_samples
                .iter()
                .min_by_key(|s| (s.timestamp - target_ts).abs())
                .map(|s| s.avg_value)
                .unwrap_or(0.0);
            painter.text(
                Pos2::new(plot.left() + 8.0, plot.top() + 4.0),
                egui::Align2::LEFT_TOP,
                format!("CPU: {:.1}%   GPU: {:.1}%", c_val, g_val),
                egui::FontId::proportional(11.5),
                if cfg.dark_mode {
                    palette::DARK_TEXT
                } else {
                    palette::LIGHT_TEXT
                },
            );
        }
    }
}

fn smooth_hardware_series(samples: &[HardwareSample], window: usize) -> Vec<f64> {
    if window <= 1 || samples.is_empty() {
        return samples.iter().map(|s| s.avg_value).collect();
    }
    let mut out = Vec::with_capacity(samples.len());
    for i in 0..samples.len() {
        let start = i.saturating_sub(window - 1);
        let slice = &samples[start..=i];
        let avg = slice.iter().map(|s| s.avg_value).sum::<f64>() / (slice.len() as f64);
        out.push(avg);
    }
    out
}

/// Renders the interactive Statistics Detail Sheet modal when the user clicks a card
/// (`netspeedtray.views.monitor.overview.stat_detail_sheet`).
pub fn render_stat_detail_sheet(
    ctx: &Context,
    target: &mut Option<DetailSheetTarget>,
    stats: &PeriodStatistics,
    cfg: &AppConfig,
) {
    let Some(current_target) = *target else {
        return;
    };

    let mut open = true;
    let title = match current_target {
        DetailSheetTarget::Network => "Network Bandwidth Distribution",
        DetailSheetTarget::Cpu => "CPU Utilization Distribution",
        DetailSheetTarget::Gpu => "GPU Utilization Distribution",
        DetailSheetTarget::Ram => "RAM Utilization Distribution",
        DetailSheetTarget::Vram => "VRAM Utilization Distribution",
        DetailSheetTarget::Latency => "Gateway & Anchor Latency Distribution",
    };

    egui::Window::new(title)
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .default_width(480.0)
        .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
        .show(ctx, |ui| {
            let is_exact = stats.tier == "exact";
            ui.horizontal(|ui| {
                let badge_color = if is_exact {
                    palette::VERDICT_GOOD
                } else {
                    palette::VERDICT_OK
                };
                ui.colored_label(
                    badge_color,
                    if is_exact {
                        "● Exact 1-Second Tier (Full Percentiles Available)"
                    } else {
                        "● Aggregated Rollup Tier (>24h — Weighted Mean & Peak)"
                    },
                );
            });
            ui.add_space(6.0);

            match current_target {
                DetailSheetTarget::Network => {
                    ui.columns(2, |cols| {
                        render_dist_column(
                            &mut cols[0],
                            "Download",
                            &stats.download,
                            true,
                            "B/s",
                            cfg,
                        );
                        render_dist_column(
                            &mut cols[1],
                            "Upload",
                            &stats.upload,
                            true,
                            "B/s",
                            cfg,
                        );
                    });
                }
                DetailSheetTarget::Latency => {
                    ui.columns(2, |cols| {
                        render_dist_column(
                            &mut cols[0],
                            "Default Gateway RTT",
                            &stats.latency_gw,
                            false,
                            "ms",
                            cfg,
                        );
                        render_dist_column(
                            &mut cols[1],
                            "Public Anchor (1.1.1.1)",
                            &stats.latency_anchor,
                            false,
                            "ms",
                            cfg,
                        );
                    });
                    ui.separator();
                    ui.label(format!("Gateway Timeouts / Outages: {}", stats.outage_count));
                }
                DetailSheetTarget::Cpu => {
                    render_dist_column(ui, "CPU Utilization", &stats.cpu, false, "%", cfg);
                }
                DetailSheetTarget::Gpu => {
                    render_dist_column(ui, "GPU Utilization", &stats.gpu, false, "%", cfg);
                }
                DetailSheetTarget::Ram => {
                    render_dist_column(ui, "RAM Utilization", &stats.ram, false, "%", cfg);
                }
                DetailSheetTarget::Vram => {
                    render_dist_column(ui, "VRAM Utilization", &stats.vram, false, "%", cfg);
                }
            }

            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button("Close").clicked() {
                    *target = None;
                }
            });
        });

    if !open {
        *target = None;
    }
}

fn render_dist_column(
    ui: &mut Ui,
    heading: &str,
    dist: &StatDistribution,
    is_speed: bool,
    unit: &str,
    cfg: &AppConfig,
) {
    let fmt = |v: f64| -> String {
        if is_speed {
            format_speed(v, cfg)
        } else {
            format!("{v:.1} {unit}")
        }
    };
    let fmt_opt = |v: Option<f64>| -> String {
        match v {
            Some(n) => fmt(n),
            None => "— (Rollup Tier)".to_string(),
        }
    };

    ui.heading(heading);
    egui::Grid::new(format!("dist_grid_{heading}"))
        .num_columns(2)
        .spacing([18.0, 6.0])
        .striped(true)
        .show(ui, |ui| {
            ui.label("Average (Mean):");
            ui.strong(fmt(dist.avg));
            ui.end_row();

            ui.label("Peak (Maximum):");
            ui.strong(fmt(dist.max));
            ui.end_row();

            ui.label("Minimum:");
            ui.label(fmt_opt(dist.min));
            ui.end_row();

            ui.label("Median (p50):");
            ui.label(fmt_opt(dist.p50));
            ui.end_row();

            ui.label("95th Percentile (p95):");
            ui.label(fmt_opt(dist.p95));
            ui.end_row();

            ui.label("99th Percentile (p99):");
            ui.label(fmt_opt(dist.p99));
            ui.end_row();

            ui.label("Std Deviation (σ):");
            ui.label(fmt_opt(dist.stddev));
            ui.end_row();

            if let Some(total_bytes) = dist.total {
                ui.label("Total Transferred:");
                ui.strong(format_data_size(total_bytes));
                ui.end_row();
            }

            ui.label("Sample Count:");
            ui.label(format!("{}", dist.sample_count));
            ui.end_row();
        });
}
