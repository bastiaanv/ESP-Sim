//! CLI entrypoint for `espsim-config`: interactive TUI, non-interactive
//! configurator, validator, feature printer, and build/flash/OTA runner.
//!
//! SPDX-License-Identifier: GPL-3.0-or-later

mod board;
mod budget;
mod codegen;
mod config;
mod tui;
mod usb_client;

use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{bail, Result};
use clap::{Args, Parser, Subcommand, ValueEnum};
use espsim_core::build_consts::{self, ConstKind};
use espsim_core::capabilities::Chip;

use crate::budget::BudgetStatus;
use crate::config::{DanaProfile, MedtrumModel, SimConfig, DEFAULT_CONFIG_PATH};

#[derive(Debug, Clone, Copy, ValueEnum)]
enum ChipArg {
    Esp32s3,
    Esp32c3,
}

impl From<ChipArg> for Chip {
    fn from(v: ChipArg) -> Self {
        match v {
            ChipArg::Esp32s3 => Chip::Esp32S3,
            ChipArg::Esp32c3 => Chip::Esp32C3,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum ModelArg {
    U200,
    U300,
}

impl From<ModelArg> for MedtrumModel {
    fn from(v: ModelArg) -> Self {
        match v {
            ModelArg::U200 => MedtrumModel::U200,
            ModelArg::U300 => MedtrumModel::U300,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum DanaProfileArg {
    A,
    B,
    C,
    D,
}

impl From<DanaProfileArg> for DanaProfile {
    fn from(v: DanaProfileArg) -> Self {
        match v {
            DanaProfileArg::A => DanaProfile::A,
            DanaProfileArg::B => DanaProfile::B,
            DanaProfileArg::C => DanaProfile::C,
            DanaProfileArg::D => DanaProfile::D,
        }
    }
}

#[derive(Parser)]
#[command(
    name = "espsim-config",
    about = "Configure ESP-Sim firmware builds (TUI + CLI)"
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Debug, Args)]
struct ConfigureArgs {
    #[arg(long, value_enum)]
    chip: ChipArg,
    /// Comma-separated pumps: dash,o5,ypso,medtrum,tandem,dana (or none)
    #[arg(long, default_value = "")]
    pumps: String,
    /// Comma-separated CGMs: dexcom,person,air,eversense (or none)
    #[arg(long, default_value = "")]
    cgms: String,
    #[arg(long)]
    air_replay: Option<PathBuf>,
    #[arg(long)]
    display: Option<bool>,
    #[arg(long, default_value_t = true)]
    usb_control: bool,
    #[arg(long)]
    tz: Option<String>,
    #[arg(long)]
    ap_ssid_prefix: Option<String>,
    #[arg(long)]
    ap_password: Option<String>,
    #[arg(long)]
    wifi_join_timeout: Option<u16>,
    #[arg(long)]
    log_kb: Option<u16>,
    #[arg(long)]
    tandem_history: Option<u16>,
    #[arg(long, value_enum)]
    medtrum_model: Option<ModelArg>,
    /// Default Dana-i serial (AAA00000AA, or empty for random)
    #[arg(long)]
    dana_serial: Option<String>,
    /// Default Dana-i 6-digit pairing code (default 123456, or empty for random)
    #[arg(long)]
    dana_pairing_code: Option<String>,
    /// Default Dana-i reservoir fill level in units (0..=300)
    #[arg(long)]
    dana_reservoir: Option<u16>,
    /// Default Dana-i active basal profile (a, b, c, d)
    #[arg(long, value_enum)]
    dana_basal_profile: Option<DanaProfileArg>,
    /// Default Dana-i basal rate(s) in U/h (1 flat value or 24 comma-separated values)
    #[arg(long)]
    dana_basal_rates: Option<String>,
    /// Override any compile-time constant from the registry (KEY=VALUE or ESPSIM_*=VALUE)
    #[arg(long = "const", value_name = "KEY=VALUE")]
    consts: Vec<String>,
    #[arg(short, long, default_value = DEFAULT_CONFIG_PATH)]
    output: PathBuf,
}

#[derive(Subcommand)]
enum Commands {
    /// Launch the interactive terminal configurator (default when no subcommand is given)
    Tui {
        #[arg(default_value = DEFAULT_CONFIG_PATH)]
        path: PathBuf,
    },
    /// Generate an espsim.toml non-interactively
    Configure(Box<ConfigureArgs>),
    /// Validate an espsim.toml and print flash/RAM budget estimates
    Validate {
        #[arg(default_value = DEFAULT_CONFIG_PATH)]
        path: PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// Print Cargo target and feature flags for CI/scripts/agents
    PrintFeatures {
        #[arg(default_value = DEFAULT_CONFIG_PATH)]
        path: PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// List all declarative compile-time ESPSIM_* constants
    ListConstants {
        #[arg(long)]
        json: bool,
    },
    /// Detect connected ESP32 serial ports (and optionally probe chip/flash/firmware)
    Detect {
        #[arg(long)]
        probe: bool,
        /// Trigger LED color + blink identification on running ESP-Sim boards
        #[arg(long)]
        identify: bool,
        #[arg(long)]
        json: bool,
    },
    /// Blink LEDs on running ESP-Sim boards to identify them visually
    Identify {
        /// Specific serial port (omit to blink all connected ESP-Sim boards)
        #[arg(long)]
        port: Option<String>,
        /// Rapid blink count (0 stops blinking, 1..=10 blinks)
        #[arg(long)]
        blinks: Option<u8>,
        /// Optional RGB hex color (#RRGGBB) or name (cyan, green, magenta, amber, red)
        #[arg(long)]
        color: Option<String>,
        /// Auto-stop timeout in seconds (1..=60)
        #[arg(long, default_value_t = 15)]
        duration_s: u8,
    },
    /// Build firmware using the saved configuration
    Build {
        #[arg(default_value = DEFAULT_CONFIG_PATH)]
        path: PathBuf,
        #[arg(long)]
        dry_run: bool,
    },
    /// Flash firmware over USB using espflash (with esptool.py fallback)
    Flash {
        #[arg(default_value = DEFAULT_CONFIG_PATH)]
        path: PathBuf,
        #[arg(long)]
        port: Option<String>,
        #[arg(long)]
        build: bool,
        #[arg(long)]
        force: bool,
        #[arg(long)]
        dry_run: bool,
    },
    /// Factory reset board by erasing NVS (Wi-Fi, BLE bonds, pump/CGM state & history)
    #[command(alias = "wipe-nvs")]
    FactoryReset {
        #[arg(long)]
        port: Option<String>,
        /// Skip interactive confirmation prompt
        #[arg(short = 'y', long)]
        yes: bool,
        #[arg(long)]
        dry_run: bool,
    },
    /// Upload firmware over Wi-Fi via POST /ota
    Ota {
        host: String,
        #[arg(default_value = DEFAULT_CONFIG_PATH)]
        path: PathBuf,
        #[arg(long)]
        dry_run: bool,
    },
}

fn load_or_default(path: &Path) -> Result<SimConfig> {
    if path.exists() {
        SimConfig::load(path)
    } else {
        Ok(SimConfig::preset_all_s3())
    }
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.command {
        None => {
            let path = PathBuf::from(DEFAULT_CONFIG_PATH);
            tui::run(load_or_default(&path)?, &path)
        }
        Some(Commands::Tui { path }) => tui::run(load_or_default(&path)?, &path),
        Some(Commands::Configure(args)) => {
            let ConfigureArgs {
                chip,
                pumps,
                cgms,
                air_replay,
                display,
                usb_control,
                tz,
                ap_ssid_prefix,
                ap_password,
                wifi_join_timeout,
                log_kb,
                tandem_history,
                medtrum_model,
                dana_serial,
                dana_pairing_code,
                dana_reservoir,
                dana_basal_profile,
                dana_basal_rates,
                consts,
                output,
            } = *args;
            let chip: Chip = chip.into();
            let mut cfg = SimConfig::for_chip(chip);
            cfg.pumps = config::PumpsConfig::none();
            for item in pumps
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty() && *s != "none")
            {
                match item {
                    "dash" => cfg.pumps.dash = true,
                    "o5" | "omnipod5" => {
                        cfg.pumps.dash = true;
                        cfg.pumps.omnipod5 = true;
                    }
                    "ypso" | "ypsopump" => cfg.pumps.ypsopump = true,
                    "medtrum" => cfg.pumps.medtrum = true,
                    "tandem" => cfg.pumps.tandem = true,
                    "dana" | "dana-i" => cfg.pumps.dana = true,
                    other => {
                        bail!("unknown pump '{other}' (expected dash,o5,ypso,medtrum,tandem,dana)")
                    }
                }
            }
            cfg.cgms = config::CgmsConfig::none();
            for item in cgms
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty() && *s != "none")
            {
                match item {
                    "dexcom" | "g6" | "g7" => cfg.cgms.dexcom = true,
                    "person" | "virtual-person" | "virtual_person" => {
                        cfg.cgms.virtual_person = true;
                    }
                    "air" | "caresens-air" | "caresens_air" => cfg.cgms.caresens_air = true,
                    "eversense" | "e3" => cfg.cgms.eversense = true,
                    other => bail!("unknown cgm '{other}' (expected dexcom,person,air,eversense)"),
                }
            }
            cfg.cgms.air_replay_path = air_replay;
            if let Some(d) = display {
                cfg.features.display = d;
            }
            cfg.features.usb_control = usb_control;
            if let Some(v) = tz {
                cfg.board.tz = v;
            }
            if let Some(v) = ap_ssid_prefix {
                cfg.board.ap_ssid_prefix = v;
            }
            if let Some(v) = ap_password {
                cfg.board.ap_password = v;
            }
            if let Some(v) = wifi_join_timeout {
                cfg.board.wifi_join_timeout_s = v;
            }
            if let Some(v) = log_kb {
                cfg.board.log_kb = v;
            }
            if let Some(v) = tandem_history {
                cfg.board.tandem_history = v;
            }
            if let Some(m) = medtrum_model {
                cfg.board.medtrum_default_model = m.into();
            }
            if let Some(s) = dana_serial {
                cfg.board.dana_serial = s.trim().to_ascii_uppercase();
            }
            if let Some(code) = dana_pairing_code {
                cfg.board.dana_pairing_code = code.trim().to_string();
            }
            if let Some(u) = dana_reservoir {
                cfg.board.dana_reservoir_u = u;
            }
            if let Some(p) = dana_basal_profile {
                cfg.board.dana_basal_profile = p.into();
            }
            if let Some(rates) = dana_basal_rates {
                cfg.board.dana_basal_rates = rates.trim().to_string();
            }
            for item in consts {
                let Some((k, v)) = item.split_once('=') else {
                    bail!("invalid --const '{item}' (expected KEY=VALUE)");
                };
                let key = k.trim();
                let Some(spec) = build_consts::find(key) else {
                    bail!("unknown compile-time constant '{key}' (run `espsim-config list-constants`)");
                };
                cfg.set_const(spec, v).map_err(anyhow::Error::msg)?;
            }
            let (errors, warnings) = cfg.validate();
            for w in &warnings {
                eprintln!("warning: {w}");
            }
            if !errors.is_empty() {
                for e in &errors {
                    eprintln!("error: {e}");
                }
                bail!("configuration invalid");
            }
            cfg.save(&output)?;
            println!("Wrote {}", output.display());
            Ok(())
        }
        Some(Commands::Validate { path, json }) => {
            let cfg = SimConfig::load(&path)?;
            let (errors, warnings) = cfg.validate();
            let report = budget::estimate(&cfg);
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "errors": errors,
                        "warnings": warnings,
                        "budget": report,
                    }))?
                );
            } else {
                println!("Chip: {}", report.chip.as_str());
                println!(
                    "Flash: {} / {} KB ({}%, {:?})",
                    report.flash_used_kb,
                    report.flash_limit_kb,
                    report.flash_pct,
                    report.flash_status
                );
                println!(
                    "SRAM:  {} / {} KB ({}%, {:?})",
                    report.ram_used_kb, report.ram_limit_kb, report.ram_pct, report.ram_status
                );
                for w in &warnings {
                    println!("warning: {w}");
                }
                for n in &report.notes {
                    println!("note: {n}");
                }
                for e in &errors {
                    eprintln!("error: {e}");
                }
            }
            if !errors.is_empty()
                || report.flash_status == BudgetStatus::Overflow
                || report.ram_status == BudgetStatus::Overflow
            {
                bail!("validation failed");
            }
            Ok(())
        }
        Some(Commands::PrintFeatures { path, json }) => {
            let cfg = SimConfig::load(&path)?;
            let plan = codegen::build_plan(&cfg);
            if json {
                println!("{}", serde_json::to_string_pretty(&plan)?);
            } else {
                println!("{}", plan.cargo_args.join(" "));
            }
            Ok(())
        }
        Some(Commands::ListConstants { json }) => {
            if json {
                println!("{}", serde_json::to_string_pretty(build_consts::ALL)?);
            } else {
                for spec in build_consts::ALL {
                    let kind = match spec.kind {
                        ConstKind::Int { min, max, unit } => {
                            if unit.is_empty() {
                                format!("int({min}..={max})")
                            } else {
                                format!("int({min}..={max} {unit})")
                            }
                        }
                        ConstKind::Enum { options } => format!("enum({})", options.join("|")),
                        ConstKind::Text {
                            max_len,
                            allow_empty,
                            ..
                        } => {
                            if allow_empty {
                                format!("text(0..={max_len})")
                            } else {
                                format!("text(1..={max_len})")
                            }
                        }
                    };
                    let def = if spec.default_s3 == spec.default_c3 {
                        if spec.default_s3.is_empty() {
                            "\"\"".to_string()
                        } else {
                            spec.default_s3.to_string()
                        }
                    } else {
                        format!("s3={}, c3={}", spec.default_s3, spec.default_c3)
                    };
                    println!(
                        "{:<26} {:<22} {:<20} default: {}",
                        spec.env_var, spec.key, kind, def
                    );
                }
            }
            Ok(())
        }
        Some(Commands::Detect {
            probe,
            identify,
            json,
        }) => {
            if probe || identify {
                let mut boards = board::probe_all_boards(false);
                if identify {
                    board::identify_boards(&mut boards, 15);
                }
                if json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&serde_json::json!({
                            "boards": boards,
                        }))?
                    );
                } else if boards.is_empty() {
                    println!("No ESP32 serial ports found.");
                    println!("Hint: {}", board::BOOTLOADER_HINT);
                } else {
                    for b in &boards {
                        let (cname, chex) = b.color_info();
                        let id_tag = if b.identifying {
                            format!(" [blinking {cname} {chex} · {}x]", b.index)
                        } else if b.supports_identify() {
                            format!(" [{cname} · {}x ready]", b.index)
                        } else {
                            " [no LED]".to_string()
                        };
                        println!("#{:<2} {:<22} {}{id_tag}", b.index, b.port.port, b.detail);
                        if let Some(ref hint) = b.hint {
                            println!("    Hint: {hint}");
                        }
                    }
                }
            } else {
                let ports = board::detect_ports();
                if json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&serde_json::json!({
                            "ports": ports,
                        }))?
                    );
                } else if ports.is_empty() {
                    println!("No ESP32 serial ports found.");
                    println!("Hint: {}", board::BOOTLOADER_HINT);
                } else {
                    for (i, p) in ports.iter().enumerate() {
                        let tag = if p.is_espressif_usb_jtag {
                            " [USB Serial/JTAG]"
                        } else {
                            ""
                        };
                        println!("#{:<2} {:<22} {}{tag}", i + 1, p.port, p.description);
                    }
                }
            }
            Ok(())
        }
        Some(Commands::Identify {
            port,
            blinks,
            color,
            duration_s,
        }) => {
            if let Some(p) = port {
                let n = blinks.unwrap_or(1);
                let ok = usb_client::send_identify(&p, n, duration_s, color.as_deref());
                if !ok {
                    bail!("board on {p} did not accept board.identify (is ESP-Sim with usb-control running?)");
                }
                if n == 0 {
                    println!("Stopped identify LED on {p}.");
                } else {
                    println!("Identifying {p} ({n} blink(s) for {duration_s}s).");
                }
                return Ok(());
            }
            let mut boards = board::probe_all_boards(false);
            if boards.is_empty() {
                bail!("no ESP32 serial port detected");
            }
            if blinks == Some(0) {
                board::stop_identify_boards(&mut boards);
                println!("Stopped identify LEDs on connected boards.");
            } else {
                let count = board::identify_boards(&mut boards, duration_s);
                for b in &boards {
                    let (cname, chex) = b.color_info();
                    if b.identifying {
                        println!(
                            "#{:<2} {:<22} blinking {cname} ({chex}) · {} blink(s) for {duration_s}s",
                            b.index, b.port.port, b.index
                        );
                    } else {
                        println!(
                            "#{:<2} {:<22} {} (no LED identify)",
                            b.index,
                            b.port.port,
                            b.status_label()
                        );
                    }
                }
                if count == 0 {
                    bail!("no connected board supports board.identify");
                }
            }
            Ok(())
        }
        Some(Commands::Build { path, dry_run }) => {
            let cfg = SimConfig::load(&path)?;
            let plan = codegen::build_plan(&cfg);
            if dry_run || !Path::new("firmware/Cargo.toml").exists() {
                for (k, v) in &plan.env {
                    println!("{k}={v}");
                }
                println!("{}", plan.build_cmd);
                return Ok(());
            }
            board::run_build(&cfg)
        }
        Some(Commands::Flash {
            path,
            port,
            build,
            force,
            dry_run,
        }) => {
            let cfg = SimConfig::load(&path)?;
            let plan = codegen::build_plan(&cfg);
            if dry_run || !Path::new("firmware/Cargo.toml").exists() {
                println!("{}", plan.flash_cmd);
                return Ok(());
            }
            let state = board::build_state(&cfg);
            if build {
                if state != board::BuildState::Current {
                    board::run_build(&cfg)?;
                }
            } else {
                match state {
                    board::BuildState::Current => {}
                    board::BuildState::Missing => {
                        bail!(
                            "Firmware ELF not found: {} (run `espsim-config build` or pass `--build`)",
                            board::firmware_elf_path(&cfg).display()
                        );
                    }
                    board::BuildState::Stale { built_features } if !force => {
                        let prev = built_features.unwrap_or_else(|| "unknown".into());
                        bail!(
                            "Existing ELF was built for different features ({prev}) than {}. Run `espsim-config build`, pass `--build`, or pass `--force` to flash anyway.",
                            path.display()
                        );
                    }
                    board::BuildState::Stale { .. } => {}
                    board::BuildState::Unstamped if !force => {
                        eprintln!(
                            "warning: ELF was built outside espsim-config and may not match {}; pass --build to rebuild first",
                            path.display()
                        );
                    }
                    board::BuildState::Unstamped => {}
                }
            }
            board::run_flash(&cfg, port.as_deref())
        }
        Some(Commands::FactoryReset { port, yes, dry_run }) => {
            if dry_run {
                println!("{}", board::factory_reset_cmd(port.as_deref()));
                return Ok(());
            }
            if !yes {
                let target = port.as_deref().unwrap_or("auto-detect");
                print!(
                    "Erase NVS ({}, {}) on {target}? This wipes saved Wi-Fi, BLE bonds, pump/CGM state, and history. [y/N]: ",
                    board::NVS_OFFSET,
                    board::NVS_SIZE
                );
                io::stdout().flush()?;
                let mut line = String::new();
                io::stdin().read_line(&mut line)?;
                let ans = line.trim().to_ascii_lowercase();
                if ans != "y" && ans != "yes" {
                    println!("Cancelled.");
                    return Ok(());
                }
            }
            board::run_factory_reset(port.as_deref())
        }
        Some(Commands::Ota {
            host,
            path,
            dry_run,
        }) => {
            let cfg = SimConfig::load(&path)?;
            let plan = codegen::build_plan(&cfg);
            let cmd = plan.ota_cmd_template.replace("<board-ip>", &host);
            println!("{cmd}");
            if dry_run {
                return Ok(());
            }
            let bin = format!(
                "firmware/target/{}/release/espsim-firmware.bin",
                plan.target
            );
            if !Path::new(&bin).exists() {
                bail!("firmware binary not found: {bin} (run build first)");
            }
            let status = Command::new("curl")
                .args([
                    "-X",
                    "POST",
                    "--data-binary",
                    &format!("@{bin}"),
                    &format!("http://{host}/ota"),
                ])
                .status()?;
            if !status.success() {
                bail!("OTA upload failed");
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toml_round_trip() {
        let cfg = SimConfig::preset_omnipod_dexcom_c3();
        let s = toml::to_string_pretty(&cfg).unwrap();
        let decoded: SimConfig = toml::from_str(&s).unwrap();
        assert_eq!(decoded, cfg);
    }

    #[test]
    fn validation_catches_errors() {
        let mut cfg = SimConfig::preset_all_s3();
        cfg.board.ap_password = "short".into();
        let (errs, _) = cfg.validate();
        assert!(errs.iter().any(|e| e.contains("ap_password")));

        cfg.board.ap_password = "valid-password".into();
        cfg.pumps = config::PumpsConfig::none();
        cfg.cgms = config::CgmsConfig::none();
        let (errs, _) = cfg.validate();
        assert!(errs.iter().any(|e| e.contains("at least one")));
    }

    #[test]
    fn chip_switch_updates_defaults() {
        let mut cfg = SimConfig::preset_all_s3();
        assert!(!cfg.features.display);
        assert_eq!(cfg.board.log_kb, 32);
        assert_eq!(cfg.board.tandem_history, 1024);

        cfg.set_chip(Chip::Esp32C3);
        assert!(cfg.features.display);
        assert_eq!(cfg.board.log_kb, 16);
        assert_eq!(cfg.board.tandem_history, 256);
    }

    #[test]
    fn budget_reports_ok_and_overflow() {
        let slim = SimConfig::preset_omnipod_dexcom_c3();
        let r = budget::estimate(&slim);
        assert_eq!(r.flash_status, BudgetStatus::Ok);
        assert_eq!(r.ram_status, BudgetStatus::Ok);

        let mut huge = SimConfig::preset_all_s3();
        huge.set_chip(Chip::Esp32C3);
        huge.board.tandem_history = 4000;
        let r = budget::estimate(&huge);
        assert_eq!(r.ram_status, BudgetStatus::Overflow);
    }

    #[test]
    fn codegen_is_deterministic() {
        let cfg = SimConfig::preset_tandem_dexcom_c3();
        let plan = codegen::build_plan(&cfg);
        assert_eq!(plan.target, "riscv32imc-esp-espidf");
        assert_eq!(
            plan.features,
            vec![
                "esp32c3",
                "pump-tandem",
                "cgm-dexcom",
                "cgm-person",
                "display",
                "usb-control"
            ]
        );
    }

    #[test]
    fn dana_preset_codegen_and_toml_compat() {
        let cfg = SimConfig::preset_dana_dexcom_c3();
        assert!(cfg.pumps.dana);
        assert!(cfg.pumps.any());

        let s = toml::to_string_pretty(&cfg).unwrap();
        let decoded: SimConfig = toml::from_str(&s).unwrap();
        assert_eq!(decoded, cfg);

        let plan = codegen::build_plan(&cfg);
        assert_eq!(
            plan.features,
            vec![
                "esp32c3",
                "pump-dana",
                "cgm-dexcom",
                "cgm-person",
                "display",
                "usb-control"
            ]
        );

        let legacy_toml = s
            .lines()
            .filter(|line| !line.trim_start().starts_with("dana"))
            .collect::<Vec<_>>()
            .join("\n");
        let legacy_decoded: SimConfig = toml::from_str(&legacy_toml).unwrap();
        assert!(!legacy_decoded.pumps.dana);
        assert_eq!(legacy_decoded.board.dana_serial, "");
        assert_eq!(legacy_decoded.board.dana_pairing_code, "123456");
        assert_eq!(legacy_decoded.board.dana_reservoir_u, 300);
        assert_eq!(legacy_decoded.board.dana_basal_profile, DanaProfile::A);
        assert_eq!(legacy_decoded.board.dana_basal_rates, "0.50");
        assert!(SimConfig::presets()
            .iter()
            .any(|(name, _)| *name == "Dana-i + Dexcom (C3)"));
    }

    #[test]
    fn eversense_feature_codegen_and_toml_compat() {
        let cfg = SimConfig::preset_all_s3();
        assert!(cfg.cgms.eversense);
        assert!(cfg.cgms.any());

        let s = toml::to_string_pretty(&cfg).unwrap();
        let decoded: SimConfig = toml::from_str(&s).unwrap();
        assert_eq!(decoded, cfg);

        let plan = codegen::build_plan(&cfg);
        assert!(plan.features.contains(&"cgm-eversense".to_string()));

        let legacy_toml = s
            .lines()
            .filter(|line| !line.trim_start().starts_with("eversense"))
            .collect::<Vec<_>>()
            .join("\n");
        let legacy_decoded: SimConfig = toml::from_str(&legacy_toml).unwrap();
        assert!(!legacy_decoded.cgms.eversense);

        let mut c3 = SimConfig::preset_omnipod_dexcom_c3();
        assert!(!c3.cgms.eversense);
        c3.cgms.eversense = true;
        assert_eq!(
            codegen::build_plan(&c3).features,
            vec![
                "esp32c3",
                "pump-dash",
                "pump-o5",
                "cgm-dexcom",
                "cgm-person",
                "cgm-eversense",
                "display",
                "usb-control"
            ]
        );
    }

    #[test]
    fn dana_board_options_validate_and_emit_env() {
        let mut cfg = SimConfig::preset_dana_dexcom_c3();
        assert!(cfg.validate().0.is_empty());

        cfg.board.dana_serial = "sim12345ab".into();
        cfg.board.dana_pairing_code = "654321".into();
        cfg.board.dana_reservoir_u = 200;
        cfg.board.dana_basal_profile = DanaProfile::C;
        cfg.board.dana_basal_rates = "0.75".into();
        assert!(cfg.validate().0.is_empty());

        let plan = codegen::build_plan(&cfg);
        assert_eq!(
            plan.env.get("ESPSIM_DANA_SERIAL").map(String::as_str),
            Some("SIM12345AB")
        );
        assert_eq!(
            plan.env.get("ESPSIM_DANA_PAIRING_CODE").map(String::as_str),
            Some("654321")
        );
        assert_eq!(
            plan.env.get("ESPSIM_DANA_RESERVOIR_U").map(String::as_str),
            Some("200")
        );
        assert_eq!(
            plan.env
                .get("ESPSIM_DANA_BASAL_PROFILE")
                .map(String::as_str),
            Some("C")
        );
        assert_eq!(
            plan.env.get("ESPSIM_DANA_BASAL_RATES").map(String::as_str),
            Some("0.75")
        );

        // 24-hour schedule is accepted.
        cfg.board.dana_basal_rates = (0..24).map(|_| "0.5").collect::<Vec<_>>().join(",");
        assert!(cfg.validate().0.is_empty());

        // Invalid values are caught.
        cfg.board.dana_serial = "BAD".into();
        cfg.board.dana_pairing_code = "12ab56".into();
        cfg.board.dana_reservoir_u = 350;
        cfg.board.dana_basal_rates = "0.5,0.6".into();
        let (errs, _) = cfg.validate();
        assert!(errs.iter().any(|e| e.contains("dana_serial")));
        assert!(errs.iter().any(|e| e.contains("dana_pairing_code")));
        assert!(errs.iter().any(|e| e.contains("dana_reservoir_u")));
        assert!(errs.iter().any(|e| e.contains("dana_basal_rates")));
    }

    #[test]
    fn build_consts_get_set_cycle_and_toml_roundtrip() {
        let mut cfg = SimConfig::preset_all_s3();
        let res_spec = build_consts::find("dana.reservoir_u").unwrap();
        assert_eq!(cfg.get_const(res_spec), "300");
        assert_eq!(cfg.set_const(res_spec, "180").unwrap(), "180");
        assert_eq!(cfg.board.dana_reservoir_u, 180);
        assert!(cfg.set_const(res_spec, "500").is_err());

        let sn_spec = build_consts::find("ESPSIM_DANA_SERIAL").unwrap();
        assert_eq!(cfg.display_const(sn_spec), "(random)");
        assert_eq!(cfg.set_const(sn_spec, "sim12345zz").unwrap(), "SIM12345ZZ");
        assert_eq!(cfg.board.dana_serial, "SIM12345ZZ");
        assert!(cfg.set_const(sn_spec, "BAD").is_err());

        let model_spec = build_consts::find("medtrum.model").unwrap();
        assert_eq!(cfg.display_const(model_spec), "200U (4A12D828)");
        assert_eq!(cfg.cycle_enum_const(model_spec).as_deref(), Some("300U"));
        assert_eq!(cfg.board.medtrum_default_model, MedtrumModel::U300);

        let prof_spec = build_consts::find("dana.basal_profile").unwrap();
        assert_eq!(cfg.cycle_enum_const(prof_spec).as_deref(), Some("B"));
        assert_eq!(cfg.board.dana_basal_profile, DanaProfile::B);

        // Optional generic [constants] map survives TOML round-trip, and stays
        // omitted when empty.
        let s_empty = toml::to_string_pretty(&cfg).unwrap();
        assert!(!s_empty.contains("[constants]"));
        cfg.constants.insert("custom.flag".into(), "1".into());
        let s_with = toml::to_string_pretty(&cfg).unwrap();
        let decoded: SimConfig = toml::from_str(&s_with).unwrap();
        assert_eq!(
            decoded.constants.get("custom.flag").map(String::as_str),
            Some("1")
        );
    }
}
