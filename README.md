# NetSpeedTray v2.1.7 — Native Rust Remake

A native Rust reverse-engineered reimplementation of [**NetSpeedTray v2.1.7**](https://github.com/erez-c137/NetSpeedTray) for Windows 10 & 11.

## Reverse Engineering & REA Evidence Summary

- **Shipped Binary Inspected (`inspect_pe_resources` & `open_binary`)**:
  - Artifact: `NetSpeedTray-Portable-2.1.7.zip` → `NetSpeedTray/NetSpeedTray.exe`
  - Format: `PE32+` (`x86_64`, `9,033,240` bytes)
  - SHA-256: `fbfd5cc9dcd2b8782337154c3f8a1ff8d1f3f811620002edb0de907c97760c48`
  - REA Evidence ID: `ev_240d4160ebaa3f4bb515aa55f8e1fce096ad1301895a56297fa63a28d682a68d`
  - Resources: 6 `RT_ICON` layers (`256×256`, `128×128`, `64×64`, `48×48`, `32×32`, `16×16` 32-bit ARGB), `RT_GROUP_ICON`, `RT_VERSION`, and `RT_MANIFEST`.

## Module Mapping (Upstream Python/PyQt6 → Rust)

| Upstream Module (`src/netspeedtray/`) | Rust Module (`src/`) | Key Reconstructed Mechanics |
|---|---|---|
| `constants/*.py` | `src/constants.rs` | `ArrowPreset` table, `TimelinePeriod` window solver, Fluent Dark/Light palette, `MAX_PLAUSIBLE_SPEED_BPS` (100 Gbps ceiling), spike filter constants |
| `utils/config.py`, `utils/helpers.py` | `src/config.rs` | `AppConfig` schema `"1.1"` (`%APPDATA%\NetSpeedTray\NetSpeedTray_Config.json`), atomic write, `format_speed` (bits/bytes × decimal/binary × auto/always_mbps), `ObfuscatingFormatter` (`NIC-xxxxxxxx` SHA-256 pseudonyms + path/IP/MAC redaction) |
| `core/database.py`, `core/widget_state.py` | `src/database.rs` | SQLite Schema **v7** (`speed_history.db`, WAL mode), 3-tier automatic rollups (`*_raw` <24h → `*_minute` <30d → `*_hour` up to `keep_data` days), 48h retention-reduction grace period, `usage_counter` data-cap odometer |
| `utils/summaries.py` | `src/summaries.rs` | `compute_raw_distribution` (exact `min`, `avg`, `max`, `p50`, `p95`, `p99`, `stddev` on ≤24h raw tier) & `compute_rollup_distribution` (weighted `avg` + `max` on >24h rollup tiers) |
| `utils/stats_exporter.py`, `utils/export_cli.py` | `src/exporter.rs` | 3-file diagnostic bundle (`.summary.csv`, `.summary.json`, `.raw.csv`), CSV formula-injection sanitizer, and headless `--export-csv` CLI mode |
| `core/monitor_thread.py`, `core/controller.py`, `views/app_activity/worker.py` | `src/stats.rs` | Per-NIC counter delta & rolling-average spike filter (caps isolated >5× spikes to 2× once, allows sustained transfer ramps on streak ≥ 1), UDP `8.8.8.8:80` route probe, CPU/GPU/RAM/VRAM telemetry, Win32 `GetExtendedTcpTable` & `GetExtendedUdpTable` per-app socket inspector |
| `core/latency_probe.py`, `utils/network_utils.py` | `src/latency.rs` | Win32 `GetIpForwardTable` default gateway resolver + background `IcmpSendEcho` ping thread (gateway + `1.1.1.1` every 3s) + connection verdict (`Good` ≤20ms, `OK` ≤80ms, `Slow` >80ms, `Offline` ≥3 timeouts) |
| `core/position_manager.py`, `core/tray_manager.py`, `utils/dwm.py` | `src/taskbar.rs` | Native Win32 `WS_EX_LAYERED` taskbar widget parented to `Shell_TrayWnd` via `SetWindowLongPtrW(hwnd, GWLP_HWNDPARENT, taskbar_hwnd)`, `TrayNotifyWnd` docking, 32-bit premultiplied ARGB `UpdateLayeredWindow` renderer, `Shell_NotifyIconW` tray icon, and Win11 DWM chrome |
| `views/monitor/*`, `views/settings/*` | `src/ui/` | Unified Monitor Window (`Overview`, `Network`, `Hardware` tabs, interactive charts, `Statistics Detail Sheet`, `Socket Detail Panel`) & 6-page Settings Dialog with live `PreviewWidget` |

## Building & Running

```powershell
# Run unit tests
cargo test

# Build optimized release binary
cargo build --release

# Run GUI application
.\target\release\netspeedtray.exe

# Run headless diagnostic CSV/JSON export
.\target\release\netspeedtray.exe --export-csv --period 24h --out .\exports
```
