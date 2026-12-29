//! Board auto-detection, probing, bootloader-mode guidance, and
//! non-interactive build/flash helpers for `espsim-config`.
//!
//! SPDX-License-Identifier: GPL-3.0-or-later

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{bail, Context, Result};
use espsim_core::capabilities::Chip;
use serde::Serialize;

use crate::codegen;
use crate::config::SimConfig;
use crate::usb_client;

pub const BOOTLOADER_HINT: &str =
    "Board is not in bootloader mode. Hold BOOT, tap RST (or EN), release BOOT (or replug USB), then retry.";
pub const NVS_OFFSET: &str = "0x9000";
pub const NVS_SIZE: &str = "0x6000";

/// Distinct LED color palette paired with 1-based board indices (`#1..#N`).
pub const IDENTIFY_PALETTE: &[(&str, &str)] = &[
    ("Cyan", "#00B4FF"),
    ("Green", "#00E640"),
    ("Magenta", "#E030FF"),
    ("Amber", "#FFB000"),
    ("Red", "#FF3030"),
];

pub fn identify_color_for_index(index_1based: usize) -> (&'static str, &'static str) {
    let idx = index_1based.saturating_sub(1) % IDENTIFY_PALETTE.len();
    IDENTIFY_PALETTE[idx]
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FirmwareStatus {
    /// Running ESP-Sim firmware (responded to USB JSON-Lines `hello`).
    EspSim {
        version: String,
        pump: Option<String>,
        ip: Option<String>,
        supports_identify: bool,
    },
    /// Probed chip via bootloader, but no ESP-Sim USB firmware responded.
    Unflashed,
    /// Port detected but could not be probed (hold BOOT + RST or check permissions).
    Unreachable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ConnectedBoard {
    pub index: usize,
    pub port: DetectedPort,
    pub chip: Option<Chip>,
    pub flash_mb: Option<u32>,
    pub mac: Option<String>,
    pub ready: bool,
    pub detail: String,
    pub hint: Option<String>,
    pub firmware: FirmwareStatus,
    pub identifying: bool,
}

impl ConnectedBoard {
    pub fn supports_identify(&self) -> bool {
        matches!(
            self.firmware,
            FirmwareStatus::EspSim {
                supports_identify: true,
                ..
            }
        )
    }

    pub fn color_info(&self) -> (&'static str, &'static str) {
        identify_color_for_index(self.index)
    }

    pub fn status_label(&self) -> String {
        match &self.firmware {
            FirmwareStatus::EspSim {
                version, pump, ip, ..
            } => {
                let mut extra = Vec::new();
                if let Some(p) = pump {
                    extra.push(p.as_str());
                }
                if let Some(addr) = ip {
                    extra.push(addr.as_str());
                }
                if extra.is_empty() {
                    format!("ESP-Sim v{version}")
                } else {
                    format!("ESP-Sim v{version} ({})", extra.join(" @ "))
                }
            }
            FirmwareStatus::Unflashed => match self.flash_mb {
                Some(mb) => format!("Unflashed ({mb} MB)"),
                None => "Unflashed".into(),
            },
            FirmwareStatus::Unreachable => "Not ready".into(),
        }
    }
}

fn probe_single_connected_board(index: usize, port: DetectedPort) -> ConnectedBoard {
    if let Some(info) = usb_client::probe_running_board(&port.port) {
        let version = info.firmware_version.unwrap_or_else(|| "?".into());
        let mut detail_parts = Vec::new();
        if let Some(c) = info.chip {
            detail_parts.push(c.as_str().to_string());
        }
        let mut fw_desc = format!("ESP-Sim v{version}");
        match (&info.pump, &info.ip) {
            (Some(p), Some(ip)) => fw_desc.push_str(&format!(" ({p} @ {ip})")),
            (Some(p), None) => fw_desc.push_str(&format!(" ({p})")),
            (None, Some(ip)) => fw_desc.push_str(&format!(" ({ip})")),
            (None, None) => {}
        }
        detail_parts.push(fw_desc);
        return ConnectedBoard {
            index,
            port,
            chip: info.chip,
            flash_mb: None,
            mac: None,
            ready: true,
            detail: detail_parts.join(", "),
            hint: None,
            firmware: FirmwareStatus::EspSim {
                version,
                pump: info.pump,
                ip: info.ip,
                supports_identify: info.supports_identify,
            },
            identifying: false,
        };
    }

    let probe = probe_board(&port.port);
    if probe.ready {
        ConnectedBoard {
            index,
            port,
            chip: probe.chip,
            flash_mb: probe.flash_mb,
            mac: probe.mac,
            ready: true,
            detail: format!("{} · Unflashed", probe.detail),
            hint: None,
            firmware: FirmwareStatus::Unflashed,
            identifying: false,
        }
    } else {
        ConnectedBoard {
            index,
            port,
            chip: None,
            flash_mb: None,
            mac: None,
            ready: false,
            detail: probe.detail,
            hint: probe.hint,
            firmware: FirmwareStatus::Unreachable,
            identifying: false,
        }
    }
}

/// Probe every detected serial port in parallel (non-invasive USB `hello`
/// first, falling back to `esptool.py`/`espflash`). When `auto_identify_multi`
/// is true and 2+ boards are connected, starts color+blink identification on
/// all ESP-Sim boards that support `board.identify`.
pub fn probe_all_boards(auto_identify_multi: bool) -> Vec<ConnectedBoard> {
    let ports = detect_ports();
    if ports.is_empty() {
        return Vec::new();
    }
    let mut boards: Vec<ConnectedBoard> = std::thread::scope(|s| {
        let handles: Vec<_> = ports
            .into_iter()
            .enumerate()
            .map(|(i, p)| s.spawn(move || probe_single_connected_board(i + 1, p)))
            .collect();
        handles.into_iter().filter_map(|h| h.join().ok()).collect()
    });
    boards.sort_by_key(|b| b.index);
    if auto_identify_multi && boards.len() >= 2 {
        identify_boards(&mut boards, 15);
    }
    boards
}

/// Trigger distinct LED color + blink counts on all capable boards in parallel.
/// Returns the number of boards that accepted the identify command.
pub fn identify_boards(boards: &mut [ConnectedBoard], duration_s: u8) -> usize {
    let results: Vec<bool> = std::thread::scope(|s| {
        let handles: Vec<_> = boards
            .iter()
            .map(|b| {
                let port = b.port.port.clone();
                let blinks = b.index.clamp(1, 10) as u8;
                let (_, color_hex) = b.color_info();
                let ok = b.supports_identify();
                s.spawn(move || {
                    ok && usb_client::send_identify(&port, blinks, duration_s, Some(color_hex))
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().unwrap_or(false))
            .collect()
    });
    let mut count = 0usize;
    for (b, ok) in boards.iter_mut().zip(results) {
        b.identifying = ok;
        if ok {
            count += 1;
        }
    }
    count
}

/// Stop LED identification on all capable boards in parallel.
pub fn stop_identify_boards(boards: &mut [ConnectedBoard]) {
    std::thread::scope(|s| {
        for b in boards.iter() {
            if b.supports_identify() {
                let port = b.port.port.clone();
                s.spawn(move || {
                    let _ = usb_client::send_identify(&port, 0, 1, None);
                });
            }
        }
    });
    for b in boards.iter_mut() {
        b.identifying = false;
    }
}

/// Trigger LED color + blink identification on a single capable board.
pub fn identify_board(board: &mut ConnectedBoard, duration_s: u8) -> bool {
    if !board.supports_identify() {
        board.identifying = false;
        return false;
    }
    let blinks = board.index.clamp(1, 10) as u8;
    let (_, color_hex) = board.color_info();
    let ok = usb_client::send_identify(&board.port.port, blinks, duration_s, Some(color_hex));
    board.identifying = ok;
    ok
}

/// Stop LED identification on a single capable board.
pub fn stop_identify_board(board: &mut ConnectedBoard) {
    if board.supports_identify() {
        let _ = usb_client::send_identify(&board.port.port, 0, 1, None);
    }
    board.identifying = false;
}

fn pick_single_port(explicit_port: Option<&str>) -> Result<String> {
    if let Some(p) = explicit_port {
        return Ok(p.to_string());
    }
    let ports = detect_ports();
    if ports.is_empty() {
        eprintln!("\nHINT: No serial ports found. Connect the ESP32 via USB data cable.");
        eprintln!("HINT: {BOOTLOADER_HINT}");
        bail!("no ESP32 serial port detected");
    }
    if ports.len() > 1 {
        eprintln!("Multiple ESP32 serial ports detected:");
        for (i, p) in ports.iter().enumerate() {
            eprintln!("  #{}: {}  {}", i + 1, p.port, p.description);
        }
        bail!("multiple serial ports connected; pass --port <PORT> (or use `espsim-config detect --probe --identify`)");
    }
    Ok(ports[0].port.clone())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DetectedPort {
    pub port: String,
    pub vid_pid: Option<String>,
    pub description: String,
    pub is_espressif_usb_jtag: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BoardProbe {
    pub port: String,
    pub chip: Option<Chip>,
    pub flash_mb: Option<u32>,
    pub mac: Option<String>,
    pub ready: bool,
    pub detail: String,
    pub hint: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FlashHintKind {
    BootloaderMode,
    LinuxPermissions,
    MissingTool,
    MacSerialEio,
}

fn find_bin(name: &str) -> Option<PathBuf> {
    if let Some(paths) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&paths) {
            let p = dir.join(name);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    if let Some(home) = std::env::var_os("HOME") {
        let cargo_bin = PathBuf::from(home).join(".cargo").join("bin").join(name);
        if cargo_bin.is_file() {
            return Some(cargo_bin);
        }
    }
    None
}

fn find_rustup() -> Option<PathBuf> {
    if let Some(home) = std::env::var_os("HOME") {
        let cargo_rustup = PathBuf::from(home)
            .join(".cargo")
            .join("bin")
            .join("rustup");
        if cargo_rustup.is_file() {
            return Some(cargo_rustup);
        }
    }
    find_bin("rustup")
}

fn find_embuild_esptool() -> Option<(PathBuf, PathBuf)> {
    let base = Path::new("firmware/.embuild/espressif/python_env");
    let entries = fs::read_dir(base).ok()?;
    for entry in entries.flatten() {
        let bin = entry.path().join("bin");
        let py = bin.join("python");
        let esptool = bin.join("esptool.py");
        if py.is_file() && esptool.is_file() {
            return Some((py, esptool));
        }
    }
    None
}

fn find_uv_python_bin() -> Option<PathBuf> {
    let home = PathBuf::from(std::env::var_os("HOME")?);
    let base = home.join(".local/share/uv/python");
    let mut candidates = Vec::new();
    for entry in fs::read_dir(base).ok()?.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.contains("3.13") || name.contains("3.12") {
            let bin = entry.path().join("bin");
            if bin.join("python3").is_file() || bin.join("python3.13").is_file() {
                candidates.push((name.contains("3.13"), bin));
            }
        }
    }
    candidates.sort_by_key(|(is_313, _)| !*is_313);
    candidates.into_iter().next().map(|(_, bin)| bin)
}

fn find_esp_dir(subpath: &str, needle: &str) -> Option<PathBuf> {
    let home = PathBuf::from(std::env::var_os("HOME")?);
    let base = home.join(".rustup/toolchains/esp").join(subpath);
    for entry in fs::read_dir(base).ok()?.flatten() {
        let cand = entry.path().join(needle);
        if cand.exists() {
            return Some(cand);
        }
    }
    None
}

fn is_espressif_vid_pid(vp: &str) -> bool {
    let u = vp.to_ascii_uppercase();
    u.contains("303A:1001") || u.contains("1001:303A")
}

/// Parse `espflash list-ports` output into deduplicated serial ports.
pub fn parse_espflash_ports(text: &str) -> Vec<DetectedPort> {
    let mut raw = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if !trimmed.starts_with("/dev/") {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let Some(port) = parts.next() else {
            continue;
        };
        let rest: Vec<&str> = parts.collect();
        let vid_pid = rest
            .first()
            .filter(|s| s.contains(':') && s.len() <= 11)
            .map(|s| (*s).to_string());
        let desc_start = usize::from(vid_pid.is_some());
        let description = rest[desc_start..].join(" ");
        let is_espressif_usb_jtag = vid_pid.as_deref().is_some_and(is_espressif_vid_pid)
            || (description.to_ascii_lowercase().contains("espressif")
                && description.to_ascii_lowercase().contains("jtag"));
        raw.push(DetectedPort {
            port: port.to_string(),
            vid_pid,
            description,
            is_espressif_usb_jtag,
        });
    }

    // On macOS, espflash lists both /dev/cu.* and /dev/tty.*; prefer /dev/cu.*.
    let cu_suffixes: Vec<String> = raw
        .iter()
        .filter_map(|p| p.port.strip_prefix("/dev/cu.").map(String::from))
        .collect();
    raw.retain(|p| match p.port.strip_prefix("/dev/tty.") {
        Some(suf) => !cu_suffixes.iter().any(|c| c == suf),
        None => true,
    });
    raw.sort_by_key(|p| !p.is_espressif_usb_jtag);
    raw
}

fn fallback_scan_dev() -> Vec<DetectedPort> {
    let mut out = Vec::new();
    let Ok(entries) = fs::read_dir("/dev") else {
        return out;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with("cu.usbmodem")
            || name.starts_with("ttyACM")
            || name.starts_with("ttyUSB")
        {
            let is_usb_jtag = name.starts_with("cu.usbmodem") || name.starts_with("ttyACM");
            out.push(DetectedPort {
                port: format!("/dev/{name}"),
                vid_pid: None,
                description: if is_usb_jtag {
                    "USB Serial/JTAG candidate".into()
                } else {
                    "USB UART candidate".into()
                },
                is_espressif_usb_jtag: is_usb_jtag,
            });
        }
    }
    out.sort_by(|a, b| a.port.cmp(&b.port));
    out
}

/// Non-invasive serial port detection (never resets connected boards).
pub fn detect_ports() -> Vec<DetectedPort> {
    if let Some(espflash) = find_bin("espflash") {
        if let Ok(out) = Command::new(espflash).arg("list-ports").output() {
            if out.status.success() {
                let text = String::from_utf8_lossy(&out.stdout);
                let parsed = parse_espflash_ports(&text);
                if !parsed.is_empty() {
                    return parsed;
                }
            }
        }
    }
    fallback_scan_dev()
}

/// Classify a probe, build, or flash failure message into an actionable hint.
pub fn classify_error(output: &str) -> Option<(FlashHintKind, String)> {
    let low = output.to_ascii_lowercase();
    if low.contains("no serial data received")
        || low.contains("failed to connect")
        || low.contains("wrong boot mode")
        || low.contains("timed out waiting for packet header")
    {
        return Some((FlashHintKind::BootloaderMode, BOOTLOADER_HINT.to_string()));
    }
    if low.contains("permission denied") {
        return Some((
            FlashHintKind::LinuxPermissions,
            "Serial port permission denied. On Linux add /etc/udev/rules.d/70-espressif.rules (see docs/HARDWARE.md) and reload udev rules.".into(),
        ));
    }
    if low.contains("device error") || low.contains("paper out") || low.contains("eio") {
        return Some((
            FlashHintKind::MacSerialEio,
            "macOS serial error from espflash. Hold BOOT, tap RST, release BOOT, or let esptool.py fallback handle flashing.".into(),
        ));
    }
    if low.contains("ldproxy")
        && (low.contains("not found")
            || low.contains("no such file")
            || low.contains("failed to execute"))
    {
        return Some((
            FlashHintKind::MissingTool,
            "Missing Rust `ldproxy` linker wrapper. Install via `cargo install ldproxy` (not the unrelated Docker container).".into(),
        ));
    }
    if low.contains("espflash") && (low.contains("not found") || low.contains("no such file")) {
        return Some((
            FlashHintKind::MissingTool,
            "Missing `espflash`. Install via `cargo install espflash`.".into(),
        ));
    }
    if low.contains("no such command: `+esp`") || low.contains("invoke `cargo` through `rustup`") {
        return Some((
            FlashHintKind::MissingTool,
            "Cargo was invoked without `rustup` (e.g. Homebrew cargo). Ensure `rustup` is installed at ~/.cargo/bin/rustup with the `esp` toolchain (`cargo install espup && espup install`).".into(),
        ));
    }
    if low.contains("no such toolchain") || low.contains("toolchain 'esp' is not installed") {
        return Some((
            FlashHintKind::MissingTool,
            "Missing ESP Rust toolchain. Run `cargo install espup && espup install`.".into(),
        ));
    }
    None
}

fn parse_chip(text: &str) -> Option<Chip> {
    let up = text.to_ascii_uppercase();
    if up.contains("ESP32-S3") {
        Some(Chip::Esp32S3)
    } else if up.contains("ESP32-C3") {
        Some(Chip::Esp32C3)
    } else {
        None
    }
}

fn parse_flash_mb(text: &str) -> Option<u32> {
    for line in text.lines() {
        let low = line.to_ascii_lowercase();
        if !low.contains("flash size") && !low.contains("flash_size") {
            continue;
        }
        for tok in line.split(|c: char| !c.is_ascii_alphanumeric()) {
            let t = tok.to_ascii_uppercase();
            if let Some(num) = t.strip_suffix("MB") {
                if let Ok(mb) = num.parse::<u32>() {
                    return Some(mb);
                }
            }
        }
    }
    None
}

fn parse_mac(text: &str) -> Option<String> {
    for line in text.lines() {
        if line.to_ascii_lowercase().contains("mac:") {
            if let Some(after) = line
                .split(':')
                .skip(1)
                .collect::<Vec<_>>()
                .join(":")
                .split_whitespace()
                .next()
            {
                if after.len() == 17 && after.matches(':').count() == 5 {
                    return Some(after.to_ascii_lowercase());
                }
            }
        }
    }
    None
}

/// Parse `esptool.py flash_id` output.
pub fn parse_esptool_flash_id(port: &str, text: &str) -> BoardProbe {
    let chip = parse_chip(text);
    let flash_mb = parse_flash_mb(text);
    let mac = parse_mac(text);
    let mut parts = Vec::new();
    if let Some(c) = chip {
        parts.push(c.as_str().to_string());
    }
    if let Some(mb) = flash_mb {
        parts.push(format!("{mb} MB flash"));
    }
    if let Some(ref m) = mac {
        parts.push(format!("MAC {m}"));
    }
    let detail = if parts.is_empty() {
        "Connected (unknown chip)".into()
    } else {
        parts.join(", ")
    };
    BoardProbe {
        port: port.to_string(),
        chip,
        flash_mb,
        mac,
        ready: chip.is_some(),
        detail,
        hint: None,
    }
}

/// Parse `espflash board-info` output.
pub fn parse_espflash_board_info(port: &str, text: &str) -> BoardProbe {
    let chip = parse_chip(text);
    let flash_mb = parse_flash_mb(text);
    let mac = parse_mac(text);
    let mut parts = Vec::new();
    if let Some(c) = chip {
        parts.push(c.as_str().to_string());
    }
    if let Some(mb) = flash_mb {
        parts.push(format!("{mb} MB flash"));
    }
    if let Some(ref m) = mac {
        parts.push(format!("MAC {m}"));
    }
    let detail = if parts.is_empty() {
        "Connected (unknown chip)".into()
    } else {
        parts.join(", ")
    };
    BoardProbe {
        port: port.to_string(),
        chip,
        flash_mb,
        mac,
        ready: chip.is_some(),
        detail,
        hint: None,
    }
}

/// Probe a connected board to identify chip, flash size, and bootloader readiness.
pub fn probe_board(port: &str) -> BoardProbe {
    if let Some((py, esptool)) = find_embuild_esptool() {
        let out = Command::new(py)
            .arg(esptool)
            .args([
                "--port",
                port,
                "--before",
                "usb_reset",
                "--after",
                "watchdog_reset",
                "flash_id",
            ])
            .output();
        match out {
            Ok(res) => {
                let combined = format!(
                    "{}\n{}",
                    String::from_utf8_lossy(&res.stdout),
                    String::from_utf8_lossy(&res.stderr)
                );
                if res.status.success() {
                    return parse_esptool_flash_id(port, &combined);
                }
                let hint = classify_error(&combined)
                    .map(|(_, h)| h)
                    .unwrap_or_else(|| BOOTLOADER_HINT.to_string());
                return BoardProbe {
                    port: port.to_string(),
                    chip: None,
                    flash_mb: None,
                    mac: None,
                    ready: false,
                    detail: "Not ready to flash (cannot connect)".into(),
                    hint: Some(hint),
                };
            }
            Err(e) => {
                return BoardProbe {
                    port: port.to_string(),
                    chip: None,
                    flash_mb: None,
                    mac: None,
                    ready: false,
                    detail: format!("Probe failed: {e}"),
                    hint: Some(BOOTLOADER_HINT.to_string()),
                };
            }
        }
    }

    if let Some(espflash) = find_bin("espflash") {
        let out = Command::new(espflash)
            .args([
                "board-info",
                "--port",
                port,
                "--non-interactive",
                "--before",
                "usb-reset",
            ])
            .output();
        if let Ok(res) = out {
            let combined = format!(
                "{}\n{}",
                String::from_utf8_lossy(&res.stdout),
                String::from_utf8_lossy(&res.stderr)
            );
            if res.status.success() {
                return parse_espflash_board_info(port, &combined);
            }
            let hint = classify_error(&combined)
                .map(|(_, h)| h)
                .unwrap_or_else(|| BOOTLOADER_HINT.to_string());
            return BoardProbe {
                port: port.to_string(),
                chip: None,
                flash_mb: None,
                mac: None,
                ready: false,
                detail: "Not ready to flash (cannot connect)".into(),
                hint: Some(hint),
            };
        }
    }

    BoardProbe {
        port: port.to_string(),
        chip: None,
        flash_mb: None,
        mac: None,
        ready: false,
        detail: "No probe tool found (install espflash or run a firmware build first)".into(),
        hint: Some("Install `cargo install espflash` to probe connected boards.".into()),
    }
}

/// Check required host prerequisites for building/flashing.
pub fn check_prereqs() -> Vec<String> {
    let mut missing = Vec::new();
    if find_bin("ldproxy").is_none() {
        missing.push(
            "Missing Rust `ldproxy`. Run `cargo install ldproxy` (not the Docker container)."
                .into(),
        );
    }
    if find_bin("espflash").is_none() {
        missing.push("Missing `espflash`. Run `cargo install espflash`.".into());
    }
    if let Some(rustup) = find_rustup() {
        if let Ok(out) = Command::new(rustup).args(["toolchain", "list"]).output() {
            let list = String::from_utf8_lossy(&out.stdout);
            if !list.lines().any(|l| l.starts_with("esp")) {
                missing.push(
                    "Missing `esp` Rust toolchain. Run `cargo install espup && espup install`."
                        .into(),
                );
            }
        }
    } else {
        missing.push("Missing `rustup`. Install Rust via https://rustup.rs.".into());
    }
    missing
}

/// Build environment map including `PATH`, `LIBCLANG_PATH`, and `ESPSIM_*` vars.
pub fn resolve_build_env(cfg: &SimConfig) -> BTreeMap<String, String> {
    let plan = codegen::build_plan(cfg);
    let mut env = plan.env;
    let mcu = cfg.chip.as_str();
    let fw_dir = std::env::current_dir()
        .map(|d| d.join("firmware"))
        .unwrap_or_else(|_| PathBuf::from("firmware"));
    env.insert(
        "ESP_IDF_SDKCONFIG_DEFAULTS".into(),
        format!(
            "{};{}.{}",
            fw_dir.join("sdkconfig.defaults").display(),
            fw_dir.join("sdkconfig.defaults").display(),
            mcu
        ),
    );

    let mut path_parts = Vec::new();
    if let Some(py_bin) = find_uv_python_bin() {
        path_parts.push(py_bin);
    }
    if let Some(gcc_bin) = find_esp_dir("xtensa-esp-elf", "xtensa-esp-elf/bin") {
        if gcc_bin.exists() {
            path_parts.push(gcc_bin);
        }
    } else if let Some(base) = std::env::var_os("HOME")
        .map(|h| PathBuf::from(h).join(".rustup/toolchains/esp/xtensa-esp-elf"))
    {
        if let Ok(entries) = fs::read_dir(base) {
            for entry in entries.flatten() {
                let p = entry.path().join("xtensa-esp-elf/bin");
                if p.is_dir() {
                    path_parts.push(p);
                    break;
                }
            }
        }
    }
    if let Some(riscv_bin) = find_esp_dir("riscv32-esp-elf", "riscv32-esp-elf/bin") {
        if riscv_bin.exists() {
            path_parts.push(riscv_bin);
        }
    }
    if let Some(home) = std::env::var_os("HOME") {
        path_parts.push(PathBuf::from(home).join(".cargo/bin"));
    }
    if let Some(cur) = std::env::var_os("PATH") {
        path_parts.extend(std::env::split_paths(&cur));
    }
    if let Ok(joined) = std::env::join_paths(path_parts) {
        env.insert("PATH".into(), joined.to_string_lossy().into_owned());
    }
    if std::env::var_os("LIBCLANG_PATH").is_none() {
        if let Some(libclang) = find_esp_dir("xtensa-esp32-elf-clang", "esp-clang/lib") {
            env.insert(
                "LIBCLANG_PATH".into(),
                libclang.to_string_lossy().into_owned(),
            );
        }
    }
    env
}

pub fn firmware_elf_path(cfg: &SimConfig) -> PathBuf {
    PathBuf::from(format!(
        "firmware/target/{}/release/espsim-firmware",
        cfg.chip.target_triple()
    ))
}

pub fn build_stamp_path(cfg: &SimConfig) -> PathBuf {
    PathBuf::from(format!(
        "firmware/target/{}/release/espsim-firmware.espsim-stamp",
        cfg.chip.target_triple()
    ))
}

/// Deterministic fingerprint of the build configuration (excludes host paths).
pub fn build_fingerprint(cfg: &SimConfig) -> String {
    let plan = codegen::build_plan(cfg);
    let mut out = String::new();
    out.push_str(&format!("chip={}\n", plan.chip));
    out.push_str(&format!("target={}\n", plan.target));
    out.push_str(&format!("features={}\n", plan.features.join(",")));
    for (k, v) in &plan.env {
        out.push_str(&format!("env.{k}={v}\n"));
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BuildState {
    Current,
    Missing,
    Stale { built_features: Option<String> },
    Unstamped,
}

pub fn build_state_at(elf: &Path, stamp: &Path, cfg: &SimConfig) -> BuildState {
    if !elf.is_file() {
        return BuildState::Missing;
    }
    let Ok(existing) = fs::read_to_string(stamp) else {
        return BuildState::Unstamped;
    };
    if existing == build_fingerprint(cfg) {
        BuildState::Current
    } else {
        let built_features = existing
            .lines()
            .find_map(|line| line.strip_prefix("features=").map(String::from));
        BuildState::Stale { built_features }
    }
}

pub fn build_state(cfg: &SimConfig) -> BuildState {
    build_state_at(&firmware_elf_path(cfg), &build_stamp_path(cfg), cfg)
}

fn partition_csv_for(cfg: &SimConfig) -> &'static str {
    match cfg.chip {
        Chip::Esp32S3 => "firmware/partitions.csv",
        Chip::Esp32C3 => "firmware/partitions_4mb.csv",
    }
}

/// Build firmware non-interactively with live output.
pub fn run_build(cfg: &SimConfig) -> Result<()> {
    if !Path::new("firmware/Cargo.toml").exists() {
        bail!("firmware/Cargo.toml not found (run from repository root)");
    }
    let missing = check_prereqs();
    if !missing.is_empty() {
        for m in &missing {
            eprintln!("error: {m}");
        }
        bail!("missing build prerequisites");
    }
    let plan = codegen::build_plan(cfg);
    let env = resolve_build_env(cfg);
    let rustup = find_rustup().context("Missing `rustup`. Install Rust via https://rustup.rs.")?;

    println!(
        "Building {} ({}) with features: {}",
        cfg.chip.as_str(),
        plan.target,
        plan.features.join(",")
    );

    let status = Command::new(rustup)
        .current_dir("firmware")
        .args(["run", "esp", "cargo", "build", "--release", "--locked"])
        .args(&plan.cargo_args)
        .envs(&env)
        .env_remove("CARGO")
        .env_remove("RUSTC")
        .env_remove("RUSTDOC")
        .env_remove("RUSTUP_TOOLCHAIN")
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .status()
        .context("failed to invoke `rustup run esp cargo build`")?;

    if !status.success() {
        bail!("rustup run esp cargo build failed (status {status})");
    }
    let stamp = build_stamp_path(cfg);
    fs::write(&stamp, build_fingerprint(cfg))
        .with_context(|| format!("failed to write build stamp {}", stamp.display()))?;
    println!("Build complete: {}", firmware_elf_path(cfg).display());
    Ok(())
}

fn find_bootloader_bin(cfg: &SimConfig) -> Option<PathBuf> {
    let dir = PathBuf::from(format!(
        "firmware/target/{}/release/build",
        cfg.chip.target_triple()
    ));
    for entry in fs::read_dir(dir).ok()?.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with("esp-idf-sys-") {
            continue;
        }
        let bl = entry.path().join("out/build/bootloader/bootloader.bin");
        if bl.is_file() {
            return Some(bl);
        }
    }
    None
}

fn flash_via_esptool(cfg: &SimConfig, port: &str, elf: &Path, pt_csv: &str) -> Result<()> {
    let (py, esptool) =
        find_embuild_esptool().context("esptool.py not found under firmware/.embuild/")?;
    let espflash = find_bin("espflash").context("espflash not found")?;
    let bootloader = find_bootloader_bin(cfg).context("bootloader.bin not found (build first)")?;
    let pt_bin = Path::new("/tmp/espsim-config-pt.bin");
    let app_bin = Path::new("/tmp/espsim-config-app.bin");

    let flash_size = match cfg.chip {
        Chip::Esp32S3 => "16mb",
        Chip::Esp32C3 => "4mb",
    };
    let esptool_flash_size = match cfg.chip {
        Chip::Esp32S3 => "detect",
        Chip::Esp32C3 => "4MB",
    };

    let s1 = Command::new(&espflash)
        .args([
            "partition-table",
            "--to-binary",
            pt_csv,
            "-o",
            &pt_bin.to_string_lossy(),
        ])
        .status()
        .context("failed to generate binary partition table")?;
    if !s1.success() {
        bail!("espflash partition-table failed");
    }

    let s2 = Command::new(&espflash)
        .args([
            "save-image",
            "--chip",
            cfg.chip.as_str(),
            "--flash-size",
            flash_size,
            "--partition-table",
            pt_csv,
            &elf.to_string_lossy(),
            &app_bin.to_string_lossy(),
        ])
        .status()
        .context("failed to save app binary image")?;
    if !s2.success() {
        bail!("espflash save-image failed");
    }

    println!("Erasing otadata (0x10000, 0x2000) while preserving NVS (0x9000)...");
    let erase_out = Command::new(&py)
        .arg(&esptool)
        .args([
            "--chip",
            cfg.chip.as_str(),
            "--port",
            port,
            "-b",
            "921600",
            "--before",
            "usb_reset",
            "--after",
            "no_reset",
            "erase_region",
            "0x10000",
            "0x2000",
        ])
        .output()
        .context("failed to run esptool.py erase_region")?;
    if !erase_out.status.success() {
        let combined = format!(
            "{}\n{}",
            String::from_utf8_lossy(&erase_out.stdout),
            String::from_utf8_lossy(&erase_out.stderr)
        );
        eprintln!("{combined}");
        if let Some((_, hint)) = classify_error(&combined) {
            eprintln!("\nHINT: {hint}");
        }
        let _ = fs::remove_file(pt_bin);
        let _ = fs::remove_file(app_bin);
        bail!("esptool.py erase_region failed");
    }

    let write_res = Command::new(&py)
        .arg(&esptool)
        .args([
            "--chip",
            cfg.chip.as_str(),
            "--port",
            port,
            "-b",
            "921600",
            "--before",
            "no_reset",
            "--after",
            "watchdog_reset",
            "write_flash",
            "--flash_mode",
            "dio",
            "--flash_freq",
            "80m",
            "--flash_size",
            esptool_flash_size,
            "0x0",
            &bootloader.to_string_lossy(),
            "0x8000",
            &pt_bin.to_string_lossy(),
            "0x20000",
            &app_bin.to_string_lossy(),
        ])
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .status()
        .context("failed to run esptool.py write_flash")?;
    let _ = fs::remove_file(pt_bin);
    let _ = fs::remove_file(app_bin);
    if !write_res.success() {
        bail!("esptool.py write_flash failed");
    }
    Ok(())
}

/// Flash built firmware over USB, preserving NVS, with `esptool.py` fallback
/// and actionable bootloader-mode guidance.
pub fn run_flash(cfg: &SimConfig, explicit_port: Option<&str>) -> Result<()> {
    let elf = firmware_elf_path(cfg);
    if !elf.exists() {
        bail!(
            "Firmware ELF not found: {} (build first with `b` in TUI or `espsim-config build`)",
            elf.display()
        );
    }
    let port = pick_single_port(explicit_port)?;
    let pt_csv = partition_csv_for(cfg);
    let espflash = find_bin("espflash")
        .context("Missing `espflash`. Install via `cargo install espflash`.")?;

    println!(
        "Flashing {} to {port} (partition table {pt_csv})...",
        elf.display()
    );
    let out = Command::new(&espflash)
        .args([
            "flash",
            "--port",
            &port,
            "--partition-table",
            pt_csv,
            "--before",
            "usb-reset",
            "--after",
            "watchdog-reset",
            &elf.to_string_lossy(),
        ])
        .output()
        .context("failed to run espflash")?;

    let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    if out.status.success() {
        print!("{combined}");
        return Ok(());
    }

    eprintln!("{combined}");
    if let Some((kind, hint)) = classify_error(&combined) {
        if kind == FlashHintKind::MacSerialEio && find_embuild_esptool().is_some() {
            println!("espflash hit a serial error; falling back to NVS-preserving esptool.py...");
            return flash_via_esptool(cfg, &port, &elf, pt_csv);
        }
        eprintln!("\nHINT: {hint}");
    }
    bail!("flashing {port} failed");
}

/// Printable `espflash erase-region` command targeting the NVS partition.
pub fn factory_reset_cmd(port: Option<&str>) -> String {
    match port {
        Some(p) => format!(
            "espflash erase-region --port {p} --non-interactive --before usb-reset --after watchdog-reset {NVS_OFFSET} {NVS_SIZE}"
        ),
        None => format!(
            "espflash erase-region --non-interactive --before usb-reset --after watchdog-reset {NVS_OFFSET} {NVS_SIZE}"
        ),
    }
}

fn erase_nvs_via_esptool(port: &str) -> Result<()> {
    let (py, esptool) =
        find_embuild_esptool().context("esptool.py not found under firmware/.embuild/")?;
    let out = Command::new(&py)
        .arg(&esptool)
        .args([
            "--port",
            port,
            "-b",
            "921600",
            "--before",
            "usb_reset",
            "--after",
            "watchdog_reset",
            "erase_region",
            NVS_OFFSET,
            NVS_SIZE,
        ])
        .output()
        .context("failed to run esptool.py erase_region")?;
    let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    if out.status.success() {
        print!("{combined}");
        println!("Factory reset complete (NVS wiped; board rebooting fresh).");
        return Ok(());
    }
    eprintln!("{combined}");
    if let Some((_, hint)) = classify_error(&combined) {
        eprintln!("\nHINT: {hint}");
    }
    bail!("esptool.py erase_region failed");
}

/// Erase only the NVS partition (`0x9000`, `0x6000`), wiping saved Wi-Fi,
/// BLE bonds, selected pump/CGM, device state, and history while keeping firmware.
pub fn run_factory_reset(explicit_port: Option<&str>) -> Result<()> {
    let port = pick_single_port(explicit_port)?;

    println!("Factory reset: erasing NVS ({NVS_OFFSET}, {NVS_SIZE}) on {port}...");
    if let Some(espflash) = find_bin("espflash") {
        let out = Command::new(&espflash)
            .args([
                "erase-region",
                "--port",
                &port,
                "--non-interactive",
                "--before",
                "usb-reset",
                "--after",
                "watchdog-reset",
                NVS_OFFSET,
                NVS_SIZE,
            ])
            .output()
            .context("failed to run espflash erase-region")?;

        let combined = format!(
            "{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        if out.status.success() {
            print!("{combined}");
            println!("Factory reset complete (NVS wiped; board rebooting fresh).");
            return Ok(());
        }

        eprintln!("{combined}");
        if let Some((kind, hint)) = classify_error(&combined) {
            if kind == FlashHintKind::MacSerialEio && find_embuild_esptool().is_some() {
                println!("espflash hit a serial error; falling back to esptool.py...");
                return erase_nvs_via_esptool(&port);
            }
            eprintln!("\nHINT: {hint}");
        }
        bail!("factory reset on {port} failed");
    }

    if find_embuild_esptool().is_some() {
        return erase_nvs_via_esptool(&port);
    }
    bail!("Missing `espflash`. Install via `cargo install espflash`.");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_espflash_ports_dedupes_macos_and_sorts_jtag() {
        let sample = "\
/dev/cu.debug-console   Debug Console
/dev/cu.usbmodem101   1001:303A  Espressif  USB JTAG/serial debug unit
/dev/tty.usbmodem101  1001:303A  Espressif  USB JTAG/serial debug unit
";
        let ports = parse_espflash_ports(sample);
        assert_eq!(ports.len(), 2);
        assert_eq!(ports[0].port, "/dev/cu.usbmodem101");
        assert!(ports[0].is_espressif_usb_jtag);
        assert_eq!(ports[1].port, "/dev/cu.debug-console");
    }

    #[test]
    fn parse_esptool_flash_id_extracts_chip_flash_and_mac() {
        let sample = "\
Chip is ESP32-S3 (QFN56) (revision v0.2)
MAC: 80:b5:4e:c7:99:ec
Detected flash size: 16MB
";
        let p = parse_esptool_flash_id("/dev/cu.usbmodem101", sample);
        assert!(p.ready);
        assert_eq!(p.chip, Some(Chip::Esp32S3));
        assert_eq!(p.flash_mb, Some(16));
        assert_eq!(p.mac.as_deref(), Some("80:b5:4e:c7:99:ec"));
    }

    #[test]
    fn parse_espflash_board_info_extracts_c3() {
        let sample = "\
Chip type:         ESP32-C3 (revision v0.4)
Flash size:        4MB
";
        let p = parse_espflash_board_info("/dev/ttyACM0", sample);
        assert!(p.ready);
        assert_eq!(p.chip, Some(Chip::Esp32C3));
        assert_eq!(p.flash_mb, Some(4));
    }

    #[test]
    fn classify_error_identifies_bootloader_and_permissions() {
        let (k, h) = classify_error("Failed to connect to ESP32-S3: No serial data received.")
            .expect("bootloader hint");
        assert_eq!(k, FlashHintKind::BootloaderMode);
        assert!(h.contains("Hold BOOT"));

        let (k2, _) = classify_error("Permission denied: /dev/ttyACM0").expect("permissions hint");
        assert_eq!(k2, FlashHintKind::LinuxPermissions);

        let (k3, _) = classify_error("Device error, e.g. paper out").expect("mac eio hint");
        assert_eq!(k3, FlashHintKind::MacSerialEio);

        let (k4, h4) = classify_error("error: linker `ldproxy` not found").expect("ldproxy hint");
        assert_eq!(k4, FlashHintKind::MissingTool);
        assert!(h4.contains("cargo install ldproxy"));
    }

    #[test]
    fn classify_error_identifies_unwrapped_cargo_plus_esp() {
        let (k, h) =
            classify_error("error: no such command: `+esp`\nhelp: invoke `cargo` through `rustup`")
                .expect("rustup hint");
        assert_eq!(k, FlashHintKind::MissingTool);
        assert!(h.contains("rustup"));
    }

    #[test]
    fn build_fingerprint_changes_with_features_and_settings() {
        let base = SimConfig::preset_all_s3();
        let fp_base = build_fingerprint(&base);

        let mut toggled = base.clone();
        toggled.pumps.medtrum = false;
        assert_ne!(build_fingerprint(&toggled), fp_base);

        let mut retimed = base;
        retimed.board.tz = "CET-1CEST".into();
        assert_ne!(build_fingerprint(&retimed), fp_base);
    }

    #[test]
    fn build_state_detects_missing_unstamped_current_and_stale() {
        let dir =
            std::env::temp_dir().join(format!("espsim-config-stamp-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let elf = dir.join("espsim-firmware");
        let stamp = dir.join("espsim-firmware.espsim-stamp");

        let cfg = SimConfig::preset_all_s3();
        assert_eq!(build_state_at(&elf, &stamp, &cfg), BuildState::Missing);

        fs::write(&elf, b"elf").unwrap();
        assert_eq!(build_state_at(&elf, &stamp, &cfg), BuildState::Unstamped);

        fs::write(&stamp, build_fingerprint(&cfg)).unwrap();
        assert_eq!(build_state_at(&elf, &stamp, &cfg), BuildState::Current);

        let mut other = cfg.clone();
        other.pumps.tandem = false;
        assert_eq!(
            build_state_at(&elf, &stamp, &other),
            BuildState::Stale {
                built_features: Some(codegen::build_plan(&cfg).features.join(",")),
            }
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn factory_reset_cmd_targets_nvs_region() {
        let auto = factory_reset_cmd(None);
        assert!(auto.contains("erase-region"));
        assert!(auto.contains("0x9000 0x6000"));
        assert!(!auto.contains("--port"));

        let explicit = factory_reset_cmd(Some("/dev/cu.usbmodem101"));
        assert!(explicit.contains("--port /dev/cu.usbmodem101"));
        assert!(explicit.contains("0x9000 0x6000"));
    }
}
