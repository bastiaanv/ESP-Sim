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

#[allow(dead_code, unexpected_cfgs)]
#[path = "../crates/espsim-core/src/build_consts.rs"]
mod build_consts;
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

// A stale sdkconfig with the defer option on makes NimBLE hold a central's ATT
// requests until its connect event and drop them when the features read fails;
// fail the build instead of shipping an unpairable board. IDF v5.5's Kconfig
// no longer defines the symbol, so the generated sdkconfig cannot carry it —
// check the defaults files too, where a =y would be a live regression.
fn check_defer_conn_events(manifest_dir: &Path, out_dir: &Path) {
    const BAD: &str = "CONFIG_BT_NIMBLE_DEFER_CONN_EVENTS_UNTIL_CONNECT=y";
    let mut sources = vec![
        manifest_dir.join("sdkconfig.defaults"),
        manifest_dir.join("sdkconfig.defaults.esp32s3"),
        manifest_dir.join("sdkconfig.defaults.esp32c3"),
    ];
    // Generated sdkconfigs sit under cargo's build-script output root: one
    // level up in the flat layout (build/<pkg>-<hash>/out/sdkconfig), two in
    // the nested one (build/<pkg>/<hash>/out/sdkconfig). Scan both.
    if let Some(g) = out_dir.parent().and_then(Path::parent) {
        collect_sdkconfigs(g, &mut sources);
        if let Some(p) = g.parent() {
            collect_sdkconfigs(p, &mut sources);
        }
    }
    for path in sources {
        if !path.is_file() {
            continue;
        }
        println!("cargo:rerun-if-changed={}", path.display());
        let Ok(text) = fs::read_to_string(&path) else {
            continue;
        };
        if text.lines().any(|l| l.trim() == BAD) {
            panic!(
                "{} enables CONFIG_BT_NIMBLE_DEFER_CONN_EVENTS_UNTIL_CONNECT: NimBLE holds the \
                 central's ATT requests until its connect event and drops them when the features \
                 read fails. Set it to n in sdkconfig.defaults and delete the stale sdkconfig.",
                path.display()
            );
        }
    }
}

fn collect_sdkconfigs(root: &Path, sources: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let pkg_dir = entry.path();
        sources.push(pkg_dir.join("out").join("sdkconfig"));
        if let Ok(subdirs) = fs::read_dir(&pkg_dir) {
            for sub in subdirs.flatten() {
                sources.push(sub.path().join("out").join("sdkconfig"));
            }
        }
    }
}

fn main() {
    embuild::espidf::sysenv::output();

    let is_c3 = env::var("CARGO_FEATURE_ESP32C3").is_ok();
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));

    check_defer_conn_events(&manifest_dir, &out_dir);

    for spec in build_consts::ALL {
        emit_env(spec.env_var, spec.default_for(is_c3));
    }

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
