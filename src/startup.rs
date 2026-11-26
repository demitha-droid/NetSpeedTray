//! Windows Registry auto-start (`HKCU\...\Run` + `StartupApproved\Run` Task Manager check),
//! single-instance mutex (`Global\NetSpeedTray_SingleInstanceMutex`), and system uptime helper
//! reverse-engineered from `netspeedtray.core.startup_manager` and `netspeedtray.NetSpeedTray`.

use crate::constants::{APP_NAME, MUTEX_NAME};
use chrono::Utc;

pub struct SingleInstanceGuard {
    #[cfg(windows)]
    handle: windows_sys::Win32::Foundation::HANDLE,
}

impl SingleInstanceGuard {
    /// Attempts to acquire the named mutex `Global\NetSpeedTray_SingleInstanceMutex`.
    /// Returns `None` if another instance of NetSpeedTray is already running.
    pub fn try_acquire() -> Option<Self> {
        #[cfg(windows)]
        unsafe {
            use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS};
            use windows_sys::Win32::System::Threading::CreateMutexW;

            let mut wide: Vec<u16> = MUTEX_NAME.encode_utf16().collect();
            wide.push(0);

            let handle = CreateMutexW(std::ptr::null(), 1, wide.as_ptr());
            if handle.is_null() {
                return None;
            }
            if GetLastError() == ERROR_ALREADY_EXISTS {
                CloseHandle(handle);
                return None;
            }
            Some(Self { handle })
        }
        #[cfg(not(windows))]
        {
            Some(Self {})
        }
    }
}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        #[cfg(windows)]
        unsafe {
            if !self.handle.is_null() {
                windows_sys::Win32::Foundation::CloseHandle(self.handle);
            }
        }
    }
}

/// Returns the Unix timestamp when the operating system booted (`now - GetTickCount64() / 1000`).
pub fn system_boot_timestamp() -> i64 {
    let now = Utc::now().timestamp();
    #[cfg(windows)]
    unsafe {
        let uptime_sec =
            (windows_sys::Win32::System::SystemInformation::GetTickCount64() / 1000) as i64;
        (now - uptime_sec).max(0)
    }
    #[cfg(not(windows))]
    {
        now - 3600
    }
}

pub struct StartupManager;

impl StartupManager {
    const RUN_SUBKEY: &'static str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
    const APPROVED_SUBKEY: &'static str =
        "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\Run";

    /// Checks if `"NetSpeedTray"` is registered in `HKCU\...\Run` AND not disabled in `StartupApproved\Run`.
    #[cfg(windows)]
    pub fn is_enabled() -> bool {
        if Self::is_disabled_by_task_manager() {
            return false;
        }
        Self::read_run_value().is_some()
    }

    #[cfg(not(windows))]
    pub fn is_enabled() -> bool {
        false
    }

    /// Checks `StartupApproved\Run` binary flag (`data[0] & 1 == 1` means disabled by user in Task Manager).
    #[cfg(windows)]
    pub fn is_disabled_by_task_manager() -> bool {
        use windows_sys::Win32::Foundation::ERROR_SUCCESS;
        use windows_sys::Win32::System::Registry::{
            RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ,
        };

        unsafe {
            let mut subkey: Vec<u16> = Self::APPROVED_SUBKEY.encode_utf16().collect();
            subkey.push(0);
            let mut hkey: HKEY = std::ptr::null_mut();
            if RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_READ, &mut hkey)
                != ERROR_SUCCESS
            {
                return false;
            }

            let mut val_name: Vec<u16> = APP_NAME.encode_utf16().collect();
            val_name.push(0);
            let mut buf = [0u8; 32];
            let mut len = buf.len() as u32;
            let status = RegQueryValueExW(
                hkey,
                val_name.as_ptr(),
                std::ptr::null(),
                std::ptr::null_mut(),
                buf.as_mut_ptr(),
                &mut len,
            );
            RegCloseKey(hkey);

            if status == ERROR_SUCCESS && len >= 1 {
                // Odd first byte (e.g., 0x03) indicates Task Manager disabled this startup item
                (buf[0] & 1) == 1
            } else {
                false
            }
        }
    }

    #[cfg(windows)]
    fn read_run_value() -> Option<String> {
        use windows_sys::Win32::Foundation::ERROR_SUCCESS;
        use windows_sys::Win32::System::Registry::{
            RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ,
            REG_SZ,
        };

        unsafe {
            let mut subkey: Vec<u16> = Self::RUN_SUBKEY.encode_utf16().collect();
            subkey.push(0);
            let mut hkey: HKEY = std::ptr::null_mut();
            if RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_READ, &mut hkey)
                != ERROR_SUCCESS
            {
                return None;
            }

            let mut val_name: Vec<u16> = APP_NAME.encode_utf16().collect();
            val_name.push(0);
            let mut buf = vec![0u16; 512];
            let mut byte_len = (buf.len() * 2) as u32;
            let mut reg_type = 0u32;

            let status = RegQueryValueExW(
                hkey,
                val_name.as_ptr(),
                std::ptr::null(),
                &mut reg_type,
                buf.as_mut_ptr() as *mut u8,
                &mut byte_len,
            );
            RegCloseKey(hkey);

            if status == ERROR_SUCCESS && reg_type == REG_SZ && byte_len >= 2 {
                let u16_len = (byte_len as usize / 2).saturating_sub(1);
                Some(String::from_utf16_lossy(&buf[..u16_len]))
            } else {
                None
            }
        }
    }

    /// Creates or deletes the `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\NetSpeedTray` value.
    #[cfg(windows)]
    pub fn set_enabled(enable: bool) -> Result<(), String> {
        use windows_sys::Win32::Foundation::ERROR_SUCCESS;
        use windows_sys::Win32::System::Registry::{
            RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER,
            KEY_SET_VALUE, REG_SZ,
        };

        unsafe {
            let mut subkey: Vec<u16> = Self::RUN_SUBKEY.encode_utf16().collect();
            subkey.push(0);
            let mut hkey: HKEY = std::ptr::null_mut();
            if RegOpenKeyExW(
                HKEY_CURRENT_USER,
                subkey.as_ptr(),
                0,
                KEY_SET_VALUE,
                &mut hkey,
            ) != ERROR_SUCCESS
            {
                return Err("Failed to open HKCU Run registry key".to_string());
            }

            let mut val_name: Vec<u16> = APP_NAME.encode_utf16().collect();
            val_name.push(0);

            let res = if enable {
                let exe = std::env::current_exe().map_err(|e| e.to_string())?;
                let cmd = format!("\"{}\"", exe.display());
                let mut wide_cmd: Vec<u16> = cmd.encode_utf16().collect();
                wide_cmd.push(0);
                let status = RegSetValueExW(
                    hkey,
                    val_name.as_ptr(),
                    0,
                    REG_SZ,
                    wide_cmd.as_ptr() as *const u8,
                    (wide_cmd.len() * 2) as u32,
                );
                if status == ERROR_SUCCESS {
                    Ok(())
                } else {
                    Err(format!("RegSetValueExW failed with status {status}"))
                }
            } else {
                let _ = RegDeleteValueW(hkey, val_name.as_ptr());
                Ok(())
            };

            RegCloseKey(hkey);
            res
        }
    }

    #[cfg(not(windows))]
    pub fn set_enabled(_enable: bool) -> Result<(), String> {
        Ok(())
    }

    /// Synchronizes startup entry with configuration while respecting Task Manager overrides.
    pub fn synchronize(config_start_with_windows: bool) {
        #[cfg(windows)]
        {
            if config_start_with_windows && !Self::is_disabled_by_task_manager() {
                let _ = Self::set_enabled(true);
            } else if !config_start_with_windows {
                let _ = Self::set_enabled(false);
            }
        }
    }
}
