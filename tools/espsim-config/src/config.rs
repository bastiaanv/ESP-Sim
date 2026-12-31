//! Declarative `espsim.toml` configuration model, presets, and validation.
//!
//! SPDX-License-Identifier: GPL-3.0-or-later

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use espsim_core::build_consts::{self, BuildConstSpec, ConstKind, ConstOwner};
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
    pub eversense: bool,
    #[serde(default)]
    pub air_replay_path: Option<PathBuf>,
}

impl Default for CgmsConfig {
    fn default() -> Self {
        Self {
            dexcom: true,
            virtual_person: true,
            caresens_air: true,
            eversense: true,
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
            eversense: false,
            air_replay_path: None,
        }
    }

    pub fn any(&self) -> bool {
        self.dexcom || self.caresens_air || self.eversense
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
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub constants: BTreeMap<String, String>,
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
            constants: BTreeMap::new(),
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
                eversense: false,
                air_replay_path: None,
            },
            features: FeaturesConfig::for_chip(Chip::Esp32C3),
            board: BoardConfig::for_chip(Chip::Esp32C3),
            constants: BTreeMap::new(),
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
                eversense: false,
                air_replay_path: None,
            },
            features: FeaturesConfig::for_chip(Chip::Esp32C3),
            board: BoardConfig::for_chip(Chip::Esp32C3),
            constants: BTreeMap::new(),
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
                eversense: false,
                air_replay_path: None,
            },
            features: FeaturesConfig::for_chip(Chip::Esp32C3),
            board: BoardConfig::for_chip(Chip::Esp32C3),
            constants: BTreeMap::new(),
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
                eversense: false,
                air_replay_path: None,
            },
            features: FeaturesConfig::for_chip(Chip::Esp32C3),
            board: BoardConfig::for_chip(Chip::Esp32C3),
            constants: BTreeMap::new(),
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
                eversense: false,
                air_replay_path: None,
            },
            features: FeaturesConfig::for_chip(Chip::Esp32C3),
            board: BoardConfig::for_chip(Chip::Esp32C3),
            constants: BTreeMap::new(),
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

    /// Return true when the device or subsystem owning `owner` is enabled.
    pub fn is_owner_enabled(&self, owner: ConstOwner) -> bool {
        match owner {
            ConstOwner::PumpDash => self.pumps.dash,
            ConstOwner::PumpO5 => self.pumps.omnipod5,
            ConstOwner::PumpYpso => self.pumps.ypsopump,
            ConstOwner::PumpMedtrum => self.pumps.medtrum,
            ConstOwner::PumpTandem => self.pumps.tandem,
            ConstOwner::PumpDana => self.pumps.dana,
            ConstOwner::CgmDexcom => self.cgms.dexcom,
            ConstOwner::CgmAir => self.cgms.caresens_air,
            ConstOwner::Display => self.features.display,
            ConstOwner::BoardWifi | ConstOwner::BoardSystem => true,
        }
    }

    /// Read the effective string value of a compile-time constant.
    pub fn get_const(&self, spec: &BuildConstSpec) -> String {
        match spec.key {
            "medtrum.model" => self.board.medtrum_default_model.as_str().into(),
            "tandem.history" => self.board.tandem_history.to_string(),
            "dana.serial" => self.board.dana_serial.trim().to_ascii_uppercase(),
            "dana.pairing_code" => self.board.dana_pairing_code.trim().into(),
            "dana.reservoir_u" => self.board.dana_reservoir_u.to_string(),
            "dana.basal_profile" => self.board.dana_basal_profile.as_str().into(),
            "dana.basal_rates" => self.board.dana_basal_rates.trim().into(),
            "display.sda" => self.features.display_sda.to_string(),
            "display.scl" => self.features.display_scl.to_string(),
            "wifi.ap_ssid_prefix" => self.board.ap_ssid_prefix.clone(),
            "wifi.ap_password" => self.board.ap_password.clone(),
            "wifi.join_timeout_s" => self.board.wifi_join_timeout_s.to_string(),
            "system.log_kb" => self.board.log_kb.to_string(),
            "system.tz" => self.board.tz.clone(),
            _ => self
                .constants
                .get(spec.key)
                .cloned()
                .unwrap_or_else(|| spec.default_for(self.chip == Chip::Esp32C3).into()),
        }
    }

    /// Format a constant value for human display in the TUI.
    pub fn display_const(&self, spec: &BuildConstSpec) -> String {
        let val = self.get_const(spec);
        if spec.key == "medtrum.model" {
            return format!(
                "{} ({})",
                self.board.medtrum_default_model.as_str(),
                self.board.medtrum_default_model.serial()
            );
        }
        if let ConstKind::Text {
            allow_empty: true,
            empty_label,
            ..
        } = spec.kind
        {
            if val.is_empty() && !empty_label.is_empty() {
                return empty_label.into();
            }
        }
        val
    }

    /// Validate and store a compile-time constant value.
    pub fn set_const(&mut self, spec: &BuildConstSpec, raw: &str) -> Result<String, String> {
        let is_password = spec.key == "wifi.ap_password";
        let candidate = if is_password { raw } else { raw.trim() };

        match spec.kind {
            ConstKind::Int { min, max, .. } => {
                let v = candidate
                    .parse::<i64>()
                    .map_err(|_| format!("Invalid number: {candidate}"))?;
                if !(min..=max).contains(&v) {
                    return Err(format!("{} must be in {min}..={max}", spec.key));
                }
                match spec.key {
                    "tandem.history" => self.board.tandem_history = v as u16,
                    "dana.reservoir_u" => self.board.dana_reservoir_u = v as u16,
                    "display.sda" => self.features.display_sda = v as u8,
                    "display.scl" => self.features.display_scl = v as u8,
                    "wifi.join_timeout_s" => self.board.wifi_join_timeout_s = v as u16,
                    "system.log_kb" => self.board.log_kb = v as u16,
                    _ => {
                        self.constants.insert(spec.key.into(), v.to_string());
                    }
                }
                Ok(v.to_string())
            }
            ConstKind::Enum { options } => {
                let matched = options
                    .iter()
                    .copied()
                    .find(|opt| opt.eq_ignore_ascii_case(candidate))
                    .ok_or_else(|| {
                        format!("{} must be one of: {}", spec.key, options.join(", "))
                    })?;
                match spec.key {
                    "medtrum.model" => {
                        self.board.medtrum_default_model = if matched == "300U" {
                            MedtrumModel::U300
                        } else {
                            MedtrumModel::U200
                        };
                    }
                    "dana.basal_profile" => {
                        self.board.dana_basal_profile = match matched {
                            "B" => DanaProfile::B,
                            "C" => DanaProfile::C,
                            "D" => DanaProfile::D,
                            _ => DanaProfile::A,
                        };
                    }
                    _ => {
                        self.constants.insert(spec.key.into(), matched.into());
                    }
                }
                Ok(matched.into())
            }
            ConstKind::Text {
                max_len,
                allow_empty,
                ..
            } => {
                if candidate.is_empty() && !allow_empty {
                    return Err(format!("{} must not be empty", spec.key));
                }
                if candidate.len() > max_len {
                    return Err(format!("{} max length is {max_len}", spec.key));
                }
                let stored = match spec.key {
                    "dana.serial" => {
                        let up = candidate.to_ascii_uppercase();
                        if !is_valid_dana_serial(&up) {
                            return Err(
                                "dana.serial must be empty (random) or match AAA00000AA".into()
                            );
                        }
                        self.board.dana_serial = up.clone();
                        up
                    }
                    "dana.pairing_code" => {
                        if !is_valid_dana_pairing_code(candidate) {
                            return Err(
                                "dana.pairing_code must be empty (random) or 6 digits".into()
                            );
                        }
                        self.board.dana_pairing_code = candidate.into();
                        candidate.into()
                    }
                    "dana.basal_rates" => {
                        if parse_dana_basal_rates(candidate).is_none() {
                            return Err(
                                "dana.basal_rates must be 1 rate or 24 comma-separated rates in 0.0..=30.0 U/h".into(),
                            );
                        }
                        self.board.dana_basal_rates = candidate.into();
                        candidate.into()
                    }
                    "wifi.ap_ssid_prefix" => {
                        self.board.ap_ssid_prefix = candidate.into();
                        candidate.into()
                    }
                    "wifi.ap_password" => {
                        if !(8..=16).contains(&candidate.len()) {
                            return Err(format!(
                                "wifi.ap_password must be 8..=16 characters (got {})",
                                candidate.len()
                            ));
                        }
                        self.board.ap_password = candidate.into();
                        candidate.into()
                    }
                    "system.tz" => {
                        if !candidate
                            .chars()
                            .all(|c| c.is_ascii_alphanumeric() || ",./:+-<>".contains(c))
                        {
                            return Err("system.tz must be a valid POSIX TZ string".into());
                        }
                        self.board.tz = candidate.into();
                        candidate.into()
                    }
                    _ => {
                        self.constants.insert(spec.key.into(), candidate.into());
                        candidate.into()
                    }
                };
                Ok(stored)
            }
        }
    }

    /// Advance an enum constant to its next option and return the new value.
    pub fn cycle_enum_const(&mut self, spec: &BuildConstSpec) -> Option<String> {
        let ConstKind::Enum { options } = spec.kind else {
            return None;
        };
        if options.is_empty() {
            return None;
        }
        let cur = self.get_const(spec);
        let idx = options
            .iter()
            .position(|opt| opt.eq_ignore_ascii_case(&cur))
            .unwrap_or(0);
        let next = options[(idx + 1) % options.len()];
        self.set_const(spec, next).ok()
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
            errors.push("virtual_person requires dexcom, caresens_air or eversense.".into());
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

        for (k, v) in &self.constants {
            if let Some(spec) = build_consts::find(k) {
                match spec.kind {
                    ConstKind::Int { min, max, .. } => match v.trim().parse::<i64>() {
                        Ok(n) if (min..=max).contains(&n) => {}
                        _ => errors.push(format!("{k} must be an integer in {min}..={max}.")),
                    },
                    ConstKind::Enum { options } => {
                        if !options.iter().any(|opt| opt.eq_ignore_ascii_case(v.trim())) {
                            errors.push(format!("{k} must be one of: {}.", options.join(", ")));
                        }
                    }
                    ConstKind::Text {
                        max_len,
                        allow_empty,
                        ..
                    } => {
                        let t = v.trim();
                        if t.is_empty() && !allow_empty {
                            errors.push(format!("{k} must not be empty."));
                        } else if t.len() > max_len {
                            errors.push(format!("{k} max length is {max_len}."));
                        }
                    }
                }
            } else {
                warnings.push(format!("Unknown constant override '{k}' in [constants]."));
            }
        }

        (errors, warnings)
    }
}
