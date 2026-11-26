//! Application constants, palettes, arrow presets, and validation limits
//! reverse-engineered from `netspeedtray.constants`.

pub const APP_NAME: &str = "NetSpeedTray";
pub const VERSION: &str = "2.1.7";
pub const CONFIG_SCHEMA_VERSION: &str = "1.1";
pub const DB_VERSION: i32 = 7;
pub const CONFIG_FILENAME: &str = "NetSpeedTray_Config.json";
pub const DB_FILENAME: &str = "speed_history.db";
pub const LOG_FILENAME: &str = "NetSpeedTray_Log.log";
pub const MUTEX_NAME: &str = "Global\\NetSpeedTray_SingleInstanceMutex";
pub const GITHUB_RELEASE_URL: &str = "https://github.com/erez-c137/NetSpeedTray/releases/latest";
pub const SUPPORT_KOFI_URL: &str = "https://ko-fi.com/erez_c137";

/// Plausible maximum physical NIC speed in bytes/sec (100 Gbps = 12.5 GB/s).
/// Counter jumps above this are treated as NIC resets or counter wrap-arounds.
pub const MAX_PLAUSIBLE_SPEED_BPS: f64 = 12_500_000_000.0;

/// Rolling-average spike filter parameters from `StatsMonitorThread`.
pub const SPIKE_MULTIPLIER_TRIGGER: f64 = 5.0;
pub const SPIKE_MULTIPLIER_CAP: f64 = 2.0;
pub const SPIKE_FILTER_MIN_BASE_BPS: f64 = 1_048_576.0; // 1 MB/s
pub const SPIKE_WINDOW_SAMPLES: usize = 5;

/// Database retention and maintenance constants.
pub const RAW_RETENTION_SECONDS: i64 = 86_400; // 24 hours at 1s resolution
pub const MINUTE_RETENTION_DAYS: i64 = 30; // 30 days at 1m resolution
pub const PRUNE_GRACE_PERIOD_SECONDS: i64 = 172_800; // 48-hour grace period on retention reduction
pub const VACUUM_INTERVAL_SECONDS: i64 = 7 * 86_400; // Weekly VACUUM

/// Keywords used to exclude virtual/tunnel/loopback interfaces in `all_physical` mode.
pub const EXCLUDED_INTERFACE_KEYWORDS: &[&str] = &[
    "loopback",
    "teredo",
    "isatap",
    "bluetooth",
    "vpn",
    "virtual",
    "vmware",
    "vbox",
];

/// Arrow glyph presets matching `netspeedtray.constants.arrows`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ArrowPreset {
    pub id: &'static str,
    pub label: &'static str,
    pub up: &'static str,
    pub down: &'static str,
}

pub const ARROW_PRESETS: &[ArrowPreset] = &[
    ArrowPreset {
        id: "classic",
        label: "Classic  ↑ ↓",
        up: "↑",
        down: "↓",
    },
    ArrowPreset {
        id: "solid",
        label: "Solid  ▲ ▼",
        up: "▲",
        down: "▼",
    },
    ArrowPreset {
        id: "compact",
        label: "Compact  ▴ ▾",
        up: "▴",
        down: "▾",
    },
    ArrowPreset {
        id: "outline",
        label: "Outline  △ ▽",
        up: "△",
        down: "▽",
    },
    ArrowPreset {
        id: "outline_compact",
        label: "Outline Compact  ▵ ▿",
        up: "▵",
        down: "▿",
    },
    ArrowPreset {
        id: "double",
        label: "Double  ⇑ ⇓",
        up: "⇑",
        down: "⇓",
    },
];

pub fn get_arrows(style_id: &str) -> (&'static str, &'static str) {
    for preset in ARROW_PRESETS {
        if preset.id.eq_ignore_ascii_case(style_id) {
            return (preset.up, preset.down);
        }
    }
    ("↑", "↓")
}

/// Timeline presets supported by the Unified Monitor Window and headless CLI `--export-csv`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimelinePeriod {
    Session,
    SystemUptime,
    Min30,
    Hour1,
    Hour4,
    Hour8,
    Hour12,
    Hour24,
    Hour48,
    Week,
    Month,
    All,
}

impl TimelinePeriod {
    pub const ALL_PERIODS: &'static [TimelinePeriod] = &[
        TimelinePeriod::Session,
        TimelinePeriod::SystemUptime,
        TimelinePeriod::Min30,
        TimelinePeriod::Hour1,
        TimelinePeriod::Hour4,
        TimelinePeriod::Hour8,
        TimelinePeriod::Hour12,
        TimelinePeriod::Hour24,
        TimelinePeriod::Hour48,
        TimelinePeriod::Week,
        TimelinePeriod::Month,
        TimelinePeriod::All,
    ];

    pub fn cli_key(self) -> &'static str {
        match self {
            TimelinePeriod::Session => "session",
            TimelinePeriod::SystemUptime => "boot",
            TimelinePeriod::Min30 => "30m",
            TimelinePeriod::Hour1 => "1h",
            TimelinePeriod::Hour4 => "4h",
            TimelinePeriod::Hour8 => "8h",
            TimelinePeriod::Hour12 => "12h",
            TimelinePeriod::Hour24 => "24h",
            TimelinePeriod::Hour48 => "48h",
            TimelinePeriod::Week => "week",
            TimelinePeriod::Month => "month",
            TimelinePeriod::All => "all",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            TimelinePeriod::Session => "Session",
            TimelinePeriod::SystemUptime => "Uptime",
            TimelinePeriod::Min30 => "30m",
            TimelinePeriod::Hour1 => "1h",
            TimelinePeriod::Hour4 => "4h",
            TimelinePeriod::Hour8 => "8h",
            TimelinePeriod::Hour12 => "12h",
            TimelinePeriod::Hour24 => "24h",
            TimelinePeriod::Hour48 => "48h",
            TimelinePeriod::Week => "7d",
            TimelinePeriod::Month => "30d",
            TimelinePeriod::All => "All",
        }
    }

    pub fn from_cli(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "session" | "TIMELINE_SESSION" => Some(TimelinePeriod::Session),
            "boot" | "uptime" | "TIMELINE_SYSTEM_UPTIME" => Some(TimelinePeriod::SystemUptime),
            "30m" => Some(TimelinePeriod::Min30),
            "1h" => Some(TimelinePeriod::Hour1),
            "4h" => Some(TimelinePeriod::Hour4),
            "8h" => Some(TimelinePeriod::Hour8),
            "12h" => Some(TimelinePeriod::Hour12),
            "24h" | "day" => Some(TimelinePeriod::Hour24),
            "48h" => Some(TimelinePeriod::Hour48),
            "week" | "7d" => Some(TimelinePeriod::Week),
            "month" | "30d" => Some(TimelinePeriod::Month),
            "all" => Some(TimelinePeriod::All),
            _ => None,
        }
    }

    /// Resolves `(start_timestamp_unix_sec, end_timestamp_unix_sec)`.
    pub fn resolve_bounds(self, now_ts: i64, session_start_ts: i64, boot_ts: i64) -> (i64, i64) {
        let start = match self {
            TimelinePeriod::Session => session_start_ts,
            TimelinePeriod::SystemUptime => boot_ts,
            TimelinePeriod::Min30 => now_ts - 30 * 60,
            TimelinePeriod::Hour1 => now_ts - 3600,
            TimelinePeriod::Hour4 => now_ts - 4 * 3600,
            TimelinePeriod::Hour8 => now_ts - 8 * 3600,
            TimelinePeriod::Hour12 => now_ts - 12 * 3600,
            TimelinePeriod::Hour24 => now_ts - 24 * 3600,
            TimelinePeriod::Hour48 => now_ts - 48 * 3600,
            TimelinePeriod::Week => now_ts - 7 * 86_400,
            TimelinePeriod::Month => now_ts - 30 * 86_400,
            TimelinePeriod::All => 0,
        };
        (start.max(0), now_ts)
    }
}

/// UI Color Palette matching `netspeedtray.constants.color` and `styles`.
pub mod palette {
    use egui::Color32;

    pub const ACCENT_BLUE: Color32 = Color32::from_rgb(0x00, 0x78, 0xD4);
    pub const DOWNLOAD_CYAN: Color32 = Color32::from_rgb(0x00, 0xB4, 0xD8);
    pub const UPLOAD_GREEN: Color32 = Color32::from_rgb(0x52, 0xB7, 0x88);
    pub const CPU_BLUE: Color32 = Color32::from_rgb(0x3A, 0x86, 0xFF);
    pub const GPU_AMBER: Color32 = Color32::from_rgb(0xFF, 0xBE, 0x0B);
    pub const RAM_PURPLE: Color32 = Color32::from_rgb(0xA8, 0x55, 0xF7);
    pub const VRAM_CORAL: Color32 = Color32::from_rgb(0xFB, 0x71, 0x85);

    pub const VERDICT_GOOD: Color32 = Color32::from_rgb(0x30, 0xD1, 0x58);
    pub const VERDICT_OK: Color32 = Color32::from_rgb(0xFF, 0x9F, 0x0A);
    pub const VERDICT_SLOW: Color32 = Color32::from_rgb(0xFF, 0x45, 0x3A);

    pub const DARK_BG: Color32 = Color32::from_rgb(0x18, 0x18, 0x1B);
    pub const DARK_CARD: Color32 = Color32::from_rgb(0x22, 0x22, 0x26);
    pub const DARK_CARD_HOVER: Color32 = Color32::from_rgb(0x2A, 0x2A, 0x30);
    pub const DARK_BORDER: Color32 = Color32::from_rgb(0x34, 0x34, 0x3C);
    pub const DARK_TEXT: Color32 = Color32::from_rgb(0xF5, 0xF5, 0xF7);
    pub const DARK_SUBTEXT: Color32 = Color32::from_rgb(0x9E, 0x9E, 0xA8);

    pub const LIGHT_BG: Color32 = Color32::from_rgb(0xF3, 0xF3, 0xF5);
    pub const LIGHT_CARD: Color32 = Color32::from_rgb(0xFF, 0xFF, 0xFF);
    pub const LIGHT_CARD_HOVER: Color32 = Color32::from_rgb(0xEB, 0xEB, 0xF0);
    pub const LIGHT_BORDER: Color32 = Color32::from_rgb(0xDC, 0xDC, 0xE2);
    pub const LIGHT_TEXT: Color32 = Color32::from_rgb(0x1C, 0x1C, 0x1E);
    pub const LIGHT_SUBTEXT: Color32 = Color32::from_rgb(0x63, 0x63, 0x69);

    pub fn parse_hex_color(hex: &str) -> Option<Color32> {
        let s = hex.trim().trim_start_matches('#');
        if s.len() == 6 {
            let r = u8::from_str_radix(&s[0..2], 16).ok()?;
            let g = u8::from_str_radix(&s[2..4], 16).ok()?;
            let b = u8::from_str_radix(&s[4..6], 16).ok()?;
            Some(Color32::from_rgb(r, g, b))
        } else {
            None
        }
    }
}
