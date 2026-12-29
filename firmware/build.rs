//! Build script for `espsim-firmware`: configures ESP-IDF sysenv, gzip-compresses
//! embedded HTML pages, exports `ESPSIM_*` compile-time defaults, and optionally
//! embeds a CareSens Air replay binary when `cgm-air-replay` is enabled.
//!
//! SPDX-License-Identifier: GPL-3.0-or-later

use std::env;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use flate2::write::GzEncoder;
use flate2::Compression;

mod web_build;

fn emit_env(key: &str, default: &str) {
    println!("cargo:rerun-if-env-changed={key}");
    let val = env::var(key).unwrap_or_else(|_| default.to_string());
    println!("cargo:rustc-env={key}={val}");
}

fn gzip_bytes(raw: &[u8], dst: &Path) {
    let mut enc = GzEncoder::new(Vec::new(), Compression::best());
    enc.write_all(raw)
        .unwrap_or_else(|e| panic!("gzip write failed for {}: {e}", dst.display()));
    let gz = enc
        .finish()
        .unwrap_or_else(|e| panic!("gzip finish failed for {}: {e}", dst.display()));
    fs::write(dst, gz).unwrap_or_else(|e| panic!("failed to write {}: {e}", dst.display()));
}

fn main() {
    embuild::espidf::sysenv::output();

    let is_c3 = env::var("CARGO_FEATURE_ESP32C3").is_ok();
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));

    emit_env("ESPSIM_TZ", "UTC0");
    emit_env("ESPSIM_AP_SSID_PREFIX", "ESP-Sim-Pod");
    emit_env("ESPSIM_AP_PASSWORD", "esp-sim-pod");
    emit_env("ESPSIM_WIFI_JOIN_TIMEOUT", "60");
    emit_env("ESPSIM_LOG_KB", if is_c3 { "16" } else { "32" });
    emit_env("ESPSIM_TANDEM_HISTORY", if is_c3 { "256" } else { "1024" });
    emit_env("ESPSIM_MEDTRUM_MODEL", "200U");
    emit_env("ESPSIM_DANA_SERIAL", "");
    emit_env("ESPSIM_DANA_PAIRING_CODE", "123456");
    emit_env("ESPSIM_DANA_RESERVOIR_U", "300");
    emit_env("ESPSIM_DANA_BASAL_PROFILE", "A");
    emit_env("ESPSIM_DANA_BASAL_RATES", "0.50");
    emit_env("ESPSIM_DISPLAY_SDA", "5");
    emit_env("ESPSIM_DISPLAY_SCL", "6");

    let build_epoch = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(1_767_225_600);
    println!("cargo:rustc-env=ESPSIM_BUILD_EPOCH={build_epoch}");

    let web_dir = manifest_dir.join("web");
    for src in web_build::source_files(&web_dir) {
        println!("cargo:rerun-if-changed={}", src.display());
    }
    let web_features = web_build::WebFeatures::from_cargo_env();
    for page in ["panel", "pump", "settings", "setup"] {
        let html = web_build::assemble_page(&web_dir, page, &web_features);
        gzip_bytes(html.as_bytes(), &out_dir.join(format!("{page}.html.gz")));
    }
    println!(
        "cargo:rerun-if-changed={}",
        web_dir.join("favicon.svg").display()
    );

    println!("cargo:rustc-check-cfg=cfg(air_replay_embedded)");
    println!("cargo:rerun-if-env-changed=AIR_REPLAY_DIR");
    if env::var("CARGO_FEATURE_CGM_AIR_REPLAY").is_ok() {
        if let Ok(dir) = env::var("AIR_REPLAY_DIR") {
            let src = PathBuf::from(dir).join("air-replay.bin");
            if src.exists() {
                let dst = out_dir.join("air-replay.bin");
                fs::copy(&src, &dst)
                    .unwrap_or_else(|e| panic!("failed to copy {}: {e}", src.display()));
                println!("cargo:rerun-if-changed={}", src.display());
                println!("cargo:rustc-cfg=air_replay_embedded");
            } else {
                println!(
                    "cargo:warning=AIR_REPLAY_DIR has no air-replay.bin: CareSens Air stays synthetic"
                );
            }
        }
    }
}
