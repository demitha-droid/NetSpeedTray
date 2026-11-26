//! Native Win32 Taskbar Overlay Widget (`GWLP_HWNDPARENT` docked to `Shell_TrayWnd`),
//! dedicated background Win32 message & telemetry loop, `UpdateLayeredWindow` renderer,
//! `Shell_NotifyIconW` system tray icon, and instant foreground window restoration.

use crate::config::{format_speed, get_appdata_folder, AppConfig, ConfigManager};
use crate::constants::{TimelinePeriod, APP_NAME, VERSION};
use crate::database::Database;
use crate::exporter::export_bundle;
use crate::stats::{LiveTelemetrySnapshot, TelemetryCollector};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex, OnceLock,
};
use std::thread;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequestedView {
    Monitor,
    Settings,
}

pub struct SharedAppState {
    pub config: AppConfig,
    pub snapshot: LiveTelemetrySnapshot,
    pub requested_view: Option<RequestedView>,
    pub window_visible: bool,
    pub exit_requested: bool,
    pub reset_data_cap_requested: bool,
    pub egui_ctx: Option<egui::Context>,
    is_dragging: bool,
    drag_offset: (i32, i32),
}

static GLOBAL_SHARED: OnceLock<Arc<Mutex<SharedAppState>>> = OnceLock::new();

pub fn init_shared_state(initial_cfg: AppConfig, initial_snap: LiveTelemetrySnapshot) -> Arc<Mutex<SharedAppState>> {
    let arc = Arc::new(Mutex::new(SharedAppState {
        config: initial_cfg,
        snapshot: initial_snap,
        requested_view: None,
        window_visible: false,
        exit_requested: false,
        reset_data_cap_requested: false,
        egui_ctx: None,
        is_dragging: false,
        drag_offset: (0, 0),
    }));
    let _ = GLOBAL_SHARED.set(Arc::clone(&arc));
    arc
}

fn shared() -> Option<&'static Arc<Mutex<SharedAppState>>> {
    GLOBAL_SHARED.get()
}

const WM_TRAYICON: u32 = 0x8001; // WM_APP + 1
const IDM_OPEN_MONITOR: usize = 1001;
const IDM_OPEN_SETTINGS: usize = 1002;
const IDM_SCALE_AUTO: usize = 1010;
const IDM_SCALE_KBPS: usize = 1011;
const IDM_SCALE_MBPS: usize = 1012;
const IDM_UNIT_BITS: usize = 1013;
const IDM_UNIT_BYTES: usize = 1014;
const IDM_TOGGLE_PAUSE: usize = 1020;
const IDM_RESET_POSITION: usize = 1021;
const IDM_EXPORT_BUNDLE: usize = 1022;
const IDM_EXIT: usize = 1099;

/// Spawns the dedicated background thread that owns the Win32 Taskbar Widget (`widget_hwnd`),
/// the system tray icon, and the real-time `TelemetryCollector` loop so speeds and menus
/// work 24/7 even when the main Monitor/Settings window is closed or minimized.
pub fn spawn_taskbar_and_telemetry_thread(
    shared_state: Arc<Mutex<SharedAppState>>,
    config_mgr: ConfigManager,
    db: Database,
    mut collector: TelemetryCollector,
    session_start_ts: i64,
    boot_ts: i64,
    stop_flag: Arc<AtomicBool>,
) {
    thread::Builder::new()
        .name("nst-taskbar-worker".to_string())
        .spawn(move || {
            #[cfg(windows)]
            let hwnd = unsafe { create_taskbar_overlay_hwnd() };
            #[cfg(windows)]
            let tray_added = if !hwnd.is_null() {
                unsafe { add_system_tray_icon(hwnd) }
            } else {
                false
            };

            let mut last_tick = Instant::now() - Duration::from_secs(5);
            let mut cycle_index: usize = 0;
            let mut last_cycle_switch = Instant::now();

            // Perform initial render immediately
            if let Ok(st) = shared_state.lock() {
                render_widget_frame(
                    #[cfg(windows)]
                    hwnd,
                    #[cfg(windows)]
                    tray_added,
                    &st.config,
                    &st.snapshot,
                    cycle_index,
                );
            }

            while !stop_flag.load(Ordering::Relaxed) {
                #[cfg(windows)]
                unsafe {
                    pump_all_thread_messages();
                }

                let (mut cfg, win_vis, exit_req, reset_cap, egui_ctx, is_dragging) =
                    if let Ok(mut st) = shared_state.lock() {
                        let r_cap = st.reset_data_cap_requested;
                        st.reset_data_cap_requested = false;
                        (
                            st.config.clone(),
                            st.window_visible,
                            st.exit_requested,
                            r_cap,
                            st.egui_ctx.clone(),
                            st.is_dragging,
                        )
                    } else {
                        thread::sleep(Duration::from_millis(50));
                        continue;
                    };

                if exit_req {
                    collector.flush_to_db(&db);
                    if let Some(ctx) = egui_ctx {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        ctx.request_repaint();
                    }
                    break;
                }

                if reset_cap {
                    collector.reset_data_cap_cycle(&db);
                }

                let mut cycle_advanced = false;
                if last_cycle_switch.elapsed().as_secs() >= 4 {
                    last_cycle_switch = Instant::now();
                    cycle_index = (cycle_index + 1) % 3;
                    cycle_advanced = true;
                }

                let poll_interval = cfg.update_rate.clamp(0.25, 10.0);
                if !cfg.paused && last_tick.elapsed().as_secs_f64() >= poll_interval {
                    last_tick = Instant::now();
                    collector.tick(&cfg, &db, win_vis);

                    if let Ok(mut st) = shared_state.lock() {
                        // Preserve any config edits made concurrently via context menu or UI
                        cfg = st.config.clone();
                        st.snapshot = collector.snapshot.clone();
                    }

                    render_widget_frame(
                        #[cfg(windows)]
                        hwnd,
                        #[cfg(windows)]
                        tray_added,
                        &cfg,
                        &collector.snapshot,
                        cycle_index,
                    );

                    if win_vis {
                        if let Some(ctx) = &egui_ctx {
                            ctx.request_repaint();
                        }
                    }
                } else if cycle_advanced || is_dragging {
                    // Re-render when cycle mode changes or user drags widget
                    render_widget_frame(
                        #[cfg(windows)]
                        hwnd,
                        #[cfg(windows)]
                        tray_added,
                        &cfg,
                        &collector.snapshot,
                        cycle_index,
                    );
                }

                let _ = (&config_mgr, session_start_ts, boot_ts);
                thread::sleep(Duration::from_millis(50));
            }

            #[cfg(windows)]
            unsafe {
                if tray_added && !hwnd.is_null() {
                    remove_system_tray_icon(hwnd);
                }
                if !hwnd.is_null() {
                    windows_sys::Win32::UI::WindowsAndMessaging::DestroyWindow(hwnd);
                }
            }
        })
        .ok();
}

fn render_widget_frame(
    #[cfg(windows)] hwnd: windows_sys::Win32::Foundation::HWND,
    #[cfg(windows)] tray_added: bool,
    cfg: &AppConfig,
    snap: &LiveTelemetrySnapshot,
    cycle_index: usize,
) {
    let (up_arrow, down_arrow) = cfg.arrows();
    let up_str = format_speed(snap.upload_bps, cfg);
    let down_str = format_speed(snap.download_bps, cfg);

    let line_up = if cfg.hide_arrows {
        up_str.clone()
    } else {
        format!("{up_arrow} {up_str}")
    };
    let line_down = if cfg.hide_arrows {
        down_str.clone()
    } else {
        format!("{down_arrow} {down_str}")
    };

    let (top_line, bottom_line) = match cfg.widget_display_mode.as_str() {
        "side_by_side" => {
            let l1 = if cfg.swap_upload_download {
                format!("{line_down}   CPU {:.0}%", snap.cpu_util)
            } else {
                format!("{line_up}   CPU {:.0}%", snap.cpu_util)
            };
            let l2 = if cfg.swap_upload_download {
                format!("{line_up}   GPU {:.0}%", snap.gpu_util)
            } else {
                format!("{line_down}   GPU {:.0}%", snap.gpu_util)
            };
            (l1, l2)
        }
        "cycle" => match cycle_index % 3 {
            1 => (
                format!("CPU  {:.0}%", snap.cpu_util),
                format!("RAM  {:.0}%", snap.ram_util),
            ),
            2 => (
                format!("GPU  {:.0}%", snap.gpu_util),
                format!("VRAM {:.0}%", snap.vram_util),
            ),
            _ => {
                if cfg.swap_upload_download {
                    (line_down, line_up)
                } else {
                    (line_up, line_down)
                }
            }
        },
        _ => {
            if cfg.swap_upload_download {
                (line_down, line_up)
            } else {
                (line_up, line_down)
            }
        }
    };

    let tooltip = format!(
        "NetSpeedTray v2.1.7\n↓ {}  |  ↑ {}\nCPU {:.0}%  |  GPU {:.0}%  |  RAM {:.0}%",
        down_str, up_str, snap.cpu_util, snap.gpu_util, snap.ram_util
    );

    #[cfg(windows)]
    unsafe {
        if hwnd.is_null() {
            return;
        }
        if tray_added {
            update_tray_tooltip(hwnd, &tooltip);
        }
        let _ = render_layered_taskbar_widget(hwnd, cfg, snap, &top_line, &bottom_line);
    }
    #[cfg(not(windows))]
    {
        let _ = (top_line, bottom_line, tooltip);
    }
}

/// Finds our main `eframe` window (`NetSpeedTray v2.1.7 — Network & Hardware Monitor`)
/// and either shows/restores it to the foreground or hides it cleanly.
#[cfg(windows)]
pub fn set_main_window_visibility(visible: bool) {
    use windows_sys::Win32::Graphics::Gdi::InvalidateRect;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        FindWindowW, SetForegroundWindow, SetWindowPos, ShowWindow, HWND_NOTOPMOST, HWND_TOPMOST,
        SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, SW_HIDE, SW_RESTORE, SW_SHOW,
    };

    unsafe {
        let title = format!("{APP_NAME} v{VERSION} — Network & Hardware Monitor\0");
        let wide: Vec<u16> = title.encode_utf16().collect();
        let hwnd = FindWindowW(std::ptr::null(), wide.as_ptr());
        if hwnd.is_null() {
            return;
        }

        if visible {
            ShowWindow(hwnd, SW_RESTORE);
            ShowWindow(hwnd, SW_SHOW);
            SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
            );
            SetWindowPos(
                hwnd,
                HWND_NOTOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
            );
            SetForegroundWindow(hwnd);
            InvalidateRect(hwnd, std::ptr::null(), 1);
        } else {
            ShowWindow(hwnd, SW_HIDE);
        }
    }
}

#[cfg(not(windows))]
pub fn set_main_window_visibility(_visible: bool) {}

/// Applies Windows 11 DWM immersive dark mode and rounded corners (`DWMWCP_ROUND`)
/// to any top-level window (`netspeedtray.utils.dwm.apply_window_chrome`).
#[cfg(windows)]
pub fn apply_win11_dwm_chrome(dark_mode: bool) {
    use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
    use windows_sys::Win32::UI::WindowsAndMessaging::FindWindowW;

    const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
    const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
    const DWMWCP_ROUND: u32 = 2;

    unsafe {
        let title = format!("{APP_NAME} v{VERSION} — Network & Hardware Monitor\0");
        let wide: Vec<u16> = title.encode_utf16().collect();
        let hwnd = FindWindowW(std::ptr::null(), wide.as_ptr());
        if !hwnd.is_null() {
            let dark_val: i32 = if dark_mode { 1 } else { 0 };
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                &dark_val as *const _ as *const _,
                std::mem::size_of::<i32>() as u32,
            );
            let corner_val: u32 = DWMWCP_ROUND;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                &corner_val as *const _ as *const _,
                std::mem::size_of::<u32>() as u32,
            );
        }
    }
}

#[cfg(not(windows))]
pub fn apply_win11_dwm_chrome(_dark_mode: bool) {}

#[cfg(windows)]
unsafe fn create_taskbar_overlay_hwnd() -> windows_sys::Win32::Foundation::HWND {
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, LoadCursorW, RegisterClassExW, CS_DBLCLKS, CS_HREDRAW, CS_VREDRAW,
        IDC_ARROW, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
        WS_POPUP, WS_VISIBLE,
    };

    let class_name: Vec<u16> = "NetSpeedTray_Widget_Window\0".encode_utf16().collect();
    let title: Vec<u16> = "NetSpeedTray Widget\0".encode_utf16().collect();
    let hinstance = GetModuleHandleW(std::ptr::null());

    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        style: CS_HREDRAW | CS_VREDRAW | CS_DBLCLKS,
        lpfnWndProc: Some(widget_wnd_proc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: hinstance,
        hIcon: std::ptr::null_mut(),
        hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
        hbrBackground: std::ptr::null_mut(),
        lpszMenuName: std::ptr::null(),
        lpszClassName: class_name.as_ptr(),
        hIconSm: std::ptr::null_mut(),
    };
    let _ = RegisterClassExW(&wc);

    let hwnd = CreateWindowExW(
        WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
        class_name.as_ptr(),
        title.as_ptr(),
        WS_POPUP | WS_VISIBLE,
        100,
        100,
        122,
        40,
        std::ptr::null_mut(),
        std::ptr::null_mut(),
        hinstance,
        std::ptr::null(),
    );

    if !hwnd.is_null() {
        ensure_taskbar_parenting(hwnd);
    }
    hwnd
}

#[cfg(windows)]
unsafe fn ensure_taskbar_parenting(widget_hwnd: windows_sys::Win32::Foundation::HWND) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        FindWindowW, SetWindowLongPtrW, GWLP_HWNDPARENT,
    };
    let tray_class: Vec<u16> = "Shell_TrayWnd\0".encode_utf16().collect();
    let taskbar_hwnd = FindWindowW(tray_class.as_ptr(), std::ptr::null());
    if !taskbar_hwnd.is_null() {
        SetWindowLongPtrW(widget_hwnd, GWLP_HWNDPARENT, taskbar_hwnd as isize);
    }
}

#[cfg(windows)]
unsafe fn calculate_taskbar_slot(
    cfg: &AppConfig,
    width: i32,
    height: i32,
) -> (i32, i32, bool) {
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        FindWindowExW, FindWindowW, GetSystemMetrics, GetWindowRect, SM_CXSCREEN, SM_CYSCREEN,
    };

    let tray_class: Vec<u16> = "Shell_TrayWnd\0".encode_utf16().collect();
    let notify_class: Vec<u16> = "TrayNotifyWnd\0".encode_utf16().collect();

    let taskbar_hwnd = FindWindowW(tray_class.as_ptr(), std::ptr::null());
    if taskbar_hwnd.is_null() {
        let sw = GetSystemMetrics(SM_CXSCREEN);
        let sh = GetSystemMetrics(SM_CYSCREEN);
        return (
            cfg.position_x.unwrap_or(sw - width - 160),
            cfg.position_y.unwrap_or(sh - height - 4),
            false,
        );
    }

    let mut tb_rect = RECT {
        left: 0,
        top: 0,
        right: 1920,
        bottom: 1080,
    };
    let _ = GetWindowRect(taskbar_hwnd, &mut tb_rect);
    let tb_height = (tb_rect.bottom - tb_rect.top).max(28);

    let notify_hwnd = FindWindowExW(
        taskbar_hwnd,
        std::ptr::null_mut(),
        notify_class.as_ptr(),
        std::ptr::null(),
    );
    let mut notify_left = tb_rect.right - 140;
    if !notify_hwnd.is_null() {
        let mut n_rect = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        if GetWindowRect(notify_hwnd, &mut n_rect) != 0 && n_rect.left > tb_rect.left {
            notify_left = n_rect.left;
        }
    }

    let default_x = notify_left - width - cfg.tray_offset_x;
    let default_y = tb_rect.top + (tb_height - height) / 2;

    if cfg.free_move {
        (
            cfg.position_x.unwrap_or(default_x),
            cfg.position_y.unwrap_or(default_y),
            false,
        )
    } else {
        let clamped_x = cfg
            .position_x
            .unwrap_or(default_x)
            .clamp(tb_rect.left + 4, (notify_left - width - 2).max(tb_rect.left + 4));
        (clamped_x, default_y, false)
    }
}

#[cfg(windows)]
unsafe fn render_layered_taskbar_widget(
    hwnd: windows_sys::Win32::Foundation::HWND,
    cfg: &AppConfig,
    snap: &LiveTelemetrySnapshot,
    top_line: &str,
    bottom_line: &str,
) -> (i32, i32, i32, i32) {
    use windows_sys::Win32::Foundation::{POINT, RECT, SIZE};
    use windows_sys::Win32::Graphics::Gdi::{
        CreateCompatibleDC, CreateDIBSection, CreateFontW, DeleteDC, DeleteObject, DrawTextW,
        GetDC, ReleaseDC, SelectObject, SetBkMode, SetTextColor, AC_SRC_ALPHA, AC_SRC_OVER,
        BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS,
        DEFAULT_CHARSET, DIB_RGB_COLORS, DT_LEFT, DT_NOCLIP, DT_SINGLELINE, DT_VCENTER,
        OUT_DEFAULT_PRECIS, TRANSPARENT,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SetWindowPos, ShowWindow, UpdateLayeredWindow, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE,
        SWP_NOSIZE, SW_HIDE, SW_SHOWNOACTIVATE, ULW_ALPHA,
    };

    let width: i32 = if cfg.widget_display_mode == "side_by_side" {
        166
    } else {
        118
    };
    let height: i32 = 38;

    let (target_x, target_y, hide_fullscreen) = calculate_taskbar_slot(cfg, width, height);
    if hide_fullscreen {
        ShowWindow(hwnd, SW_HIDE);
        return (target_x, target_y, width, height);
    }
    ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    ensure_taskbar_parenting(hwnd);

    let screen_dc = GetDC(std::ptr::null_mut());
    let mem_dc = CreateCompatibleDC(screen_dc);

    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            biSizeImage: 0,
            biXPelsPerMeter: 0,
            biYPelsPerMeter: 0,
            biClrUsed: 0,
            biClrImportant: 0,
        },
        bmiColors: [std::mem::zeroed()],
    };

    let mut bits_ptr: *mut std::ffi::c_void = std::ptr::null_mut();
    let hbitmap = CreateDIBSection(
        mem_dc,
        &bmi,
        DIB_RGB_COLORS,
        &mut bits_ptr,
        std::ptr::null_mut(),
        0,
    );

    if !hbitmap.is_null() && !bits_ptr.is_null() {
        let old_bmp = SelectObject(mem_dc, hbitmap as _);
        let pixel_count = (width * height) as usize;
        let pixels = std::slice::from_raw_parts_mut(bits_ptr as *mut u32, pixel_count);
        pixels.fill(0);

        let font_height = -(cfg.font_size.clamp(7, 14) as i32 + 4);
        let mut face_wide: Vec<u16> = cfg.font_family.encode_utf16().collect();
        face_wide.push(0);
        if face_wide.len() > 32 {
            face_wide.truncate(31);
            face_wide.push(0);
        }

        let hfont = CreateFontW(
            font_height,
            0,
            0,
            0,
            cfg.font_weight as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET as u32,
            OUT_DEFAULT_PRECIS as u32,
            CLIP_DEFAULT_PRECIS as u32,
            CLEARTYPE_QUALITY as u32,
            0,
            face_wide.as_ptr(),
        );
        let old_font = SelectObject(mem_dc, hfont as _);
        SetBkMode(mem_dc, TRANSPARENT as i32);
        SetTextColor(mem_dc, 0x00FFFFFF);

        let mut top_w: Vec<u16> = top_line.encode_utf16().collect();
        let mut bot_w: Vec<u16> = bottom_line.encode_utf16().collect();

        let mut rc_top = RECT {
            left: 6,
            top: 2,
            right: width - 4,
            bottom: height / 2,
        };
        let mut rc_bot = RECT {
            left: 6,
            top: height / 2 - 1,
            right: width - 4,
            bottom: height - 2,
        };

        DrawTextW(
            mem_dc,
            top_w.as_mut_ptr(),
            top_w.len() as i32,
            &mut rc_top,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOCLIP,
        );
        DrawTextW(
            mem_dc,
            bot_w.as_mut_ptr(),
            bot_w.len() as i32,
            &mut rc_bot,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOCLIP,
        );

        SelectObject(mem_dc, old_font);
        DeleteObject(hfont as _);

        let mut text_mask = vec![0u8; pixel_count];
        for (i, &px) in pixels.iter().enumerate() {
            let r = ((px >> 16) & 0xFF) as u16;
            let g = ((px >> 8) & 0xFF) as u16;
            let b = (px & 0xFF) as u16;
            text_mask[i] = ((r + g + b) / 3) as u8;
        }

        let bg_alpha: u8 = if cfg.graph_enabled {
            ((cfg.graph_opacity.clamp(15, 95) as u16 * 255) / 100) as u8
        } else {
            175
        };
        let (bg_r, bg_g, bg_b) = if cfg.dark_mode {
            (22u8, 22u8, 26u8)
        } else {
            (240u8, 240u8, 245u8)
        };
        let bg_px = premultiply_argb(bg_alpha, bg_r, bg_g, bg_b);

        for y in 1..(height - 1) {
            for x in 1..(width - 1) {
                if (x == 1 || x == width - 2) && (y == 1 || y == height - 2) {
                    continue;
                }
                pixels[(y * width + x) as usize] = bg_px;
            }
        }

        if cfg.graph_enabled && snap.mini_graph_history.len() >= 2 {
            let max_bps = snap
                .mini_graph_history
                .iter()
                .fold(102_400.0_f64, |acc, &(u, d)| acc.max(u).max(d));
            let hist_len = snap.mini_graph_history.len();
            let plot_w = (width - 8).max(1) as usize;
            let plot_h = (height - 8).max(4) as f64;

            for col in 0..plot_w {
                let idx = (col * (hist_len - 1)) / plot_w.max(1);
                let (u, d) = snap.mini_graph_history[idx];
                let d_y = (height - 4) - ((d / max_bps).clamp(0.0, 1.0) * plot_h) as i32;
                let u_y = (height - 4) - ((u / max_bps).clamp(0.0, 1.0) * plot_h) as i32;
                let x = 4 + col as i32;
                if d_y >= 2 && d_y < height - 2 {
                    pixels[(d_y * width + x) as usize] = premultiply_argb(210, 0x00, 0xB4, 0xD8);
                }
                if u_y >= 2 && u_y < height - 2 {
                    pixels[(u_y * width + x) as usize] = premultiply_argb(210, 0x52, 0xB7, 0x88);
                }
            }
        }

        let (tr, tg, tb) = resolve_widget_text_rgb(cfg, snap);
        for (i, &cov) in text_mask.iter().enumerate() {
            if cov > 0 {
                let dst = pixels[i];
                pixels[i] = blend_over(dst, cov, tr, tg, tb);
            }
        }

        let pt_dst = POINT {
            x: target_x,
            y: target_y,
        };
        let size = SIZE {
            cx: width,
            cy: height,
        };
        let pt_src = POINT { x: 0, y: 0 };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };

        let _ = UpdateLayeredWindow(
            hwnd,
            screen_dc,
            &pt_dst,
            &size,
            mem_dc,
            &pt_src,
            0,
            &blend,
            ULW_ALPHA,
        );

        let _ = SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );

        SelectObject(mem_dc, old_bmp);
        DeleteObject(hbitmap as _);
    }

    DeleteDC(mem_dc);
    ReleaseDC(std::ptr::null_mut(), screen_dc);
    (target_x, target_y, width, height)
}

fn resolve_widget_text_rgb(cfg: &AppConfig, snap: &LiveTelemetrySnapshot) -> (u8, u8, u8) {
    if cfg.color_coding {
        let max_mbps = (snap.download_bps.max(snap.upload_bps) * 8.0) / 1_000_000.0;
        if max_mbps >= cfg.high_speed_threshold {
            if let Some(c) = crate::constants::palette::parse_hex_color(&cfg.high_speed_color) {
                return (c.r(), c.g(), c.b());
            }
        } else if max_mbps >= cfg.low_speed_threshold {
            if let Some(c) = crate::constants::palette::parse_hex_color(&cfg.low_speed_color) {
                return (c.r(), c.g(), c.b());
            }
        }
    }
    if !cfg.color_is_automatic {
        if let Some(c) = crate::constants::palette::parse_hex_color(&cfg.default_color) {
            return (c.r(), c.g(), c.b());
        }
    }
    if cfg.dark_mode {
        (245, 245, 250)
    } else {
        (24, 24, 28)
    }
}

#[inline]
fn premultiply_argb(a: u8, r: u8, g: u8, b: u8) -> u32 {
    let a16 = a as u32;
    let pr = ((r as u32) * a16) / 255;
    let pg = ((g as u32) * a16) / 255;
    let pb = ((b as u32) * a16) / 255;
    (a16 << 24) | (pr << 16) | (pg << 8) | pb
}

#[inline]
fn blend_over(dst: u32, src_a: u8, src_r: u8, src_g: u8, src_b: u8) -> u32 {
    let sa = src_a as u32;
    let inv_sa = 255 - sa;
    let da = (dst >> 24) & 0xFF;
    let dr = (dst >> 16) & 0xFF;
    let dg = (dst >> 8) & 0xFF;
    let db = dst & 0xFF;

    let out_a = sa + (da * inv_sa) / 255;
    let out_r = (src_r as u32 * sa) / 255 + (dr * inv_sa) / 255;
    let out_g = (src_g as u32 * sa) / 255 + (dg * inv_sa) / 255;
    let out_b = (src_b as u32 * sa) / 255 + (db * inv_sa) / 255;
    (out_a.min(255) << 24)
        | (out_r.min(255) << 16)
        | (out_g.min(255) << 8)
        | out_b.min(255)
}

#[cfg(windows)]
unsafe fn add_system_tray_icon(hwnd: windows_sys::Win32::Foundation::HWND) -> bool {
    use windows_sys::Win32::UI::Shell::{
        Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NOTIFYICONDATAW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{LoadIconW, IDI_APPLICATION};

    let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = 1;
    nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    nid.uCallbackMessage = WM_TRAYICON;
    nid.hIcon = LoadIconW(std::ptr::null_mut(), IDI_APPLICATION);

    let tip = "NetSpeedTray v2.1.7 (Rust)\0";
    for (i, ch) in tip.encode_utf16().enumerate() {
        if i < nid.szTip.len() {
            nid.szTip[i] = ch;
        }
    }

    Shell_NotifyIconW(NIM_ADD, &nid) != 0
}

#[cfg(windows)]
unsafe fn update_tray_tooltip(hwnd: windows_sys::Win32::Foundation::HWND, tip: &str) {
    use windows_sys::Win32::UI::Shell::{
        Shell_NotifyIconW, NIF_TIP, NIM_MODIFY, NOTIFYICONDATAW,
    };

    let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = 1;
    nid.uFlags = NIF_TIP;

    for (i, ch) in tip.encode_utf16().take(nid.szTip.len() - 1).enumerate() {
        nid.szTip[i] = ch;
    }
    let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
}

#[cfg(windows)]
unsafe fn remove_system_tray_icon(hwnd: windows_sys::Win32::Foundation::HWND) {
    use windows_sys::Win32::UI::Shell::{Shell_NotifyIconW, NIM_DELETE, NOTIFYICONDATAW};

    let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = 1;
    let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
}

#[cfg(windows)]
unsafe fn show_widget_context_menu(hwnd: windows_sys::Win32::Foundation::HWND) {
    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        AppendMenuW, CreatePopupMenu, DestroyMenu, GetCursorPos, GetWindowLongPtrW, PostMessageW,
        SetForegroundWindow, SetWindowLongPtrW, TrackPopupMenu, GWL_EXSTYLE, MF_CHECKED,
        MF_SEPARATOR, MF_STRING, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_NONOTIFY, TPM_RETURNCMD,
        WM_NULL, WS_EX_NOACTIVATE,
    };

    let hmenu = CreatePopupMenu();
    if hmenu.is_null() {
        return;
    }

    let (paused, show_pause, scale_mode, unit_type) = shared()
        .and_then(|s| s.lock().ok())
        .map(|st| {
            (
                st.config.paused,
                st.config.show_pause_in_menu,
                st.config.speed_display_mode.clone(),
                st.config.unit_type.clone(),
            )
        })
        .unwrap_or((
            false,
            true,
            "auto".to_string(),
            "bits_decimal".to_string(),
        ));

    let add_item = |id: usize, label: &str, checked: bool| {
        let mut wide: Vec<u16> = label.encode_utf16().collect();
        wide.push(0);
        let flags = if checked {
            MF_STRING | MF_CHECKED
        } else {
            MF_STRING
        };
        let _ = AppendMenuW(hmenu, flags, id, wide.as_ptr());
    };

    add_item(IDM_OPEN_MONITOR, "Open Network & Hardware Monitor", false);
    add_item(IDM_OPEN_SETTINGS, "Settings…", false);
    let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, std::ptr::null());

    add_item(
        IDM_SCALE_AUTO,
        "Scale: Auto (Kbps ↔ Mbps)",
        scale_mode == "auto",
    );
    add_item(
        IDM_SCALE_KBPS,
        "Scale: Always Kbps / KB/s",
        scale_mode == "always_kbps",
    );
    add_item(
        IDM_SCALE_MBPS,
        "Scale: Always Mbps / MB/s",
        scale_mode == "always_mbps",
    );
    let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, std::ptr::null());

    add_item(
        IDM_UNIT_BITS,
        "Units: Bits (Kbps / Mbps)",
        unit_type.starts_with("bits"),
    );
    add_item(
        IDM_UNIT_BYTES,
        "Units: Bytes (KB/s / MB/s)",
        unit_type.starts_with("bytes"),
    );
    let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, std::ptr::null());

    if show_pause {
        if paused {
            add_item(IDM_TOGGLE_PAUSE, "Resume Telemetry Refresh", false);
        } else {
            add_item(IDM_TOGGLE_PAUSE, "Pause Telemetry Refresh", false);
        }
    }
    add_item(IDM_RESET_POSITION, "Reset Taskbar Position", false);
    add_item(IDM_EXPORT_BUNDLE, "Export Diagnostics CSV/JSON…", false);
    let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, std::ptr::null());
    add_item(IDM_EXIT, "Exit NetSpeedTray", false);

    let mut pt = POINT { x: 0, y: 0 };
    let _ = GetCursorPos(&mut pt);

    // Temporarily clear WS_EX_NOACTIVATE so SetForegroundWindow & TrackPopupMenu work reliably on Win11
    let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
    SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex_style & !(WS_EX_NOACTIVATE as isize));
    let _ = SetForegroundWindow(hwnd);

    let cmd = TrackPopupMenu(
        hmenu,
        TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_NONOTIFY | TPM_RETURNCMD,
        pt.x,
        pt.y,
        0,
        hwnd,
        std::ptr::null(),
    ) as usize;

    let _ = PostMessageW(hwnd, WM_NULL, 0, 0);
    SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex_style);
    let _ = DestroyMenu(hmenu);

    if cmd == 0 {
        return;
    }

    handle_menu_selection(cmd);
}

fn handle_menu_selection(cmd: usize) {
    let Some(arc) = shared() else {
        return;
    };

    let mut wake_window = false;
    let mut save_cfg: Option<AppConfig> = None;
    let mut egui_ctx: Option<egui::Context> = None;

    if let Ok(mut st) = arc.lock() {
        egui_ctx = st.egui_ctx.clone();
        match cmd {
            IDM_OPEN_MONITOR => {
                st.requested_view = Some(RequestedView::Monitor);
                st.window_visible = true;
                wake_window = true;
            }
            IDM_OPEN_SETTINGS => {
                st.requested_view = Some(RequestedView::Settings);
                st.window_visible = true;
                wake_window = true;
            }
            IDM_SCALE_AUTO => {
                st.config.speed_display_mode = "auto".to_string();
                save_cfg = Some(st.config.clone());
            }
            IDM_SCALE_KBPS => {
                st.config.speed_display_mode = "always_kbps".to_string();
                save_cfg = Some(st.config.clone());
            }
            IDM_SCALE_MBPS => {
                st.config.speed_display_mode = "always_mbps".to_string();
                save_cfg = Some(st.config.clone());
            }
            IDM_UNIT_BITS => {
                st.config.unit_type = "bits_decimal".to_string();
                save_cfg = Some(st.config.clone());
            }
            IDM_UNIT_BYTES => {
                st.config.unit_type = "bytes_decimal".to_string();
                save_cfg = Some(st.config.clone());
            }
            IDM_TOGGLE_PAUSE => {
                st.config.paused = !st.config.paused;
                save_cfg = Some(st.config.clone());
            }
            IDM_RESET_POSITION => {
                st.config.position_x = None;
                st.config.position_y = None;
                save_cfg = Some(st.config.clone());
            }
            IDM_EXPORT_BUNDLE => {
                if let Ok(db) = Database::open_default() {
                    let out_dir = get_appdata_folder().join("exports");
                    let now = chrono::Utc::now().timestamp();
                    let _ = export_bundle(
                        &db,
                        TimelinePeriod::Hour24,
                        now - 3600,
                        now - 86400,
                        None,
                        &out_dir,
                        None,
                    );
                }
            }
            IDM_EXIT => {
                st.exit_requested = true;
            }
            _ => {}
        }
    }

    if let Some(cfg) = save_cfg {
        let _ = ConfigManager::new().save(&cfg);
    }

    if wake_window {
        set_main_window_visibility(true);
    }

    if let Some(ctx) = egui_ctx {
        if wake_window {
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        }
        ctx.request_repaint();
    }
}

#[cfg(windows)]
unsafe fn pump_all_thread_messages() {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, PeekMessageW, TranslateMessage, MSG, PM_REMOVE,
    };
    let mut msg: MSG = std::mem::zeroed();
    while PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
        TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
}

#[cfg(windows)]
unsafe extern "system" fn widget_wnd_proc(
    hwnd: windows_sys::Win32::Foundation::HWND,
    msg: u32,
    wparam: windows_sys::Win32::Foundation::WPARAM,
    lparam: windows_sys::Win32::Foundation::LPARAM,
) -> windows_sys::Win32::Foundation::LRESULT {
    use windows_sys::Win32::Foundation::{POINT, RECT};
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        DefWindowProcW, GetCursorPos, GetWindowRect, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN,
        WM_LBUTTONUP, WM_MOUSEMOVE, WM_RBUTTONUP,
    };

    match msg {
        WM_LBUTTONDBLCLK => {
            handle_menu_selection(IDM_OPEN_MONITOR);
            0
        }
        WM_LBUTTONDOWN => {
            let mut pt = POINT { x: 0, y: 0 };
            let mut rc = RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            };
            let _ = GetCursorPos(&mut pt);
            let _ = GetWindowRect(hwnd, &mut rc);
            if let Some(arc) = shared() {
                if let Ok(mut st) = arc.lock() {
                    st.is_dragging = true;
                    st.drag_offset = (pt.x - rc.left, pt.y - rc.top);
                }
            }
            SetCapture(hwnd);
            0
        }
        WM_MOUSEMOVE => {
            if let Some(arc) = shared() {
                if let Ok(mut st) = arc.lock() {
                    if st.is_dragging {
                        let mut pt = POINT { x: 0, y: 0 };
                        let _ = GetCursorPos(&mut pt);
                        let nx = pt.x - st.drag_offset.0;
                        let ny = pt.y - st.drag_offset.1;
                        st.config.position_x = Some(nx);
                        st.config.position_y = Some(ny);
                    }
                }
            }
            0
        }
        WM_LBUTTONUP => {
            let mut save_cfg = None;
            if let Some(arc) = shared() {
                if let Ok(mut st) = arc.lock() {
                    if st.is_dragging {
                        st.is_dragging = false;
                        save_cfg = Some(st.config.clone());
                    }
                }
            }
            let _ = ReleaseCapture();
            if let Some(cfg) = save_cfg {
                let _ = ConfigManager::new().save(&cfg);
            }
            0
        }
        WM_RBUTTONUP => {
            show_widget_context_menu(hwnd);
            0
        }
        WM_TRAYICON => {
            let event = (lparam as u32) & 0xFFFF;
            if event == windows_sys::Win32::UI::WindowsAndMessaging::WM_LBUTTONUP
                || event == windows_sys::Win32::UI::WindowsAndMessaging::WM_LBUTTONDBLCLK
            {
                handle_menu_selection(IDM_OPEN_MONITOR);
            } else if event == windows_sys::Win32::UI::WindowsAndMessaging::WM_RBUTTONUP {
                show_widget_context_menu(hwnd);
            }
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
