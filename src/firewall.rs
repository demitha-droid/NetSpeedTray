//! Windows Defender Firewall backend and rule manager.
//!
//! Provides application and IP connection blocking (Glasswire-style) via Windows `netsh advfirewall`.
//! Supports silent execution when elevated, or seamless standard UAC prompt elevation via `ShellExecuteW` / `powershell`.
//! Rules are persisted in SQLite `blocked_firewall_rules` and synchronized with Windows Defender Firewall.

pub use crate::database::BlockedRule;
use crate::database::Database;
use chrono::Utc;
use std::collections::HashSet;
use std::path::Path;
use std::process::Command;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x08000000;

/// Checks if the current process is running with Administrator / elevated token.
#[cfg(windows)]
pub fn is_elevated() -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::Security::{
        GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    unsafe {
        let mut token: HANDLE = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return false;
        }
        let mut elevation = TOKEN_ELEVATION { TokenIsElevated: 0 };
        let mut return_length: u32 = 0;
        let res = GetTokenInformation(
            token,
            TokenElevation,
            &mut elevation as *mut _ as *mut _,
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut return_length,
        );
        CloseHandle(token);
        res != 0 && elevation.TokenIsElevated != 0
    }
}

#[cfg(not(windows))]
pub fn is_elevated() -> bool {
    false
}

/// Executes a netsh command silently with CREATE_NO_WINDOW when elevated.
#[cfg(windows)]
fn run_netsh_elevated(args: &[&str]) -> Result<String, String> {
    let mut cmd = Command::new("netsh");
    cmd.args(args);
    cmd.creation_flags(CREATE_NO_WINDOW);

    let output = cmd.output().map_err(|e| format!("Failed to execute netsh: {e}"))?;
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();

    if !output.status.success() {
        let combined = format!("{stdout} {stderr}");
        if combined.contains("No rules match") {
            return Ok(stdout);
        }
        return Err(format!(
            "netsh exited with {:?}: {}",
            output.status.code(),
            combined.trim()
        ));
    }
    Ok(stdout)
}

#[cfg(not(windows))]
fn run_netsh_elevated(_args: &[&str]) -> Result<String, String> {
    Err("Firewall management is only supported on Windows".to_string())
}

/// Requests standard Windows UAC elevation via `ShellExecuteW` with verb `"runas"`.
/// Falls back to PowerShell Start-Process -Verb runAs if ShellExecute is unavailable.
#[cfg(windows)]
fn run_netsh_uac(args_str: &str) -> Result<(), String> {
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE;

    let verb: Vec<u16> = "runas\0".encode_utf16().collect();
    let file: Vec<u16> = "netsh.exe\0".encode_utf16().collect();
    let params: Vec<u16> = format!("{args_str}\0").encode_utf16().collect();

    let res = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            verb.as_ptr(),
            file.as_ptr(),
            params.as_ptr(),
            std::ptr::null(),
            SW_HIDE,
        )
    };

    if (res as usize) > 32 {
        return Ok(());
    }

    // PowerShell fallback
    let ps_cmd = format!(
        "Start-Process netsh -ArgumentList '{}' -Verb runAs -Wait",
        args_str.replace('\'', "''")
    );
    let mut cmd = Command::new("powershell");
    cmd.args(&["-WindowStyle", "Hidden", "-Command", &ps_cmd]);
    cmd.creation_flags(CREATE_NO_WINDOW);

    match cmd.status() {
        Ok(st) if st.success() => Ok(()),
        Ok(st) => Err(format!(
            "PowerShell elevation failed with exit code {:?}",
            st.code()
        )),
        Err(e) => Err(format!(
            "ShellExecuteW failed (code {}) and PowerShell fallback failed: {e}",
            res as usize
        )),
    }
}

#[cfg(not(windows))]
fn run_netsh_uac(_args_str: &str) -> Result<(), String> {
    Err("Firewall management is only supported on Windows".to_string())
}

/// Runs compound commands (e.g. Inbound + Outbound rule creation) in a single UAC prompt via cmd.exe.
#[cfg(windows)]
fn run_compound_uac(cmd_str: &str) -> Result<(), String> {
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE;

    let verb: Vec<u16> = "runas\0".encode_utf16().collect();
    let file: Vec<u16> = "cmd.exe\0".encode_utf16().collect();
    let params: Vec<u16> = format!("/c \"{cmd_str}\"\0").encode_utf16().collect();

    let res = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            verb.as_ptr(),
            file.as_ptr(),
            params.as_ptr(),
            std::ptr::null(),
            SW_HIDE,
        )
    };

    if (res as usize) > 32 {
        return Ok(());
    }

    let ps_cmd = format!(
        "Start-Process cmd -ArgumentList '/c \"{}\"' -Verb runAs -Wait",
        cmd_str.replace('\'', "''")
    );
    let mut cmd = Command::new("powershell");
    cmd.args(&["-WindowStyle", "Hidden", "-Command", &ps_cmd]);
    cmd.creation_flags(CREATE_NO_WINDOW);

    match cmd.status() {
        Ok(st) if st.success() => Ok(()),
        Ok(st) => Err(format!(
            "PowerShell elevation failed with exit code {:?}",
            st.code()
        )),
        Err(e) => Err(format!(
            "ShellExecuteW failed (code {}) and PowerShell fallback failed: {e}",
            res as usize
        )),
    }
}

#[cfg(not(windows))]
fn run_compound_uac(_cmd_str: &str) -> Result<(), String> {
    Err("Firewall management is only supported on Windows".to_string())
}

/// Executes a netsh command using elevated silent mode or UAC elevation as needed.
pub fn execute_netsh(args_tokens: &[&str], full_args_str: &str) -> Result<String, String> {
    if is_elevated() {
        run_netsh_elevated(args_tokens)
    } else {
        run_netsh_uac(full_args_str)?;
        Ok(String::new())
    }
}

/// Generates a standardized rule name for an application block: `NetSpeedTray_Block_<name>_<hash>`.
pub fn generate_app_rule_name(exe_path: &str, display_name: &str) -> String {
    use sha2::{Digest, Sha256};
    let name_part = if !display_name.trim().is_empty() {
        display_name.trim()
    } else {
        Path::new(exe_path)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("app")
    };
    let safe_name: String = name_part
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();

    let mut hasher = Sha256::new();
    hasher.update(exe_path.to_ascii_lowercase().as_bytes());
    let hash = hasher.finalize();
    let hash_hex = format!("{:02x}{:02x}{:02x}{:02x}", hash[0], hash[1], hash[2], hash[3]);

    format!("NetSpeedTray_Block_{}_{}", safe_name, hash_hex)
}

/// Cleans an IP address string by trimming brackets, whitespace, and port suffixes.
pub fn clean_ip_str(raw: &str) -> String {
    let s = raw.trim();
    if s.starts_with('[') {
        if let Some(end_bracket) = s.find(']') {
            return s[1..end_bracket].to_string();
        }
    }
    if let Some((host, _port)) = s.rsplit_once(':') {
        if !host.contains(':') {
            return host.trim().to_string();
        }
    }
    s.trim_end_matches(']').to_string()
}

/// Creates outbound and inbound Windows Defender Firewall rules for an application.
pub fn block_app(exe_path: &str, display_name: &str, db: &Database) -> Result<(), String> {
    let clean_path = exe_path.trim();
    if clean_path.is_empty() {
        return Err("Executable path cannot be empty".to_string());
    }

    let disp_name = if display_name.trim().is_empty() {
        Path::new(clean_path)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(clean_path)
    } else {
        display_name.trim()
    };

    let rule_name = generate_app_rule_name(clean_path, disp_name);

    let out_args = [
        "advfirewall",
        "firewall",
        "add",
        "rule",
        &format!("name={rule_name}"),
        "dir=out",
        "action=block",
        &format!("program={clean_path}"),
        "enable=yes",
    ];
    let in_args = [
        "advfirewall",
        "firewall",
        "add",
        "rule",
        &format!("name={rule_name}"),
        "dir=in",
        "action=block",
        &format!("program={clean_path}"),
        "enable=yes",
    ];

    if is_elevated() {
        run_netsh_elevated(&out_args)?;
        run_netsh_elevated(&in_args)?;
    } else {
        let cmd_str = format!(
            "netsh advfirewall firewall add rule name=\"{rule_name}\" dir=out action=block program=\"{clean_path}\" enable=yes & netsh advfirewall firewall add rule name=\"{rule_name}\" dir=in action=block program=\"{clean_path}\" enable=yes"
        );
        run_compound_uac(&cmd_str)?;
    }

    db.insert_blocked_rule("app", clean_path, disp_name, &rule_name, Utc::now().timestamp())?;
    Ok(())
}

/// Deletes inbound and outbound Windows Defender Firewall rules for an application.
pub fn unblock_app(exe_path: &str, db: &Database) -> Result<(), String> {
    let clean_path = exe_path.trim();
    if clean_path.is_empty() {
        return Err("Executable path cannot be empty".to_string());
    }

    let rule_name = if let Some(rule) = db.find_blocked_rule("app", clean_path) {
        rule.rule_name
    } else {
        let filename = Path::new(clean_path)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("");
        let matching = db
            .get_blocked_rules()
            .unwrap_or_default()
            .into_iter()
            .find(|r| {
                r.target_type == "app"
                    && (r.target_value.eq_ignore_ascii_case(clean_path)
                        || r.display_name.eq_ignore_ascii_case(clean_path)
                        || (!filename.is_empty() && r.display_name.eq_ignore_ascii_case(filename)))
            });
        matching
            .map(|r| r.rule_name)
            .unwrap_or_else(|| generate_app_rule_name(clean_path, filename))
    };

    let del_args = [
        "advfirewall",
        "firewall",
        "delete",
        "rule",
        &format!("name={rule_name}"),
    ];
    let full_str = format!("advfirewall firewall delete rule name=\"{rule_name}\"");

    let _ = execute_netsh(&del_args, &full_str);

    db.delete_blocked_rule("app", clean_path)?;
    db.delete_blocked_rule_by_name(&rule_name)?;
    Ok(())
}

/// Creates an outbound Windows Defender Firewall rule blocking traffic to a specific remote IP.
pub fn block_ip(ip: &str, db: &Database) -> Result<(), String> {
    let clean_ip = clean_ip_str(ip);
    if clean_ip.is_empty() {
        return Err("IP address cannot be empty".to_string());
    }

    let rule_name = format!("NetSpeedTray_Block_IP_{clean_ip}");
    let add_args = [
        "advfirewall",
        "firewall",
        "add",
        "rule",
        &format!("name={rule_name}"),
        "dir=out",
        "action=block",
        &format!("remoteip={clean_ip}"),
        "enable=yes",
    ];
    let full_str = format!(
        "advfirewall firewall add rule name=\"{rule_name}\" dir=out action=block remoteip=\"{clean_ip}\" enable=yes"
    );

    execute_netsh(&add_args, &full_str)?;
    db.insert_blocked_rule("ip", &clean_ip, &clean_ip, &rule_name, Utc::now().timestamp())?;
    Ok(())
}

/// Deletes the Windows Defender Firewall rule blocking a specific remote IP.
pub fn unblock_ip(ip: &str, db: &Database) -> Result<(), String> {
    let clean_ip = clean_ip_str(ip);
    if clean_ip.is_empty() {
        return Err("IP address cannot be empty".to_string());
    }

    let rule_name = format!("NetSpeedTray_Block_IP_{clean_ip}");
    let del_args = [
        "advfirewall",
        "firewall",
        "delete",
        "rule",
        &format!("name={rule_name}"),
    ];
    let full_str = format!("advfirewall firewall delete rule name=\"{rule_name}\"");

    let _ = execute_netsh(&del_args, &full_str);
    db.delete_blocked_rule("ip", &clean_ip)?;
    db.delete_blocked_rule_by_name(&rule_name)?;
    Ok(())
}

/// Checks if an application is blocked by matching `exe_path` and `proc_name` against active rules.
pub fn is_app_blocked(exe_path: Option<&str>, proc_name: &str, db: &Database) -> bool {
    let rules = db.get_blocked_rules().unwrap_or_default();
    is_app_blocked_in_rules(exe_path, proc_name, &rules)
}

/// Fast in-memory check for application block status against preloaded rules.
pub fn is_app_blocked_in_rules(
    exe_path: Option<&str>,
    proc_name: &str,
    rules: &[BlockedRule],
) -> bool {
    let proc_lower = proc_name.to_ascii_lowercase();
    let exe_lower = exe_path.map(|p| p.to_ascii_lowercase());

    for rule in rules {
        if rule.target_type != "app" {
            continue;
        }
        let rule_val_lower = rule.target_value.to_ascii_lowercase();
        let rule_disp_lower = rule.display_name.to_ascii_lowercase();

        // 1. Direct display name / process name match
        if rule_disp_lower == proc_lower {
            return true;
        }

        // 2. Full executable path match
        if let Some(ref p) = exe_lower {
            if &rule_val_lower == p {
                return true;
            }
        }

        // 3. Filename match from stored executable target_value
        let filename = Path::new(&rule.target_value)
            .file_name()
            .and_then(|n| n.to_str())
            .map(|n| n.to_ascii_lowercase());
        if let Some(fname) = filename {
            if fname == proc_lower {
                return true;
            }
        }
    }
    false
}

/// Checks if an IP address is blocked by matching against active rules.
pub fn is_ip_blocked(ip: &str, db: &Database) -> bool {
    let rules = db.get_blocked_rules().unwrap_or_default();
    is_ip_blocked_in_rules(ip, &rules)
}

/// Fast in-memory check for IP block status against preloaded rules.
pub fn is_ip_blocked_in_rules(ip: &str, rules: &[BlockedRule]) -> bool {
    let ip_clean = clean_ip_str(ip);
    if ip_clean.is_empty() {
        return false;
    }
    for rule in rules {
        if rule.target_type == "ip" {
            let rule_ip = clean_ip_str(&rule.target_value);
            if rule_ip.eq_ignore_ascii_case(&ip_clean) {
                return true;
            }
        }
    }
    false
}

/// Returns all blocked firewall rules stored in the database.
pub fn get_all_blocked_rules(db: &Database) -> Vec<BlockedRule> {
    db.get_blocked_rules().unwrap_or_default()
}

/// Queries active `netsh advfirewall firewall show rule name=all` filtered by `NetSpeedTray_`
/// to keep database and system in sync.
pub fn sync_rules(db: &Database) {
    #[cfg(windows)]
    {
        let mut cmd = Command::new("netsh");
        cmd.args(&["advfirewall", "firewall", "show", "rule", "name=all"]);
        cmd.creation_flags(CREATE_NO_WINDOW);

        let output = match cmd.output() {
            Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout).to_string(),
            _ => return,
        };

        struct ParsedRule {
            rule_name: String,
            program: Option<String>,
            remote_ip: Option<String>,
            action: String,
            enabled: bool,
        }

        let mut active_netsh_rules: Vec<ParsedRule> = Vec::new();
        let mut cur_name: Option<String> = None;
        let mut cur_program: Option<String> = None;
        let mut cur_remote_ip: Option<String> = None;
        let mut cur_action = String::new();
        let mut cur_enabled = true;

        let commit_current = |rules: &mut Vec<ParsedRule>,
                              name: &mut Option<String>,
                              prog: &mut Option<String>,
                              ip: &mut Option<String>,
                              act: &mut String,
                              en: &mut bool| {
            if let Some(rname) = name.take() {
                if rname.to_ascii_lowercase().starts_with("netspeedtray_") {
                    rules.push(ParsedRule {
                        rule_name: rname,
                        program: prog.take(),
                        remote_ip: ip.take(),
                        action: std::mem::take(act),
                        enabled: *en,
                    });
                }
            }
            *prog = None;
            *ip = None;
            act.clear();
            *en = true;
        };

        for line in output.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with("---") {
                continue;
            }
            if let Some((key, val)) = line.split_once(':') {
                let k = key.trim();
                let v = val.trim();
                if k.eq_ignore_ascii_case("Rule Name") {
                    commit_current(
                        &mut active_netsh_rules,
                        &mut cur_name,
                        &mut cur_program,
                        &mut cur_remote_ip,
                        &mut cur_action,
                        &mut cur_enabled,
                    );
                    cur_name = Some(v.to_string());
                } else if k.eq_ignore_ascii_case("Program") {
                    if !v.eq_ignore_ascii_case("Any") && !v.is_empty() {
                        cur_program = Some(v.to_string());
                    }
                } else if k.eq_ignore_ascii_case("RemoteIP") {
                    if !v.eq_ignore_ascii_case("Any") && !v.is_empty() {
                        cur_remote_ip = Some(v.to_string());
                    }
                } else if k.eq_ignore_ascii_case("Action") {
                    cur_action = v.to_string();
                } else if k.eq_ignore_ascii_case("Enabled") {
                    cur_enabled = v.eq_ignore_ascii_case("Yes");
                }
            }
        }
        commit_current(
            &mut active_netsh_rules,
            &mut cur_name,
            &mut cur_program,
            &mut cur_remote_ip,
            &mut cur_action,
            &mut cur_enabled,
        );

        let mut netsh_rule_names = HashSet::new();
        let now_ts = Utc::now().timestamp();

        for parsed in active_netsh_rules {
            if !parsed.enabled || !parsed.action.eq_ignore_ascii_case("Block") {
                continue;
            }
            netsh_rule_names.insert(parsed.rule_name.clone());

            if parsed.rule_name.starts_with("NetSpeedTray_Block_IP_") {
                let ip_val = parsed
                    .remote_ip
                    .or_else(|| {
                        parsed
                            .rule_name
                            .strip_prefix("NetSpeedTray_Block_IP_")
                            .map(|s| s.to_string())
                    })
                    .unwrap_or_default();
                if !ip_val.is_empty() {
                    let _ = db.insert_blocked_rule("ip", &ip_val, &ip_val, &parsed.rule_name, now_ts);
                }
            } else if parsed.rule_name.starts_with("NetSpeedTray_Block_") {
                if let Some(ref prog) = parsed.program {
                    let disp = Path::new(prog)
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or(prog);
                    let _ = db.insert_blocked_rule("app", prog, disp, &parsed.rule_name, now_ts);
                }
            }
        }

        if let Ok(db_rules) = db.get_blocked_rules() {
            for rule in db_rules {
                if !netsh_rule_names.contains(&rule.rule_name) {
                    let _ = db.delete_blocked_rule_by_name(&rule.rule_name);
                }
            }
        }
    }
}

/// Unified Firewall Manager providing high-level management of Windows Defender Firewall rules.
#[derive(Debug, Default, Clone, Copy)]
pub struct FirewallManager;

impl FirewallManager {
    pub fn new() -> Self {
        Self
    }

    pub fn is_elevated() -> bool {
        is_elevated()
    }

    pub fn block_app(exe_path: &str, display_name: &str, db: &Database) -> Result<(), String> {
        block_app(exe_path, display_name, db)
    }

    pub fn unblock_app(exe_path: &str, db: &Database) -> Result<(), String> {
        unblock_app(exe_path, db)
    }

    pub fn block_ip(ip: &str, db: &Database) -> Result<(), String> {
        block_ip(ip, db)
    }

    pub fn unblock_ip(ip: &str, db: &Database) -> Result<(), String> {
        unblock_ip(ip, db)
    }

    pub fn is_app_blocked(exe_path: Option<&str>, proc_name: &str, db: &Database) -> bool {
        is_app_blocked(exe_path, proc_name, db)
    }

    pub fn is_app_blocked_in_rules(
        exe_path: Option<&str>,
        proc_name: &str,
        rules: &[BlockedRule],
    ) -> bool {
        is_app_blocked_in_rules(exe_path, proc_name, rules)
    }

    pub fn is_ip_blocked(ip: &str, db: &Database) -> bool {
        is_ip_blocked(ip, db)
    }

    pub fn is_ip_blocked_in_rules(ip: &str, rules: &[BlockedRule]) -> bool {
        is_ip_blocked_in_rules(ip, rules)
    }

    pub fn get_all_blocked_rules(db: &Database) -> Vec<BlockedRule> {
        get_all_blocked_rules(db)
    }

    pub fn sync_rules(db: &Database) {
        sync_rules(db)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_rule_name_generation() {
        let name = generate_app_rule_name("C:\\Program Files\\Test\\app.exe", "app.exe");
        assert!(name.starts_with("NetSpeedTray_Block_app_exe_"));
    }

    #[test]
    fn test_clean_ip() {
        assert_eq!(clean_ip_str("192.168.1.1"), "192.168.1.1");
        assert_eq!(clean_ip_str("192.168.1.1:443"), "192.168.1.1");
        assert_eq!(clean_ip_str("[2606:4700::1]:80"), "2606:4700::1");
        assert_eq!(clean_ip_str("2606:4700::1"), "2606:4700::1");
    }

    #[test]
    fn test_is_app_blocked_in_rules() {
        let rules = vec![
            BlockedRule {
                id: 1,
                target_type: "app".to_string(),
                target_value: "C:\\Program Files\\App\\app.exe".to_string(),
                display_name: "app.exe".to_string(),
                rule_name: "NetSpeedTray_Block_app".to_string(),
                created_ts: 12345,
            },
            BlockedRule {
                id: 2,
                target_type: "ip".to_string(),
                target_value: "1.2.3.4".to_string(),
                display_name: "1.2.3.4".to_string(),
                rule_name: "NetSpeedTray_Block_IP_1.2.3.4".to_string(),
                created_ts: 12345,
            },
        ];

        assert!(is_app_blocked_in_rules(
            Some("C:\\Program Files\\App\\app.exe"),
            "app.exe",
            &rules
        ));
        assert!(is_app_blocked_in_rules(None, "app.exe", &rules));
        assert!(!is_app_blocked_in_rules(
            Some("C:\\Other\\other.exe"),
            "other.exe",
            &rules
        ));
        assert!(!is_app_blocked_in_rules(None, "other.exe", &rules));

        assert!(is_ip_blocked_in_rules("1.2.3.4", &rules));
        assert!(is_ip_blocked_in_rules("1.2.3.4:8080", &rules));
        assert!(!is_ip_blocked_in_rules("5.6.7.8", &rules));
    }
}
