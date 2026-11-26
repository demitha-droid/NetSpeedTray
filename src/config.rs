//! Configuration management, speed/bytes formatting, and privacy-redacting log utilities
//! reverse-engineered from `netspeedtray.utils.config` and `netspeedtray.utils.helpers`.

use crate::constants::{
    get_arrows, APP_NAME, ARROW_PRESETS, CONFIG_FILENAME, CONFIG_SCHEMA_VERSION,
    EXCLUDED_INTERFACE_KEYWORDS,
};
use regex::Regex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct AppConfig {
    pub config_schema_version: String,
    pub update_rate: f64,
    pub font_family: String,
    pub font_size: u32,
    pub font_weight: u32,
    pub color_coding: bool,
    pub default_color: String,
    pub color_is_automatic: bool,
    pub high_speed_threshold: f64,
    pub low_speed_threshold: f64,
    pub high_speed_color: String,
    pub low_speed_color: String,
    pub graph_enabled: bool,
    pub history_minutes: u32,
    pub graph_opacity: u32,
    pub interface_mode: String,
    pub selected_interfaces: Vec<String>,
    pub excluded_interfaces: Vec<String>,
    pub keep_data: i64,
    pub dark_mode: bool,
    pub dynamic_update_enabled: bool,
    pub speed_display_mode: String,
    pub decimal_places: usize,
    pub text_alignment: String,
    pub free_move: bool,
    pub force_decimals: bool,
    pub unit_type: String,
    pub swap_upload_download: bool,
    pub fixed_width_values: bool,
    pub hide_arrows: bool,
    pub arrow_style: String,
    pub hide_unit_suffix: bool,
    pub short_unit_labels: bool,
    pub tray_offset_x: i32,
    pub position_x: Option<i32>,
    pub position_y: Option<i32>,
    pub paused: bool,
    pub show_pause_in_menu: bool,
    pub start_with_windows: bool,
    pub language: Option<String>,
    pub widget_display_mode: String,
    pub widget_display_order: Vec<String>,
    pub hardware_label_style: String,
    pub monitor_cpu_enabled: bool,
    pub monitor_gpu_enabled: bool,
    pub monitor_ram_enabled: bool,
    pub monitor_vram_enabled: bool,
    pub hardware_poll_interval: f64,
    pub hardware_show_temps: bool,
    pub hardware_show_power: bool,
    pub hardware_graph_mode: String,
    pub hardware_active_graph: String,
    pub hardware_axis_mode: String,
    pub hardware_graph_smoothing: usize,
    pub show_mini_graph: bool,
    pub show_system_resources: bool,
    pub show_app_activity: bool,
    pub show_subprocess_breakdown: bool,
    pub show_legend: bool,
    pub show_loading_status: bool,
    pub enable_ping: bool,
    pub data_cap_enabled: bool,
    pub data_cap_gb: f64,
    pub data_cap_cycle: String,
    pub data_cap_reset_day: u32,
    pub data_cap_reset_weekday: u32,
    pub data_cap_custom_days: u32,
    pub data_cap_anchor_ts: i64,
    pub monitor_active_tab: usize,
    pub last_export_path: Option<String>,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            config_schema_version: CONFIG_SCHEMA_VERSION.to_string(),
            update_rate: 1.0,
            font_family: "Segoe UI".to_string(),
            font_size: 9,
            font_weight: 600,
            color_coding: false,
            default_color: "#FFFFFF".to_string(),
            color_is_automatic: true,
            high_speed_threshold: 5.0,
            low_speed_threshold: 1.0,
            high_speed_color: "#00FF00".to_string(),
            low_speed_color: "#FFA500".to_string(),
            graph_enabled: false,
            history_minutes: 30,
            graph_opacity: 30,
            interface_mode: "auto".to_string(),
            selected_interfaces: Vec::new(),
            excluded_interfaces: EXCLUDED_INTERFACE_KEYWORDS
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
            keep_data: 365,
            dark_mode: true,
            dynamic_update_enabled: true,
            speed_display_mode: "auto".to_string(),
            decimal_places: 2,
            text_alignment: "center".to_string(),
            free_move: false,
            force_decimals: true,
            unit_type: "bits_decimal".to_string(),
            swap_upload_download: false,
            fixed_width_values: false,
            hide_arrows: false,
            arrow_style: "classic".to_string(),
            hide_unit_suffix: false,
            short_unit_labels: false,
            tray_offset_x: 10,
            position_x: None,
            position_y: None,
            paused: false,
            show_pause_in_menu: true,
            start_with_windows: true,
            language: None,
            widget_display_mode: "network_only".to_string(),
            widget_display_order: vec![
                "network".to_string(),
                "cpu".to_string(),
                "gpu".to_string(),
            ],
            hardware_label_style: "icons_colored".to_string(),
            monitor_cpu_enabled: true,
            monitor_gpu_enabled: true,
            monitor_ram_enabled: true,
            monitor_vram_enabled: true,
            hardware_poll_interval: 2.0,
            hardware_show_temps: true,
            hardware_show_power: true,
            hardware_graph_mode: "combined".to_string(),
            hardware_active_graph: "cpu".to_string(),
            hardware_axis_mode: "fixed".to_string(),
            hardware_graph_smoothing: 1,
            show_mini_graph: true,
            show_system_resources: true,
            show_app_activity: true,
            show_subprocess_breakdown: true,
            show_legend: true,
            show_loading_status: true,
            enable_ping: true,
            data_cap_enabled: false,
            data_cap_gb: 100.0,
            data_cap_cycle: "monthly".to_string(),
            data_cap_reset_day: 1,
            data_cap_reset_weekday: 0,
            data_cap_custom_days: 30,
            data_cap_anchor_ts: 0,
            monitor_active_tab: 0,
            last_export_path: None,
        }
    }
}

impl AppConfig {
    /// Validates and normalizes fields to match `ConfigManager._validate_config`.
    pub fn validate(&mut self) {
        let def = Self::default();
        self.config_schema_version = CONFIG_SCHEMA_VERSION.to_string();
        if !self.update_rate.is_finite() || self.update_rate < 0.0 {
            self.update_rate = def.update_rate;
        } else if self.update_rate > 0.0 && self.update_rate < 0.5 {
            self.update_rate = 0.5;
        } else if self.update_rate > 10.0 {
            self.update_rate = 10.0;
        }

        self.font_size = self.font_size.clamp(7, 16);
        self.decimal_places = self.decimal_places.min(2);
        self.graph_opacity = self.graph_opacity.min(100);
        self.tray_offset_x = self.tray_offset_x.clamp(0, 500);
        self.keep_data = self.keep_data.clamp(1, 3650);

        if self.low_speed_threshold > self.high_speed_threshold {
            self.low_speed_threshold = self.high_speed_threshold;
        }

        let valid_modes = ["auto", "all_physical", "all_virtual", "selected"];
        if !valid_modes.contains(&self.interface_mode.as_str()) {
            self.interface_mode = def.interface_mode;
        }

        let valid_units = [
            "bits_decimal",
            "bits_binary",
            "bytes_decimal",
            "bytes_binary",
        ];
        if !valid_units.contains(&self.unit_type.as_str()) {
            self.unit_type = def.unit_type;
        }

        let valid_scaling = ["auto", "always_kbps", "always_mbps"];
        if !valid_scaling.contains(&self.speed_display_mode.as_str()) {
            self.speed_display_mode = def.speed_display_mode;
        }

        let valid_widget_modes = ["network_only", "side_by_side", "cycle"];
        if !valid_widget_modes.contains(&self.widget_display_mode.as_str()) {
            self.widget_display_mode = def.widget_display_mode;
        }

        if !ARROW_PRESETS
            .iter()
            .any(|p| p.id.eq_ignore_ascii_case(&self.arrow_style))
        {
            self.arrow_style = def.arrow_style;
        }

        if !["daily", "weekly", "monthly", "custom"].contains(&self.data_cap_cycle.as_str()) {
            self.data_cap_cycle = def.data_cap_cycle;
        }
        self.data_cap_reset_day = self.data_cap_reset_day.clamp(1, 28);
        self.data_cap_reset_weekday = self.data_cap_reset_weekday.min(6);
        self.data_cap_custom_days = self.data_cap_custom_days.clamp(1, 365);
        if !self.data_cap_gb.is_finite() || self.data_cap_gb <= 0.0 {
            self.data_cap_gb = 100.0;
        }
        if ![1, 5, 15].contains(&self.hardware_graph_smoothing) {
            self.hardware_graph_smoothing = 1;
        }
    }

    pub fn arrows(&self) -> (&'static str, &'static str) {
        get_arrows(&self.arrow_style)
    }
}

pub struct ConfigManager {
    pub config_path: PathBuf,
}

impl ConfigManager {
    pub fn new() -> Self {
        let mut path = get_appdata_folder();
        path.push(CONFIG_FILENAME);
        Self { config_path: path }
    }

    pub fn with_path(config_path: PathBuf) -> Self {
        Self { config_path }
    }

    pub fn load(&self) -> AppConfig {
        if !self.config_path.exists() {
            let cfg = AppConfig::default();
            let _ = self.save(&cfg);
            return cfg;
        }

        match fs::read_to_string(&self.config_path) {
            Ok(raw) => match serde_json::from_str::<AppConfig>(&raw) {
                Ok(mut cfg) => {
                    cfg.validate();
                    cfg
                }
                Err(_) => {
                    // Back up corrupt file and reset to defaults
                    let backup = self.config_path.with_extension("json.corrupt");
                    let _ = fs::copy(&self.config_path, backup);
                    let cfg = AppConfig::default();
                    let _ = self.save(&cfg);
                    cfg
                }
            },
            Err(_) => AppConfig::default(),
        }
    }

    /// Atomically saves configuration via temporary sibling file and rename.
    pub fn save(&self, config: &AppConfig) -> Result<(), String> {
        let mut cfg = config.clone();
        cfg.validate();
        if let Some(parent) = self.config_path.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let json = serde_json::to_string_pretty(&cfg).map_err(|e| e.to_string())?;
        let tmp_path = self.config_path.with_extension("json.tmp");
        fs::write(&tmp_path, json).map_err(|e| e.to_string())?;
        fs::rename(&tmp_path, &self.config_path).map_err(|e| e.to_string())?;
        Ok(())
    }
}

/// Returns `%APPDATA%\NetSpeedTray`, creating it if necessary.
pub fn get_appdata_folder() -> PathBuf {
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .or_else(|| std::env::temp_dir().into())
        .unwrap_or_else(|| PathBuf::from("."));
    let dir = base.join(APP_NAME);
    let _ = fs::create_dir_all(&dir);
    dir
}

/// Per-install random UUID persisted at `%APPDATA%\NetSpeedTray\machine_id`
/// for privacy-preserving pseudonymization (`netspeedtray.utils.helpers._get_machine_salt`).
pub fn get_machine_salt() -> String {
    static SALT: OnceLock<String> = OnceLock::new();
    SALT.get_or_init(|| {
        let salt_file = get_appdata_folder().join("machine_id");
        if let Ok(existing) = fs::read_to_string(&salt_file) {
            let trimmed = existing.trim();
            if trimmed.len() >= 16 {
                return trimmed.to_string();
            }
        }
        let generated = Uuid::new_v4().simple().to_string();
        let _ = fs::write(&salt_file, &generated);
        generated
    })
    .clone()
}

/// Deterministic privacy pseudonym (`NIC-a1b2c3d4`, `DISPLAY-9f8e7d6c`) matching `stable_pseudonym`.
pub fn stable_pseudonym(namespace: &str, raw_value: &str) -> String {
    if raw_value.is_empty() {
        return format!("{}-none", namespace);
    }
    let mut hasher = Sha256::new();
    hasher.update(format!(
        "{}:{}:{}",
        get_machine_salt(),
        namespace,
        raw_value
    ));
    let digest = format!("{:x}", hasher.finalize());
    format!("{}-{}", namespace, &digest[..8])
}

/// Obfuscates PII (user paths, IPv4 addresses, MAC addresses, emails, registered NIC/display names)
/// in diagnostic log messages (`ObfuscatingFormatter` in `netspeedtray.utils.helpers`).
pub struct ObfuscatingFormatter {
    dynamic_tokens: Mutex<HashMap<String, String>>,
    user_path_re: Regex,
    ipv4_re: Regex,
    mac_re: Regex,
    email_re: Regex,
}

impl ObfuscatingFormatter {
    pub fn global() -> &'static Self {
        static INSTANCE: OnceLock<ObfuscatingFormatter> = OnceLock::new();
        INSTANCE.get_or_init(|| Self {
            dynamic_tokens: Mutex::new(HashMap::new()),
            user_path_re: Regex::new(r"(?i)([A-Za-z]:\\Users\\)([^\\\s]+)").unwrap(),
            ipv4_re: Regex::new(r"\b(?:\d{1,3}\.){3}\d{1,3}\b").unwrap(),
            mac_re: Regex::new(r"\b(?:[0-9A-Fa-f]{2}[:-]){5}[0-9A-Fa-f]{2}\b").unwrap(),
            email_re: Regex::new(r"\b[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}\b").unwrap(),
        })
    }

    pub fn register_token(&self, namespace: &str, raw_value: &str) -> String {
        let trimmed = raw_value.trim();
        if trimmed.len() < 3 {
            return trimmed.to_string();
        }
        let pseudo = stable_pseudonym(namespace, trimmed);
        if let Ok(mut map) = self.dynamic_tokens.lock() {
            map.insert(trimmed.to_string(), pseudo.clone());
        }
        pseudo
    }

    pub fn scrub(&self, msg: &str) -> String {
        let mut out = msg.to_string();
        if let Ok(map) = self.dynamic_tokens.lock() {
            let mut pairs: Vec<(&String, &String)> = map.iter().collect();
            pairs.sort_by(|a, b| b.0.len().cmp(&a.0.len()));
            for (raw, pseudo) in pairs {
                out = out.replace(raw.as_str(), pseudo.as_str());
            }
        }
        out = self
            .user_path_re
            .replace_all(&out, "${1}<USER>")
            .into_owned();
        out = self.email_re.replace_all(&out, "<EMAIL>").into_owned();
        out = self.mac_re.replace_all(&out, "<MAC>").into_owned();
        out = self
            .ipv4_re
            .replace_all(&out, |caps: &regex::Captures| {
                let ip = &caps[0];
                if ip == "127.0.0.1" || ip == "0.0.0.0" {
                    ip.to_string()
                } else {
                    "<IPv4>".to_string()
                }
            })
            .into_owned();
        out
    }
}

/// Formats a byte-per-second value into `(number_str, unit_str)`
/// matching `netspeedtray.utils.helpers.format_speed`.
pub fn format_speed_parts(
    bytes_per_sec: f64,
    unit_type: &str,
    scaling_mode: &str,
    decimal_places: usize,
    force_decimals: bool,
    short_labels: bool,
) -> (String, &'static str) {
    let bps = bytes_per_sec.max(0.0);
    let is_bits = unit_type.starts_with("bits");
    let is_binary = unit_type.ends_with("binary");
    let base = if is_binary { 1024.0 } else { 1000.0 };
    let val = if is_bits { bps * 8.0 } else { bps };

    let (scaled, tier) = match scaling_mode {
        "always_kbps" => (val / base, 1usize),
        "always_mbps" => (val / (base * base), 2usize),
        _ => {
            // "auto" — in NetSpeedTray, speeds below 1 Mega unit display in Kilo (Kbps / KB/s)
            // so the taskbar widget stays readable (e.g. "0.0 Kbps" / "42.5 Kbps" -> "1.25 Mbps").
            if val < base * base {
                (val / base, 1)
            } else if val < base * base * base {
                (val / (base * base), 2)
            } else {
                (val / (base * base * base), 3)
            }
        }
    };

    let unit = match (is_bits, is_binary, short_labels, tier) {
        // Short labels
        (true, _, true, 0) => "b",
        (true, false, true, 1) => "Kb",
        (true, false, true, 2) => "Mb",
        (true, false, true, _) => "Gb",
        (true, true, true, 1) => "Kib",
        (true, true, true, 2) => "Mib",
        (true, true, true, _) => "Gib",
        (false, _, true, 0) => "B",
        (false, false, true, 1) => "KB",
        (false, false, true, 2) => "MB",
        (false, false, true, _) => "GB",
        (false, true, true, 1) => "KiB",
        (false, true, true, 2) => "MiB",
        (false, true, true, _) => "GiB",
        // Standard labels
        (true, _, false, 0) => "bps",
        (true, false, false, 1) => "Kbps",
        (true, false, false, 2) => "Mbps",
        (true, false, false, _) => "Gbps",
        (true, true, false, 1) => "Kibps",
        (true, true, false, 2) => "Mibps",
        (true, true, false, _) => "Gibps",
        (false, _, false, 0) => "B/s",
        (false, false, false, 1) => "KB/s",
        (false, false, false, 2) => "MB/s",
        (false, false, false, _) => "GB/s",
        (false, true, false, 1) => "KiB/s",
        (false, true, false, 2) => "MiB/s",
        (false, true, false, _) => "GiB/s",
    };

    let dp = decimal_places.min(2);

    let mut num_str = format!("{:.prec$}", scaled, prec = dp);
    if !force_decimals && dp > 0 && num_str.contains('.') {
        num_str = num_str
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_string();
    }

    (num_str, unit)
}

pub fn format_speed(bytes_per_sec: f64, cfg: &AppConfig) -> String {
    let (num, unit) = format_speed_parts(
        bytes_per_sec,
        &cfg.unit_type,
        &cfg.speed_display_mode,
        cfg.decimal_places,
        cfg.force_decimals,
        cfg.short_unit_labels,
    );
    if cfg.hide_unit_suffix {
        num
    } else {
        format!("{} {}", num, unit)
    }
}

/// Formats a byte count into `(value, unit)` using binary 1024 base (`B`, `KB`, `MB`, `GB`, `TB`, `PB`).
pub fn format_data_size(total_bytes: f64) -> String {
    let mut b = total_bytes.max(0.0);
    let units = ["B", "KB", "MB", "GB", "TB", "PB"];
    let mut idx = 0;
    while b >= 1024.0 && idx + 1 < units.len() {
        b /= 1024.0;
        idx += 1;
    }
    if idx == 0 {
        format!("{:.0} B", b)
    } else {
        format!("{:.2} {}", b, units[idx])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_format_speed_modes() {
        let mut cfg = AppConfig::default();
        // Default: bits_decimal, auto, 2 decimals, force_decimals=true
        // 1,250,000 B/s = 10,000,000 bps = 10.00 Mbps
        assert_eq!(format_speed(1_250_000.0, &cfg), "10.00 Mbps");
        // 15,000 B/s = 120,000 bps = 120.00 Kbps in auto mode
        assert_eq!(format_speed(15_000.0, &cfg), "120.00 Kbps");

        cfg.speed_display_mode = "always_kbps".to_string();
        assert_eq!(format_speed(1_250_000.0, &cfg), "10000.00 Kbps");

        cfg.speed_display_mode = "always_mbps".to_string();
        assert_eq!(format_speed(15_000.0, &cfg), "0.12 Mbps");

        cfg.speed_display_mode = "auto".to_string();
        cfg.force_decimals = false;
        assert_eq!(format_speed(1_250_000.0, &cfg), "10 Mbps");

        cfg.unit_type = "bytes_binary".to_string();
        cfg.speed_display_mode = "auto".to_string();
        cfg.force_decimals = true;
        assert_eq!(format_speed(1_048_576.0, &cfg), "1.00 MiB/s");
    }

    #[test]
    fn test_obfuscating_formatter() {
        let fmt = ObfuscatingFormatter::global();
        fmt.register_token("NIC", "Intel(R) Wi-Fi 6E AX211");
        let scrubbed = fmt.scrub(
            "User C:\\Users\\Alice\\AppData connected on Intel(R) Wi-Fi 6E AX211 IP 192.168.1.42",
        );
        assert!(scrubbed.contains("C:\\Users\\<USER>\\AppData"));
        assert!(scrubbed.contains("NIC-"));
        assert!(scrubbed.contains("<IPv4>"));
        assert!(!scrubbed.contains("Alice"));
        assert!(!scrubbed.contains("192.168.1.42"));
    }
}
