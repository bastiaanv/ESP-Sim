//! Declarative `espsim.toml` configuration model, presets, and validation.
//!
//! SPDX-License-Identifier: GPL-3.0-or-later

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use espsim_core::capabilities::Chip;
use serde::{Deserialize, Serialize};

pub const DEFAULT_CONFIG_PATH: &str = "espsim.toml";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum MedtrumModel {
    #[default]
    U200,
    U300,
}

impl MedtrumModel {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::U200 => "200U",
            Self::U300 => "300U",
        }
    }

    pub const fn serial(self) -> &'static str {
        match self {
            Self::U200 => "4A12D828",
            Self::U300 => "52DF1614",
        }
    }

    pub const fn toggle(self) -> Self {
        match self {
            Self::U200 => Self::U300,
            Self::U300 => Self::U200,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "UPPERCASE")]
pub enum DanaProfile {
    #[default]
    A,
    B,
    C,
    D,
}

impl DanaProfile {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::A => "A",
            Self::B => "B",
            Self::C => "C",
            Self::D => "D",
        }
    }

    pub const fn next(self) -> Self {
        match self {
            Self::A => Self::B,
            Self::B => Self::C,
            Self::C => Self::D,
            Self::D => Self::A,
        }
    }
}

fn default_dana_pairing_code() -> String {
    String::from("123456")
}

fn default_dana_reservoir_u() -> u16 {
    300
}

fn default_dana_basal_rates() -> String {
    String::from("0.50")
}

pub fn is_valid_dana_serial(s: &str) -> bool {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return true;
    }
    let b = trimmed.as_bytes();
    b.len() == 10
        && b[0..3].iter().all(|c| c.is_ascii_alphabetic())
        && b[3..8].iter().all(|c| c.is_ascii_digit())
        && b[8..10].iter().all(|c| c.is_ascii_alphabetic())
}

pub fn is_valid_dana_pairing_code(s: &str) -> bool {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return true;
    }
    trimmed.len() == 6 && trimmed.bytes().all(|c| c.is_ascii_digit())
}

pub fn parse_dana_basal_rates(s: &str) -> Option<[u16; 24]> {
    let mut vals = Vec::new();
    for tok in s.split(',') {
        let t = tok.trim();
        if t.is_empty() {
            return None;
        }
        let v = t.parse::<f64>().ok()?;
        if !v.is_finite() || !(0.0..=30.0).contains(&v) {
            return None;
        }
        vals.push((v * 100.0).round() as u16);
    }
    if vals.len() == 1 {
        Some([vals[0]; 24])
    } else if vals.len() == 24 {
        let mut out = [0u16; 24];
        out.copy_from_slice(&vals);
        Some(out)
    } else {
        None
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PumpsConfig {
    pub dash: bool,
    pub omnipod5: bool,
    pub ypsopump: bool,
    pub medtrum: bool,
    pub tandem: bool,
    #[serde(default)]
    pub dana: bool,
}

impl Default for PumpsConfig {
    fn default() -> Self {
        Self {
            dash: true,
            omnipod5: true,
            ypsopump: true,
            medtrum: true,
            tandem: true,
            dana: true,
        }
    }
}

impl PumpsConfig {
    pub fn none() -> Self {
        Self {
            dash: false,
            omnipod5: false,
            ypsopump: false,
            medtrum: false,
            tandem: false,
            dana: false,
        }
    }

    pub fn any(&self) -> bool {
        self.dash || self.omnipod5 || self.ypsopump || self.medtrum || self.tandem || self.dana
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CgmsConfig {
    pub dexcom: bool,
    pub virtual_person: bool,
    pub caresens_air: bool,
    #[serde(default)]
    pub air_replay_path: Option<PathBuf>,
}

impl Default for CgmsConfig {
    fn default() -> Self {
        Self {
            dexcom: true,
            virtual_person: true,
            caresens_air: true,
            air_replay_path: None,
        }
    }
}

impl CgmsConfig {
    pub fn none() -> Self {
        Self {
            dexcom: false,
            virtual_person: false,
            caresens_air: false,
            air_replay_path: None,
        }
    }

    pub fn any(&self) -> bool {
        self.dexcom || self.caresens_air
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FeaturesConfig {
    pub display: bool,
    pub display_sda: u8,
    pub display_scl: u8,
    pub usb_control: bool,
}

impl FeaturesConfig {
    pub fn for_chip(chip: Chip) -> Self {
        Self {
            display: matches!(chip, Chip::Esp32C3),
            display_sda: 5,
            display_scl: 6,
            usb_control: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoardConfig {
    pub tz: String,
    pub ap_ssid_prefix: String,
    pub ap_password: String,
    pub wifi_join_timeout_s: u16,
    pub log_kb: u16,
    pub tandem_history: u16,
    pub medtrum_default_model: MedtrumModel,
    #[serde(default)]
    pub dana_serial: String,
    #[serde(default = "default_dana_pairing_code")]
    pub dana_pairing_code: String,
    #[serde(default = "default_dana_reservoir_u")]
    pub dana_reservoir_u: u16,
    #[serde(default)]
    pub dana_basal_profile: DanaProfile,
    #[serde(default = "default_dana_basal_rates")]
    pub dana_basal_rates: String,
}

impl BoardConfig {
    pub fn for_chip(chip: Chip) -> Self {
        Self {
            tz: String::from("UTC0"),
            ap_ssid_prefix: String::from("ESP-Sim-Pod"),
            ap_password: String::from("esp-sim-pod"),
            wifi_join_timeout_s: 60,
            log_kb: match chip {
                Chip::Esp32S3 => 32,
                Chip::Esp32C3 => 16,
            },
            tandem_history: match chip {
                Chip::Esp32S3 => 1024,
                Chip::Esp32C3 => 256,
            },
            medtrum_default_model: MedtrumModel::U200,
            dana_serial: String::new(),
            dana_pairing_code: default_dana_pairing_code(),
            dana_reservoir_u: default_dana_reservoir_u(),
            dana_basal_profile: DanaProfile::A,
            dana_basal_rates: default_dana_basal_rates(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SimConfig {
    pub chip: Chip,
    pub pumps: PumpsConfig,
    pub cgms: CgmsConfig,
    pub features: FeaturesConfig,
    pub board: BoardConfig,
}

impl SimConfig {
    pub fn for_chip(chip: Chip) -> Self {
        match chip {
            Chip::Esp32S3 => Self::preset_all_s3(),
            Chip::Esp32C3 => Self::preset_omnipod_dexcom_c3(),
        }
    }

    pub fn preset_all_s3() -> Self {
        Self {
            chip: Chip::Esp32S3,
            pumps: PumpsConfig::default(),
            cgms: CgmsConfig::default(),
            features: FeaturesConfig::for_chip(Chip::Esp32S3),
            board: BoardConfig::for_chip(Chip::Esp32S3),
        }
    }

    pub fn preset_omnipod_dexcom_c3() -> Self {
        Self {
            chip: Chip::Esp32C3,
            pumps: PumpsConfig {
                dash: true,
                omnipod5: true,
                ..PumpsConfig::none()
            },
            cgms: CgmsConfig {
                dexcom: true,
                virtual_person: true,
                caresens_air: false,
                air_replay_path: None,
            },
            features: FeaturesConfig::for_chip(Chip::Esp32C3),
            board: BoardConfig::for_chip(Chip::Esp32C3),
        }
    }

    pub fn preset_tandem_dexcom_c3() -> Self {
        Self {
            chip: Chip::Esp32C3,
            pumps: PumpsConfig {
                tandem: true,
                ..PumpsConfig::none()
            },
            cgms: CgmsConfig {
                dexcom: true,
                virtual_person: true,
                caresens_air: false,
                air_replay_path: None,
            },
            features: FeaturesConfig::for_chip(Chip::Esp32C3),
            board: BoardConfig::for_chip(Chip::Esp32C3),
        }
    }

    pub fn preset_dana_dexcom_c3() -> Self {
        Self {
            chip: Chip::Esp32C3,
            pumps: PumpsConfig {
                dana: true,
                ..PumpsConfig::none()
            },
            cgms: CgmsConfig {
                dexcom: true,
                virtual_person: true,
                caresens_air: false,
                air_replay_path: None,
            },
            features: FeaturesConfig::for_chip(Chip::Esp32C3),
            board: BoardConfig::for_chip(Chip::Esp32C3),
        }
    }

    pub fn preset_medtrum_air_c3() -> Self {
        Self {
            chip: Chip::Esp32C3,
            pumps: PumpsConfig {
                medtrum: true,
                ..PumpsConfig::none()
            },
            cgms: CgmsConfig {
                dexcom: false,
                virtual_person: false,
                caresens_air: true,
                air_replay_path: None,
            },
            features: FeaturesConfig::for_chip(Chip::Esp32C3),
            board: BoardConfig::for_chip(Chip::Esp32C3),
        }
    }

    pub fn preset_cgm_only_c3() -> Self {
        Self {
            chip: Chip::Esp32C3,
            pumps: PumpsConfig::none(),
            cgms: CgmsConfig {
                dexcom: true,
                virtual_person: true,
                caresens_air: true,
                air_replay_path: None,
            },
            features: FeaturesConfig::for_chip(Chip::Esp32C3),
            board: BoardConfig::for_chip(Chip::Esp32C3),
        }
    }

    pub fn presets() -> Vec<(&'static str, Self)> {
        vec![
            ("All (S3)", Self::preset_all_s3()),
            (
                "Omnipod + Dexcom (C3 slim)",
                Self::preset_omnipod_dexcom_c3(),
            ),
            ("Tandem + Dexcom (C3)", Self::preset_tandem_dexcom_c3()),
            ("Dana-i + Dexcom (C3)", Self::preset_dana_dexcom_c3()),
            ("Medtrum + Air (C3)", Self::preset_medtrum_air_c3()),
            ("CGM Only (C3)", Self::preset_cgm_only_c3()),
        ]
    }

    /// Update chip-specific defaults when switching between S3 and C3.
    pub fn set_chip(&mut self, chip: Chip) {
        if self.chip == chip {
            return;
        }
        let prev = self.chip;
        self.chip = chip;
        if self.features.display == matches!(prev, Chip::Esp32C3) {
            self.features.display = matches!(chip, Chip::Esp32C3);
        }
        if self.board.log_kb == BoardConfig::for_chip(prev).log_kb {
            self.board.log_kb = BoardConfig::for_chip(chip).log_kb;
        }
        if self.board.tandem_history == BoardConfig::for_chip(prev).tandem_history {
            self.board.tandem_history = BoardConfig::for_chip(chip).tandem_history;
        }
    }

    pub fn load(path: &Path) -> Result<Self> {
        let text = fs::read_to_string(path)
            .with_context(|| format!("failed to read config {}", path.display()))?;
        toml::from_str(&text).with_context(|| format!("failed to parse TOML {}", path.display()))
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        let text = toml::to_string_pretty(self).context("failed to serialize config")?;
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)
                    .with_context(|| format!("failed to create dir {}", parent.display()))?;
            }
        }
        fs::write(path, text).with_context(|| format!("failed to write config {}", path.display()))
    }

    /// Returns `(errors, warnings)`. Hard errors fail validation.
    pub fn validate(&self) -> (Vec<String>, Vec<String>) {
        let mut errors = Vec::new();
        let mut warnings = Vec::new();

        if !self.pumps.any() && !self.cgms.any() {
            errors.push("Enable at least one pump or CGM simulator.".into());
        } else if !self.pumps.any() {
            warnings.push("No pumps enabled (CGM-only build).".into());
        }

        if self.cgms.virtual_person && !self.cgms.any() {
            errors.push("virtual_person requires dexcom or caresens_air.".into());
        }

        if self.pumps.omnipod5 && !self.pumps.dash {
            warnings.push(
                "Omnipod 5 shares the dashpod core; dash core will be linked automatically.".into(),
            );
        }

        if self.cgms.air_replay_path.is_some() && !self.cgms.caresens_air {
            errors.push("air_replay_path is set but caresens_air is disabled.".into());
        }
        if let Some(ref replay) = self.cgms.air_replay_path {
            if !replay.exists() {
                warnings.push(format!(
                    "air_replay_path does not exist yet: {}",
                    replay.display()
                ));
            }
        }

        let pw_len = self.board.ap_password.len();
        if !(8..=16).contains(&pw_len) {
            errors.push(format!(
                "ap_password must be 8..=16 characters for WPA2 (got {pw_len})."
            ));
        }

        if self.board.ap_ssid_prefix.is_empty() || self.board.ap_ssid_prefix.len() > 27 {
            errors.push("ap_ssid_prefix must be 1..=27 characters (leaves room for -XXXX).".into());
        }

        if self.board.tz.is_empty()
            || !self
                .board
                .tz
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || ",./:+-<>".contains(c))
        {
            errors.push("tz must be a valid non-empty POSIX TZ string.".into());
        }

        if !(15..=600).contains(&self.board.wifi_join_timeout_s) {
            errors.push("wifi_join_timeout_s must be in 15..=600.".into());
        }

        if !(4..=64).contains(&self.board.log_kb) {
            errors.push("log_kb must be in 4..=64.".into());
        }

        if self.pumps.tandem && !(96..=4000).contains(&self.board.tandem_history) {
            errors.push("tandem_history must be in 96..=4000.".into());
        }
        if self.chip == Chip::Esp32C3 && self.pumps.tandem && self.board.tandem_history > 512 {
            warnings.push(
                "tandem_history > 512 on ESP32-C3 may leave too little internal heap.".into(),
            );
        }

        if self.pumps.dana {
            if !is_valid_dana_serial(&self.board.dana_serial) {
                errors.push(
                    "dana_serial must be empty (random) or 10 chars matching AAA00000AA.".into(),
                );
            }
            if !is_valid_dana_pairing_code(&self.board.dana_pairing_code) {
                errors.push("dana_pairing_code must be empty (random) or 6 digits.".into());
            }
            if self.board.dana_reservoir_u > 300 {
                errors.push("dana_reservoir_u must be in 0..=300.".into());
            }
            if parse_dana_basal_rates(&self.board.dana_basal_rates).is_none() {
                errors.push(
                    "dana_basal_rates must be 1 rate or 24 comma-separated rates in 0.0..=30.0 U/h."
                        .into(),
                );
            }
        }

        (errors, warnings)
    }
}
