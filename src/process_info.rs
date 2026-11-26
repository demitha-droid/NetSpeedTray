//! Sub-process and browser extension classification engine.
//!
//! Provides granular role mapping for Chromium browsers (Network Service, Audio,
//! Storage, GPU, Crashpad, Extension processes, Tabs), Windows svchost services,
//! VS Code child workers, and common desktop processes.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

/// Known extension IDs mapped to human-readable names.
static KNOWN_EXTENSIONS: &[(&str, &str)] = &[
    ("cjpalhdlnbpafiamejdnhcphjbkeiagm", "uBlock Origin"),
    ("nngceckbapebfimnlniiiahkandclblb", "Bitwarden"),
    ("gighmmpiobklfepjocnamgkkbiglidom", "AdBlock"),
    ("cfhdojbkjhnklbpkdaibdccddilifddb", "Adblock Plus"),
    ("nkbihfbeogaeaoehlefnkodbefgpgknn", "MetaMask"),
    ("aapbdbdomjkkjkaonfhkkikfgjllcleb", "Google Translate"),
    ("ghbmnnjmaeppmhgfkflimhhioiplclgm", "Google Docs Offline"),
    ("epbfggnkdledahbceicffnbpnmdgjffd", "Gemini in Chrome"),
    ("bhhhlbepghbflibhbikpidibilolahhb", "Google Gemini"),
    ("mfehgcgbbipciphmmonhhbuobaegflan", "Gemini"),
    ("ajhmfdgkijocedmfjonnpjfojldioehi", "1Password"),
    ("hdokiejnpimakedhajhdlcegeplioahd", "LastPass"),
    ("dbepggeogbaibhgnhhndojpepiihcmeb", "Vimium"),
    ("eimadpbcbfnmbkopoojfekhnkhdbieeh", "Dark Reader"),
    ("kbfnbcaeplbcioakkpcpgfkobkghlhen", "Grammarly"),
    ("innjmfplakhkloegmflalohehhbdfkoc", "React Developer Tools"),
    ("fmkadmapgofadopljbjfkapdkoienihi", "React Developer Tools"),
    ("nhdogjmejiglipaimpnbdfhibobikiml", "Vue.js devtools"),
    ("lmhkpmbekcpmknklioeibfkpmmfibljd", "Redux DevTools"),
    ("pkehgijcmpdhfbdbbnkijodmdjhbjlgp", "Privacy Badger"),
    ("hkgfohmbidipfdndnghfbmhbfbhflbfh", "NordVPN"),
    ("odfafepnkmbhccpbejgmiehpchacaeak", "Brave Wallet"),
    ("fdjamakpfbbddfjaooikfcpflohcfipi", "Brave Shields"),
];

/// Known svchost service names mapped to friendly display names.
static KNOWN_SERVICES: &[(&str, &str)] = &[
    ("dnscache", "DNS Client"),
    ("wuauserv", "Windows Update"),
    ("dosvc", "Delivery Optimization"),
    ("lanmanworkstation", "SMB / Workstation"),
    ("dhcp", "DHCP Client"),
    ("bfe", "Base Filtering Engine"),
    ("eventlog", "Windows Event Log"),
    ("mpssvc", "Windows Defender Firewall"),
    ("winmgmt", "Windows Management Instrumentation"),
    ("cryptsvc", "Cryptographic Services"),
    ("bits", "Background Intelligent Transfer Service"),
    ("termservice", "Remote Desktop Services"),
    ("audiosrv", "Windows Audio"),
    ("spooler", "Print Spooler"),
    ("timebrokersvc", "Time Broker"),
    ("staterepository", "State Repository Service"),
    ("appinfo", "Application Information"),
    ("schedule", "Task Scheduler"),
    ("profsvc", "User Profile Service"),
    ("usermanager", "User Manager"),
    ("wlansvc", "WLAN AutoConfig"),
    ("wwansvc", "WWAN AutoConfig"),
    ("netprofm", "Network List Service"),
    ("nlasvc", "Network Location Awareness"),
    ("fontcache", "Windows Font Cache"),
    ("sysmain", "SysMain / Superfetch"),
    ("brokerinfrastructure", "Background Tasks Infrastructure Service"),
    ("dcomlaunch", "DCOM Server Process Launcher"),
    ("lsm", "Local Session Manager"),
    ("pcasvc", "Program Compatibility Assistant"),
    ("wdisystemhost", "Diagnostic System Host"),
    ("wdiservicehost", "Diagnostic Service Host"),
    ("diagtrack", "Connected User Experiences and Telemetry"),
    ("cdpsvc", "Connected Devices Platform Service"),
    ("cdpusersvc", "Connected Devices Platform User Service"),
    ("onesyncsvc", "Sync Host"),
    ("wpnservice", "Windows Push Notifications System Service"),
    ("wpnusersvc", "Windows Push Notifications User Service"),
    ("installservice", "Microsoft Store Install Service"),
    ("licensemanager", "Windows License Manager Service"),
    ("iphlpsvc", "IP Helper"),
    ("nsi", "Network Store Interface Service"),
    ("windefend", "Microsoft Defender Antivirus Service"),
    ("wscsvc", "Security Center"),
];

/// Dynamic in-memory cache for resolved extension names.
static EXTENSION_CACHE: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();

fn get_extension_cache() -> &'static Mutex<HashMap<String, String>> {
    EXTENSION_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Tokenizes command line argument slice or single compound string.
fn normalize_cmd_tokens(cmd_line: &[String]) -> Vec<String> {
    let mut tokens = Vec::new();
    for arg in cmd_line {
        let trimmed = arg.trim();
        if trimmed.is_empty() {
            continue;
        }
        // If a single string contains spaces and multiple flags, split while respecting quotes
        if cmd_line.len() == 1 && trimmed.contains(' ') && (trimmed.contains("--") || trimmed.contains(" -")) {
            tokens.extend(split_cmd_string(trimmed));
        } else {
            tokens.push(trimmed.to_string());
        }
    }
    tokens
}

fn split_cmd_string(s: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    let mut quote_char = '"';

    for c in s.chars() {
        match c {
            '"' | '\'' if !in_quotes => {
                in_quotes = true;
                quote_char = c;
            }
            c if in_quotes && c == quote_char => {
                in_quotes = false;
            }
            ' ' | '\t' if !in_quotes => {
                if !cur.is_empty() {
                    tokens.push(std::mem::take(&mut cur));
                }
            }
            _ => cur.push(c),
        }
    }
    if !cur.is_empty() {
        tokens.push(cur);
    }
    tokens
}

/// Attempts to resolve an extension ID by checking:
/// 1. Static built-in dictionary
/// 2. In-memory cache
/// 3. Disk scan across Chrome, Edge, and Brave profile directories
pub fn resolve_extension_name(ext_id: &str) -> Option<String> {
    let normalized_id = ext_id.trim().to_ascii_lowercase();
    if normalized_id.is_empty() {
        return None;
    }

    // 1. Static table
    for &(id, name) in KNOWN_EXTENSIONS {
        if id.eq_ignore_ascii_case(&normalized_id) {
            return Some(name.to_string());
        }
    }

    // 2. Cache
    let cache = get_extension_cache();
    if let Ok(guard) = cache.lock() {
        if let Some(cached) = guard.get(&normalized_id) {
            return Some(cached.clone());
        }
    }

    // 3. Scan filesystem
    let resolved = scan_extension_name_on_disk(&normalized_id);
    if let Some(ref name) = resolved {
        if let Ok(mut guard) = cache.lock() {
            guard.insert(normalized_id.clone(), name.clone());
        }
    }

    resolved
}

fn scan_extension_name_on_disk(ext_id: &str) -> Option<String> {
    let local_appdata = std::env::var_os("LOCALAPPDATA").map(PathBuf::from)?;
    let appdata = std::env::var_os("APPDATA").map(PathBuf::from);

    let mut browser_roots = vec![
        local_appdata.join("Google").join("Chrome").join("User Data"),
        local_appdata.join("Microsoft").join("Edge").join("User Data"),
        local_appdata.join("BraveSoftware").join("Brave-Browser").join("User Data"),
        local_appdata.join("Vivaldi").join("User Data"),
    ];
    if let Some(roaming) = appdata {
        browser_roots.push(roaming.join("Opera Software").join("Opera Stable"));
    }

    for root in &browser_roots {
        if !root.is_dir() {
            continue;
        }

        // Check profile subdirectories
        let Ok(entries) = fs::read_dir(root) else { continue };
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if file_name == "Default" || file_name.starts_with("Profile ") || file_name == "Guest Profile" {
                // Method A: Check Extensions/<id>/<version>/manifest.json
                let ext_dir = path.join("Extensions").join(ext_id);
                if ext_dir.is_dir() {
                    if let Some(name) = read_manifest_name_from_dir(&ext_dir) {
                        return Some(name);
                    }
                }

                // Method B: Check Preferences / Secure Preferences JSON
                for pref_file in &["Preferences", "Secure Preferences"] {
                    let pref_path = path.join(pref_file);
                    if pref_path.is_file() {
                        if let Some(name) = extract_ext_name_from_prefs(&pref_path, ext_id) {
                            return Some(name);
                        }
                    }
                }
            }
        }
    }

    None
}

fn read_manifest_name_from_dir(ext_dir: &Path) -> Option<String> {
    let Ok(version_entries) = fs::read_dir(ext_dir) else { return None };
    for v_entry in version_entries.flatten() {
        let v_path = v_entry.path();
        if !v_path.is_dir() {
            continue;
        }
        let manifest_path = v_path.join("manifest.json");
        if manifest_path.is_file() {
            if let Ok(content) = fs::read_to_string(&manifest_path) {
                if let Ok(val) = serde_json::from_str::<serde_json::Value>(&content) {
                    if let Some(raw_name) = val.get("name").and_then(|v| v.as_str()) {
                        if raw_name.starts_with("__MSG_") && raw_name.ends_with("__") {
                            let key = &raw_name[6..raw_name.len() - 2];
                            if let Some(localized) = read_locales_message(&v_path, key) {
                                return Some(localized);
                            }
                        } else if !raw_name.is_empty() {
                            return Some(raw_name.to_string());
                        }
                    }
                }
            }
        }
    }
    None
}

fn read_locales_message(version_dir: &Path, key: &str) -> Option<String> {
    let locales_dir = version_dir.join("_locales");
    for lang in &["en", "en_US", "en_GB", "default"] {
        let msg_file = locales_dir.join(lang).join("messages.json");
        if msg_file.is_file() {
            if let Ok(content) = fs::read_to_string(&msg_file) {
                if let Ok(val) = serde_json::from_str::<serde_json::Value>(&content) {
                    if let Some(entry) = val.get(key) {
                        if let Some(msg) = entry.get("message").and_then(|m| m.as_str()) {
                            if !msg.is_empty() {
                                return Some(msg.to_string());
                            }
                        }
                    }
                }
            }
        }
    }
    None
}

fn extract_ext_name_from_prefs(pref_path: &Path, ext_id: &str) -> Option<String> {
    let Ok(content) = fs::read_to_string(pref_path) else { return None };
    let Ok(val) = serde_json::from_str::<serde_json::Value>(&content) else { return None };
    let settings = val.get("extensions")?.get("settings")?.get(ext_id)?;
    if let Some(manifest) = settings.get("manifest") {
        if let Some(name) = manifest.get("name").and_then(|n| n.as_str()) {
            if !name.is_empty() && !name.starts_with("__MSG_") {
                return Some(name.to_string());
            }
        }
    }
    None
}

/// Resolves a Windows service name to its user-friendly display name.
pub fn resolve_service_display_name(service_name: &str) -> String {
    let lower = service_name.trim().to_ascii_lowercase();
    for &(id, name) in KNOWN_SERVICES {
        if id.eq_ignore_ascii_case(&lower) {
            return name.to_string();
        }
    }

    #[cfg(windows)]
    {
        use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryA};

        type OpenSCManagerWFn = unsafe extern "system" fn(*const u16, *const u16, u32) -> isize;
        type GetServiceDisplayNameWFn =
            unsafe extern "system" fn(isize, *const u16, *mut u16, *mut u32) -> i32;
        type CloseServiceHandleFn = unsafe extern "system" fn(isize) -> i32;

        let wide_name: Vec<u16> = service_name
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();

        unsafe {
            let advapi = LoadLibraryA(b"advapi32.dll\0".as_ptr());
            if !advapi.is_null() {
                let p_open = GetProcAddress(advapi, b"OpenSCManagerW\0".as_ptr());
                let p_get = GetProcAddress(advapi, b"GetServiceDisplayNameW\0".as_ptr());
                let p_close = GetProcAddress(advapi, b"CloseServiceHandle\0".as_ptr());

                if let (Some(open_fn), Some(get_fn), Some(close_fn)) = (p_open, p_get, p_close) {
                    let open_sc: OpenSCManagerWFn = std::mem::transmute(open_fn);
                    let get_display: GetServiceDisplayNameWFn = std::mem::transmute(get_fn);
                    let close_sc: CloseServiceHandleFn = std::mem::transmute(close_fn);

                    let sc_handle = open_sc(std::ptr::null(), std::ptr::null(), 0x0001);
                    if sc_handle != 0 {
                        let mut buf_size: u32 = 256;
                        let mut buf = vec![0u16; buf_size as usize];
                        let ok = get_display(
                            sc_handle,
                            wide_name.as_ptr(),
                            buf.as_mut_ptr(),
                            &mut buf_size,
                        );
                        close_sc(sc_handle);
                        if ok != 0 {
                            let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
                            let display_str = String::from_utf16_lossy(&buf[..len]);
                            if !display_str.trim().is_empty() {
                                return display_str;
                            }
                        }
                    }
                }
            }
        }
    }

    service_name.to_string()
}

/// Classifies a process's specific operational role based on its PID, executable name,
/// and command line arguments.
pub fn classify_process_role(pid: u32, process_name: &str, cmd_line: &[String]) -> String {
    let lower_name = process_name.trim().to_ascii_lowercase();
    let tokens = normalize_cmd_tokens(cmd_line);

    // 1. Chromium Browsers
    let is_chromium = lower_name == "chrome.exe"
        || lower_name == "msedge.exe"
        || lower_name == "brave.exe"
        || lower_name == "opera.exe"
        || lower_name == "vivaldi.exe";

    if is_chromium {
        return classify_chromium_role(pid, &tokens);
    }

    // 2. Windows Service Host (svchost.exe)
    if lower_name == "svchost.exe" {
        return classify_svchost_role(&tokens);
    }

    // 3. VS Code (code.exe)
    if lower_name == "code.exe" {
        return classify_code_role(&tokens);
    }

    // 4. Other processes
    classify_generic_process(&lower_name, &tokens)
}

fn classify_chromium_role(pid: u32, tokens: &[String]) -> String {
    let mut process_type: Option<String> = None;
    let mut utility_sub_type: Option<String> = None;
    let mut is_extension_process = false;
    let mut app_id: Option<String> = None;

    for token in tokens {
        if let Some(stripped) = token.strip_prefix("--type=") {
            process_type = Some(stripped.to_string());
        } else if token == "--gpu-process" {
            process_type = Some("gpu-process".to_string());
        } else if token == "--crashpad-handler" {
            process_type = Some("crashpad-handler".to_string());
        }

        if let Some(stripped) = token.strip_prefix("--utility-sub-type=") {
            utility_sub_type = Some(stripped.to_string());
        }

        if token == "--extension-process" || token.starts_with("--extension-process=") {
            is_extension_process = true;
        }

        if let Some(stripped) = token.strip_prefix("--app-id=") {
            app_id = Some(stripped.trim_matches('"').to_string());
        }

        if let Some(idx) = token.find("chrome-extension://") {
            let after = &token[idx + 19..];
            let id: String = after.chars().take_while(|c| c.is_ascii_alphanumeric()).collect();
            if !id.is_empty() {
                app_id = Some(id);
            }
        }
    }

    match process_type.as_deref() {
        Some("utility") => {
            match utility_sub_type.as_deref() {
                Some("network.mojom.NetworkService") => "Network Service (Web & Sockets)".to_string(),
                Some("storage.mojom.StorageService") => "Storage Service".to_string(),
                Some("audio.mojom.AudioService") => "Audio Service".to_string(),
                Some("video_capture.mojom.VideoCaptureService") => "Video Capture Service".to_string(),
                Some(sub) => format!("Utility Service ({sub})"),
                None => "Utility Process".to_string(),
            }
        }
        Some("gpu-process") => "GPU Process".to_string(),
        Some("crashpad-handler") => "Crashpad Handler".to_string(),
        Some("renderer") => {
            if is_extension_process {
                if let Some(ref id) = app_id {
                    if let Some(ext_name) = resolve_extension_name(id) {
                        format!("Extension: {ext_name}")
                    } else {
                        format!("Extension: {id}")
                    }
                } else {
                    format!("Extension Worker (ID #{pid})")
                }
            } else {
                "Browser Tab / Web Content".to_string()
            }
        }
        Some(other) => format!("Browser Worker ({other})"),
        None => "Browser Main / UI".to_string(),
    }
}

fn classify_svchost_role(tokens: &[String]) -> String {
    // Look for `-s <ServiceName>` or `-s:<ServiceName>`
    let mut service_name: Option<String> = None;

    let mut i = 0;
    while i < tokens.len() {
        let token = &tokens[i];
        if token == "-s" && i + 1 < tokens.len() {
            service_name = Some(tokens[i + 1].clone());
            break;
        } else if let Some(stripped) = token.strip_prefix("-s:") {
            service_name = Some(stripped.to_string());
            break;
        } else if token.starts_with("-s") && token.len() > 2 && !token.starts_with("--") {
            service_name = Some(token[2..].to_string());
            break;
        }
        i += 1;
    }

    if let Some(svc) = service_name {
        let display = resolve_service_display_name(&svc);
        display
    } else {
        "Windows Service Host".to_string()
    }
}

fn classify_code_role(tokens: &[String]) -> String {
    let mut proc_type: Option<String> = None;

    for token in tokens {
        if let Some(stripped) = token.strip_prefix("--type=") {
            proc_type = Some(stripped.to_string());
        }
    }

    match proc_type.as_deref() {
        Some("extensionHost") => "VS Code Extension Host".to_string(),
        Some("utility") => "VS Code Worker".to_string(),
        Some("renderer") => "VS Code Editor / UI".to_string(),
        Some("crashpad-handler") => "Crashpad Handler".to_string(),
        Some(other) => format!("VS Code Worker ({other})"),
        None => "VS Code Main".to_string(),
    }
}

fn classify_generic_process(lower_name: &str, tokens: &[String]) -> String {
    match lower_name {
        "explorer.exe" => "Windows Explorer".to_string(),
        "dwm.exe" => "Desktop Window Manager".to_string(),
        "lsass.exe" => "Local Security Authority".to_string(),
        "csrss.exe" => "Client Server Runtime".to_string(),
        "services.exe" => "Service Control Manager".to_string(),
        "smss.exe" => "Session Manager".to_string(),
        "taskmgr.exe" => "Task Manager".to_string(),
        "spoolsv.exe" => "Print Spooler Service".to_string(),
        "searchindexer.exe" => "Windows Search Indexer".to_string(),
        "searchhost.exe" => "Windows Search Host".to_string(),
        "startmenuexperiencehost.exe" => "Start Menu Host".to_string(),
        "shellexperiencehost.exe" => "Shell Experience Host".to_string(),
        "textinputhost.exe" => "Windows Text Input Host".to_string(),
        "ctfmon.exe" => "CTF Loader (Input)".to_string(),
        "conhost.exe" => "Console Window Host".to_string(),
        "cmd.exe" => "Command Prompt".to_string(),
        "powershell.exe" | "pwsh.exe" => "PowerShell".to_string(),
        "windowsterminal.exe" => "Windows Terminal".to_string(),
        "steam.exe" => "Steam Client".to_string(),
        "steamwebhelper.exe" => {
            if tokens.iter().any(|t| t == "--type=renderer") {
                "Steam Web View".to_string()
            } else if tokens.iter().any(|t| t == "--type=gpu-process") {
                "Steam GPU Process".to_string()
            } else {
                "Steam Web Helper".to_string()
            }
        }
        "discord.exe" => {
            if tokens.iter().any(|t| t == "--type=renderer") {
                "Discord Web / Voice Content".to_string()
            } else if tokens.iter().any(|t| t == "--type=gpu-process") {
                "Discord GPU Process".to_string()
            } else if tokens.iter().any(|t| t.starts_with("--type=")) {
                "Discord Worker".to_string()
            } else {
                "Discord Main".to_string()
            }
        }
        "spotify.exe" => {
            if tokens.iter().any(|t| t == "--type=renderer") {
                "Spotify Player / UI".to_string()
            } else if tokens.iter().any(|t| t == "--type=gpu-process") {
                "Spotify GPU Process".to_string()
            } else if tokens.iter().any(|t| t.starts_with("--type=")) {
                "Spotify Worker".to_string()
            } else {
                "Spotify Main".to_string()
            }
        }
        "slack.exe" => {
            if tokens.iter().any(|t| t == "--type=renderer") {
                "Slack Workspace UI".to_string()
            } else if tokens.iter().any(|t| t == "--type=gpu-process") {
                "Slack GPU Process".to_string()
            } else if tokens.iter().any(|t| t.starts_with("--type=")) {
                "Slack Worker".to_string()
            } else {
                "Slack Main".to_string()
            }
        }
        name => {
            if let Some(stripped) = name.strip_suffix(".exe") {
                stripped.to_string()
            } else {
                name.to_string()
            }
        }
    }
}

/// Helper to extract command line arguments from sysinfo `Process` or fallback to OS.
pub fn get_process_cmd_line(pid: u32, sys: &sysinfo::System) -> Vec<String> {
    if let Some(proc_info) = sys.process(sysinfo::Pid::from_u32(pid)) {
        let cmd = proc_info.cmd();
        if !cmd.is_empty() {
            return cmd.iter().map(|s| s.to_string_lossy().to_string()).collect();
        }
    }

    #[cfg(windows)]
    {
        if let Some(cmd) = query_win32_cmd_line(pid) {
            return cmd;
        }
    }

    Vec::new()
}

#[cfg(windows)]
fn query_win32_cmd_line(pid: u32) -> Option<Vec<String>> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_VM_READ,
    };

    unsafe {
        // Attempt to open process with VM_READ to inspect PEB
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ, 0, pid);
        if handle.is_null() {
            return None;
        }

        #[repr(C)]
        #[allow(non_snake_case)]
        struct PROCESS_BASIC_INFORMATION {
            ExitStatus: i32,
            PebBaseAddress: *mut std::ffi::c_void,
            AffinityMask: usize,
            BasePriority: i32,
            UniqueProcessId: usize,
            InheritedFromUniqueProcessId: usize,
        }

        type NtQueryInformationProcessFn = unsafe extern "system" fn(
            isize,
            u32,
            *mut std::ffi::c_void,
            u32,
            *mut u32,
        ) -> i32;

        let ntdll = windows_sys::Win32::System::LibraryLoader::GetModuleHandleA(
            b"ntdll.dll\0".as_ptr(),
        );
        if ntdll.is_null() {
            CloseHandle(handle);
            return None;
        }

        let proc_addr = windows_sys::Win32::System::LibraryLoader::GetProcAddress(
            ntdll,
            b"NtQueryInformationProcess\0".as_ptr(),
        );
        if proc_addr.is_none() {
            CloseHandle(handle);
            return None;
        }

        let nt_query: NtQueryInformationProcessFn = std::mem::transmute(proc_addr);
        let mut pbi = std::mem::zeroed::<PROCESS_BASIC_INFORMATION>();
        let mut ret_len = 0u32;
        let status = nt_query(handle as isize, 0, &mut pbi as *mut _ as *mut _, std::mem::size_of::<PROCESS_BASIC_INFORMATION>() as u32, &mut ret_len);

        if status != 0 || pbi.PebBaseAddress.is_null() {
            CloseHandle(handle);
            return None;
        }

        type ReadProcessMemoryFn = unsafe extern "system" fn(
            isize,
            *const std::ffi::c_void,
            *mut std::ffi::c_void,
            usize,
            *mut usize,
        ) -> i32;

        let kernel32 = windows_sys::Win32::System::LibraryLoader::GetModuleHandleA(
            b"kernel32.dll\0".as_ptr(),
        );
        if kernel32.is_null() {
            CloseHandle(handle);
            return None;
        }

        let rpm_addr = windows_sys::Win32::System::LibraryLoader::GetProcAddress(
            kernel32,
            b"ReadProcessMemory\0".as_ptr(),
        );
        let rpm: ReadProcessMemoryFn = match rpm_addr {
            Some(f) => std::mem::transmute(f),
            None => {
                CloseHandle(handle);
                return None;
            }
        };

        // Read ProcessParameters pointer from PEB (offset 0x20 on 64-bit Windows)
        let mut process_params_ptr: usize = 0;
        let mut bytes_read = 0usize;
        let peb_params_offset = (pbi.PebBaseAddress as usize) + 0x20;

        let ok = rpm(
            handle as isize,
            peb_params_offset as *const _,
            &mut process_params_ptr as *mut _ as *mut _,
            std::mem::size_of::<usize>(),
            &mut bytes_read,
        );

        if ok == 0 || process_params_ptr == 0 {
            CloseHandle(handle);
            return None;
        }

        // Read CommandLine UNICODE_STRING from RTL_USER_PROCESS_PARAMETERS
        // Offset 0x70 on 64-bit Windows: Length (u16), MaximumLength (u16), Padding (u32), Buffer (*mut u16)
        #[repr(C)]
        #[allow(non_snake_case)]
        struct UNICODE_STRING {
            Length: u16,
            MaximumLength: u16,
            _pad: u32,
            Buffer: usize,
        }

        let mut cmd_uni = std::mem::zeroed::<UNICODE_STRING>();
        let cmd_offset = process_params_ptr + 0x70;
        let ok2 = rpm(
            handle as isize,
            cmd_offset as *const _,
            &mut cmd_uni as *mut _ as *mut _,
            std::mem::size_of::<UNICODE_STRING>(),
            &mut bytes_read,
        );

        if ok2 == 0 || cmd_uni.Buffer == 0 || cmd_uni.Length == 0 {
            CloseHandle(handle);
            return None;
        }

        let char_count = (cmd_uni.Length as usize) / 2;
        if char_count > 4096 {
            CloseHandle(handle);
            return None;
        }

        let mut wide_buf = vec![0u16; char_count];
        let ok3 = rpm(
            handle as isize,
            cmd_uni.Buffer as *const _,
            wide_buf.as_mut_ptr() as *mut _,
            cmd_uni.Length as usize,
            &mut bytes_read,
        );

        CloseHandle(handle);

        if ok3 != 0 {
            let cmd_str = String::from_utf16_lossy(&wide_buf);
            return Some(split_cmd_string(&cmd_str));
        }

        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_classify_chromium_network_service() {
        let args = vec![
            "chrome.exe".to_string(),
            "--type=utility".to_string(),
            "--utility-sub-type=network.mojom.NetworkService".to_string(),
        ];
        let role = classify_process_role(1001, "chrome.exe", &args);
        assert_eq!(role, "Network Service (Web & Sockets)");
    }

    #[test]
    fn test_classify_chromium_storage_and_audio() {
        let storage_args = vec![
            "--type=utility".to_string(),
            "--utility-sub-type=storage.mojom.StorageService".to_string(),
        ];
        assert_eq!(
            classify_process_role(1002, "msedge.exe", &storage_args),
            "Storage Service"
        );

        let audio_args = vec![
            "--type=utility".to_string(),
            "--utility-sub-type=audio.mojom.AudioService".to_string(),
        ];
        assert_eq!(
            classify_process_role(1003, "brave.exe", &audio_args),
            "Audio Service"
        );
    }

    #[test]
    fn test_classify_chromium_gpu_and_crashpad() {
        assert_eq!(
            classify_process_role(1004, "chrome.exe", &["--type=gpu-process".to_string()]),
            "GPU Process"
        );
        assert_eq!(
            classify_process_role(1005, "chrome.exe", &["--type=crashpad-handler".to_string()]),
            "Crashpad Handler"
        );
    }

    #[test]
    fn test_classify_chromium_extension_known() {
        let args = vec![
            "--type=renderer".to_string(),
            "--extension-process".to_string(),
            "--app-id=cjpalhdlnbpafiamejdnhcphjbkeiagm".to_string(),
        ];
        let role = classify_process_role(2001, "chrome.exe", &args);
        assert_eq!(role, "Extension: uBlock Origin");

        let bitwarden_args = vec![
            "--type=renderer".to_string(),
            "--extension-process".to_string(),
            "--origin=chrome-extension://nngceckbapebfimnlniiiahkandclblb/".to_string(),
        ];
        assert_eq!(
            classify_process_role(2002, "msedge.exe", &bitwarden_args),
            "Extension: Bitwarden"
        );
    }

    #[test]
    fn test_classify_chromium_extension_unknown_fallback() {
        let args = vec![
            "--type=renderer".to_string(),
            "--extension-process".to_string(),
        ];
        let role = classify_process_role(2003, "chrome.exe", &args);
        assert_eq!(role, "Extension Worker (ID #2003)");
    }

    #[test]
    fn test_classify_chromium_tab_and_main() {
        let tab_args = vec!["--type=renderer".to_string()];
        assert_eq!(
            classify_process_role(3001, "chrome.exe", &tab_args),
            "Browser Tab / Web Content"
        );

        let main_args = vec!["chrome.exe".to_string()];
        assert_eq!(
            classify_process_role(3002, "chrome.exe", &main_args),
            "Browser Main / UI"
        );
    }

    #[test]
    fn test_classify_svchost_services() {
        let dns_args = vec!["-k".to_string(), "NetworkService".to_string(), "-s".to_string(), "Dnscache".to_string()];
        assert_eq!(classify_process_role(4001, "svchost.exe", &dns_args), "DNS Client");

        let update_args = vec!["-k".to_string(), "netsvcs".to_string(), "-s".to_string(), "wuauserv".to_string()];
        assert_eq!(classify_process_role(4002, "svchost.exe", &update_args), "Windows Update");

        let dosvc_args = vec!["-s:DoSvc".to_string()];
        assert_eq!(classify_process_role(4003, "svchost.exe", &dosvc_args), "Delivery Optimization");

        let smb_args = vec!["-sLanmanWorkstation".to_string()];
        assert_eq!(classify_process_role(4004, "svchost.exe", &smb_args), "SMB / Workstation");
    }

    #[test]
    fn test_classify_code_processes() {
        let ext_host_args = vec!["--type=extensionHost".to_string()];
        assert_eq!(classify_process_role(5001, "code.exe", &ext_host_args), "VS Code Extension Host");

        let worker_args = vec!["--type=utility".to_string()];
        assert_eq!(classify_process_role(5002, "code.exe", &worker_args), "VS Code Worker");

        let main_args = vec!["code.exe".to_string()];
        assert_eq!(classify_process_role(5003, "code.exe", &main_args), "VS Code Main");
    }
}
