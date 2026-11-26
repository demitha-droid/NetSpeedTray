//! SQLite 3-tier storage engine (`speed_history.db`, Schema v7) reverse-engineered
//! from `netspeedtray.core.database` and `netspeedtray.core.widget_state`.
//!
//! Uses Windows' built-in `winsqlite3.dll` via `raw-dylib` FFI so zero external C compiler
//! (`gcc.exe` / `cc1.exe`) is required while remaining 100% compatible with standard SQLite3.

use crate::config::get_appdata_folder;
use crate::constants::{
    DB_FILENAME, DB_VERSION, MINUTE_RETENTION_DAYS, PRUNE_GRACE_PERIOD_SECONDS,
    RAW_RETENTION_SECONDS, VACUUM_INTERVAL_SECONDS,
};
use chrono::{Datelike, Local, Timelike, Utc};
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

// ============================================================================
// Safe minimal wrapper around Windows' built-in `winsqlite3.dll`
// ============================================================================

#[allow(non_camel_case_types)]
enum sqlite3 {}
#[allow(non_camel_case_types)]
enum sqlite3_stmt {}

const SQLITE_OK: c_int = 0;
const SQLITE_ROW: c_int = 100;
const SQLITE_DONE: c_int = 101;
const SQLITE_TRANSIENT: isize = -1;

#[cfg_attr(windows, link(name = "winsqlite3", kind = "raw-dylib"))]
extern "C" {
    fn sqlite3_open(filename: *const c_char, ppDb: *mut *mut sqlite3) -> c_int;
    fn sqlite3_close(db: *mut sqlite3) -> c_int;
    fn sqlite3_exec(
        db: *mut sqlite3,
        sql: *const c_char,
        callback: Option<
            unsafe extern "C" fn(*mut c_void, c_int, *mut *mut c_char, *mut *mut c_char) -> c_int,
        >,
        arg: *mut c_void,
        errmsg: *mut *mut c_char,
    ) -> c_int;
    fn sqlite3_free(ptr: *mut c_void);
    fn sqlite3_errmsg(db: *mut sqlite3) -> *const c_char;
    fn sqlite3_prepare_v2(
        db: *mut sqlite3,
        zSql: *const c_char,
        nByte: c_int,
        ppStmt: *mut *mut sqlite3_stmt,
        pzTail: *mut *const c_char,
    ) -> c_int;
    fn sqlite3_bind_int64(stmt: *mut sqlite3_stmt, idx: c_int, val: i64) -> c_int;
    fn sqlite3_bind_double(stmt: *mut sqlite3_stmt, idx: c_int, val: f64) -> c_int;
    fn sqlite3_bind_text(
        stmt: *mut sqlite3_stmt,
        idx: c_int,
        val: *const c_char,
        n: c_int,
        destructor: isize,
    ) -> c_int;
    fn sqlite3_step(stmt: *mut sqlite3_stmt) -> c_int;
    fn sqlite3_reset(stmt: *mut sqlite3_stmt) -> c_int;
    fn sqlite3_clear_bindings(stmt: *mut sqlite3_stmt) -> c_int;
    fn sqlite3_column_int64(stmt: *mut sqlite3_stmt, iCol: c_int) -> i64;
    fn sqlite3_column_double(stmt: *mut sqlite3_stmt, iCol: c_int) -> f64;
    fn sqlite3_column_text(stmt: *mut sqlite3_stmt, iCol: c_int) -> *const u8;
    fn sqlite3_finalize(stmt: *mut sqlite3_stmt) -> c_int;
}

struct SqliteConn {
    raw: *mut sqlite3,
}

unsafe impl Send for SqliteConn {}

impl SqliteConn {
    fn open(path: &Path) -> Result<Self, String> {
        let path_str = path.to_string_lossy();
        let c_path = CString::new(path_str.as_bytes()).map_err(|e| e.to_string())?;
        let mut raw: *mut sqlite3 = std::ptr::null_mut();
        let rc = unsafe { sqlite3_open(c_path.as_ptr(), &mut raw) };
        if rc != SQLITE_OK || raw.is_null() {
            let err = if !raw.is_null() {
                let msg = unsafe { CStr::from_ptr(sqlite3_errmsg(raw)).to_string_lossy().into_owned() };
                unsafe { sqlite3_close(raw) };
                msg
            } else {
                format!("sqlite3_open error code {rc}")
            };
            return Err(err);
        }
        Ok(Self { raw })
    }

    fn last_error(&self) -> String {
        unsafe {
            let ptr = sqlite3_errmsg(self.raw);
            if ptr.is_null() {
                "unknown sqlite error".to_string()
            } else {
                CStr::from_ptr(ptr).to_string_lossy().into_owned()
            }
        }
    }

    fn exec_batch(&self, sql: &str) -> Result<(), String> {
        let c_sql = CString::new(sql).map_err(|e| e.to_string())?;
        let mut errmsg: *mut c_char = std::ptr::null_mut();
        let rc = unsafe {
            sqlite3_exec(
                self.raw,
                c_sql.as_ptr(),
                None,
                std::ptr::null_mut(),
                &mut errmsg,
            )
        };
        if rc != SQLITE_OK {
            let msg = if !errmsg.is_null() {
                let s = unsafe { CStr::from_ptr(errmsg).to_string_lossy().into_owned() };
                unsafe { sqlite3_free(errmsg as *mut c_void) };
                s
            } else {
                self.last_error()
            };
            return Err(msg);
        }
        Ok(())
    }

    fn prepare(&self, sql: &str) -> Result<SqliteStmt<'_>, String> {
        let c_sql = CString::new(sql).map_err(|e| e.to_string())?;
        let mut stmt: *mut sqlite3_stmt = std::ptr::null_mut();
        let rc = unsafe {
            sqlite3_prepare_v2(
                self.raw,
                c_sql.as_ptr(),
                -1,
                &mut stmt,
                std::ptr::null_mut(),
            )
        };
        if rc != SQLITE_OK || stmt.is_null() {
            return Err(format!("Prepare failed ({sql}): {}", self.last_error()));
        }
        Ok(SqliteStmt {
            conn: self,
            stmt,
        })
    }

    fn query_metadata(&self, key: &str) -> Option<String> {
        let mut stmt = self
            .prepare("SELECT value FROM metadata WHERE key = ?1")
            .ok()?;
        stmt.bind_text(1, key).ok()?;
        if stmt.step().ok()? {
            Some(stmt.col_text(0))
        } else {
            None
        }
    }

    fn set_metadata(&self, key: &str, value: &str) -> Result<(), String> {
        let mut stmt =
            self.prepare("INSERT OR REPLACE INTO metadata (key, value) VALUES (?1, ?2)")?;
        stmt.bind_text(1, key)?;
        stmt.bind_text(2, value)?;
        stmt.step()?;
        Ok(())
    }
}

impl Drop for SqliteConn {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            unsafe {
                sqlite3_close(self.raw);
            }
        }
    }
}

struct SqliteStmt<'a> {
    conn: &'a SqliteConn,
    stmt: *mut sqlite3_stmt,
}

impl<'a> SqliteStmt<'a> {
    fn reset(&mut self) {
        unsafe {
            sqlite3_reset(self.stmt);
            sqlite3_clear_bindings(self.stmt);
        }
    }

    fn bind_i64(&mut self, idx: c_int, val: i64) -> Result<(), String> {
        let rc = unsafe { sqlite3_bind_int64(self.stmt, idx, val) };
        if rc == SQLITE_OK {
            Ok(())
        } else {
            Err(self.conn.last_error())
        }
    }

    fn bind_f64(&mut self, idx: c_int, val: f64) -> Result<(), String> {
        let rc = unsafe { sqlite3_bind_double(self.stmt, idx, val) };
        if rc == SQLITE_OK {
            Ok(())
        } else {
            Err(self.conn.last_error())
        }
    }

    fn bind_text(&mut self, idx: c_int, val: &str) -> Result<(), String> {
        let rc = unsafe {
            sqlite3_bind_text(
                self.stmt,
                idx,
                val.as_ptr() as *const c_char,
                val.len() as c_int,
                SQLITE_TRANSIENT,
            )
        };
        if rc == SQLITE_OK {
            Ok(())
        } else {
            Err(self.conn.last_error())
        }
    }

    /// Steps the statement; returns `Ok(true)` if a row is available (`SQLITE_ROW`),
    /// or `Ok(false)` when done (`SQLITE_DONE`).
    fn step(&mut self) -> Result<bool, String> {
        let rc = unsafe { sqlite3_step(self.stmt) };
        if rc == SQLITE_ROW {
            Ok(true)
        } else if rc == SQLITE_DONE {
            Ok(false)
        } else {
            Err(self.conn.last_error())
        }
    }

    fn col_i64(&self, col: c_int) -> i64 {
        unsafe { sqlite3_column_int64(self.stmt, col) }
    }

    fn col_f64(&self, col: c_int) -> f64 {
        unsafe { sqlite3_column_double(self.stmt, col) }
    }

    fn col_text(&self, col: c_int) -> String {
        unsafe {
            let ptr = sqlite3_column_text(self.stmt, col);
            if ptr.is_null() {
                String::new()
            } else {
                CStr::from_ptr(ptr as *const c_char)
                    .to_string_lossy()
                    .into_owned()
            }
        }
    }
}

impl<'a> Drop for SqliteStmt<'a> {
    fn drop(&mut self) {
        if !self.stmt.is_null() {
            unsafe {
                sqlite3_finalize(self.stmt);
            }
        }
    }
}

// ============================================================================
// Domain Models & Database Engine
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpeedSample {
    pub timestamp: i64,
    pub upload_avg: f64,
    pub download_avg: f64,
    pub upload_max: f64,
    pub download_max: f64,
    pub sample_count: i64,
    pub tier_seconds: i64, // 1 for raw, 60 for minute, 3600 for hour
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HardwareSample {
    pub timestamp: i64,
    pub avg_value: f64,
    pub max_value: f64,
    pub sample_count: i64,
    pub tier_seconds: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct UsageCounterRow {
    pub cumulative_up: f64,
    pub cumulative_down: f64,
    pub anchor_up: f64,
    pub anchor_down: f64,
    pub period_key: String,
    pub updated_ts: i64,
}

impl Default for UsageCounterRow {
    fn default() -> Self {
        Self {
            cumulative_up: 0.0,
            cumulative_down: 0.0,
            anchor_up: 0.0,
            anchor_down: 0.0,
            period_key: String::new(),
            updated_ts: 0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockedRule {
    pub id: i64,
    pub target_type: String,
    pub target_value: String,
    pub display_name: String,
    pub rule_name: String,
    pub created_ts: i64,
}

#[derive(Clone)]
pub struct Database {
    pub db_path: PathBuf,
    conn: Arc<Mutex<SqliteConn>>,
}

impl Database {
    pub fn open_default() -> Result<Self, String> {
        let path = get_appdata_folder().join(DB_FILENAME);
        Self::open(&path)
    }

    pub fn open(path: &Path) -> Result<Self, String> {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let conn = SqliteConn::open(path)?;
        let db = Self {
            db_path: path.to_path_buf(),
            conn: Arc::new(Mutex::new(conn)),
        };
        db.initialize_schema()?;
        Ok(db)
    }

    fn initialize_schema(&self) -> Result<(), String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        conn.exec_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA temp_store = MEMORY;
             PRAGMA cache_size = -10000;
             PRAGMA busy_timeout = 5000;

             CREATE TABLE IF NOT EXISTS metadata (
                 key TEXT PRIMARY KEY,
                 value TEXT NOT NULL
             );

             CREATE TABLE IF NOT EXISTS speed_history_raw (
                 timestamp INTEGER NOT NULL,
                 interface_name TEXT NOT NULL,
                 upload_bytes_sec REAL NOT NULL,
                 download_bytes_sec REAL NOT NULL,
                 PRIMARY KEY (timestamp, interface_name)
             );
             CREATE INDEX IF NOT EXISTS idx_raw_timestamp ON speed_history_raw (timestamp);

             CREATE TABLE IF NOT EXISTS speed_history_minute (
                 timestamp INTEGER NOT NULL,
                 interface_name TEXT NOT NULL,
                 upload_avg REAL NOT NULL,
                 download_avg REAL NOT NULL,
                 upload_max REAL NOT NULL,
                 download_max REAL NOT NULL,
                 sample_count INTEGER DEFAULT 1,
                 PRIMARY KEY (timestamp, interface_name)
             );
             CREATE INDEX IF NOT EXISTS idx_minute_timestamp ON speed_history_minute (timestamp);

             CREATE TABLE IF NOT EXISTS speed_history_hour (
                 timestamp INTEGER NOT NULL,
                 interface_name TEXT NOT NULL,
                 upload_avg REAL NOT NULL,
                 download_avg REAL NOT NULL,
                 upload_max REAL NOT NULL,
                 download_max REAL NOT NULL,
                 sample_count INTEGER DEFAULT 1,
                 PRIMARY KEY (timestamp, interface_name)
             );
             CREATE INDEX IF NOT EXISTS idx_hour_timestamp ON speed_history_hour (timestamp);

             CREATE TABLE IF NOT EXISTS bandwidth_history (
                 interface_name TEXT PRIMARY KEY,
                 total_upload_bytes REAL NOT NULL DEFAULT 0,
                 total_download_bytes REAL NOT NULL DEFAULT 0
             );

             CREATE TABLE IF NOT EXISTS usage_counter (
                 id INTEGER PRIMARY KEY CHECK (id = 1),
                 cumulative_up REAL NOT NULL DEFAULT 0,
                 cumulative_down REAL NOT NULL DEFAULT 0,
                 anchor_up REAL NOT NULL DEFAULT 0,
                 anchor_down REAL NOT NULL DEFAULT 0,
                 period_key TEXT NOT NULL DEFAULT '',
                 updated_ts INTEGER NOT NULL DEFAULT 0
             );

             CREATE TABLE IF NOT EXISTS hardware_stats_raw (
                 timestamp INTEGER NOT NULL,
                 stat_type TEXT NOT NULL,
                 value REAL NOT NULL,
                 PRIMARY KEY (timestamp, stat_type)
             );
             CREATE INDEX IF NOT EXISTS idx_hw_raw_ts ON hardware_stats_raw (timestamp);

             CREATE TABLE IF NOT EXISTS hardware_stats_minute (
                 timestamp INTEGER NOT NULL,
                 stat_type TEXT NOT NULL,
                 avg_value REAL NOT NULL,
                 max_value REAL NOT NULL,
                 sample_count INTEGER NOT NULL,
                 PRIMARY KEY (timestamp, stat_type)
             );
             CREATE INDEX IF NOT EXISTS idx_hw_min_ts ON hardware_stats_minute (timestamp);

             CREATE TABLE IF NOT EXISTS hardware_stats_hour (
                 timestamp INTEGER NOT NULL,
                 stat_type TEXT NOT NULL,
                 avg_value REAL NOT NULL,
                 max_value REAL NOT NULL,
                 sample_count INTEGER NOT NULL,
                 PRIMARY KEY (timestamp, stat_type)
             );
             CREATE INDEX IF NOT EXISTS idx_hw_hr_ts ON hardware_stats_hour (timestamp);

             CREATE TABLE IF NOT EXISTS blocked_firewall_rules (
                 id INTEGER PRIMARY KEY,
                 target_type TEXT NOT NULL,
                 target_value TEXT NOT NULL,
                 display_name TEXT NOT NULL,
                 rule_name TEXT NOT NULL,
                 created_ts INTEGER NOT NULL
             );
             CREATE INDEX IF NOT EXISTS idx_fw_target ON blocked_firewall_rules (target_type, target_value);
             CREATE INDEX IF NOT EXISTS idx_fw_rule_name ON blocked_firewall_rules (rule_name);

             INSERT OR IGNORE INTO usage_counter (id, cumulative_up, cumulative_down, anchor_up, anchor_down, period_key, updated_ts)
             VALUES (1, 0, 0, 0, 0, '', 0);
             INSERT OR IGNORE INTO metadata (key, value) VALUES ('current_retention_days', '365');",
        )?;

        if let Some(ver_str) = conn.query_metadata("db_version") {
            if let Ok(ver_num) = ver_str.parse::<i32>() {
                if ver_num > DB_VERSION {
                    return Err(format!(
                        "Database schema version {ver_num} is newer than supported version {DB_VERSION}"
                    ));
                }
            }
        }

        conn.set_metadata("db_version", &DB_VERSION.to_string())?;
        if conn.query_metadata("created_at").is_none() {
            conn.set_metadata("created_at", &Utc::now().to_rfc3339())?;
        }
        Ok(())
    }

    pub fn persist_speed_batch(&self, batch: &[(i64, String, f64, f64)]) -> Result<(), String> {
        if batch.is_empty() {
            return Ok(());
        }
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        conn.exec_batch("BEGIN IMMEDIATE TRANSACTION;")?;
        let res = (|| -> Result<(), String> {
            let mut stmt_raw = conn.prepare(
                "INSERT OR REPLACE INTO speed_history_raw
                 (timestamp, interface_name, upload_bytes_sec, download_bytes_sec)
                 VALUES (?1, ?2, ?3, ?4)",
            )?;
            let mut stmt_bw = conn.prepare(
                "INSERT INTO bandwidth_history (interface_name, total_upload_bytes, total_download_bytes)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT(interface_name) DO UPDATE SET
                    total_upload_bytes = total_upload_bytes + excluded.total_upload_bytes,
                    total_download_bytes = total_download_bytes + excluded.total_download_bytes",
            )?;

            for (ts, nic, up, down) in batch {
                stmt_raw.reset();
                stmt_raw.bind_i64(1, *ts)?;
                stmt_raw.bind_text(2, nic)?;
                stmt_raw.bind_f64(3, *up)?;
                stmt_raw.bind_f64(4, *down)?;
                stmt_raw.step()?;

                stmt_bw.reset();
                stmt_bw.bind_text(1, nic)?;
                stmt_bw.bind_f64(2, *up)?;
                stmt_bw.bind_f64(3, *down)?;
                stmt_bw.step()?;
            }
            Ok(())
        })();

        if res.is_ok() {
            conn.exec_batch("COMMIT;")
        } else {
            let _ = conn.exec_batch("ROLLBACK;");
            res
        }
    }

    pub fn persist_hardware_batch(&self, batch: &[(i64, String, f64)]) -> Result<(), String> {
        if batch.is_empty() {
            return Ok(());
        }
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        conn.exec_batch("BEGIN IMMEDIATE TRANSACTION;")?;
        let res = (|| -> Result<(), String> {
            let mut stmt = conn.prepare(
                "INSERT OR REPLACE INTO hardware_stats_raw (timestamp, stat_type, value)
                 VALUES (?1, ?2, ?3)",
            )?;
            for (ts, stat, val) in batch {
                stmt.reset();
                stmt.bind_i64(1, *ts)?;
                stmt.bind_text(2, stat)?;
                stmt.bind_f64(3, *val)?;
                stmt.step()?;
            }
            Ok(())
        })();

        if res.is_ok() {
            conn.exec_batch("COMMIT;")
        } else {
            let _ = conn.exec_batch("ROLLBACK;");
            res
        }
    }

    pub fn get_speed_history(
        &self,
        start_ts: i64,
        end_ts: i64,
        interface_name: Option<&str>,
        max_points: usize,
        raw_only: bool,
    ) -> Vec<SpeedSample> {
        let Ok(conn) = self.conn.lock() else {
            return Vec::new();
        };
        let mut results = Vec::new();
        let nic_filter =
            interface_name.filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("all"));

        if raw_only {
            self.append_tier_samples(
                &conn,
                "speed_history_raw",
                true,
                1,
                start_ts,
                end_ts,
                nic_filter,
                &mut results,
            );
        } else {
            self.append_tier_samples(
                &conn,
                "speed_history_hour",
                false,
                3600,
                start_ts,
                end_ts,
                nic_filter,
                &mut results,
            );
            self.append_tier_samples(
                &conn,
                "speed_history_minute",
                false,
                60,
                start_ts,
                end_ts,
                nic_filter,
                &mut results,
            );
            self.append_tier_samples(
                &conn,
                "speed_history_raw",
                true,
                1,
                start_ts,
                end_ts,
                nic_filter,
                &mut results,
            );
        }

        results.sort_by_key(|s| s.timestamp);
        results.dedup_by_key(|s| s.timestamp);

        if max_points > 0 && results.len() > max_points {
            downsample_speed(&results, max_points)
        } else {
            results
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn append_tier_samples(
        &self,
        conn: &SqliteConn,
        table: &str,
        is_raw: bool,
        tier_seconds: i64,
        start_ts: i64,
        end_ts: i64,
        nic_filter: Option<&str>,
        out: &mut Vec<SpeedSample>,
    ) {
        if start_ts > end_ts {
            return;
        }
        let sql = if is_raw {
            if nic_filter.is_some() {
                format!(
                    "SELECT timestamp, upload_bytes_sec, download_bytes_sec, upload_bytes_sec, download_bytes_sec, 1
                     FROM {table}
                     WHERE timestamp >= ?1 AND timestamp <= ?2 AND interface_name = ?3
                     ORDER BY timestamp ASC"
                )
            } else {
                format!(
                    "SELECT timestamp,
                            SUM(upload_bytes_sec),
                            SUM(download_bytes_sec),
                            SUM(upload_bytes_sec),
                            SUM(download_bytes_sec),
                            1
                     FROM {table}
                     WHERE timestamp >= ?1 AND timestamp <= ?2
                     GROUP BY timestamp
                     ORDER BY timestamp ASC"
                )
            }
        } else if nic_filter.is_some() {
            format!(
                "SELECT timestamp, upload_avg, download_avg, upload_max, download_max, sample_count
                 FROM {table}
                 WHERE timestamp >= ?1 AND timestamp <= ?2 AND interface_name = ?3
                 ORDER BY timestamp ASC"
            )
        } else {
            format!(
                "SELECT timestamp,
                        SUM(upload_avg),
                        SUM(download_avg),
                        SUM(upload_max),
                        SUM(download_max),
                        MAX(sample_count)
                 FROM {table}
                 WHERE timestamp >= ?1 AND timestamp <= ?2
                 GROUP BY timestamp
                 ORDER BY timestamp ASC"
            )
        };

        let Ok(mut stmt) = conn.prepare(&sql) else {
            return;
        };
        let _ = stmt.bind_i64(1, start_ts);
        let _ = stmt.bind_i64(2, end_ts);
        if let Some(nic) = nic_filter {
            let _ = stmt.bind_text(3, nic);
        }

        while let Ok(true) = stmt.step() {
            out.push(SpeedSample {
                timestamp: stmt.col_i64(0),
                upload_avg: stmt.col_f64(1).max(0.0),
                download_avg: stmt.col_f64(2).max(0.0),
                upload_max: stmt.col_f64(3).max(0.0),
                download_max: stmt.col_f64(4).max(0.0),
                sample_count: stmt.col_i64(5).max(1),
                tier_seconds,
            });
        }
    }

    pub fn get_hardware_history(
        &self,
        stat_type: &str,
        start_ts: i64,
        end_ts: i64,
        max_points: usize,
    ) -> Vec<HardwareSample> {
        let Ok(conn) = self.conn.lock() else {
            return Vec::new();
        };
        let mut results = Vec::new();

        for (table, is_raw, tier_seconds) in [
            ("hardware_stats_hour", false, 3600i64),
            ("hardware_stats_minute", false, 60i64),
            ("hardware_stats_raw", true, 1i64),
        ] {
            let sql = if is_raw {
                format!(
                    "SELECT timestamp, value, value, 1 FROM {table}
                     WHERE stat_type = ?1 AND timestamp >= ?2 AND timestamp <= ?3
                     ORDER BY timestamp ASC"
                )
            } else {
                format!(
                    "SELECT timestamp, avg_value, max_value, sample_count FROM {table}
                     WHERE stat_type = ?1 AND timestamp >= ?2 AND timestamp <= ?3
                     ORDER BY timestamp ASC"
                )
            };
            if let Ok(mut stmt) = conn.prepare(&sql) {
                let _ = stmt.bind_text(1, stat_type);
                let _ = stmt.bind_i64(2, start_ts);
                let _ = stmt.bind_i64(3, end_ts);
                while let Ok(true) = stmt.step() {
                    results.push(HardwareSample {
                        timestamp: stmt.col_i64(0),
                        avg_value: stmt.col_f64(1),
                        max_value: stmt.col_f64(2),
                        sample_count: stmt.col_i64(3).max(1),
                        tier_seconds,
                    });
                }
            }
        }

        results.sort_by_key(|s| s.timestamp);
        results.dedup_by_key(|s| s.timestamp);

        if max_points > 0 && results.len() > max_points {
            let step = (results.len() as f64 / max_points as f64).ceil() as usize;
            results.into_iter().step_by(step.max(1)).collect()
        } else {
            results
        }
    }

    pub fn get_total_bandwidth_for_period(
        &self,
        start_ts: i64,
        end_ts: i64,
        interface_name: Option<&str>,
    ) -> (f64, f64) {
        let samples = self.get_speed_history(start_ts, end_ts, interface_name, 0, false);
        let mut total_up = 0.0;
        let mut total_down = 0.0;
        for s in samples {
            let weight = if s.tier_seconds == 1 {
                1.0
            } else {
                s.sample_count as f64
            };
            total_up += s.upload_avg * weight;
            total_down += s.download_avg * weight;
        }
        (total_up, total_down)
    }

    pub fn get_distinct_interfaces(&self) -> Vec<String> {
        let Ok(conn) = self.conn.lock() else {
            return Vec::new();
        };
        let mut set = std::collections::BTreeSet::new();
        for table in [
            "speed_history_raw",
            "speed_history_minute",
            "speed_history_hour",
            "bandwidth_history",
        ] {
            let sql = format!("SELECT DISTINCT interface_name FROM {table}");
            if let Ok(mut stmt) = conn.prepare(&sql) {
                while let Ok(true) = stmt.step() {
                    let nic = stmt.col_text(0);
                    if !nic.trim().is_empty() {
                        set.insert(nic);
                    }
                }
            }
        }
        set.into_iter().collect()
    }

    pub fn load_usage_counter(&self) -> UsageCounterRow {
        let Ok(conn) = self.conn.lock() else {
            return UsageCounterRow::default();
        };
        let Ok(mut stmt) = conn.prepare(
            "SELECT cumulative_up, cumulative_down, anchor_up, anchor_down, period_key, updated_ts
             FROM usage_counter WHERE id = 1",
        ) else {
            return UsageCounterRow::default();
        };
        if let Ok(true) = stmt.step() {
            UsageCounterRow {
                cumulative_up: stmt.col_f64(0),
                cumulative_down: stmt.col_f64(1),
                anchor_up: stmt.col_f64(2),
                anchor_down: stmt.col_f64(3),
                period_key: stmt.col_text(4),
                updated_ts: stmt.col_i64(5),
            }
        } else {
            UsageCounterRow::default()
        }
    }

    pub fn save_usage_counter(&self, row: &UsageCounterRow) -> Result<(), String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        let mut stmt = conn.prepare(
            "UPDATE usage_counter
             SET cumulative_up = ?1,
                 cumulative_down = ?2,
                 anchor_up = ?3,
                 anchor_down = ?4,
                 period_key = ?5,
                 updated_ts = ?6
             WHERE id = 1",
        )?;
        stmt.bind_f64(1, row.cumulative_up)?;
        stmt.bind_f64(2, row.cumulative_down)?;
        stmt.bind_f64(3, row.anchor_up)?;
        stmt.bind_f64(4, row.anchor_down)?;
        stmt.bind_text(5, &row.period_key)?;
        stmt.bind_i64(6, row.updated_ts)?;
        stmt.step()?;
        Ok(())
    }

    // ========================================================================
    // Firewall Rule Management
    // ========================================================================

    pub fn insert_blocked_rule(
        &self,
        target_type: &str,
        target_value: &str,
        display_name: &str,
        rule_name: &str,
        created_ts: i64,
    ) -> Result<i64, String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        let mut del_stmt = conn.prepare(
            "DELETE FROM blocked_firewall_rules WHERE target_type = ?1 AND (target_value = ?2 OR rule_name = ?3)",
        )?;
        del_stmt.bind_text(1, target_type)?;
        del_stmt.bind_text(2, target_value)?;
        del_stmt.bind_text(3, rule_name)?;
        del_stmt.step()?;

        let mut stmt = conn.prepare(
            "INSERT INTO blocked_firewall_rules (target_type, target_value, display_name, rule_name, created_ts)
             VALUES (?1, ?2, ?3, ?4, ?5)",
        )?;
        stmt.bind_text(1, target_type)?;
        stmt.bind_text(2, target_value)?;
        stmt.bind_text(3, display_name)?;
        stmt.bind_text(4, rule_name)?;
        stmt.bind_i64(5, created_ts)?;
        stmt.step()?;

        let mut id_stmt = conn.prepare("SELECT last_insert_rowid()")?;
        if id_stmt.step()? {
            Ok(id_stmt.col_i64(0))
        } else {
            Ok(0)
        }
    }

    pub fn delete_blocked_rule(&self, target_type: &str, target_value: &str) -> Result<(), String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        let mut stmt = conn.prepare(
            "DELETE FROM blocked_firewall_rules WHERE target_type = ?1 AND (target_value = ?2 OR rule_name = ?2)",
        )?;
        stmt.bind_text(1, target_type)?;
        stmt.bind_text(2, target_value)?;
        stmt.step()?;
        Ok(())
    }

    pub fn delete_blocked_rule_by_name(&self, rule_name: &str) -> Result<(), String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        let mut stmt = conn.prepare("DELETE FROM blocked_firewall_rules WHERE rule_name = ?1")?;
        stmt.bind_text(1, rule_name)?;
        stmt.step()?;
        Ok(())
    }

    pub fn get_blocked_rules(&self) -> Result<Vec<BlockedRule>, String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        let mut stmt = conn.prepare(
            "SELECT id, target_type, target_value, display_name, rule_name, created_ts
             FROM blocked_firewall_rules
             ORDER BY id ASC",
        )?;
        let mut rules = Vec::new();
        while stmt.step()? {
            rules.push(BlockedRule {
                id: stmt.col_i64(0),
                target_type: stmt.col_text(1),
                target_value: stmt.col_text(2),
                display_name: stmt.col_text(3),
                rule_name: stmt.col_text(4),
                created_ts: stmt.col_i64(5),
            });
        }
        Ok(rules)
    }

    pub fn get_all_blocked_rules(&self) -> Vec<BlockedRule> {
        self.get_blocked_rules().unwrap_or_default()
    }

    pub fn list_blocked_rules(&self) -> Result<Vec<BlockedRule>, String> {
        self.get_blocked_rules()
    }

    pub fn is_target_blocked(&self, target_type: &str, target_value: &str) -> bool {
        let Ok(conn) = self.conn.lock() else {
            return false;
        };
        let Ok(mut stmt) = conn.prepare(
            "SELECT 1 FROM blocked_firewall_rules WHERE target_type = ?1 AND (target_value = ?2 OR rule_name = ?2) LIMIT 1",
        ) else {
            return false;
        };
        if stmt.bind_text(1, target_type).is_err() || stmt.bind_text(2, target_value).is_err() {
            return false;
        }
        stmt.step().unwrap_or(false)
    }

    pub fn find_blocked_rule(&self, target_type: &str, target_value: &str) -> Option<BlockedRule> {
        let Ok(conn) = self.conn.lock() else {
            return None;
        };
        let Ok(mut stmt) = conn.prepare(
            "SELECT id, target_type, target_value, display_name, rule_name, created_ts
             FROM blocked_firewall_rules
             WHERE target_type = ?1 AND (target_value = ?2 OR rule_name = ?2)
             LIMIT 1",
        ) else {
            return None;
        };
        if stmt.bind_text(1, target_type).is_err() || stmt.bind_text(2, target_value).is_err() {
            return None;
        }
        if stmt.step().ok()? {
            Some(BlockedRule {
                id: stmt.col_i64(0),
                target_type: stmt.col_text(1),
                target_value: stmt.col_text(2),
                display_name: stmt.col_text(3),
                rule_name: stmt.col_text(4),
                created_ts: stmt.col_i64(5),
            })
        } else {
            None
        }
    }

    pub fn run_maintenance(&self, keep_data_days: i64, force_prune: bool) -> Result<(), String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        let now = Utc::now().timestamp();

        let current_ret: i64 = conn
            .query_metadata("current_retention_days")
            .and_then(|s| s.parse().ok())
            .unwrap_or(365);

        let effective_retention_days = if keep_data_days < current_ret && !force_prune {
            let scheduled_at: Option<i64> = conn
                .query_metadata("prune_scheduled_at")
                .and_then(|s| s.parse().ok());

            match scheduled_at {
                Some(ts) if now >= ts => {
                    let _ = conn.set_metadata("current_retention_days", &keep_data_days.to_string());
                    let _ = conn.exec_batch(
                        "DELETE FROM metadata WHERE key IN ('prune_scheduled_at', 'pending_retention_days');",
                    );
                    keep_data_days
                }
                Some(_) => current_ret,
                None => {
                    let due = now + PRUNE_GRACE_PERIOD_SECONDS;
                    let _ = conn.set_metadata("prune_scheduled_at", &due.to_string());
                    let _ =
                        conn.set_metadata("pending_retention_days", &keep_data_days.to_string());
                    current_ret
                }
            }
        } else {
            let _ = conn.set_metadata("current_retention_days", &keep_data_days.to_string());
            let _ = conn.exec_batch(
                "DELETE FROM metadata WHERE key IN ('prune_scheduled_at', 'pending_retention_days');",
            );
            keep_data_days
        };

        let raw_cutoff = ((now - RAW_RETENTION_SECONDS) / 60) * 60;
        let min_cutoff = ((now - MINUTE_RETENTION_DAYS * 86_400) / 3600) * 3600;
        let hr_cutoff = now - effective_retention_days.max(1) * 86_400;

        let batch_sql = format!(
            "BEGIN IMMEDIATE TRANSACTION;
             INSERT OR REPLACE INTO speed_history_minute
             (timestamp, interface_name, upload_avg, download_avg, upload_max, download_max, sample_count)
             SELECT (timestamp / 60) * 60 AS bucket,
                    interface_name,
                    AVG(upload_bytes_sec),
                    AVG(download_bytes_sec),
                    MAX(upload_bytes_sec),
                    MAX(download_bytes_sec),
                    COUNT(*)
             FROM speed_history_raw
             WHERE timestamp < {raw_cutoff}
             GROUP BY bucket, interface_name;
             DELETE FROM speed_history_raw WHERE timestamp < {raw_cutoff};

             INSERT OR REPLACE INTO speed_history_hour
             (timestamp, interface_name, upload_avg, download_avg, upload_max, download_max, sample_count)
             SELECT (timestamp / 3600) * 3600 AS bucket,
                    interface_name,
                    SUM(upload_avg * sample_count) / MAX(1, SUM(sample_count)),
                    SUM(download_avg * sample_count) / MAX(1, SUM(sample_count)),
                    MAX(upload_max),
                    MAX(download_max),
                    SUM(sample_count)
             FROM speed_history_minute
             WHERE timestamp < {min_cutoff}
             GROUP BY bucket, interface_name;
             DELETE FROM speed_history_minute WHERE timestamp < {min_cutoff};

             INSERT OR REPLACE INTO hardware_stats_minute
             (timestamp, stat_type, avg_value, max_value, sample_count)
             SELECT (timestamp / 60) * 60 AS bucket,
                    stat_type,
                    AVG(value),
                    MAX(value),
                    COUNT(*)
             FROM hardware_stats_raw
             WHERE timestamp < {raw_cutoff}
             GROUP BY bucket, stat_type;
             DELETE FROM hardware_stats_raw WHERE timestamp < {raw_cutoff};

             INSERT OR REPLACE INTO hardware_stats_hour
             (timestamp, stat_type, avg_value, max_value, sample_count)
             SELECT (timestamp / 3600) * 3600 AS bucket,
                    stat_type,
                    SUM(avg_value * sample_count) / MAX(1, SUM(sample_count)),
                    MAX(max_value),
                    SUM(sample_count)
             FROM hardware_stats_minute
             WHERE timestamp < {min_cutoff}
             GROUP BY bucket, stat_type;
             DELETE FROM hardware_stats_minute WHERE timestamp < {min_cutoff};

             DELETE FROM speed_history_hour WHERE timestamp < {hr_cutoff};
             DELETE FROM hardware_stats_hour WHERE timestamp < {hr_cutoff};
             COMMIT;"
        );

        conn.exec_batch(&batch_sql)?;
        conn.set_metadata("last_maintenance_at", &now.to_string())?;

        let last_vac: i64 = conn
            .query_metadata("last_vacuum_at")
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);

        if now - last_vac >= VACUUM_INTERVAL_SECONDS {
            let _ = conn.exec_batch("VACUUM;");
            let _ = conn.set_metadata("last_vacuum_at", &now.to_string());
        }

        Ok(())
    }
}

pub fn compute_data_cap_period_key(
    cycle: &str,
    reset_day: u32,
    reset_weekday: u32,
    custom_days: u32,
    anchor_ts: i64,
) -> String {
    let now = Local::now();
    match cycle {
        "daily" => format!("daily:{:04}-{:02}-{:02}", now.year(), now.month(), now.day()),
        "weekly" => {
            let current_wd = now.weekday().num_days_from_monday();
            let diff = (7 + current_wd - (reset_weekday % 7)) % 7;
            let start_date = now.date_naive() - chrono::Duration::days(diff as i64);
            format!("weekly:{}", start_date.format("%Y-%m-%d"))
        }
        "custom" => {
            let span_sec = (custom_days.max(1) as i64) * 86_400;
            let base = if anchor_ts > 0 { anchor_ts } else { 0 };
            let bucket = (now.timestamp() - base).max(0) / span_sec;
            format!("custom:{base}:{span_sec}:{bucket}")
        }
        _ => {
            let rday = reset_day.clamp(1, 28);
            let (mut yr, mut mo) = (now.year(), now.month());
            if now.day() < rday {
                if mo == 1 {
                    yr -= 1;
                    mo = 12;
                } else {
                    mo -= 1;
                }
            }
            format!("monthly:{yr:04}-{mo:02}-d{rday:02}")
        }
    }
}

pub fn local_midnight_timestamp() -> i64 {
    let now = Local::now();
    now.date_naive()
        .and_hms_opt(0, 0, 0)
        .and_then(|ndt| ndt.and_local_timezone(Local).single())
        .map(|dt| dt.timestamp())
        .unwrap_or_else(|| now.timestamp() - (now.hour() as i64 * 3600))
}

pub fn local_month_start_timestamp() -> i64 {
    let now = Local::now();
    chrono::NaiveDate::from_ymd_opt(now.year(), now.month(), 1)
        .and_then(|d| d.and_hms_opt(0, 0, 0))
        .and_then(|ndt| ndt.and_local_timezone(Local).single())
        .map(|dt| dt.timestamp())
        .unwrap_or_else(|| now.timestamp() - (now.day() as i64 * 86_400))
}

fn downsample_speed(samples: &[SpeedSample], max_points: usize) -> Vec<SpeedSample> {
    if samples.len() <= max_points || max_points == 0 {
        return samples.to_vec();
    }
    let chunk_size = (samples.len() as f64 / max_points as f64).ceil() as usize;
    let mut out = Vec::with_capacity(max_points);
    for chunk in samples.chunks(chunk_size.max(1)) {
        if chunk.is_empty() {
            continue;
        }
        let mut up_sum = 0.0;
        let mut down_sum = 0.0;
        let mut up_max = 0.0_f64;
        let mut down_max = 0.0_f64;
        let mut total_count = 0i64;
        for c in chunk {
            up_sum += c.upload_avg * c.sample_count as f64;
            down_sum += c.download_avg * c.sample_count as f64;
            up_max = up_max.max(c.upload_max);
            down_max = down_max.max(c.download_max);
            total_count += c.sample_count;
        }
        let denom = total_count.max(1) as f64;
        out.push(SpeedSample {
            timestamp: chunk[chunk.len() / 2].timestamp,
            upload_avg: up_sum / denom,
            download_avg: down_sum / denom,
            upload_max: up_max,
            download_max: down_max,
            sample_count: total_count,
            tier_seconds: chunk[0].tier_seconds,
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_sqlite_three_tier_rollup_and_integral() {
        let tmp_path =
            std::env::temp_dir().join(format!("nst_test_{}.db", uuid::Uuid::new_v4().simple()));
        let db = Database::open(&tmp_path).expect("open db");
        let now = Utc::now().timestamp();

        let old_ts = ((now - 35 * 86_400) / 3600) * 3600;
        let mut batch = Vec::new();
        for i in 0..10 {
            batch.push((old_ts + i, "Ethernet".to_string(), 1000.0, 5000.0));
        }
        for i in 0..5 {
            batch.push((now - 10 + i, "Ethernet".to_string(), 2000.0, 8000.0));
        }
        db.persist_speed_batch(&batch).expect("persist");

        db.run_maintenance(365, true).expect("maintenance 1");
        db.run_maintenance(365, true).expect("maintenance 2");

        let (up_total, down_total) = db.get_total_bandwidth_for_period(0, now + 10, None);
        assert!((up_total - 20_000.0).abs() < 1e-3);
        assert!((down_total - 90_000.0).abs() < 1e-3);

        let _ = std::fs::remove_file(&tmp_path);
    }

    #[test]
    fn test_firewall_rules_crud() {
        let tmp_path =
            std::env::temp_dir().join(format!("nst_test_fw_{}.db", uuid::Uuid::new_v4().simple()));
        let db = Database::open(&tmp_path).expect("open db");
        let now = Utc::now().timestamp();

        let id = db
            .insert_blocked_rule("app", "C:\\Test\\app.exe", "app.exe", "NetSpeedTray_Block_app", now)
            .expect("insert");
        assert!(id > 0);

        assert!(db.is_target_blocked("app", "C:\\Test\\app.exe"));
        assert!(!db.is_target_blocked("app", "C:\\Other\\other.exe"));

        let rules = db.get_blocked_rules().expect("get rules");
        assert_eq!(rules.len(), 1);
        assert_eq!(rules[0].target_value, "C:\\Test\\app.exe");
        assert_eq!(rules[0].display_name, "app.exe");
        assert_eq!(rules[0].rule_name, "NetSpeedTray_Block_app");

        db.delete_blocked_rule("app", "C:\\Test\\app.exe").expect("delete");
        assert!(!db.is_target_blocked("app", "C:\\Test\\app.exe"));
        assert_eq!(db.get_blocked_rules().expect("get rules").len(), 0);

        let _ = std::fs::remove_file(&tmp_path);
    }
}
