# ESP-Sim Rust Port

This branch (`rust-port`) ports ESP-Sim in-place from C to Rust, targeting **exclusively ESP32-S3 and ESP32-C3**.

## Architecture

- **Device cores & pure logic (`#![no_std]`):** Zero-unsafe, host-testable crates that compile without ESP-IDF.
- **Firmware stack (Phase 4):** Rust `std` on `esp-idf-svc` / `esp-idf-sys`, keeping NimBLE and all real-phone BLE workarounds, Wi-Fi/BLE coexistence, SoftAP, HTTP server, NVS, OTA rollback, and S3 PSRAM.
- **Control interfaces:** Existing HTTP JSON API remains the primary interface. An optional feature-gated (`usb-control`) JSON-Lines USB Serial/JTAG bridge shares the exact same internal command router (`espsim-protocol`).
- **Configurator (`tools/espsim-config`):** Interactive TUI (`ratatui`) and non-interactive CLI (`clap`) that manages `espsim.toml`, checks flash OTA / internal SRAM budgets, prints Cargo feature flags, and wraps build/flash/OTA commands.

## Workspace Crates

| Crate | Path | `no_std` | Status | Description |
|---|---|---|---|---|
| `espsim-core` | `crates/espsim-core` | Yes (no deps) | Done (Phase 1) | Captive portal decision, DNS answer builder, split bond store, adv watch, Wi-Fi fallback, 72x40 SSD1306 renderer, target/capability types |
| `espsim-crypto` | `crates/espsim-crypto` | Yes + `alloc` | Done (Phase 2A/3) | Shared RustCrypto primitives: AES-128/256, CBC, GCM, CMAC, CCM, ChaCha20-Poly1305, X25519, P-256 ECDH/ECDSA/EC-JPAKE, SHA-1/256, HMAC-SHA1/256, HKDF-Expand, Milenage, PBKDF2-SHA256, CRCs, Base64 |
| `espsim-medtrum` | `crates/espsim-medtrum` | Yes (`alloc` opt.) | Done (Phase 1) | Medtrum Nano patch core, CRC-8, cipher/key gen, framing, request reassembly, delivery model, record log, serial helpers |
| `espsim-protocol` | `crates/espsim-protocol` | Yes + `alloc` | Done (Phase 1) | Shared `CapabilitiesReport`, JSON-Lines framing (`LineAccumulator`), `CommandRoute` mapping for HTTP & USB |
| `espsim-config` | `tools/espsim-config` | Host `std` | Done (Phase 1) | Interactive TUI + CLI configurator, `espsim.toml`, flash/SRAM budget estimator, Cargo feature codegen |
| `espsim-ypso` | `crates/espsim-ypso` | Yes + `alloc` | Done (Phase 2A) | YpsoPump simulator (HChaCha20 + ChaCha20-Poly1305) |
| `espsim-cgm` | `crates/espsim-cgm` | Yes + `alloc` | Done (Phase 2A) | Dexcom G6/G7, virtual person (`libm`), CareSens Air & AIRRPL1/2 replay |
| `espsim-dashpod` | `crates/espsim-dashpod` | Yes + `alloc` | Done (Phase 2B) | Omnipod DASH & Omnipod 5 pod simulator (`o5` feature, `espsim-crypto`, X.509 cert, AID commands) |
| `espsim-tandem` | `crates/espsim-tandem` | Yes + `alloc` | Done (Phase 3) | Tandem Mobi simulator + Rust codec/vectors generated from `faketandem` + live `tandem_stdio` conformance driver |
| `espsim-dana` | `crates/espsim-dana` | Yes + `alloc` | Done | Sooil Dana-i simulator (BLE 5 two-layer obfuscation, basal/temp basal/boluses, alarms, limits, history) |
| `espsim-firmware` | `firmware/` | ESP-IDF `std` | Done (Phase 4) | Board binary: NimBLE FFI, HTTP server, captive portal, OTA, OLED, optional USB JSON-Lines |

## Feature Flags (Target Firmware)

- Chips: `esp32s3`, `esp32c3`
- Pumps: `pump-dash`, `pump-o5` (implies `pump-dash`), `pump-ypso`, `pump-medtrum`, `pump-tandem`, `pump-dana`
- CGMs: `cgm-dexcom`, `cgm-person`, `cgm-air`, `cgm-air-replay`
- System: `display`, `usb-control`

## Using `espsim-config`

```bash
# Launch interactive TUI (reads/writes espsim.toml)
cargo run -p espsim-config

# Non-interactive configuration
cargo run -p espsim-config -- configure \
  --chip esp32c3 \
  --pumps dash,o5,medtrum \
  --cgms dexcom,person \
  --output espsim.toml

# Validate and inspect flash/RAM budget
cargo run -p espsim-config -- validate espsim.toml

# Print Cargo target/feature flags for CI or agents
cargo run -p espsim-config -- print-features espsim.toml --json
```

## Migration Roadmap

- [x] **Phase 1:** `rust-port` branch, Cargo workspace, `espsim-core`, `espsim-medtrum`, `espsim-protocol`, `espsim-config` (TUI + CLI), Phase 1 C cleanup
- [x] **Phase 2A:** ESP user-space toolchain (`espflash 4.5.0`, `ldproxy 0.3.5`, `espup 0.19.0`, Xtensa Rust `1.100.0.0`, nightly + `rust-src`), `espsim-crypto`, `espsim-ypso`, `espsim-cgm`, Phase 2A C cleanup
- [x] **Phase 2B:** Port `dashpod` (Omnipod DASH & O5) using `espsim-crypto` + `golden_dash.h` / `golden_o5.h` and clean up C files
- [x] **Phase 3:** Port `tandemsim` + `tools/tandemgen` Rust codegen + live `faketandem` conformance check (100% pass across 40+ pairings and 28 sessions; retired `components/tandemsim/` and `test/host/`)
- [x] **Phase 4:** Implement `firmware/` on `esp-idf-sys` + NimBLE FFI wrapper + capability-aware HTML UI + optional `usb-control`, retire `main/` and root CMake/sdkconfig/partitions files
- [ ] **Phase 5:** Update CI workflows, add `cargo-fuzz` targets, hardware test on ESP32-S3 and ESP32-C3

## Host Toolchain & Board Notes

- Host `rustc 1.93.0`, Xtensa `esp` toolchain `1.100.0.0` (`cargo +esp`, source `~/export-esp.sh` for ESP32-S3 builds), `espflash 4.5.0`, `ldproxy 0.3.5`, `espup 0.19.0`.
- **Use `cargo +esp` for both ESP32-S3 and ESP32-C3:** `rustc 1.103.0-nightly` currently pins `libc 0.2.191`, which breaks `std/src/os/espidf/fs.rs` (`st_mtime` vs `st_mtim`). `cargo +esp` pins `libc 0.2.189` and supports both `xtensa-esp32s3-espidf` and `riscv32imc-esp-espidf`.
- Python for ESP-IDF v5.5 builds: use Python 3.12 or 3.13 (if system `python3` is 3.14, place a `python3`/`python` symlink to `python3.13` earlier on `PATH`).
- Linux udev rule for USB Serial/JTAG access: install as `/etc/udev/rules.d/70-espressif.rules` (must sort before `73-seat-late.rules` so `TAG+="uaccess"` takes effect). Hardware validation was performed on ESP32-S3 only (no ESP32-C3 board on hand).

## Phase 4 Release Binary Matrix (Verified)

| Configuration | Target | Size (bytes) | OTA Limit (bytes) | Usage | Headroom |
|---|---|---:|---:|---:|---:|
| ESP32-S3 all-in (`default`, incl. `pump-dana`) | `xtensa-esp32s3-espidf` | 1,735,088 | 3,145,728 | 55.2% | 1,410,640 B |
| ESP32-C3 Omnipod+Dexcom (`esp32c3,pump-dash,pump-o5,cgm-dexcom,cgm-person,display,usb-control`) | `riscv32imc-esp-espidf` | 1,705,184 | 2,031,616 | 83.9% | 326,432 B |
| ESP32-C3 Tandem+Dexcom (`esp32c3,pump-tandem,cgm-dexcom,cgm-person,display,usb-control`) | `riscv32imc-esp-espidf` | 1,703,168 | 2,031,616 | 83.8% | 328,448 B |
| ESP32-C3 CGM-only (`esp32c3,cgm-dexcom,cgm-person,cgm-air,display,usb-control`) | `riscv32imc-esp-espidf` | 1,633,696 | 2,031,616 | 80.4% | 397,920 B |

(Tandem+Dexcom and CGM-only sizes are from the initial 4-target matrix; S3 all-in and C3 Omnipod+Dexcom reflect the final post-hardware-fix builds.)

### ESP32-S3 Hardware Verification (Passed)

- **Boot & memory:** Clean boot on ESP32-S3 rev v0.2 with 8 MB octal PSRAM (`8,353,304 / 8,388,608 B` free PSRAM, `107,347 B` free internal SRAM, `86,087 B` min).
- **BLE:** NimBLE synced, restored DASH pod, advertising set 0 (`pod`) active.
- **USB Serial/JTAG JSON-Lines:** `hello`, `capabilities`, `settings.status`, and `wifi.set` verified over `/dev/ttyACM0`.
- **Wi-Fi & HTTP:** STA joined runtime-provisioned network, SoftAP fallback (`ESP-Sim-Pod-XXXX` / `192.168.4.1` + DNS) also verified; `GET /` (gzip + `ETag` + `304 Not Modified`), `GET /pump`, `GET /capabilities`, `GET /settings/status`, `GET /status`, and `GET /cgm/status` all returned clean headers and valid payloads.
- **Issues caught & fixed during hardware bring-up:**
  1. `main()` stack overflow (46 KB frame from inlined simulator state structs) → raised `CONFIG_ESP_MAIN_TASK_STACK_SIZE` to `20480`, added `#[inline(never)]` on `start()` / state loaders, boxed large simulator structs, bumped `ypso` and `cgm` thread stacks to 8 KB.
  2. `wifi.rs` passed local `CString` pointers to `esp_event_handler_register` instead of ESP-IDF's global `sys::WIFI_EVENT` / `sys::IP_EVENT` base pointers → switched to `sys::WIFI_EVENT` / `sys::IP_EVENT` identity checks.
  3. `http.rs` passed temporary `CString` pointers to `httpd_resp_set_{hdr,type,status}` (which store raw pointers until send) → switched to `&'static CStr` literals and caller-owned `CString`s for dynamic headers (`ETag`, `X-Log-Next`).

```bash
# ESP32-S3 all-in release build
source ~/export-esp.sh
cd firmware
MCU=esp32s3 \
  ESP_IDF_SDKCONFIG_DEFAULTS="$PWD/sdkconfig.defaults;$PWD/sdkconfig.defaults.esp32s3" \
  cargo +esp build --release --target xtensa-esp32s3-espidf

# ESP32-C3 release build example (Omnipod + Dexcom + OLED + USB control)
cd firmware
MCU=esp32c3 \
  ESP_IDF_SDKCONFIG_DEFAULTS="$PWD/sdkconfig.defaults;$PWD/sdkconfig.defaults.esp32c3" \
  cargo +esp build --release --target riscv32imc-esp-espidf \
  --no-default-features --features esp32c3,pump-dash,pump-o5,cgm-dexcom,cgm-person,display,usb-control
```

Note: `esp-idf-svc` / `esp-idf-hal` were removed from `firmware/Cargo.toml` because `firmware/src/` calls `esp-idf-sys` directly (avoiding the `esp-idf-hal 0.45.2` vs ESP-IDF v5.5 `twai_timing_config_t` mismatch). On ESP-IDF v5.5, NimBLE headers omit `BLE_GATT_CHR_F_NOTIFY_INDICATE_{ENC,AUTHEN}`, so CareSens Air secured characteristics keep `BLE_GATT_CHR_F_WRITE_ENC | BLE_GATT_CHR_F_WRITE_AUTHEN`.

## Running Tests

```bash
cargo test --workspace
cargo check -p espsim-medtrum --no-default-features
cargo check -p espsim-cgm --no-default-features --features dexcom
cargo check -p espsim-dashpod --no-default-features
cargo check -p espsim-cgm --no-default-features --features air
cargo check -p espsim-tandem --no-default-features

# Regenerate Tandem codec/vectors or verify live against faketandem:
tools/tandemgen/gen.sh
tools/tandemgen/gen.sh -check
```
