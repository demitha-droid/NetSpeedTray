//! NetSpeedTray v2.1.7 — Self-Contained Windows Setup & Uninstaller Wizard
//! Reverse-engineered from `build/setup.iss` (`NetSpeedTray-2.1.7-x64-Setup.exe`).

#![cfg_attr(not(test), windows_subsystem = "windows")]

use eframe::egui::{self, Color32, RichText, Rounding, Stroke, Vec2};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const APP_NAME: &str = "NetSpeedTray";
const VERSION: &str = "2.1.7";
const PUBLISHER: &str = "Erez C137 (Rust Edition)";
const APP_URL: &str = "https://github.com/erez-c137/NetSpeedTray";

/// Embedded compiled NetSpeedTray application binary & icon payload.
const PAYLOAD_EXE: &[u8] = include_bytes!("../../target/release/netspeedtray.exe");
const PAYLOAD_ICO: &[u8] = include_bytes!("../../assets/NetSpeedTray.ico");

struct SetupWizardApp {
    install_dir: String,
    create_start_menu_shortcut: bool,
    create_desktop_shortcut: bool,
    start_with_windows: bool,
    launch_after_install: bool,
    status_logs: Vec<String>,
    install_finished: bool,
    install_error: Option<String>,
}

impl Default for SetupWizardApp {
    fn default() -> Self {
        let default_dir = default_install_dir();
        Self {
            install_dir: default_dir.to_string_lossy().to_string(),
            create_start_menu_shortcut: true,
            create_desktop_shortcut: true,
            start_with_windows: true,
            launch_after_install: true,
            status_logs: Vec::new(),
            install_finished: false,
            install_error: None,
        }
    }
}

impl SetupWizardApp {
    fn run_install(&mut self) {
        self.status_logs.clear();
        self.install_error = None;
        self.install_finished = false;

        let target_dir = PathBuf::from(self.install_dir.trim());
        match perform_installation(
            &target_dir,
            self.create_start_menu_shortcut,
            self.create_desktop_shortcut,
            self.start_with_windows,
            self.launch_after_install,
            &mut self.status_logs,
        ) {
            Ok(()) => {
                self.install_finished = true;
            }
            Err(e) => {
                self.install_error = Some(e);
            }
        }
    }

    fn run_uninstall(&mut self) {
        self.status_logs.clear();
        self.install_error = None;
        let target_dir = PathBuf::from(self.install_dir.trim());
        match perform_uninstall(&target_dir, &mut self.status_logs) {
            Ok(()) => {
                self.install_finished = true;
            }
            Err(e) => {
                self.install_error = Some(e);
            }
        }
    }
}

impl eframe::App for SetupWizardApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let mut visuals = egui::Visuals::dark();
        visuals.panel_fill = Color32::from_rgb(0x18, 0x18, 0x1C);
        visuals.window_fill = Color32::from_rgb(0x22, 0x22, 0x28);
        visuals.selection.bg_fill = Color32::from_rgb(0x00, 0x78, 0xD4);
        ctx.set_visuals(visuals);

        egui::CentralPanel::default().show(ctx, |ui| {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.heading(
                        RichText::new(format!("{APP_NAME} v{VERSION} Setup"))
                            .size(22.0)
                            .strong()
                            .color(Color32::WHITE),
                    );
                    ui.label(
                        RichText::new(
                            "Native Rust x64 Taskbar Network Speed & Hardware Monitor for Windows 10/11",
                        )
                        .size(12.5)
                        .color(Color32::from_rgb(0x9E, 0x9E, 0xA8)),
                    );
                });
            });

            ui.add_space(10.0);
            ui.separator();
            ui.add_space(10.0);

            egui::Frame::none()
                .fill(Color32::from_rgb(0x22, 0x22, 0x28))
                .stroke(Stroke::new(1.0_f32, Color32::from_rgb(0x34, 0x34, 0x3E)))
                .rounding(Rounding::same(8.0))
                .inner_margin(14.0)
                .show(ui, |ui| {
                    ui.label(
                        RichText::new("INSTALLATION DIRECTORY")
                            .size(11.0)
                            .color(Color32::from_rgb(0x9E, 0x9E, 0xA8)),
                    );
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.add(
                            egui::TextEdit::singleline(&mut self.install_dir)
                                .desired_width(ui.available_width() - 90.0),
                        );
                        if ui.button("Default").clicked() {
                            self.install_dir =
                                default_install_dir().to_string_lossy().to_string();
                        }
                    });

                    ui.add_space(12.0);
                    ui.label(
                        RichText::new("SETUP OPTIONS")
                            .size(11.0)
                            .color(Color32::from_rgb(0x9E, 0x9E, 0xA8)),
                    );
                    ui.add_space(4.0);
                    ui.checkbox(
                        &mut self.create_start_menu_shortcut,
                        "Create Start Menu shortcut",
                    );
                    ui.checkbox(
                        &mut self.create_desktop_shortcut,
                        "Create Desktop shortcut",
                    );
                    ui.checkbox(
                        &mut self.start_with_windows,
                        "Start NetSpeedTray automatically when Windows signs in",
                    );
                    ui.checkbox(
                        &mut self.launch_after_install,
                        "Launch NetSpeedTray immediately after installation",
                    );
                });

            ui.add_space(14.0);

            ui.horizontal(|ui| {
                let install_btn = egui::Button::new(
                    RichText::new(format!("⬇  Install {APP_NAME} v{VERSION}"))
                        .size(15.0)
                        .strong()
                        .color(Color32::WHITE),
                )
                .fill(Color32::from_rgb(0x00, 0x78, 0xD4))
                .min_size(Vec2::new(230.0, 38.0));

                if ui.add(install_btn).clicked() {
                    self.run_install();
                }

                ui.add_space(10.0);
                if ui
                    .add_sized(
                        [140.0, 38.0],
                        egui::Button::new("Uninstall Existing"),
                    )
                    .clicked()
                {
                    self.run_uninstall();
                }

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add_sized([90.0, 38.0], egui::Button::new("Close"))
                        .clicked()
                    {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                });
            });

            if let Some(err) = &self.install_error {
                ui.add_space(10.0);
                ui.colored_label(
                    Color32::from_rgb(0xFF, 0x45, 0x3A),
                    format!("✖ Error: {err}"),
                );
            } else if self.install_finished {
                ui.add_space(10.0);
                ui.colored_label(
                    Color32::from_rgb(0x30, 0xD1, 0x58),
                    "✔ Operation completed successfully!",
                );
            }

            if !self.status_logs.is_empty() {
                ui.add_space(8.0);
                egui::Frame::none()
                    .fill(Color32::from_rgb(0x12, 0x12, 0x15))
                    .stroke(Stroke::new(1.0_f32, Color32::from_rgb(0x2E, 0x2E, 0x36)))
                    .rounding(Rounding::same(6.0))
                    .inner_margin(10.0)
                    .show(ui, |ui| {
                        egui::ScrollArea::vertical()
                            .max_height(130.0)
                            .show(ui, |ui| {
                                for line in &self.status_logs {
                                    ui.label(
                                        RichText::new(line)
                                            .monospace()
                                            .size(11.5)
                                            .color(Color32::from_rgb(0xD4, 0xD4, 0xDC)),
                                    );
                                }
                            });
                    });
            }
        });
    }
}

fn default_install_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("C:\\Program Files"))
        .join("Programs")
        .join(APP_NAME)
}

fn stop_running_instances(logs: &mut Vec<String>) {
    logs.push("Checking for running NetSpeedTray instances...".to_string());
    for img in ["NetSpeedTray.exe", "netspeedtray.exe"] {
        let _ = Command::new("taskkill.exe")
            .args(["/F", "/IM", img])
            .output();
    }
    std::thread::sleep(std::time::Duration::from_millis(400));
}

fn perform_installation(
    target_dir: &Path,
    create_start_menu: bool,
    create_desktop: bool,
    start_with_windows: bool,
    launch_now: bool,
    logs: &mut Vec<String>,
) -> Result<(), String> {
    stop_running_instances(logs);

    logs.push(format!("Creating directory {}...", target_dir.display()));
    fs::create_dir_all(target_dir).map_err(|e| format!("Failed to create target folder: {e}"))?;

    let exe_path = target_dir.join("NetSpeedTray.exe");
    let ico_path = target_dir.join("NetSpeedTray.ico");
    let uninst_path = target_dir.join("Uninstall-NetSpeedTray.exe");

    logs.push(format!(
        "Writing NetSpeedTray.exe ({:.2} MB)...",
        (PAYLOAD_EXE.len() as f64) / 1_048_576.0
    ));
    fs::write(&exe_path, PAYLOAD_EXE)
        .map_err(|e| format!("Failed writing {}: {e}", exe_path.display()))?;

    logs.push("Writing application icon NetSpeedTray.ico...".to_string());
    fs::write(&ico_path, PAYLOAD_ICO)
        .map_err(|e| format!("Failed writing {}: {e}", ico_path.display()))?;

    if let Ok(self_exe) = std::env::current_exe() {
        let _ = fs::copy(&self_exe, &uninst_path);
        logs.push("Installed uninstaller binary Uninstall-NetSpeedTray.exe.".to_string());
    }

    if create_start_menu {
        if let Some(appdata) = std::env::var_os("APPDATA") {
            let sm_dir = PathBuf::from(appdata)
                .join("Microsoft\\Windows\\Start Menu\\Programs");
            let lnk = sm_dir.join("NetSpeedTray.lnk");
            create_windows_shortcut(&lnk, &exe_path, &ico_path);
            logs.push(format!("Created Start Menu shortcut: {}", lnk.display()));
        }
    }

    if create_desktop {
        if let Some(profile) = std::env::var_os("USERPROFILE") {
            let desktop_lnk = PathBuf::from(profile)
                .join("Desktop")
                .join("NetSpeedTray.lnk");
            create_windows_shortcut(&desktop_lnk, &exe_path, &ico_path);
            logs.push(format!("Created Desktop shortcut: {}", desktop_lnk.display()));
        }
    }

    register_install_registry(target_dir, &exe_path, &ico_path, &uninst_path, start_with_windows);
    logs.push("Registered NetSpeedTray in Windows Installed Apps & Startup.".to_string());

    if launch_now {
        logs.push("Launching NetSpeedTray.exe...".to_string());
        let _ = Command::new(&exe_path). current_dir(target_dir).spawn();
    }

    Ok(())
}

fn perform_uninstall(target_dir: &Path, logs: &mut Vec<String>) -> Result<(), String> {
    stop_running_instances(logs);

    if let Some(appdata) = std::env::var_os("APPDATA") {
        let lnk = PathBuf::from(appdata)
            .join("Microsoft\\Windows\\Start Menu\\Programs\\NetSpeedTray.lnk");
        let _ = fs::remove_file(&lnk);
    }
    if let Some(profile) = std::env::var_os("USERPROFILE") {
        let lnk = PathBuf::from(profile)
            .join("Desktop")
            .join("NetSpeedTray.lnk");
        let _ = fs::remove_file(&lnk);
    }

    remove_install_registry();
    logs.push("Removed Startup and Uninstall registry entries.".to_string());

    let exe_path = target_dir.join("NetSpeedTray.exe");
    let ico_path = target_dir.join("NetSpeedTray.ico");
    let _ = fs::remove_file(exe_path);
    let _ = fs::remove_file(ico_path);
    logs.push(format!("Removed application files from {}.", target_dir.display()));

    Ok(())
}

fn create_windows_shortcut(lnk_path: &Path, target_exe: &Path, icon_path: &Path) {
    let ps_cmd = format!(
        "$ws = New-Object -ComObject WScript.Shell; \
         $s = $ws.CreateShortcut('{}'); \
         $s.TargetPath = '{}'; \
         $s.WorkingDirectory = '{}'; \
         $s.IconLocation = '{}'; \
         $s.Description = 'NetSpeedTray v2.1.7 Network Speed & Hardware Monitor'; \
         $s.Save()",
        lnk_path.display(),
        target_exe.display(),
        target_exe
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .display(),
        icon_path.display()
    );
    let _ = Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-Command", &ps_cmd])
        .output();
}

fn register_install_registry(
    install_dir: &Path,
    exe_path: &Path,
    ico_path: &Path,
    uninst_path: &Path,
    start_with_windows: bool,
) {
    let run_key = "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Run";
    if start_with_windows {
        let quoted = format!("\"{}\"", exe_path.display());
        let _ = Command::new("reg.exe")
            .args([
                "add",
                run_key,
                "/v",
                APP_NAME,
                "/t",
                "REG_SZ",
                "/d",
                &quoted,
                "/f",
            ])
            .output();
    } else {
        let _ = Command::new("reg.exe")
            .args(["delete", run_key, "/v", APP_NAME, "/f"])
            .output();
    }

    let uninst_key =
        "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\NetSpeedTray";
    let uninst_cmd = format!("\"{}\" --uninstall", uninst_path.display());
    for (name, val) in [
        ("DisplayName", APP_NAME),
        ("DisplayVersion", VERSION),
        ("Publisher", PUBLISHER),
        ("URLInfoAbout", APP_URL),
        ("DisplayIcon", &ico_path.to_string_lossy()),
        ("InstallLocation", &install_dir.to_string_lossy()),
        ("UninstallString", &uninst_cmd),
    ] {
        let _ = Command::new("reg.exe")
            .args([
                "add",
                uninst_key,
                "/v",
                name,
                "/t",
                "REG_SZ",
                "/d",
                val,
                "/f",
            ])
            .output();
    }
}

fn remove_install_registry() {
    let _ = Command::new("reg.exe")
        .args([
            "delete",
            "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Run",
            "/v",
            APP_NAME,
            "/f",
        ])
        .output();
    let _ = Command::new("reg.exe")
        .args([
            "delete",
            "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\NetSpeedTray",
            "/f",
        ])
        .output();
}

fn load_icon() -> Option<egui::IconData> {
    let img = image::load_from_memory(PAYLOAD_ICO).ok()?.into_rgba8();
    let (width, height) = img.dimensions();
    Some(egui::IconData {
        rgba: img.into_raw(),
        width,
        height,
    })
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let is_silent = args.iter().any(|a| {
        a.eq_ignore_ascii_case("--silent")
            || a.eq_ignore_ascii_case("/silent")
            || a.eq_ignore_ascii_case("/verysilent")
    });
    let is_uninstall = args
        .iter()
        .any(|a| a.eq_ignore_ascii_case("--uninstall") || a.eq_ignore_ascii_case("/uninstall"));

    if is_uninstall {
        let mut logs = Vec::new();
        let _ = perform_uninstall(&default_install_dir(), &mut logs);
        return;
    }

    if is_silent {
        let mut logs = Vec::new();
        let _ = perform_installation(&default_install_dir(), true, true, true, true, &mut logs);
        return;
    }

    let mut viewport = egui::ViewportBuilder::default()
        .with_title(format!("{APP_NAME} v{VERSION} Setup"))
        .with_inner_size([560.0, 470.0])
        .with_resizable(false);

    if let Some(icon) = load_icon() {
        viewport = viewport.with_icon(std::sync::Arc::new(icon));
    }

    let native_options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    let _ = eframe::run_native(
        "NetSpeedTray Setup",
        native_options,
        Box::new(|_cc| Ok(Box::new(SetupWizardApp::default()))),
    );
}
