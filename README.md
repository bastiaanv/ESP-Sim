# ESP-Sim-RS

> **Test equipment only.** ESP-Sim-RS pretends to be an insulin pump and/or CGM so controller apps can be developed and tested without real devices. It delivers no insulin, its glucose readings are made up, and nothing it reports reflects a real device. Never use it — or an app paired to it — for therapy. **Never let a phone controlling a real pump or pod read a simulated CGM.** Not medical advice.

A Rust rewrite of [nightscout/ESP-Sim](https://github.com/nightscout/ESP-Sim) targeting **ESP32-S3** and **ESP32-C3** on ESP-IDF v5.5 (NimBLE), with pure `#![no_std]` device cores, a capability-aware web UI, an optional JSON-Lines USB Serial/JTAG bridge, and an interactive TUI/CLI configurator (`espsim-config`).

## Supported Simulators

| Device | Cargo feature | Crate | Reference |
|---|---|---|---|
| Omnipod DASH | `pump-dash` | `crates/espsim-dashpod` | [jeremybarnum/pod](https://github.com/jeremybarnum/pod) / [LoopKit/pod](https://github.com/loopkit/pod) |
| Omnipod 5 | `pump-o5` | `crates/espsim-dashpod` | [OmnipodKit](https://github.com/loopandlearn/OmnipodKit) |
| YpsoPump (V02/V03/V05/V35/V65) | `pump-ypso` | `crates/espsim-ypso` | rockit YpsoPump driver |
| Medtrum Nano (200U/300U + log) | `pump-medtrum` | `crates/espsim-medtrum` | MedtrumKit / rockit |
| Tandem Mobi (EC-JPAKE) | `pump-tandem` | `crates/espsim-tandem` | [faketandem](https://github.com/jwoglom/faketandem) / [pumpX2](https://github.com/jwoglom/pumpX2) |
| Sooil Dana-i | `pump-dana` | `crates/espsim-dana` | [DanaKit](https://github.com/bastiaanv/DanaKit) |
| Dexcom G6 & G7 (+ virtual person) | `cgm-dexcom`, `cgm-person` | `crates/espsim-cgm` | [CGMBLEKit](https://github.com/LoopKit/CGMBLEKit) / [G7SensorKit](https://github.com/LoopKit/G7SensorKit) |
| CareSens Air (+ replay) | `cgm-air`, `cgm-air-replay` | `crates/espsim-cgm` | [Juggluco](https://github.com/j-kaltes/Juggluco) |
| Eversense E3 | `cgm-eversense` | `crates/espsim-cgm` | [EversenseKit](https://github.com/loopandlearn/EversenseKit) |

See [docs/DEVICES.md](docs/DEVICES.md) for protocol details, pairing codes, limitations, and per-device APIs.

## Quick Start

### Prerequisites
- Rust ESP toolchain (`espup` → `cargo +esp`, `~/export-esp.sh` for ESP32-S3)
- `espflash` and `ldproxy`
- Python 3.12 or 3.13 for ESP-IDF v5.5 (if system `python3` is 3.14, put a 3.13 symlink earlier on `PATH`)
- Linux only: udev rule for `/dev/ttyACM0` (see [docs/HARDWARE.md](docs/HARDWARE.md#linux-usb-serialjtag-permissions))

> Use **`cargo +esp`** for both ESP32-S3 and ESP32-C3 (see [docs/RUST_PORT.md](docs/RUST_PORT.md#host-toolchain--board-notes)).

### Configure (`espsim-config`)

Pick the pumps and CGMs that fit your board's flash and SRAM budget:

```bash
# Interactive TUI
cargo run -p espsim-config

# Non-interactive example (ESP32-C3)
cargo run -p espsim-config -- configure \
  --chip esp32c3 --pumps dash,o5 --cgms dexcom,person --output espsim.toml
cargo run -p espsim-config -- validate espsim.toml
cargo run -p espsim-config -- build espsim.toml
```

### Build & Flash Manually

**ESP32-S3 (all-in, 8 MB+ flash):**
```bash
source ~/export-esp.sh
cd firmware
MCU=esp32s3 ESP_IDF_SDKCONFIG_DEFAULTS="$PWD/sdkconfig.defaults;$PWD/sdkconfig.defaults.esp32s3" \
  cargo +esp build --release --target xtensa-esp32s3-espidf
espflash flash --monitor --partition-table partitions.csv \
  target/xtensa-esp32s3-espidf/release/espsim-firmware
```

**ESP32-C3 (example: Omnipod + Dexcom + OLED + USB control, 4 MB flash):**
```bash
cd firmware
MCU=esp32c3 ESP_IDF_SDKCONFIG_DEFAULTS="$PWD/sdkconfig.defaults;$PWD/sdkconfig.defaults.esp32c3" \
  cargo +esp build --release --target riscv32imc-esp-espidf \
  --no-default-features --features esp32c3,pump-dash,pump-o5,cgm-dexcom,cgm-person,display,usb-control
espflash flash --monitor --partition-table partitions_4mb.csv \
  target/riscv32imc-esp-espidf/release/espsim-firmware
```

### First Boot

- **Web UI:** With no saved Wi-Fi, the board starts SoftAP `ESP-Sim-Pod-XXXX` (password `esp-sim-pod`) at `http://192.168.4.1/` with a captive portal for Wi-Fi setup. Once joined to your LAN, open the printed IP address.
- **USB Serial/JTAG (`usb-control`):** Send newline-delimited JSON such as `{"id":1,"cmd":"hello"}`, `{"id":2,"cmd":"capabilities"}`, or `{"id":3,"cmd":"wifi.set","params":{"ssid":"...","password":"..."}}`.
- **OTA & logs:** `POST /ota` flashes the inactive app slot (with 60 s automatic rollback); `GET /log` streams the RAM log ring.

## Layout

| Path | Description |
|---|---|
| `crates/espsim-core` | `#![no_std]` zero-dep core (portal, DNS, split bonds, `AdvWatch`, Wi-Fi fallback, 72×40 screen, capabilities) |
| `crates/espsim-crypto` | `#![no_std]` RustCrypto primitives (AES, CCM/CMAC/GCM, ChaCha20-Poly1305, X25519, P-256, EC-JPAKE, Milenage, CRCs) |
| `crates/espsim-protocol` | Shared `CapabilitiesReport`, JSON-Lines framing, and unified HTTP/USB `CommandRoute` |
| `crates/espsim-{dashpod,ypso,medtrum,tandem,dana,cgm}` | Pure `#![no_std]` pump and CGM simulator cores |
| `firmware/` | ESP-IDF v5.5 binary (`esp-idf-sys`, NimBLE FFI, HTTP server, NVS, OTA, OLED, USB bridge, embedded HTML UI) |
| `tools/espsim-config` | Interactive TUI + CLI configurator and flash/SRAM budget estimator |
| `tools/{golden,o5golden,tandemgen}` | Reference vector and Tandem codec generators |

## Tests

```bash
cargo test --workspace --offline
cargo clippy --workspace --offline --all-targets -- -D warnings

# Live Tandem conformance against faketandem (requires Go):
tools/tandemgen/gen.sh -check
```

## Documentation

- [docs/DEVICES.md](docs/DEVICES.md) — protocol notes, pairing, unverified behaviors, and record logs for every pump & CGM
- [docs/WEB_AND_USB_API.md](docs/WEB_AND_USB_API.md) — web pages, HTTP JSON endpoints, OTA, captive portal, and USB JSON-Lines protocol
- [docs/HARDWARE.md](docs/HARDWARE.md) — ESP32-S3/C3 memory & flash layout, SSD1306 OLED, udev rule, and single-link-per-phone BLE constraint
- [docs/RUST_PORT.md](docs/RUST_PORT.md) — port architecture, release binary sizes, ESP32-S3 bring-up results, and roadmap

## License

GPL-3.0-or-later, matching [nightscout/ESP-Sim](https://github.com/nightscout/ESP-Sim) and upstream projects. The CareSens Air protocol is ported from [Juggluco](https://github.com/j-kaltes/Juggluco) (Copyright (C) 2021 Jaap Korthals Altes, GPL-3.0-or-later); its vendor app key is not included.
