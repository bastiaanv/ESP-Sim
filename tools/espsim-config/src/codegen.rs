//! Maps a `SimConfig` to Cargo target triples, feature flags, build env vars,
//! and build/flash/OTA commands.
//!
//! SPDX-License-Identifier: GPL-3.0-or-later

use std::collections::BTreeMap;

use serde::Serialize;

use crate::config::SimConfig;

#[derive(Debug, Clone, Serialize)]
pub struct BuildPlan {
    pub chip: String,
    pub target: String,
    pub features: Vec<String>,
    pub cargo_args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub build_cmd: String,
    pub flash_cmd: String,
    pub ota_cmd_template: String,
}

pub fn build_plan(cfg: &SimConfig) -> BuildPlan {
    let mut features = Vec::new();
    features.push(cfg.chip.as_str().to_string());

    if cfg.pumps.dash || cfg.pumps.omnipod5 {
        features.push("pump-dash".into());
    }
    if cfg.pumps.omnipod5 {
        features.push("pump-o5".into());
    }
    if cfg.pumps.ypsopump {
        features.push("pump-ypso".into());
    }
    if cfg.pumps.medtrum {
        features.push("pump-medtrum".into());
    }
    if cfg.pumps.tandem {
        features.push("pump-tandem".into());
    }
    if cfg.pumps.dana {
        features.push("pump-dana".into());
    }
    if cfg.cgms.dexcom {
        features.push("cgm-dexcom".into());
    }
    if cfg.cgms.virtual_person && cfg.cgms.any() {
        features.push("cgm-person".into());
    }
    if cfg.cgms.caresens_air {
        features.push("cgm-air".into());
    }
    if cfg.cgms.caresens_air && cfg.cgms.air_replay_path.is_some() {
        features.push("cgm-air-replay".into());
    }
    if cfg.features.display {
        features.push("display".into());
    }
    if cfg.features.usb_control {
        features.push("usb-control".into());
    }

    let target = cfg.chip.target_triple().to_string();
    let features_csv = features.join(",");
    let cargo_args = vec![
        "--target".into(),
        target.clone(),
        "--no-default-features".into(),
        "--features".into(),
        features_csv.clone(),
    ];

    let mut env = BTreeMap::new();
    env.insert("ESPSIM_TZ".into(), cfg.board.tz.clone());
    env.insert(
        "ESPSIM_AP_SSID_PREFIX".into(),
        cfg.board.ap_ssid_prefix.clone(),
    );
    env.insert("ESPSIM_AP_PASSWORD".into(), cfg.board.ap_password.clone());
    env.insert(
        "ESPSIM_WIFI_JOIN_TIMEOUT".into(),
        cfg.board.wifi_join_timeout_s.to_string(),
    );
    env.insert("ESPSIM_LOG_KB".into(), cfg.board.log_kb.to_string());
    env.insert(
        "ESPSIM_TANDEM_HISTORY".into(),
        cfg.board.tandem_history.to_string(),
    );
    env.insert(
        "ESPSIM_MEDTRUM_MODEL".into(),
        cfg.board.medtrum_default_model.as_str().into(),
    );
    env.insert(
        "ESPSIM_DANA_SERIAL".into(),
        cfg.board.dana_serial.trim().to_ascii_uppercase(),
    );
    env.insert(
        "ESPSIM_DANA_PAIRING_CODE".into(),
        cfg.board.dana_pairing_code.trim().into(),
    );
    env.insert(
        "ESPSIM_DANA_RESERVOIR_U".into(),
        cfg.board.dana_reservoir_u.to_string(),
    );
    env.insert(
        "ESPSIM_DANA_BASAL_PROFILE".into(),
        cfg.board.dana_basal_profile.as_str().into(),
    );
    env.insert(
        "ESPSIM_DANA_BASAL_RATES".into(),
        cfg.board.dana_basal_rates.trim().into(),
    );
    if cfg.features.display {
        env.insert(
            "ESPSIM_DISPLAY_SDA".into(),
            cfg.features.display_sda.to_string(),
        );
        env.insert(
            "ESPSIM_DISPLAY_SCL".into(),
            cfg.features.display_scl.to_string(),
        );
    }
    if let Some(ref replay) = cfg.cgms.air_replay_path {
        if let Some(dir) = replay.parent() {
            env.insert("AIR_REPLAY_DIR".into(), dir.display().to_string());
        }
    }

    let mcu = cfg.chip.as_str();
    let defaults = format!("firmware/sdkconfig.defaults;firmware/sdkconfig.defaults.{mcu}");
    env.insert("MCU".into(), mcu.into());
    env.insert("ESP_IDF_SDKCONFIG_DEFAULTS".into(), defaults.clone());

    let prefix = if cfg.chip == espsim_core::capabilities::Chip::Esp32S3 {
        "source \"$HOME/export-esp.sh\" && "
    } else {
        ""
    };
    let build_cmd = format!(
        "{prefix}cd firmware && MCU={mcu} ESP_IDF_SDKCONFIG_DEFAULTS=\"{defaults}\" cargo +esp build --release --target {target} --no-default-features --features {features_csv}"
    );
    let pt = match cfg.chip {
        espsim_core::capabilities::Chip::Esp32S3 => "firmware/partitions.csv",
        espsim_core::capabilities::Chip::Esp32C3 => "firmware/partitions_4mb.csv",
    };
    let flash_cmd = format!(
        "espflash flash --partition-table {pt} --before usb-reset --after watchdog-reset --monitor firmware/target/{target}/release/espsim-firmware"
    );
    let ota_cmd_template = format!(
        "curl -X POST --data-binary @firmware/target/{target}/release/espsim-firmware.bin http://<board-ip>/ota"
    );

    BuildPlan {
        chip: cfg.chip.as_str().into(),
        target,
        features,
        cargo_args,
        env,
        build_cmd,
        flash_cmd,
        ota_cmd_template,
    }
}
