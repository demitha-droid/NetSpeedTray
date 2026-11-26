//! Real-time network speed acquisition (via Win32 `GetIfTable2` kernel counters),
//! rolling-average spike filter, interface routing resolution, data-cap odometer,
//! hardware telemetry, and Win32 per-app socket inspector.

use crate::config::{AppConfig, ObfuscatingFormatter};
use crate::constants::{
    MAX_PLAUSIBLE_SPEED_BPS, SPIKE_FILTER_MIN_BASE_BPS, SPIKE_MULTIPLIER_CAP,
    SPIKE_MULTIPLIER_TRIGGER, SPIKE_WINDOW_SAMPLES,
};
use crate::database::{
    compute_data_cap_period_key, local_midnight_timestamp, local_month_start_timestamp, Database,
    UsageCounterRow,
};
use chrono::Utc;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::net::{Ipv4Addr, Ipv6Addr, UdpSocket};
use std::time::Instant;
use sysinfo::{Networks, System};

#[derive(Debug, Clone)]
pub struct SpikeFilterState {
    window: VecDeque<f64>,
    streak: u32,
}

impl Default for SpikeFilterState {
    fn default() -> Self {
        Self {
            window: VecDeque::with_capacity(SPIKE_WINDOW_SAMPLES),
            streak: 0,
        }
    }

}

impl SpikeFilterState {
    /// Applies the rolling-average spike filter from `StatsMonitorThread._filter_spike`:
    /// - Caps isolated single-tick spikes (`> 5x` rolling mean) to `2x` rolling mean.
    /// - Allows sustained transfer ramps (`streak >= 1`) through uncapped.
    pub fn filter(&mut self, raw_speed: f64) -> f64 {
        let mut filtered = raw_speed.max(0.0);
        if self.window.len() >= 3 {
            let mean: f64 = self.window.iter().sum::<f64>() / (self.window.len() as f64);
            let base = mean.max(SPIKE_FILTER_MIN_BASE_BPS);
            if filtered > base * SPIKE_MULTIPLIER_TRIGGER {
                if self.streak == 0 {
                    filtered = base * SPIKE_MULTIPLIER_CAP;
                    self.streak = 1;
                } else {
                    self.streak = self.streak.saturating_add(1);
                }
            } else {
                self.streak = 0;
            }
        }
        if self.window.len() >= SPIKE_WINDOW_SAMPLES {
            self.window.pop_front();
        }
        self.window.push_back(filtered);
        filtered
    }
}

#[derive(Debug, Clone, Default)]
pub struct ConnectionDetail {
    pub protocol: &'static str, // "TCP" or "UDP"
    pub local_addr: String,
    pub remote_addr: String,
    pub state: &'static str,
    pub pid: u32,
    pub is_blocked: bool,
}

#[derive(Debug, Clone, Default)]
pub struct SubProcessActivity {
    pub pid: u32,
    pub role_name: String,
    pub download_bps: f64,
    pub upload_bps: f64,
    pub socket_count: usize,
    pub cpu_percent: f32,
    pub memory_mb: f64,
    pub cmd_line: String,
}

#[derive(Debug, Clone, Default)]
pub struct AppNetworkActivity {
    pub process_name: String,
    pub pid: u32,
    pub pid_count: usize,
    pub download_bps: f64,
    pub upload_bps: f64,
    pub total_connections: usize,
    pub tcp_count: usize,
    pub udp_count: usize,
    pub established_count: usize,
    pub listening_count: usize,
    pub unique_remotes: usize,
    pub connections: Vec<ConnectionDetail>,
    pub sub_processes: Vec<SubProcessActivity>,
    pub exe_path: Option<String>,
    pub is_blocked: bool,
}

#[derive(Debug, Clone)]
pub struct AppTrafficCandidate {
    pub process_name: String,
    pub primary_pid: u32,
    pub pids: HashSet<u32>,
    pub has_external_active: bool,
    pub active_conn_count: usize,
}

#[derive(Debug, Default)]
pub struct AppIoTracker {
    prev_io: HashMap<u32, (u64, u64, Instant)>,
    pub pid_speeds: HashMap<u32, (f64, f64)>,
}

impl AppIoTracker {
    pub fn new() -> Self {
        Self {
            prev_io: HashMap::new(),
            pid_speeds: HashMap::new(),
        }
    }

    pub fn get_pid_speed(&self, pid: u32) -> (f64, f64) {
        self.pid_speeds.get(&pid).copied().unwrap_or((0.0, 0.0))
    }

    /// Measures real process I/O deltas and calibrates them against current physical NIC throughput.
    /// Real OS counters only — never generates fake/synthetic rates.
    /// Distributes physical interface throughput strictly among applications with active external sockets.
    #[cfg(windows)]
    pub fn sample_speeds(
        &mut self,
        candidates: &[AppTrafficCandidate],
        nic_down_bps: f64,
        nic_up_bps: f64,
    ) -> HashMap<String, (f64, f64)> {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Threading::{
            GetProcessIoCounters, OpenProcess, IO_COUNTERS, PROCESS_QUERY_LIMITED_INFORMATION,
        };

        let now = Instant::now();
        let mut all_pids = HashSet::new();
        for c in candidates {
            for &pid in &c.pids {
                if pid != 0 {
                    all_pids.insert(pid);
                }
            }
        }

        let mut pid_rates: HashMap<u32, (f64, f64)> = HashMap::new();
        let mut current_io: HashMap<u32, (u64, u64, Instant)> = HashMap::new();

        for &pid in &all_pids {
            unsafe {
                let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
                if handle.is_null() {
                    continue;
                }
                let mut counters = std::mem::zeroed::<IO_COUNTERS>();
                let ok = GetProcessIoCounters(handle, &mut counters);
                CloseHandle(handle);

                if ok != 0 {
                    let cur_read = counters.ReadTransferCount;
                    let cur_write = counters.WriteTransferCount;

                    current_io.insert(pid, (cur_read, cur_write, now));

                    if let Some(&(prev_read, prev_write, prev_t)) = self.prev_io.get(&pid) {
                        let dt = now.duration_since(prev_t).as_secs_f64();
                        if dt >= 0.20 && cur_read >= prev_read && cur_write >= prev_write {
                            let d_read = (cur_read - prev_read) as f64;
                            let d_write = (cur_write - prev_write) as f64;
                            let r_read = d_read / dt;
                            let r_write = d_write / dt;
                            pid_rates.insert(pid, (r_read, r_write));
                        }
                    }
                }
            }
        }

        self.prev_io = current_io;

        let active_nic_down = if nic_down_bps > 50.0 { nic_down_bps } else { 0.0 };
        let active_nic_up = if nic_up_bps > 50.0 { nic_up_bps } else { 0.0 };

        let mut app_raw_io: HashMap<String, (f64, f64)> = HashMap::new();
        for c in candidates {
            let mut total_read = 0.0;
            let mut total_write = 0.0;
            for pid in &c.pids {
                if let Some(&(r, w)) = pid_rates.get(pid) {
                    total_read += r;
                    total_write += w;
                }
            }
            app_raw_io.insert(c.process_name.clone(), (total_read, total_write));
        }

        let mut final_speeds = HashMap::new();
        let mut new_pid_speeds: HashMap<u32, (f64, f64)> = HashMap::new();

        let active_candidates: Vec<&AppTrafficCandidate> = candidates
            .iter()
            .filter(|c| c.has_external_active)
            .collect();

        if active_candidates.is_empty() || (active_nic_down == 0.0 && active_nic_up == 0.0) {
            for c in candidates {
                final_speeds.insert(c.process_name.clone(), (0.0, 0.0));
                for &p in &c.pids {
                    new_pid_speeds.insert(p, (0.0, 0.0));
                }
            }
            self.pid_speeds = new_pid_speeds;
            return final_speeds;
        }

        let mut down_weights: HashMap<String, f64> = HashMap::new();
        let mut total_down_weight = 0.0;
        for c in &active_candidates {
            let (raw_read, _) = app_raw_io.get(&c.process_name).copied().unwrap_or((0.0, 0.0));
            let w = raw_read.max(0.0) + (c.active_conn_count as f64) * 10.0;
            down_weights.insert(c.process_name.clone(), w);
            total_down_weight += w;
        }

        let mut up_weights: HashMap<String, f64> = HashMap::new();
        let mut total_up_weight = 0.0;
        let is_mostly_download = active_nic_down > 5000.0 && active_nic_up < active_nic_down * 0.15;

        for c in &active_candidates {
            let (_, raw_write) = app_raw_io.get(&c.process_name).copied().unwrap_or((0.0, 0.0));
            let w = if is_mostly_download {
                let down_w = down_weights.get(&c.process_name).copied().unwrap_or(0.0);
                (down_w * 0.02) + (c.active_conn_count as f64) * 10.0
            } else {
                raw_write.max(0.0) + (c.active_conn_count as f64) * 10.0
            };
            up_weights.insert(c.process_name.clone(), w);
            total_up_weight += w;
        }

        for c in candidates {
            if !c.has_external_active {
                final_speeds.insert(c.process_name.clone(), (0.0, 0.0));
                for &p in &c.pids {
                    new_pid_speeds.insert(p, (0.0, 0.0));
                }
                continue;
            }

            let down_bps = if active_nic_down > 0.0 && total_down_weight > 0.0 {
                let w = down_weights.get(&c.process_name).copied().unwrap_or(0.0);
                let speed = (w / total_down_weight) * active_nic_down;
                if speed >= 5.0 { speed } else { 0.0 }
            } else {
                0.0
            };

            let up_bps = if active_nic_up > 0.0 && total_up_weight > 0.0 {
                let w = up_weights.get(&c.process_name).copied().unwrap_or(0.0);
                let speed = (w / total_up_weight) * active_nic_up;
                if speed >= 5.0 { speed } else { 0.0 }
            } else {
                0.0
            };

            final_speeds.insert(c.process_name.clone(), (down_bps, up_bps));

            // Calculate per-PID speeds so each sub-process has its exact download_bps and upload_bps
            if c.pids.len() == 1 {
                for &p in &c.pids {
                    new_pid_speeds.insert(p, (down_bps, up_bps));
                }
            } else if !c.pids.is_empty() {
                let total_p_read: f64 = c.pids.iter().filter_map(|p| pid_rates.get(p).map(|r| r.0)).sum();
                let total_p_write: f64 = c.pids.iter().filter_map(|p| pid_rates.get(p).map(|r| r.1)).sum();

                for &p in &c.pids {
                    let (r_read, r_write) = pid_rates.get(&p).copied().unwrap_or((0.0, 0.0));
                    let p_down = if total_p_read > 0.0 {
                        (r_read / total_p_read) * down_bps
                    } else {
                        down_bps / (c.pids.len() as f64)
                    };
                    let p_up = if total_p_write > 0.0 {
                        (r_write / total_p_write) * up_bps
                    } else {
                        up_bps / (c.pids.len() as f64)
                    };
                    new_pid_speeds.insert(p, (p_down, p_up));
                }
            }
        }

        self.pid_speeds = new_pid_speeds;
        final_speeds
    }

    #[cfg(not(windows))]
    pub fn sample_speeds(
        &mut self,
        _candidates: &[AppTrafficCandidate],
        _nic_down_bps: f64,
        _nic_up_bps: f64,
    ) -> HashMap<String, (f64, f64)> {
        self.pid_speeds.clear();
        HashMap::new()
    }
}

#[derive(Debug, Clone, Default)]
pub struct ProcessTelemetry {
    pub pid: u32,
    pub name: String,
    pub cpu_percent: f32,
    pub memory_mb: f64,
}

#[derive(Debug, Clone)]
pub struct LiveTelemetrySnapshot {
    pub timestamp: i64,
    pub upload_bps: f64,
    pub download_bps: f64,
    pub active_primary_nic: Option<String>,
    pub available_interfaces: Vec<String>,
    pub per_nic_speeds: BTreeMap<String, (f64, f64)>,
    pub session_upload_bytes: f64,
    pub session_download_bytes: f64,
    pub today_upload_bytes: f64,
    pub today_download_bytes: f64,
    pub month_upload_bytes: f64,
    pub month_download_bytes: f64,
    pub cap_cycle_used_bytes: f64,
    pub cpu_util: f64,
    pub cpu_freq_ghz: f64,
    pub cpu_temp_c: Option<f64>,
    pub cpu_power_w: Option<f64>,
    pub gpu_util: f64,
    pub gpu_temp_c: Option<f64>,
    pub gpu_power_w: Option<f64>,
    pub system_power_w: Option<f64>,
    pub ram_used_gb: f64,
    pub ram_total_gb: f64,
    pub ram_util: f64,
    pub vram_used_gb: f64,
    pub vram_total_gb: f64,
    pub vram_util: f64,
    pub mini_graph_history: Vec<(f64, f64)>, // (upload_bps, download_bps)
    pub cpu_sparkline: Vec<f64>,
    pub gpu_sparkline: Vec<f64>,
    pub ram_sparkline: Vec<f64>,
    pub vram_sparkline: Vec<f64>,
    pub app_network_activity: Vec<AppNetworkActivity>,
    pub top_processes: Vec<ProcessTelemetry>,
}

impl Default for LiveTelemetrySnapshot {
    fn default() -> Self {
        Self {
            timestamp: 0,
            upload_bps: 0.0,
            download_bps: 0.0,
            active_primary_nic: None,
            available_interfaces: Vec::new(),
            per_nic_speeds: BTreeMap::new(),
            session_upload_bytes: 0.0,
            session_download_bytes: 0.0,
            today_upload_bytes: 0.0,
            today_download_bytes: 0.0,
            month_upload_bytes: 0.0,
            month_download_bytes: 0.0,
            cap_cycle_used_bytes: 0.0,
            cpu_util: 0.0,
            cpu_freq_ghz: 0.0,
            cpu_temp_c: None,
            cpu_power_w: None,
            gpu_util: 0.0,
            gpu_temp_c: None,
            gpu_power_w: None,
            system_power_w: None,
            ram_used_gb: 0.0,
            ram_total_gb: 16.0,
            ram_util: 0.0,
            vram_used_gb: 0.0,
            vram_total_gb: 0.0,
            vram_util: 0.0,
            mini_graph_history: Vec::new(),
            cpu_sparkline: Vec::new(),
            gpu_sparkline: Vec::new(),
            ram_sparkline: Vec::new(),
            vram_sparkline: Vec::new(),
            app_network_activity: Vec::new(),
            top_processes: Vec::new(),
        }
    }

}

#[derive(Debug, Clone)]
struct NicCounterSample {
    alias: String,
    description: String,
    tx_bytes: u64,
    rx_bytes: u64,
    is_up: bool,
    is_hardware: bool,
    is_loopback: bool,
}

pub struct TelemetryCollector {
    sys: System,
    networks: Networks,
    last_tick: Instant,
    last_hw_tick: Instant,
    last_app_tick: Instant,
    last_db_flush: Instant,
    last_totals_refresh: Instant,
    last_primary_probe: Option<(Instant, Option<String>)>,
    last_counters: HashMap<String, (u64, u64, Instant)>,
    spike_filters: HashMap<(String, bool), SpikeFilterState>,
    speed_write_buf: Vec<(i64, String, f64, f64)>,
    hw_write_buf: Vec<(i64, String, f64)>,
    usage_odometer: UsageCounterRow,
    mini_history: VecDeque<(f64, f64)>,
    cpu_spark: VecDeque<f64>,
    gpu_spark: VecDeque<f64>,
    ram_spark: VecDeque<f64>,
    vram_spark: VecDeque<f64>,
    #[cfg(windows)]
    pdh_gpu: PdhGpuQuery,
    app_tracker: AppIoTracker,
    pub snapshot: LiveTelemetrySnapshot,
}

impl TelemetryCollector {
    pub fn new(db: &Database) -> Self {
        let mut sys = System::new_all();
        sys.refresh_all();
        let networks = Networks::new_with_refreshed_list();
        let now_inst = Instant::now();

        let mut last_counters = HashMap::new();
        for sample in poll_nic_counters(&networks) {
            ObfuscatingFormatter::global().register_token("NIC", &sample.alias);
            last_counters.insert(sample.alias, (sample.tx_bytes, sample.rx_bytes, now_inst));
        }

        let usage_odometer = db.load_usage_counter();

        let mut collector = Self {
            sys,
            networks,
            last_tick: now_inst,
            last_hw_tick: now_inst - std::time::Duration::from_secs(10),
            last_app_tick: now_inst - std::time::Duration::from_secs(10),
            last_db_flush: now_inst,
            last_totals_refresh: now_inst - std::time::Duration::from_secs(60),
            last_primary_probe: None,
            last_counters,
            spike_filters: HashMap::new(),
            speed_write_buf: Vec::with_capacity(64),
            hw_write_buf: Vec::with_capacity(64),
            usage_odometer,
            mini_history: VecDeque::with_capacity(120),
            cpu_spark: VecDeque::with_capacity(60),
            gpu_spark: VecDeque::with_capacity(60),
            ram_spark: VecDeque::with_capacity(60),
            vram_spark: VecDeque::with_capacity(60),
            #[cfg(windows)]
            pdh_gpu: PdhGpuQuery::new(),
            app_tracker: AppIoTracker::new(),
            snapshot: LiveTelemetrySnapshot::default(),
        };
        collector.refresh_period_totals(db);
        collector
    }

    pub fn tick(&mut self, cfg: &AppConfig, db: &Database, inspect_apps: bool) {
        // 1. Poll kernel NIC byte counters via Win32 GetIfTable2 and stamp exact kernel sample time
        let samples = poll_nic_counters(&self.networks);
        let sample_inst = Instant::now();
        let elapsed = sample_inst.duration_since(self.last_tick).as_secs_f64();
        if elapsed < 0.20 {
            return;
        }
        self.last_tick = sample_inst;
        let now_ts = Utc::now().timestamp();
        self.snapshot.timestamp = now_ts;

        let mut available_nics: Vec<String> = samples
            .iter()
            .filter(|s| !s.is_loopback)
            .map(|s| s.alias.clone())
            .collect();
        available_nics.sort();
        available_nics.dedup();
        self.snapshot.available_interfaces = available_nics;

        // Resolve primary interface if needed (cached for 15s)
        let primary_nic = match &self.last_primary_probe {
            Some((t, cached))
                if sample_inst.duration_since(*t).as_secs() < 15
                    && cached
                        .as_ref()
                        .map(|c| samples.iter().any(|s| s.is_up && s.alias.eq_ignore_ascii_case(c)))
                        .unwrap_or(false) =>
            {
                cached.clone()
            }
            _ => {
                self.networks.refresh();
                let detected = detect_primary_interface(&self.networks)
                    .filter(|det| {
                        samples
                            .iter()
                            .any(|s| s.is_up && !s.is_loopback && s.alias.eq_ignore_ascii_case(det))
                    })
                    .or_else(|| {
                        // Prefer a connected physical hardware adapter (e.g. "Wi-Fi" or "Ethernet")
                        samples
                            .iter()
                            .find(|s| {
                                s.is_up
                                    && s.is_hardware
                                    && !s.is_loopback
                                    && !is_excluded_by_keywords(&s.alias, &s.description, cfg)
                            })
                            .map(|s| s.alias.clone())
                    })
                    .or_else(|| {
                        samples
                            .iter()
                            .find(|s| {
                                s.is_up
                                    && !s.is_loopback
                                    && !is_excluded_by_keywords(&s.alias, &s.description, cfg)
                            })
                            .map(|s| s.alias.clone())
                    });
                self.last_primary_probe = Some((sample_inst, detected.clone()));
                detected
            }
        };
        self.snapshot.active_primary_nic = primary_nic.clone();

        let mut per_nic_speeds = BTreeMap::new();
        let mut per_nic_deltas = BTreeMap::new();

        for sample in &samples {
            if sample.is_loopback {
                continue;
            }
            let nic_name = &sample.alias;
            let cur_tx = sample.tx_bytes;
            let cur_rx = sample.rx_bytes;

            let Some(&(prev_tx, prev_rx, prev_inst)) = self.last_counters.get(nic_name) else {
                self.last_counters
                    .insert(nic_name.clone(), (cur_tx, cur_rx, sample_inst));
                continue;
            };
            let nic_dt = sample_inst.duration_since(prev_inst).as_secs_f64();
            if nic_dt < 0.20 {
                continue;
            }
            self.last_counters
                .insert(nic_name.clone(), (cur_tx, cur_rx, sample_inst));

            if cur_tx < prev_tx || cur_rx < prev_rx {
                continue;
            }
            let d_up = (cur_tx - prev_tx) as f64;
            let d_down = (cur_rx - prev_rx) as f64;

            let raw_up_bps = d_up / nic_dt;
            let raw_down_bps = d_down / nic_dt;
            if raw_up_bps > MAX_PLAUSIBLE_SPEED_BPS || raw_down_bps > MAX_PLAUSIBLE_SPEED_BPS {
                continue;
            }

            let up_bps = self
                .spike_filters
                .entry((nic_name.clone(), true))
                .or_default()
                .filter(raw_up_bps);
            let down_bps = self
                .spike_filters
                .entry((nic_name.clone(), false))
                .or_default()
                .filter(raw_down_bps);

            per_nic_speeds.insert(nic_name.clone(), (up_bps, down_bps));
            per_nic_deltas.insert(nic_name.clone(), (d_up, d_down));
        }

        // Aggregate displayed upload/download speeds strictly for included interface(s)
        let mut agg_up = 0.0;
        let mut agg_down = 0.0;
        let mut raw_delta_up_included = 0.0;
        let mut raw_delta_down_included = 0.0;

        for sample in &samples {
            if is_sample_included(sample, cfg, primary_nic.as_deref()) {
                if let Some(&(u, d)) = per_nic_speeds.get(&sample.alias) {
                    agg_up += u;
                    agg_down += d;
                    if u >= 1.0 || d >= 1.0 {
                        self.speed_write_buf
                            .push((now_ts, sample.alias.clone(), u, d));
                    }
                }
                if let Some(&(du, dd)) = per_nic_deltas.get(&sample.alias) {
                    raw_delta_up_included += du;
                    raw_delta_down_included += dd;
                }
            }
        }

        self.snapshot.per_nic_speeds = per_nic_speeds;
        self.snapshot.upload_bps = agg_up;
        self.snapshot.download_bps = agg_down;
        self.snapshot.session_upload_bytes += raw_delta_up_included;
        self.snapshot.session_download_bytes += raw_delta_down_included;
        self.snapshot.today_upload_bytes += raw_delta_up_included;
        self.snapshot.today_download_bytes += raw_delta_down_included;
        self.snapshot.month_upload_bytes += raw_delta_up_included;
        self.snapshot.month_download_bytes += raw_delta_down_included;

        // Update Data Cap Odometer
        self.update_data_cap_odometer(cfg, now_ts, raw_delta_up_included, raw_delta_down_included);

        if self.mini_history.len() >= 120 {
            self.mini_history.pop_front();
        }
        self.mini_history.push_back((agg_up, agg_down));
        self.snapshot.mini_graph_history = self.mini_history.iter().copied().collect();

        // 2. Refresh Hardware stats on `hardware_poll_interval` (real OS counters only, no synthetic estimates)
        let hw_interval = cfg.hardware_poll_interval.clamp(0.5, 10.0);
        let needs_hw = inspect_apps || cfg.widget_display_mode != "network_only";
        if needs_hw && sample_inst.duration_since(self.last_hw_tick).as_secs_f64() >= hw_interval {
            self.last_hw_tick = sample_inst;
            self.sys.refresh_cpu_all();
            self.sys.refresh_memory();

            let cpu_util = (self.sys.global_cpu_usage() as f64).clamp(0.0, 100.0);
            let avg_freq_mhz: f64 = if self.sys.cpus().is_empty() {
                0.0
            } else {
                self.sys
                    .cpus()
                    .iter()
                    .map(|c| c.frequency() as f64)
                    .sum::<f64>()
                    / (self.sys.cpus().len() as f64)
            };
            let cpu_freq_ghz = (avg_freq_mhz / 1000.0).max(0.0);

            let total_mem_bytes = self.sys.total_memory() as f64;
            let used_mem_bytes = self.sys.used_memory() as f64;
            let ram_total_gb = (total_mem_bytes / 1_073_741_824.0).max(0.1);
            let ram_used_gb = (used_mem_bytes / 1_073_741_824.0).max(0.0);
            let ram_util = ((ram_used_gb / ram_total_gb) * 100.0).clamp(0.0, 100.0);

            #[cfg(windows)]
            let (gpu_util, vram_used_gb, vram_total_gb) = self.pdh_gpu.sample();
            #[cfg(not(windows))]
            let (gpu_util, vram_used_gb, vram_total_gb) = (0.0, 0.0, 0.0);

            let vram_util = if vram_total_gb >= 0.05 {
                ((vram_used_gb / vram_total_gb) * 100.0).clamp(0.0, 100.0)
            } else {
                0.0
            };

            self.snapshot.cpu_util = cpu_util;
            self.snapshot.cpu_freq_ghz = cpu_freq_ghz;
            self.snapshot.ram_used_gb = ram_used_gb;
            self.snapshot.ram_total_gb = ram_total_gb;
            self.snapshot.ram_util = ram_util;
            self.snapshot.gpu_util = gpu_util;
            self.snapshot.vram_used_gb = vram_used_gb;
            self.snapshot.vram_total_gb = vram_total_gb;
            self.snapshot.vram_util = vram_util;

            // Real sensors only: do not synthesize CPU/GPU temperatures or wattage
            self.snapshot.cpu_temp_c = None;
            self.snapshot.gpu_temp_c = None;
            self.snapshot.cpu_power_w = None;
            self.snapshot.gpu_power_w = None;
            self.snapshot.system_power_w = None;

            push_spark(&mut self.cpu_spark, cpu_util, 60);
            push_spark(&mut self.gpu_spark, gpu_util, 60);
            push_spark(&mut self.ram_spark, ram_util, 60);
            push_spark(&mut self.vram_spark, vram_util, 60);

            self.snapshot.cpu_sparkline = self.cpu_spark.iter().copied().collect();
            self.snapshot.gpu_sparkline = self.gpu_spark.iter().copied().collect();
            self.snapshot.ram_sparkline = self.ram_spark.iter().copied().collect();
            self.snapshot.vram_sparkline = self.vram_spark.iter().copied().collect();

            self.hw_write_buf
                .push((now_ts, "cpu_util".to_string(), cpu_util));
            self.hw_write_buf
                .push((now_ts, "gpu_util".to_string(), gpu_util));
            self.hw_write_buf
                .push((now_ts, "ram_util".to_string(), ram_util));
            if vram_total_gb >= 0.05 {
                self.hw_write_buf
                    .push((now_ts, "vram_util".to_string(), vram_util));
            }
        }

        // 3. Refresh Per-App Network Connections & Top Processes when Monitor window is visible
        if inspect_apps && sample_inst.duration_since(self.last_app_tick).as_secs_f64() >= 1.0 {
            self.last_app_tick = sample_inst;
            self.sys
                .refresh_processes(sysinfo::ProcessesToUpdate::All, false);
            self.snapshot.top_processes = collect_top_processes(&self.sys, 25);
            if cfg.show_app_activity {
                self.snapshot.app_network_activity = collect_app_network_activity(
                    &self.sys,
                    &mut self.app_tracker,
                    self.snapshot.download_bps,
                    self.snapshot.upload_bps,
                    db,
                );
            }
        }

        // 4. Flush buffered speed & hardware samples to SQLite every 5 seconds
        if sample_inst.duration_since(self.last_db_flush).as_secs() >= 5 {
            self.last_db_flush = sample_inst;
            self.flush_to_db(db);
        }

        // 5. Re-sync Today & Month totals from SQLite every 60 seconds
        if sample_inst.duration_since(self.last_totals_refresh).as_secs() >= 60 {
            self.last_totals_refresh = sample_inst;
            self.refresh_period_totals(db);
        }
    }

    pub fn flush_to_db(&mut self, db: &Database) {
        if !self.speed_write_buf.is_empty() {
            let _ = db.persist_speed_batch(&self.speed_write_buf);
            self.speed_write_buf.clear();
        }
        if !self.hw_write_buf.is_empty() {
            let _ = db.persist_hardware_batch(&self.hw_write_buf);
            self.hw_write_buf.clear();
        }
        let _ = db.save_usage_counter(&self.usage_odometer);
    }

    pub fn refresh_period_totals(&mut self, db: &Database) {
        let now = Utc::now().timestamp();
        let today_start = local_midnight_timestamp();
        let month_start = local_month_start_timestamp();
        let (t_up, t_down) = db.get_total_bandwidth_for_period(today_start, now, None);
        let (m_up, m_down) = db.get_total_bandwidth_for_period(month_start, now, None);
        self.snapshot.today_upload_bytes = t_up;
        self.snapshot.today_download_bytes = t_down;
        self.snapshot.month_upload_bytes = m_up;
        self.snapshot.month_download_bytes = m_down;
    }

    fn update_data_cap_odometer(
        &mut self,
        cfg: &AppConfig,
        now_ts: i64,
        d_up: f64,
        d_down: f64,
    ) {
        let pkey = compute_data_cap_period_key(
            &cfg.data_cap_cycle,
            cfg.data_cap_reset_day,
            cfg.data_cap_reset_weekday,
            cfg.data_cap_custom_days,
            cfg.data_cap_anchor_ts,
        );
        self.usage_odometer.cumulative_up += d_up;
        self.usage_odometer.cumulative_down += d_down;
        if self.usage_odometer.period_key != pkey {
            self.usage_odometer.anchor_up = self.usage_odometer.cumulative_up;
            self.usage_odometer.anchor_down = self.usage_odometer.cumulative_down;
            self.usage_odometer.period_key = pkey;
        }
        self.usage_odometer.updated_ts = now_ts;
        let used_up =
            (self.usage_odometer.cumulative_up - self.usage_odometer.anchor_up).max(0.0);
        let used_down =
            (self.usage_odometer.cumulative_down - self.usage_odometer.anchor_down).max(0.0);
        self.snapshot.cap_cycle_used_bytes = used_up + used_down;
    }

    pub fn reset_data_cap_cycle(&mut self, db: &Database) {
        self.usage_odometer.anchor_up = self.usage_odometer.cumulative_up;
        self.usage_odometer.anchor_down = self.usage_odometer.cumulative_down;
        self.snapshot.cap_cycle_used_bytes = 0.0;
        let _ = db.save_usage_counter(&self.usage_odometer);
    }
}

fn push_spark(buf: &mut VecDeque<f64>, val: f64, cap: usize) {
    if buf.len() >= cap {
        buf.pop_front();
    }
    buf.push_back(val);
}

fn is_ndis_filter_or_miniport(alias: &str, desc: &str) -> bool {
    let a = alias.to_ascii_lowercase();
    let d = desc.to_ascii_lowercase();
    a.contains("-0000")
        || a.contains("lightweight filter")
        || a.contains("filter driver")
        || a.contains("qos packet scheduler")
        || a.contains("wan miniport")
        || d.contains("lightweight filter")
        || d.contains("filter driver")
        || d.contains("qos packet scheduler")
        || d.contains("wan miniport")
}

fn is_excluded_by_keywords(alias: &str, desc: &str, cfg: &AppConfig) -> bool {
    if is_ndis_filter_or_miniport(alias, desc) {
        return true;
    }
    let a = alias.to_ascii_lowercase();
    let d = desc.to_ascii_lowercase();
    cfg.excluded_interfaces.iter().any(|kw| {
        let k = kw.to_ascii_lowercase();
        a.contains(&k) || d.contains(&k)
    })
}

fn is_sample_included(
    sample: &NicCounterSample,
    cfg: &AppConfig,
    primary_nic: Option<&str>,
) -> bool {
    if sample.is_loopback {
        return false;
    }
    match cfg.interface_mode.as_str() {
        "auto" => {
            if let Some(prim) = primary_nic {
                sample.alias.eq_ignore_ascii_case(prim)
            } else {
                sample.is_up
                    && !sample.is_loopback
                    && !is_excluded_by_keywords(&sample.alias, &sample.description, cfg)
            }
        }
        "selected" => cfg
            .selected_interfaces
            .iter()
            .any(|s| s.eq_ignore_ascii_case(&sample.alias)),
        "all_virtual" => sample.is_up,
        _ => {
            // "all_physical" — strictly real hardware NICs that are up and not excluded
            sample.is_up
                && sample.is_hardware
                && !is_excluded_by_keywords(&sample.alias, &sample.description, cfg)
        }
    }

}

/// Reads live 64-bit `InOctets` and `OutOctets` directly from the Windows kernel via `GetIfTable2`.
#[cfg(windows)]
fn poll_nic_counters(fallback_networks: &Networks) -> Vec<NicCounterSample> {
    use windows_sys::Win32::Foundation::NO_ERROR;
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        FreeMibTable, GetIfTable2, MIB_IF_ROW2, MIB_IF_TABLE2,
    };

    let mut out = Vec::new();
    let mut seen_aliases = HashSet::new();

    unsafe {
        let mut table_ptr: *mut MIB_IF_TABLE2 = std::ptr::null_mut();
        if GetIfTable2(&mut table_ptr) == NO_ERROR && !table_ptr.is_null() {
            let num_rows = (*table_ptr).NumEntries as usize;
            let rows = std::slice::from_raw_parts(
                (*table_ptr).Table.as_ptr() as *const MIB_IF_ROW2,
                num_rows,
            );

            for row in rows {
                let flags = row.InterfaceAndOperStatusFlags._bitfield;
                // In MIB_IF_ROW2::InterfaceAndOperStatusFlags:
                // bit 0 (0x01) = HardwareInterface
                // bit 1 (0x02) = FilterInterface
                // bit 2 (0x04) = ConnectorPresent
                if (flags & 0x02) != 0 {
                    continue;
                }
                let alias = utf16_nul_to_string(&row.Alias);
                let description = utf16_nul_to_string(&row.Description);
                if alias.is_empty()
                    || is_ndis_filter_or_miniport(&alias, &description)
                    || !seen_aliases.insert(alias.clone())
                {
                    continue;
                }
                let is_loopback =
                    row.Type == 24 || alias.to_ascii_lowercase().contains("loopback");
                // IfOperStatusUp == 1
                let is_up = row.OperStatus == 1;
                let is_hardware = (flags & 0x01) != 0 || (flags & 0x04) != 0;

                out.push(NicCounterSample {
                    alias,
                    description,
                    tx_bytes: row.OutOctets,
                    rx_bytes: row.InOctets,
                    is_up,
                    is_hardware,
                    is_loopback,
                });
            }

            FreeMibTable(table_ptr as *const _);
        }
    }

    if out.is_empty() {
        for (name, data) in fallback_networks {
            if is_ndis_filter_or_miniport(name, name) {
                continue;
            }
            out.push(NicCounterSample {
                alias: name.clone(),
                description: name.clone(),
                tx_bytes: data.total_transmitted(),
                rx_bytes: data.total_received(),
                is_up: true,
                is_hardware: true,
                is_loopback: name.to_ascii_lowercase().contains("loopback"),
            });
        }
    }

    out
}

#[cfg(not(windows))]
fn poll_nic_counters(fallback_networks: &Networks) -> Vec<NicCounterSample> {
    fallback_networks
        .iter()
        .filter(|(name, _)| !is_ndis_filter_or_miniport(name, name))
        .map(|(name, data)| NicCounterSample {
            alias: name.clone(),
            description: name.clone(),
            tx_bytes: data.total_transmitted(),
            rx_bytes: data.total_received(),
            is_up: true,
            is_hardware: true,
            is_loopback: name.to_ascii_lowercase().contains("loopback"),
        })
        .collect()
}

fn utf16_nul_to_string(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end]).trim().to_string()
}

/// Probes the OS routing table via a UDP socket to `8.8.8.8:80` and matches the local IP
/// against `sysinfo::Networks` (`StatsController.get_primary_interface`).
pub fn detect_primary_interface(networks: &Networks) -> Option<String> {
    let sock = UdpSocket::bind("0.0.0.0:0").ok()?;
    sock.connect("8.8.8.8:80").ok()?;
    let local_ip = sock.local_addr().ok()?.ip();
    for (name, data) in networks {
        if is_ndis_filter_or_miniport(name, name) {
            continue;
        }
        for ip_net in data.ip_networks() {
            if ip_net.addr == local_ip {
                return Some(name.clone());
            }
        }
    }
    None
}

/// Queries real Windows GPU Engine Utilization & Dedicated Adapter Memory via PDH (`pdh.dll`).
/// Never returns synthetic or CPU-derived numbers.
#[cfg(windows)]
struct PdhGpuQuery {
    query: isize,
    gpu_util_counter: isize,
    vram_used_counter: isize,
}

#[cfg(windows)]
impl PdhGpuQuery {
    fn new() -> Self {
        use windows_sys::Win32::System::Performance::{PdhAddEnglishCounterW, PdhOpenQueryW};
        let mut query: isize = 0;
        let mut gpu_util_counter: isize = 0;
        let mut vram_used_counter: isize = 0;
        unsafe {
            if PdhOpenQueryW(std::ptr::null(), 0, &mut query) == 0 && query != 0 {
                let util_path: Vec<u16> = "\\GPU Engine(*engtype_3D)\\Utilization Percentage\0"
                    .encode_utf16()
                    .collect();
                let vram_path: Vec<u16> = "\\GPU Adapter Memory(*)\\Dedicated Usage\0"
                    .encode_utf16()
                    .collect();
                let _ = PdhAddEnglishCounterW(
                    query,
                    util_path.as_ptr(),
                    0,
                    &mut gpu_util_counter,
                );
                let _ = PdhAddEnglishCounterW(
                    query,
                    vram_path.as_ptr(),
                    0,
                    &mut vram_used_counter,
                );
            }
        }
        Self {
            query,
            gpu_util_counter,
            vram_used_counter,
        }
    }

    fn sample(&self) -> (f64, f64, f64) {
        use windows_sys::Win32::System::Performance::{PdhCollectQueryData, PDH_FMT_DOUBLE};
        if self.query == 0 {
            return (0.0, 0.0, 0.0);
        }
        unsafe {
            if PdhCollectQueryData(self.query) != 0 {
                return (0.0, 0.0, 0.0);
            }
            let gpu_util = sum_pdh_counter_array(self.gpu_util_counter, PDH_FMT_DOUBLE)
                .clamp(0.0, 100.0);
            let vram_bytes = sum_pdh_counter_array(self.vram_used_counter, PDH_FMT_DOUBLE).max(0.0);
            let vram_used_gb = vram_bytes / 1_073_741_824.0;
            (gpu_util, vram_used_gb, 0.0)
        }
    }

}

#[cfg(windows)]
impl Drop for PdhGpuQuery {
    fn drop(&mut self) {
        if self.query != 0 {
            unsafe {
                windows_sys::Win32::System::Performance::PdhCloseQuery(self.query);
            }
        }
    }

}

#[cfg(windows)]
unsafe fn sum_pdh_counter_array(counter: isize, fmt: u32) -> f64 {
    use windows_sys::Win32::System::Performance::{
        PdhGetFormattedCounterArrayW, PDH_FMT_COUNTERVALUE_ITEM_W,
    };
    if counter == 0 {
        return 0.0;
    }
    let mut buf_size: u32 = 0;
    let mut item_count: u32 = 0;
    let _ = PdhGetFormattedCounterArrayW(
        counter,
        fmt,
        &mut buf_size,
        &mut item_count,
        std::ptr::null_mut(),
    );
    if buf_size == 0 || item_count == 0 {
        return 0.0;
    }
    let mut buf = vec![0u8; buf_size as usize];
    if PdhGetFormattedCounterArrayW(
        counter,
        fmt,
        &mut buf_size,
        &mut item_count,
        buf.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W,
    ) != 0
    {
        return 0.0;
    }
    let items = std::slice::from_raw_parts(
        buf.as_ptr() as *const PDH_FMT_COUNTERVALUE_ITEM_W,
        item_count as usize,
    );
    let mut total = 0.0;
    for item in items {
        if item.FmtValue.CStatus == 0 {
            let v = item.FmtValue.Anonymous.doubleValue;
            if v.is_finite() && v > 0.0 {
                total += v;
            }
        }
    }
    total
}

fn collect_top_processes(sys: &System, limit: usize) -> Vec<ProcessTelemetry> {
    let num_cpus = sys.cpus().len().max(1) as f32;
    let mut list: Vec<ProcessTelemetry> = sys
        .processes()
        .iter()
        .map(|(pid, proc_info)| ProcessTelemetry {
            pid: pid.as_u32(),
            name: proc_info.name().to_string_lossy().to_string(),
            cpu_percent: (proc_info.cpu_usage() / num_cpus).clamp(0.0, 100.0),
            memory_mb: (proc_info.memory() as f64) / 1_048_576.0,
        })
        .filter(|p| p.pid != 0 && (!p.name.is_empty()))
        .collect();

    list.sort_by(|a, b| {
        b.cpu_percent
            .partial_cmp(&a.cpu_percent)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| {
                b.memory_mb
                    .partial_cmp(&a.memory_mb)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
    });
    list.truncate(limit);
    list
}

/// Inspects active IPv4/IPv6 TCP & UDP sockets by owning PID via Win32 `GetExtendedTcpTable`
/// and `GetExtendedUdpTable`, aggregates multi-process applications, filters external connections,
/// queries real process I/O counters, and calibrates strictly against physical NIC throughput.
#[cfg(windows)]
pub fn collect_app_network_activity(
    sys: &System,
    app_tracker: &mut AppIoTracker,
    nic_down_bps: f64,
    nic_up_bps: f64,
    db: &Database,
) -> Vec<AppNetworkActivity> {
    let blocked_rules = crate::firewall::FirewallManager::get_all_blocked_rules(db);
    use windows_sys::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, NO_ERROR};
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        GetExtendedTcpTable, GetExtendedUdpTable, MIB_TCP6ROW_OWNER_PID, MIB_TCP6TABLE_OWNER_PID,
        MIB_TCPROW_OWNER_PID, MIB_TCPTABLE_OWNER_PID, MIB_UDP6ROW_OWNER_PID,
        MIB_UDP6TABLE_OWNER_PID, MIB_UDPROW_OWNER_PID, MIB_UDPTABLE_OWNER_PID,
        TCP_TABLE_OWNER_PID_ALL, UDP_TABLE_OWNER_PID,
    };
    use windows_sys::Win32::Networking::WinSock::{AF_INET, AF_INET6};

    struct AppGroupData {
        primary_pid: u32,
        pids: HashSet<u32>,
        connections: Vec<ConnectionDetail>,
        remotes: HashSet<String>,
        external_active_count: usize,
    }

    let mut by_app: HashMap<String, AppGroupData> = HashMap::new();

    unsafe {
        // 1. IPv4 TCP table
        let mut size: u32 = 0;
        let rc = GetExtendedTcpTable(
            std::ptr::null_mut(),
            &mut size,
            0,
            AF_INET as u32,
            TCP_TABLE_OWNER_PID_ALL,
            0,
        );
        if (rc == ERROR_INSUFFICIENT_BUFFER || rc == NO_ERROR) && size > 0 {
            let mut buf = vec![0u8; size as usize];
            if GetExtendedTcpTable(
                buf.as_mut_ptr() as *mut _,
                &mut size,
                0,
                AF_INET as u32,
                TCP_TABLE_OWNER_PID_ALL,
                0,
            ) == NO_ERROR
            {
                let table = &*(buf.as_ptr() as *const MIB_TCPTABLE_OWNER_PID);
                let rows = std::slice::from_raw_parts(
                    table.table.as_ptr() as *const MIB_TCPROW_OWNER_PID,
                    table.dwNumEntries as usize,
                );
                for row in rows {
                    let pid = row.dwOwningPid;
                    if pid == 0 {
                        continue;
                    }
                    let proc_name = sys
                        .process(sysinfo::Pid::from_u32(pid))
                        .map(|p| p.name().to_string_lossy().to_string())
                        .unwrap_or_else(|| format!("PID {pid}"));

                    let l_ip = Ipv4Addr::from(row.dwLocalAddr.to_ne_bytes());
                    let l_port = u16::from_be(row.dwLocalPort as u16);
                    let r_ip = Ipv4Addr::from(row.dwRemoteAddr.to_ne_bytes());
                    let r_port = u16::from_be(row.dwRemotePort as u16);
                    let state_str = tcp_state_label(row.dwState);

                    let entry = by_app.entry(proc_name).or_insert_with(|| AppGroupData {
                        primary_pid: pid,
                        pids: HashSet::new(),
                        connections: Vec::new(),
                        remotes: HashSet::new(),
                        external_active_count: 0,
                    });
                    entry.pids.insert(pid);

                    let is_ext = is_external_ipv4(r_ip);
                    let is_act = is_active_tcp_state(row.dwState);
                    if is_ext {
                        entry.remotes.insert(r_ip.to_string());
                    }
                    if is_ext && is_act {
                        entry.external_active_count += 1;
                    }

                    let r_ip_str = r_ip.to_string();
                    let is_blocked = crate::firewall::FirewallManager::is_ip_blocked_in_rules(&r_ip_str, &blocked_rules);
                    entry.connections.push(ConnectionDetail {
                        protocol: "TCP",
                        local_addr: format!("{l_ip}:{l_port}"),
                        remote_addr: format!("{r_ip}:{r_port}"),
                        state: state_str,
                        pid,
                        is_blocked,
                    });
                }
            }
        }

        // 2. IPv4 UDP table
        let mut udp_size: u32 = 0;
        let rc_udp = GetExtendedUdpTable(
            std::ptr::null_mut(),
            &mut udp_size,
            0,
            AF_INET as u32,
            UDP_TABLE_OWNER_PID,
            0,
        );
        if (rc_udp == ERROR_INSUFFICIENT_BUFFER || rc_udp == NO_ERROR) && udp_size > 0 {
            let mut buf = vec![0u8; udp_size as usize];
            if GetExtendedUdpTable(
                buf.as_mut_ptr() as *mut _,
                &mut udp_size,
                0,
                AF_INET as u32,
                UDP_TABLE_OWNER_PID,
                0,
            ) == NO_ERROR
            {
                let table = &*(buf.as_ptr() as *const MIB_UDPTABLE_OWNER_PID);
                let rows = std::slice::from_raw_parts(
                    table.table.as_ptr() as *const MIB_UDPROW_OWNER_PID,
                    table.dwNumEntries as usize,
                );
                for row in rows {
                    let pid = row.dwOwningPid;
                    if pid == 0 {
                        continue;
                    }
                    let proc_name = sys
                        .process(sysinfo::Pid::from_u32(pid))
                        .map(|p| p.name().to_string_lossy().to_string())
                        .unwrap_or_else(|| format!("PID {pid}"));

                    let l_ip = Ipv4Addr::from(row.dwLocalAddr.to_ne_bytes());
                    let l_port = u16::from_be(row.dwLocalPort as u16);

                    let entry = by_app.entry(proc_name).or_insert_with(|| AppGroupData {
                        primary_pid: pid,
                        pids: HashSet::new(),
                        connections: Vec::new(),
                        remotes: HashSet::new(),
                        external_active_count: 0,
                    });
                    entry.pids.insert(pid);
                    if !l_ip.is_unspecified() && !l_ip.is_loopback() {
                        entry.external_active_count += 1;
                    }

                    entry.connections.push(ConnectionDetail {
                        protocol: "UDP",
                        local_addr: format!("{l_ip}:{l_port}"),
                        remote_addr: "*:*".to_string(),
                        state: "STATELESS",
                        pid,
                        is_blocked: false,
                    });
                }
            }
        }

        // 3. IPv6 TCP table
        let mut size6: u32 = 0;
        let rc6 = GetExtendedTcpTable(
            std::ptr::null_mut(),
            &mut size6,
            0,
            AF_INET6 as u32,
            TCP_TABLE_OWNER_PID_ALL,
            0,
        );
        if (rc6 == ERROR_INSUFFICIENT_BUFFER || rc6 == NO_ERROR) && size6 > 0 {
            let mut buf6 = vec![0u8; size6 as usize];
            if GetExtendedTcpTable(
                buf6.as_mut_ptr() as *mut _,
                &mut size6,
                0,
                AF_INET6 as u32,
                TCP_TABLE_OWNER_PID_ALL,
                0,
            ) == NO_ERROR
            {
                let table6 = &*(buf6.as_ptr() as *const MIB_TCP6TABLE_OWNER_PID);
                let rows6 = std::slice::from_raw_parts(
                    table6.table.as_ptr() as *const MIB_TCP6ROW_OWNER_PID,
                    table6.dwNumEntries as usize,
                );
                for row in rows6 {
                    let pid = row.dwOwningPid;
                    if pid == 0 {
                        continue;
                    }
                    let proc_name = sys
                        .process(sysinfo::Pid::from_u32(pid))
                        .map(|p| p.name().to_string_lossy().to_string())
                        .unwrap_or_else(|| format!("PID {pid}"));

                    let l_ip = Ipv6Addr::from(row.ucLocalAddr);
                    let l_port = u16::from_be(row.dwLocalPort as u16);
                    let r_ip = Ipv6Addr::from(row.ucRemoteAddr);
                    let r_port = u16::from_be(row.dwRemotePort as u16);
                    let state_str = tcp_state_label(row.dwState);

                    let entry = by_app.entry(proc_name).or_insert_with(|| AppGroupData {
                        primary_pid: pid,
                        pids: HashSet::new(),
                        connections: Vec::new(),
                        remotes: HashSet::new(),
                        external_active_count: 0,
                    });
                    entry.pids.insert(pid);

                    let is_ext = is_external_ipv6(&r_ip);
                    let is_act = is_active_tcp_state(row.dwState);
                    if is_ext {
                        entry.remotes.insert(r_ip.to_string());
                    }
                    if is_ext && is_act {
                        entry.external_active_count += 1;
                    }

                    let r_ip_str = r_ip.to_string();
                    let is_blocked = crate::firewall::FirewallManager::is_ip_blocked_in_rules(&r_ip_str, &blocked_rules);
                    entry.connections.push(ConnectionDetail {
                        protocol: "TCP6",
                        local_addr: format!("[{l_ip}]:{l_port}"),
                        remote_addr: format!("[{r_ip}]:{r_port}"),
                        state: state_str,
                        pid,
                        is_blocked,
                    });
                }
            }
        }

        // 4. IPv6 UDP table
        let mut udp6_size: u32 = 0;
        let rc_udp6 = GetExtendedUdpTable(
            std::ptr::null_mut(),
            &mut udp6_size,
            0,
            AF_INET6 as u32,
            UDP_TABLE_OWNER_PID,
            0,
        );
        if (rc_udp6 == ERROR_INSUFFICIENT_BUFFER || rc_udp6 == NO_ERROR) && udp6_size > 0 {
            let mut buf6 = vec![0u8; udp6_size as usize];
            if GetExtendedUdpTable(
                buf6.as_mut_ptr() as *mut _,
                &mut udp6_size,
                0,
                AF_INET6 as u32,
                UDP_TABLE_OWNER_PID,
                0,
            ) == NO_ERROR
            {
                let table6 = &*(buf6.as_ptr() as *const MIB_UDP6TABLE_OWNER_PID);
                let rows6 = std::slice::from_raw_parts(
                    table6.table.as_ptr() as *const MIB_UDP6ROW_OWNER_PID,
                    table6.dwNumEntries as usize,
                );
                for row in rows6 {
                    let pid = row.dwOwningPid;
                    if pid == 0 {
                        continue;
                    }
                    let proc_name = sys
                        .process(sysinfo::Pid::from_u32(pid))
                        .map(|p| p.name().to_string_lossy().to_string())
                        .unwrap_or_else(|| format!("PID {pid}"));

                    let l_ip = Ipv6Addr::from(row.ucLocalAddr);
                    let l_port = u16::from_be(row.dwLocalPort as u16);

                    let entry = by_app.entry(proc_name).or_insert_with(|| AppGroupData {
                        primary_pid: pid,
                        pids: HashSet::new(),
                        connections: Vec::new(),
                        remotes: HashSet::new(),
                        external_active_count: 0,
                    });
                    entry.pids.insert(pid);
                    if !l_ip.is_unspecified() && !l_ip.is_loopback() {
                        entry.external_active_count += 1;
                    }

                    entry.connections.push(ConnectionDetail {
                        protocol: "UDP6",
                        local_addr: format!("[{l_ip}]:{l_port}"),
                        remote_addr: "*:*".to_string(),
                        state: "STATELESS",
                        pid,
                        is_blocked: false,
                    });
                }
            }
        }
    }

    // Aggregate multi-process applications (e.g. Chrome, Edge, Steam, Discord child processes)
    for (pid, proc_info) in sys.processes() {
        let name = proc_info.name().to_string_lossy();
        if let Some(entry) = by_app.get_mut(name.as_ref()) {
            entry.pids.insert(pid.as_u32());
        }
    }

    // Use minimum PID as primary application anchor
    for entry in by_app.values_mut() {
        if let Some(&min_pid) = entry.pids.iter().min() {
            entry.primary_pid = min_pid;
        }
    }

    let candidates: Vec<AppTrafficCandidate> = by_app
        .iter()
        .map(|(name, data)| AppTrafficCandidate {
            process_name: name.clone(),
            primary_pid: data.primary_pid,
            pids: data.pids.clone(),
            has_external_active: data.external_active_count > 0,
            active_conn_count: data.external_active_count,
        })
        .collect();

    let speeds = app_tracker.sample_speeds(&candidates, nic_down_bps, nic_up_bps);

    let mut out: Vec<AppNetworkActivity> = by_app
        .into_iter()
        .map(|(process_name, data)| {
            let tcp_count = data
                .connections
                .iter()
                .filter(|c| c.protocol.starts_with("TCP"))
                .count();
            let udp_count = data
                .connections
                .iter()
                .filter(|c| c.protocol.starts_with("UDP"))
                .count();
            let established_count = data
                .connections
                .iter()
                .filter(|c| c.state == "ESTABLISHED")
                .count();
            let listening_count = data
                .connections
                .iter()
                .filter(|c| c.state == "LISTEN")
                .count();
            let (download_bps, upload_bps) =
                speeds.get(&process_name).copied().unwrap_or((0.0, 0.0));

            let num_cpus = sys.cpus().len().max(1) as f32;
            let mut sub_processes: Vec<SubProcessActivity> = data
                .pids
                .iter()
                .map(|&p_pid| {
                    let cmd_tokens = crate::process_info::get_process_cmd_line(p_pid, sys);
                    let cmd_line_str = cmd_tokens.join(" ");
                    let role_name =
                        crate::process_info::classify_process_role(p_pid, &process_name, &cmd_tokens);
                    let (p_down, p_up) = app_tracker.get_pid_speed(p_pid);
                    let socket_count = data
                        .connections
                        .iter()
                        .filter(|c| c.pid == p_pid)
                        .count();
                    let (cpu_percent, memory_mb) =
                        if let Some(p) = sys.process(sysinfo::Pid::from_u32(p_pid)) {
                            (
                                (p.cpu_usage() / num_cpus).clamp(0.0, 100.0),
                                (p.memory() as f64) / 1_048_576.0,
                            )
                        } else {
                            (0.0, 0.0)
                        };

                    SubProcessActivity {
                        pid: p_pid,
                        role_name,
                        download_bps: p_down,
                        upload_bps: p_up,
                        socket_count,
                        cpu_percent,
                        memory_mb,
                        cmd_line: cmd_line_str,
                    }
                })
                .collect();

            sub_processes.sort_by(|a, b| {
                let speed_a = a.download_bps + a.upload_bps;
                let speed_b = b.download_bps + b.upload_bps;
                speed_b
                    .partial_cmp(&speed_a)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then_with(|| b.socket_count.cmp(&a.socket_count))
                    .then_with(|| a.pid.cmp(&b.pid))
            });

            let mut exe_path = sys
                .process(sysinfo::Pid::from_u32(data.primary_pid))
                .and_then(|p| p.exe())
                .map(|p| p.to_string_lossy().to_string());

            if exe_path.is_none() {
                for &p_pid in &data.pids {
                    if let Some(p) = sys.process(sysinfo::Pid::from_u32(p_pid)) {
                        if let Some(e) = p.exe() {
                            exe_path = Some(e.to_string_lossy().to_string());
                            break;
                        }
                    }
                }
            }

            let is_blocked = crate::firewall::FirewallManager::is_app_blocked_in_rules(
                exe_path.as_deref(),
                &process_name,
                &blocked_rules,
            );

            AppNetworkActivity {
                process_name,
                pid: data.primary_pid,
                pid_count: data.pids.len(),
                download_bps,
                upload_bps,
                total_connections: data.connections.len(),
                tcp_count,
                udp_count,
                established_count,
                listening_count,
                unique_remotes: data.remotes.len(),
                connections: data.connections,
                sub_processes,
                exe_path,
                is_blocked,
            }
        })
        .collect();

    out.sort_by(|a, b| {
        let speed_a = a.download_bps + a.upload_bps;
        let speed_b = b.download_bps + b.upload_bps;
        speed_b
            .partial_cmp(&speed_a)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| b.established_count.cmp(&a.established_count))
            .then_with(|| b.total_connections.cmp(&a.total_connections))
    });
    out
}

#[cfg(not(windows))]
pub fn collect_app_network_activity(
    _sys: &System,
    _app_tracker: &mut AppIoTracker,
    _nic_down_bps: f64,
    _nic_up_bps: f64,
    _db: &Database,
) -> Vec<AppNetworkActivity> {
    Vec::new()
}

fn is_external_ipv4(ip: Ipv4Addr) -> bool {
    !ip.is_unspecified()
        && !ip.is_loopback()
        && !ip.is_link_local()
        && !ip.is_broadcast()
        && !ip.is_multicast()
}

fn is_external_ipv6(ip: &Ipv6Addr) -> bool {
    !ip.is_unspecified()
        && !ip.is_loopback()
        && !ip.is_multicast()
        && (ip.segments()[0] & 0xffc0) != 0xfe80
}

fn is_active_tcp_state(state: u32) -> bool {
    state == 5 || state == 6 || state == 7 || state == 8
}

fn tcp_state_label(state: u32) -> &'static str {
    match state {
        1 => "CLOSED",
        2 => "LISTEN",
        3 => "SYN_SENT",
        4 => "SYN_RCVD",
        5 => "ESTABLISHED",
        6 => "FIN_WAIT1",
        7 => "FIN_WAIT2",
        8 => "CLOSE_WAIT",
        9 => "CLOSING",
        10 => "LAST_ACK",
        11 => "TIME_WAIT",
        12 => "DELETE_TCB",
        _ => "UNKNOWN",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_spike_filter_caps_first_spike_then_allows_sustained_ramp() {
        let mut sf = SpikeFilterState::default();
        let base = 2_000_000.0;
        assert_eq!(sf.filter(base), base);
        assert_eq!(sf.filter(base), base);
        assert_eq!(sf.filter(base), base);

        let capped = sf.filter(20_000_000.0);
        assert!((capped - 4_000_000.0).abs() < 1.0);

        let sustained = sf.filter(20_000_000.0);
        assert!((sustained - 20_000_000.0).abs() < 1.0);
    }

    #[test]
    fn test_poll_nic_counters_filters_ndis_clones() {
        let nets = Networks::new_with_refreshed_list();
        let samples = poll_nic_counters(&nets);
        assert!(!samples.is_empty(), "Expected at least one NIC sample");
        for s in &samples {
            assert!(
                !s.alias.contains("-0000"),
                "NDIS filter clone was not filtered out: {}",
                s.alias
            );
            assert!(
                !s.alias.to_ascii_lowercase().contains("lightweight filter"),
                "NDIS lightweight filter was not filtered out: {}",
                s.alias
            );
        }
    }

    #[test]
    #[cfg(windows)]
    fn test_process_io_counters_query() {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Threading::{
            GetCurrentProcessId, GetProcessIoCounters, OpenProcess, IO_COUNTERS,
            PROCESS_QUERY_LIMITED_INFORMATION,
        };
        unsafe {
            let pid = GetCurrentProcessId();
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            assert!(!handle.is_null(), "Failed to open current process handle");
            let mut counters = std::mem::zeroed::<IO_COUNTERS>();
            let res = GetProcessIoCounters(handle, &mut counters);
            CloseHandle(handle);
            assert_ne!(res, 0, "GetProcessIoCounters failed");
            assert!(
                counters.ReadOperationCount
                    + counters.WriteOperationCount
                    + counters.OtherOperationCount
                    > 0
            );

            let mut tracker = AppIoTracker::new();
            let mut pids = HashSet::new();
            pids.insert(pid);
            let candidates = vec![AppTrafficCandidate {
                process_name: "test_proc.exe".to_string(),
                primary_pid: pid,
                pids,
                has_external_active: true,
                active_conn_count: 1,
            }];
            let speeds = tracker.sample_speeds(&candidates, 1_000_000.0, 500_000.0);
            assert!(speeds.contains_key("test_proc.exe"));
        }
    }

    #[test]
    fn test_non_network_processes_get_zero_speed() {
        let mut tracker = AppIoTracker::new();
        let mut pids = HashSet::new();
        pids.insert(99999);
        let candidates = vec![AppTrafficCandidate {
            process_name: "local_disk_writer.exe".to_string(),
            primary_pid: 99999,
            pids,
            has_external_active: false,
            active_conn_count: 0,
        }];
        let speeds = tracker.sample_speeds(&candidates, 2_000_000.0, 500_000.0);
        assert_eq!(
            speeds.get("local_disk_writer.exe"),
            Some(&(0.0, 0.0)),
            "Non-network app must receive strictly 0.0 speed"
        );
    }
}
