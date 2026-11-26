//! Statistics & raw time-series export (`.summary.csv`, `.summary.json`, `.raw.csv`)
//! and headless `--export-csv` CLI runner, reverse-engineered from
//! `netspeedtray.utils.stats_exporter` and `netspeedtray.utils.export_cli`.

use crate::constants::{TimelinePeriod, VERSION};
use crate::database::Database;
use crate::summaries::{compute_period_statistics, PeriodStatistics, StatDistribution};
use chrono::{TimeZone, Utc};
use serde::Serialize;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct ExportArtifacts {
    pub summary_csv: PathBuf,
    pub summary_json: PathBuf,
    pub raw_csv: PathBuf,
    pub row_count: usize,
}

#[derive(Debug, Serialize)]
struct SummaryJsonSchema<'a> {
    schema_version: &'static str,
    app_version: &'static str,
    exported_at: String,
    period: &'a str,
    interface: &'a str,
    tier: &'a str,
    window_start_iso: String,
    window_end_iso: String,
    outage_count: i64,
    metrics: SummaryMetricsJson<'a>,
}

#[derive(Debug, Serialize)]
struct SummaryMetricsJson<'a> {
    download_bytes_sec: &'a StatDistribution,
    upload_bytes_sec: &'a StatDistribution,
    cpu_percent: &'a StatDistribution,
    gpu_percent: &'a StatDistribution,
    ram_percent: &'a StatDistribution,
    vram_percent: &'a StatDistribution,
    latency_gateway_ms: &'a StatDistribution,
    latency_anchor_ms: &'a StatDistribution,
}

/// Defends against CSV formula injection (`=`, `+`, `-`, `@`, `\t`, `\r`)
/// while preserving ordinary negative numbers (`netspeedtray.utils.stats_exporter._sanitize_csv_cell`).
pub fn sanitize_csv_cell(cell: &str) -> String {
    let trimmed = cell.trim_start();
    if trimmed.is_empty() {
        return cell.to_string();
    }
    let first = trimmed.chars().next().unwrap_or(' ');
    if matches!(first, '=' | '+' | '-' | '@' | '\t' | '\r') {
        if first == '-' && trimmed.parse::<f64>().is_ok() {
            return cell.to_string();
        }
        format!("'{cell}")
    } else {
        cell.to_string()
    }
}

fn opt_f64(v: Option<f64>) -> String {
    match v {
        Some(n) if n.is_finite() => format!("{n:.2}"),
        _ => String::new(),
    }
}

/// Exports the 3-file diagnostic bundle (`{basename}.summary.csv`, `{basename}.summary.json`, `{basename}.raw.csv`).
pub fn export_bundle(
    db: &Database,
    period: TimelinePeriod,
    session_start_ts: i64,
    boot_ts: i64,
    interface_name: Option<&str>,
    out_dir: &Path,
    basename: Option<&str>,
) -> Result<ExportArtifacts, String> {
    fs::create_dir_all(out_dir).map_err(|e| format!("Failed to create output directory: {e}"))?;

    let now_ts = Utc::now().timestamp();
    let (start_ts, end_ts) = period.resolve_bounds(now_ts, session_start_ts, boot_ts);
    let nic_label = interface_name.unwrap_or("all");

    let stats: PeriodStatistics =
        compute_period_statistics(db, period.cli_key(), start_ts, end_ts, interface_name);

    let default_base = format!(
        "netspeedtray_{}_{}",
        period.cli_key(),
        Utc::now().format("%Y%m%d_%H%M%S")
    );
    let base = basename
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(&default_base);

    let summary_csv_path = out_dir.join(format!("{base}.summary.csv"));
    let summary_json_path = out_dir.join(format!("{base}.summary.json"));
    let raw_csv_path = out_dir.join(format!("{base}.raw.csv"));

    // 1. Write .summary.csv
    let mut csv_lines = Vec::new();
    csv_lines.push(
        "metric,unit,tier,sample_count,avg,max,min,p50,p95,p99,stddev,total_bytes".to_string(),
    );

    let rows: &[(&str, &str, &StatDistribution)] = &[
        ("download", "B/s", &stats.download),
        ("upload", "B/s", &stats.upload),
        ("cpu_util", "%", &stats.cpu),
        ("gpu_util", "%", &stats.gpu),
        ("ram_util", "%", &stats.ram),
        ("vram_util", "%", &stats.vram),
        ("latency_gw", "ms", &stats.latency_gw),
        ("latency_anchor", "ms", &stats.latency_anchor),
    ];

    for (name, unit, dist) in rows {
        csv_lines.push(format!(
            "{},{},{},{},{:.2},{:.2},{},{},{},{},{},{}",
            sanitize_csv_cell(name),
            sanitize_csv_cell(unit),
            sanitize_csv_cell(&dist.tier),
            dist.sample_count,
            dist.avg,
            dist.max,
            opt_f64(dist.min),
            opt_f64(dist.p50),
            opt_f64(dist.p95),
            opt_f64(dist.p99),
            opt_f64(dist.stddev),
            opt_f64(dist.total),
        ));
    }
    fs::write(&summary_csv_path, csv_lines.join("\n") + "\n")
        .map_err(|e| format!("Failed writing summary CSV: {e}"))?;

    // 2. Write .summary.json
    let start_iso = Utc
        .timestamp_opt(start_ts, 0)
        .single()
        .map(|dt| dt.to_rfc3339())
        .unwrap_or_default();
    let end_iso = Utc
        .timestamp_opt(end_ts, 0)
        .single()
        .map(|dt| dt.to_rfc3339())
        .unwrap_or_default();

    let payload = SummaryJsonSchema {
        schema_version: "1.0",
        app_version: VERSION,
        exported_at: Utc::now().to_rfc3339(),
        period: period.cli_key(),
        interface: nic_label,
        tier: &stats.tier,
        window_start_iso: start_iso,
        window_end_iso: end_iso,
        outage_count: stats.outage_count,
        metrics: SummaryMetricsJson {
            download_bytes_sec: &stats.download,
            upload_bytes_sec: &stats.upload,
            cpu_percent: &stats.cpu,
            gpu_percent: &stats.gpu,
            ram_percent: &stats.ram,
            vram_percent: &stats.vram,
            latency_gateway_ms: &stats.latency_gw,
            latency_anchor_ms: &stats.latency_anchor,
        },
    };
    let json_text = serde_json::to_string_pretty(&payload).map_err(|e| e.to_string())?;
    fs::write(&summary_json_path, json_text)
        .map_err(|e| format!("Failed writing summary JSON: {e}"))?;

    // 3. Write .raw.csv
    let samples = db.get_speed_history(start_ts, end_ts, interface_name, 0, false);
    let mut raw_lines = Vec::with_capacity(samples.len() + 1);
    raw_lines.push(
        "timestamp_iso,timestamp_unix,tier_seconds,sample_count,upload_bytes_sec,download_bytes_sec,upload_max_bytes_sec,download_max_bytes_sec"
            .to_string(),
    );
    for s in &samples {
        let iso = Utc
            .timestamp_opt(s.timestamp, 0)
            .single()
            .map(|dt| dt.to_rfc3339())
            .unwrap_or_default();
        raw_lines.push(format!(
            "{},{},{},{},{:.2},{:.2},{:.2},{:.2}",
            iso,
            s.timestamp,
            s.tier_seconds,
            s.sample_count,
            s.upload_avg,
            s.download_avg,
            s.upload_max,
            s.download_max
        ));
    }
    fs::write(&raw_csv_path, raw_lines.join("\n") + "\n")
        .map_err(|e| format!("Failed writing raw CSV: {e}"))?;

    Ok(ExportArtifacts {
        summary_csv: summary_csv_path,
        summary_json: summary_json_path,
        raw_csv: raw_csv_path,
        row_count: samples.len(),
    })
}

/// Parses and executes `--export-csv` headless CLI mode if present in `args`.
/// Returns `Some(exit_code)` when headless CLI mode was invoked, or `None` for normal GUI launch.
pub fn maybe_run_export_cli(args: &[String], session_start_ts: i64, boot_ts: i64) -> Option<i32> {
    if !args.iter().any(|a| a == "--export-csv" || a == "--help" || a == "-h") {
        return None;
    }

    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!(
            "NetSpeedTray v{VERSION} (Rust Remake)\n\
             Usage:\n  \
               netspeedtray.exe [OPTIONS]\n\n\
             Headless Export Options:\n  \
               --export-csv              Export summary CSV, summary JSON, and raw CSV without opening GUI\n  \
               --period <PERIOD>         30m | 1h | 4h | 8h | 12h | 24h | 48h | week | month | all | session | boot (default: 24h)\n  \
               --out <DIR>               Output directory (default: current directory)\n  \
               --interface <NIC>         Optional network interface name filter\n  \
               --basename <NAME>         Optional filename stem for exported files"
        );
        return Some(0);
    }

    let mut period_str = "24h".to_string();
    let mut out_dir = PathBuf::from(".");
    let mut interface_filter: Option<String> = None;
    let mut basename: Option<String> = None;

    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--period" if i + 1 < args.len() => {
                period_str = args[i + 1].clone();
                i += 2;
            }
            "--out" if i + 1 < args.len() => {
                out_dir = PathBuf::from(&args[i + 1]);
                i += 2;
            }
            "--interface" if i + 1 < args.len() => {
                interface_filter = Some(args[i + 1].clone());
                i += 2;
            }
            "--basename" if i + 1 < args.len() => {
                basename = Some(args[i + 1].clone());
                i += 2;
            }
            _ => {
                i += 1;
            }
        }
    }

    let Some(period) = TimelinePeriod::from_cli(&period_str) else {
        eprintln!("Error: unrecognized --period '{period_str}'");
        return Some(2);
    };

    let db = match Database::open_default() {
        Ok(d) => d,
        Err(e) => {
            eprintln!("Error opening database: {e}");
            return Some(1);
        }
    };

    match export_bundle(
        &db,
        period,
        session_start_ts,
        boot_ts,
        interface_filter.as_deref(),
        &out_dir,
        basename.as_deref(),
    ) {
        Ok(res) => {
            println!(
                "Export complete ({} time-series rows):\n  Summary CSV:  {}\n  Summary JSON: {}\n  Raw CSV:      {}",
                res.row_count,
                res.summary_csv.display(),
                res.summary_json.display(),
                res.raw_csv.display()
            );
            Some(0)
        }
        Err(e) => {
            eprintln!("Export failed: {e}");
            Some(1)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_csv_formula_injection_sanitizer() {
        assert_eq!(sanitize_csv_cell("=CMD|' /C calc'!A0"), "'=CMD|' /C calc'!A0");
        assert_eq!(sanitize_csv_cell("+SUM(A1:A2)"), "'+SUM(A1:A2)");
        assert_eq!(sanitize_csv_cell("@IMPORT"), "'@IMPORT");
        assert_eq!(sanitize_csv_cell("-42.5"), "-42.5");
        assert_eq!(sanitize_csv_cell("-BAD"), "'-BAD");
    }
}
