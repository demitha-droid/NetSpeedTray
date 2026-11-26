//! Background ICMP latency probe (`IcmpSendEcho`) to default gateway and `1.1.1.1`
//! reverse-engineered from `netspeedtray.core.latency_probe` and `netspeedtray.utils.network_utils`.

use crate::database::Database;
use chrono::Utc;
use std::net::Ipv4Addr;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use std::thread;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LatencyVerdict {
    Good,    // <= 20 ms
    Ok,      // <= 80 ms
    Slow,    // > 80 ms
    Offline, // >= 3 consecutive gateway timeouts
    Idle,    // Ping disabled or warming up
}

impl LatencyVerdict {
    pub fn label(self) -> &'static str {
        match self {
            LatencyVerdict::Good => "Good",
            LatencyVerdict::Ok => "OK",
            LatencyVerdict::Slow => "Slow",
            LatencyVerdict::Offline => "Offline",
            LatencyVerdict::Idle => "—",
        }
    }
}

#[derive(Debug, Clone)]
pub struct LatencySnapshot {
    pub gateway_ip: Option<Ipv4Addr>,
    pub gateway_rtt_ms: Option<f64>,
    pub anchor_rtt_ms: Option<f64>,
    pub consecutive_gw_timeouts: u32,
    pub total_gw_timeouts: u64,
    pub verdict: LatencyVerdict,
    pub updated_ts: i64,
}

impl Default for LatencySnapshot {
    fn default() -> Self {
        Self {
            gateway_ip: None,
            gateway_rtt_ms: None,
            anchor_rtt_ms: None,
            consecutive_gw_timeouts: 0,
            total_gw_timeouts: 0,
            verdict: LatencyVerdict::Idle,
            updated_ts: 0,
        }
    }
}

pub struct LatencyProbeController {
    enabled: Arc<AtomicBool>,
    stop_flag: Arc<AtomicBool>,
    snapshot: Arc<Mutex<LatencySnapshot>>,
}

impl LatencyProbeController {
    pub fn start(db: Database, initially_enabled: bool) -> Self {
        let enabled = Arc::new(AtomicBool::new(initially_enabled));
        let stop_flag = Arc::new(AtomicBool::new(false));
        let snapshot = Arc::new(Mutex::new(LatencySnapshot::default()));

        let enabled_cl = Arc::clone(&enabled);
        let stop_cl = Arc::clone(&stop_flag);
        let snap_cl = Arc::clone(&snapshot);

        thread::Builder::new()
            .name("nst-latency-probe".to_string())
            .spawn(move || {
                let anchor_ip = Ipv4Addr::new(1, 1, 1, 1);
                let mut cached_gw: Option<Ipv4Addr> = None;
                let mut gw_refresh_ticks = 0u32;

                while !stop_cl.load(Ordering::Relaxed) {
                    if enabled_cl.load(Ordering::Relaxed) {
                        if cached_gw.is_none() || gw_refresh_ticks >= 10 {
                            cached_gw = detect_default_gateway_ipv4();
                            gw_refresh_ticks = 0;
                        }
                        gw_refresh_ticks += 1;

                        let now = Utc::now().timestamp();
                        let gw_rtt = cached_gw.and_then(|ip| icmp_ping_ipv4(ip, 1000));
                        let anchor_rtt = icmp_ping_ipv4(anchor_ip, 1000);

                        let mut hw_batch = Vec::with_capacity(3);
                        if let Some(ms) = gw_rtt {
                            hw_batch.push((now, "latency_gw".to_string(), ms));
                            hw_batch.push((now, "latency_gw_timeout".to_string(), 0.0));
                        } else if cached_gw.is_some() {
                            hw_batch.push((now, "latency_gw_timeout".to_string(), 1.0));
                        }
                        if let Some(ms) = anchor_rtt {
                            hw_batch.push((now, "latency_anchor".to_string(), ms));
                        }
                        let _ = db.persist_hardware_batch(&hw_batch);

                        if let Ok(mut guard) = snap_cl.lock() {
                            guard.gateway_ip = cached_gw;
                            guard.gateway_rtt_ms = gw_rtt;
                            guard.anchor_rtt_ms = anchor_rtt;
                            guard.updated_ts = now;

                            if gw_rtt.is_none() && cached_gw.is_some() {
                                guard.consecutive_gw_timeouts += 1;
                                guard.total_gw_timeouts += 1;
                            } else {
                                guard.consecutive_gw_timeouts = 0;
                            }

                            guard.verdict = if guard.consecutive_gw_timeouts >= 3 {
                                LatencyVerdict::Offline
                            } else {
                                let effective_ms = anchor_rtt.or(gw_rtt);
                                match effective_ms {
                                    Some(ms) if ms <= 20.0 => LatencyVerdict::Good,
                                    Some(ms) if ms <= 80.0 => LatencyVerdict::Ok,
                                    Some(_) => LatencyVerdict::Slow,
                                    None => LatencyVerdict::Idle,
                                }
                            };
                        }
                    } else if let Ok(mut guard) = snap_cl.lock() {
                        guard.verdict = LatencyVerdict::Idle;
                    }

                    for _ in 0..30 {
                        if stop_cl.load(Ordering::Relaxed) {
                            break;
                        }
                        thread::sleep(Duration::from_millis(100));
                    }
                }
            })
            .ok();

        Self {
            enabled,
            stop_flag,
            snapshot,
        }
    }

    pub fn set_enabled(&self, en: bool) {
        self.enabled.store(en, Ordering::Relaxed);
    }

    pub fn get_snapshot(&self) -> LatencySnapshot {
        self.snapshot
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    pub fn stop(&self) {
        self.stop_flag.store(true, Ordering::Relaxed);
    }
}

/// Resolves the active IPv4 default gateway (`dwForwardDest == 0`) with the lowest metric
/// via `GetIpForwardTable` (`netspeedtray.utils.network_utils.get_default_gateway`).
#[cfg(windows)]
pub fn detect_default_gateway_ipv4() -> Option<Ipv4Addr> {
    use windows_sys::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, NO_ERROR};
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        GetIpForwardTable, MIB_IPFORWARDROW, MIB_IPFORWARDTABLE,
    };

    unsafe {
        let mut size: u32 = 0;
        let rc = GetIpForwardTable(std::ptr::null_mut(), &mut size, 0);
        if rc != ERROR_INSUFFICIENT_BUFFER && rc != NO_ERROR {
            return None;
        }
        if size == 0 {
            return None;
        }

        let mut buf = vec![0u8; size as usize];
        let table_ptr = buf.as_mut_ptr() as *mut MIB_IPFORWARDTABLE;
        if GetIpForwardTable(table_ptr, &mut size, 0) != NO_ERROR {
            return None;
        }

        let num_entries = (*table_ptr).dwNumEntries as usize;
        let first_row = (*table_ptr).table.as_ptr() as *const MIB_IPFORWARDROW;
        let rows = std::slice::from_raw_parts(first_row, num_entries);

        let mut best_metric = u32::MAX;
        let mut best_gw: Option<Ipv4Addr> = None;

        for row in rows {
            if row.dwForwardDest == 0 && row.dwForwardNextHop != 0 {
                let metric = row.dwForwardMetric1;
                if metric < best_metric {
                    best_metric = metric;
                    let octets = row.dwForwardNextHop.to_ne_bytes();
                    let ip = Ipv4Addr::new(octets[0], octets[1], octets[2], octets[3]);
                    if !ip.is_unspecified() && !ip.is_loopback() {
                        best_gw = Some(ip);
                    }
                }
            }
        }
        best_gw
    }
}

#[cfg(not(windows))]
pub fn detect_default_gateway_ipv4() -> Option<Ipv4Addr> {
    None
}

/// Sends a single ICMP Echo Request via `IcmpSendEcho` and returns RTT in milliseconds
/// (`netspeedtray.core.latency_probe._icmp_ping`).
#[cfg(windows)]
pub fn icmp_ping_ipv4(target: Ipv4Addr, timeout_ms: u32) -> Option<f64> {
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        IcmpCloseHandle, IcmpCreateFile, IcmpSendEcho, ICMP_ECHO_REPLY,
    };

    unsafe {
        let handle = IcmpCreateFile();
        if handle == INVALID_HANDLE_VALUE || handle.is_null() {
            return None;
        }

        let octets = target.octets();
        let dest_addr = u32::from_ne_bytes(octets);
        let payload = *b"NSTPING!";
        let reply_size = std::mem::size_of::<ICMP_ECHO_REPLY>() + payload.len() + 32;
        let mut reply_buf = vec![0u8; reply_size];

        let count = IcmpSendEcho(
            handle,
            dest_addr,
            payload.as_ptr() as *const _,
            payload.len() as u16,
            std::ptr::null(),
            reply_buf.as_mut_ptr() as *mut _,
            reply_size as u32,
            timeout_ms,
        );

        IcmpCloseHandle(handle);

        if count == 0 {
            return None;
        }

        let reply = &*(reply_buf.as_ptr() as *const ICMP_ECHO_REPLY);
        if reply.Status == 0 {
            // IP_SUCCESS == 0; sub-millisecond LAN pings report 0ms, normalize to 0.5ms
            let rtt = if reply.RoundTripTime == 0 {
                0.5
            } else {
                reply.RoundTripTime as f64
            };
            Some(rtt)
        } else {
            None
        }
    }
}

#[cfg(not(windows))]
pub fn icmp_ping_ipv4(_target: Ipv4Addr, _timeout_ms: u32) -> Option<f64> {
    None
}
