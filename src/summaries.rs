//! Statistical distribution calculations (`exact` raw tier vs `rollup` minute/hour tier)
//! reverse-engineered from `netspeedtray.utils.summaries`.

use crate::constants::RAW_RETENTION_SECONDS;
use crate::database::{Database, HardwareSample, SpeedSample};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StatDistribution {
    pub avg: f64,
    pub max: f64,
    pub min: Option<f64>,
    pub p50: Option<f64>,
    pub p95: Option<f64>,
    pub p99: Option<f64>,
    pub stddev: Option<f64>,
    pub sample_count: i64,
    pub total: Option<f64>,
    pub tier: String, // "exact" or "rollup"
}

impl Default for StatDistribution {
    fn default() -> Self {
        Self {
            avg: 0.0,
            max: 0.0,
            min: None,
            p50: None,
            p95: None,
            p99: None,
            stddev: None,
            sample_count: 0,
            total: None,
            tier: "exact".to_string(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct PeriodStatistics {
    pub period_key: String,
    pub start_ts: i64,
    pub end_ts: i64,
    pub tier: String,
    pub download: StatDistribution,
    pub upload: StatDistribution,
    pub cpu: StatDistribution,
    pub gpu: StatDistribution,
    pub ram: StatDistribution,
    pub vram: StatDistribution,
    pub latency_gw: StatDistribution,
    pub latency_anchor: StatDistribution,
    pub outage_count: i64,
}

/// Computes exact distribution metrics (`min`, `avg`, `max`, `p50`, `p95`, `p99`, `stddev`)
/// from 1-second raw samples (`netspeedtray.utils.summaries.compute_raw_distribution`).
pub fn compute_raw_distribution(values: &[f64], include_total: bool) -> StatDistribution {
    let clean: Vec<f64> = values
        .iter()
        .copied()
        .filter(|v| v.is_finite() && *v >= 0.0)
        .collect();
    if clean.is_empty() {
        return StatDistribution {
            total: if include_total { Some(0.0) } else { None },
            tier: "exact".to_string(),
            ..Default::default()
        };
    }

    let n = clean.len() as f64;
    let sum: f64 = clean.iter().sum();
    let avg = sum / n;

    let mut sorted = clean;
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));

    let min = sorted[0];
    let max = *sorted.last().unwrap_or(&0.0);
    let p50 = linear_percentile(&sorted, 50.0);
    let p95 = linear_percentile(&sorted, 95.0);
    let p99 = linear_percentile(&sorted, 99.0);

    let variance = sorted.iter().map(|v| (v - avg).powi(2)).sum::<f64>() / n;
    let stddev = variance.sqrt();

    StatDistribution {
        avg,
        max,
        min: Some(min),
        p50: Some(p50),
        p95: Some(p95),
        p99: Some(p99),
        stddev: Some(stddev),
        sample_count: sorted.len() as i64,
        total: if include_total { Some(sum) } else { None },
        tier: "exact".to_string(),
    }
}

/// Computes rollup distribution metrics (`avg`, `max`, `sample_count`, optional `total`)
/// when the queried range spans minute/hour rollup tiers (`> 24h`).
/// `min`, `p50`, `p95`, `p99`, and `stddev` are intentionally `None` to avoid statistical dishonesty.
pub fn compute_rollup_distribution(
    buckets: &[(f64, f64, i64)],
    include_total: bool,
) -> StatDistribution {
    if buckets.is_empty() {
        return StatDistribution {
            total: if include_total { Some(0.0) } else { None },
            tier: "rollup".to_string(),
            ..Default::default()
        };
    }

    let mut weighted_sum = 0.0;
    let mut peak = 0.0_f64;
    let mut total_samples = 0i64;
    for &(avg, max_val, count) in buckets {
        if !avg.is_finite() || count <= 0 {
            continue;
        }
        weighted_sum += avg * (count as f64);
        peak = peak.max(max_val);
        total_samples += count;
    }

    let avg = if total_samples > 0 {
        weighted_sum / (total_samples as f64)
    } else {
        0.0
    };

    StatDistribution {
        avg,
        max: peak,
        min: None,
        p50: None,
        p95: None,
        p99: None,
        stddev: None,
        sample_count: total_samples,
        total: if include_total {
            Some(weighted_sum)
        } else {
            None
        },
        tier: "rollup".to_string(),
    }
}

/// Computes full `PeriodStatistics` for a given time range `[start_ts, end_ts]` and optional NIC filter.
pub fn compute_period_statistics(
    db: &Database,
    period_key: &str,
    start_ts: i64,
    end_ts: i64,
    interface_name: Option<&str>,
) -> PeriodStatistics {
    let span = (end_ts - start_ts).max(0);
    let is_exact_tier = start_ts > 0 && span <= RAW_RETENTION_SECONDS;

    let speed_samples: Vec<SpeedSample> =
        db.get_speed_history(start_ts, end_ts, interface_name, 0, is_exact_tier);

    let (download, upload, tier_str) = if is_exact_tier
        && speed_samples.iter().all(|s| s.tier_seconds == 1)
    {
        let downs: Vec<f64> = speed_samples.iter().map(|s| s.download_avg).collect();
        let ups: Vec<f64> = speed_samples.iter().map(|s| s.upload_avg).collect();
        (
            compute_raw_distribution(&downs, true),
            compute_raw_distribution(&ups, true),
            "exact".to_string(),
        )
    } else {
        let down_buckets: Vec<(f64, f64, i64)> = speed_samples
            .iter()
            .map(|s| (s.download_avg, s.download_max, s.sample_count))
            .collect();
        let up_buckets: Vec<(f64, f64, i64)> = speed_samples
            .iter()
            .map(|s| (s.upload_avg, s.upload_max, s.sample_count))
            .collect();
        (
            compute_rollup_distribution(&down_buckets, true),
            compute_rollup_distribution(&up_buckets, true),
            "rollup".to_string(),
        )
    };

    let hw_dist = |stat_type: &str| -> StatDistribution {
        let samples: Vec<HardwareSample> = db.get_hardware_history(stat_type, start_ts, end_ts, 0);
        if is_exact_tier && samples.iter().all(|s| s.tier_seconds == 1) {
            let vals: Vec<f64> = samples.iter().map(|s| s.avg_value).collect();
            compute_raw_distribution(&vals, false)
        } else {
            let buckets: Vec<(f64, f64, i64)> = samples
                .iter()
                .map(|s| (s.avg_value, s.max_value, s.sample_count))
                .collect();
            compute_rollup_distribution(&buckets, false)
        }
    };

    let cpu = hw_dist("cpu_util");
    let gpu = hw_dist("gpu_util");
    let ram = hw_dist("ram_util");
    let vram = hw_dist("vram_util");
    let latency_gw = hw_dist("latency_gw");
    let latency_anchor = hw_dist("latency_anchor");

    // Outage count: sum of `latency_gw_timeout` samples
    let timeout_samples = db.get_hardware_history("latency_gw_timeout", start_ts, end_ts, 0);
    let outage_count: i64 = timeout_samples
        .iter()
        .map(|s| (s.avg_value * s.sample_count as f64).round() as i64)
        .sum();

    PeriodStatistics {
        period_key: period_key.to_string(),
        start_ts,
        end_ts,
        tier: tier_str,
        download,
        upload,
        cpu,
        gpu,
        ram,
        vram,
        latency_gw,
        latency_anchor,
        outage_count,
    }
}

/// Linear interpolation percentile matching `numpy.percentile(..., method="linear")`.
fn linear_percentile(sorted: &[f64], pct: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    if sorted.len() == 1 {
        return sorted[0];
    }
    let pos = (pct.clamp(0.0, 100.0) / 100.0) * ((sorted.len() - 1) as f64);
    let lower = pos.floor() as usize;
    let upper = pos.ceil() as usize;
    if lower == upper {
        sorted[lower]
    } else {
        let weight = pos - (lower as f64);
        sorted[lower] * (1.0 - weight) + sorted[upper] * weight
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_raw_and_rollup_distributions() {
        let raw = vec![10.0, 20.0, 30.0, 40.0, 50.0];
        let dist = compute_raw_distribution(&raw, true);
        assert_eq!(dist.tier, "exact");
        assert!((dist.avg - 30.0).abs() < 1e-6);
        assert_eq!(dist.min, Some(10.0));
        assert_eq!(dist.max, 50.0);
        assert_eq!(dist.p50, Some(30.0));
        assert_eq!(dist.total, Some(150.0));

        let rollup = vec![(10.0, 25.0, 60), (20.0, 45.0, 60)];
        let rdist = compute_rollup_distribution(&rollup, true);
        assert_eq!(rdist.tier, "rollup");
        assert!((rdist.avg - 15.0).abs() < 1e-6);
        assert_eq!(rdist.max, 45.0);
        assert_eq!(rdist.min, None);
        assert_eq!(rdist.p95, None);
        assert_eq!(rdist.total, Some(1800.0));
    }
}
