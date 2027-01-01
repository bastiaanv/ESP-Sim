# ESP-Sim-RS

> **Test equipment only.** ESP-Sim-RS pretends to be an insulin pump and/or CGM so controller apps can be developed and tested without real devices. It delivers no insulin, its glucose readings are made up, and nothing it reports reflects a real device. Never use it — or an app paired to it — for therapy. **Never let a phone controlling a real pump or pod read a simulated CGM.** Not medical advice.
>
> "Eversense" is a trademark of Senseonics, Inc. ESP-Sim-RS is an independent, unaffiliated tool: it is not made, checked, sponsored or endorsed by Senseonics, and no vendor app should treat it as a real transmitter.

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

## Eversense E3

> **Test equipment only.** The glucose values this simulator reports are made up. Never let an app that drives a real insulin pump or pod read them. "Eversense" is a trademark of Senseonics, Inc.; ESP-Sim-RS is an independent, unaffiliated tool, not made, checked, endorsed or supported by Senseonics.

A simulated Senseonics Eversense E3 CGM transmitter: the E3 request/answer framing over GATT, the serial-flash registers EversenseKit reads and writes, a 180-day sensor session, and five-minute readings. Selecting it stops the Dexcom/CareSens CGM and advertises as the transmitter from a random static address of its own, beside the pump's advertising set if one is running. Nothing bonds: any central that subscribes gets the notifications.

### Enabling it

| Where | What to do |
|---|---|
| `espsim-config` | Flag `eversense` — `--cgms eversense` (or `e3`) on the CLI, *Eversense E3* in the TUI. On in the ESP32-S3 "all" preset, off in the ESP32-C3 presets. It emits the `cgm-eversense` feature. |
| Compile time | `--features cgm-eversense` on `firmware` (which enables `espsim-cgm/eversense`). It is in the crate's default feature set, so the ESP32-S3 command in [Build & Flash Manually](#build--flash-manually) already carries it. |
| Runtime | The panel's *CGM* page, or `POST /cgm/command` `{"command":"cgmNew","kind":12,"serial":"9001234"}` — `kind` 12 is the E3, and `serial` is 4 to 7 digits (omitted, it picks `9` and six random digits). `{"command":"e3On","on":false}` withdraws the radio and drops a live link without losing the stored transmitter. |

Build and flash exactly as in [Build & Flash Manually](#build--flash-manually) — for an ESP32-C3 image, add `cgm-eversense` to the `--features` list, or drop the default set for an E3-only board:

```bash
cd firmware
MCU=esp32c3 ESP_IDF_SDKCONFIG_DEFAULTS="$PWD/sdkconfig.defaults;$PWD/sdkconfig.defaults.esp32c3" \
  cargo +esp build --release --target riscv32imc-esp-espidf \
  --no-default-features --features esp32c3,cgm-eversense
```

`cargo run -p espsim-config -- build` emits that feature set for your `espsim.toml`, and `espsim-config flash` writes the image.

### What the phone sees

| Item | Value |
|---|---|
| Service | `c3230001-9308-47ae-ac12-3d030892a211` |
| Requests | `6eb0f021-a7ba-7e7d-66c9-6d813f01d273` — write with and without response |
| Answers | `6eb0f024-bd60-7aaa-25a7-0029573f4f23` — notify only, not readable |
| Advertised name | `D` followed by the 7-digit serial |

The service holds exactly those two characteristics: no device-information cluster, no readable serial — the serial comes from `PING`. Advertising runs only while no phone is connected, and stops for the length of a connection and of a signal loss.

### Behaviour

- **Readings:** one every 5 minutes into a 144-record (12-hour) ring, numbered from 1 and timed by the transmitter's own clock. Glucose and trend come from the panel (`cgmGlucose`, `cgmForceReading`) — the virtual person does not drive this CGM.
- **Keep-alive:** while a phone is subscribed, `0x50` is pushed every 60 seconds; a new reading is announced through the same push rather than a message of its own.
- **Session and clock:** 180 days from activation (after that the readings stop and the radio keeps answering), `SET_DATETIME` offsets the transmitter clock, `CALIBRATE` counts calibrations.
- **Reboot:** serial, sensor id, address, ring, alarms and clock are one CRC-checked blob in NVS (`e3st`), so a reboot resumes the same sensor with its history.
- **Control surface:** `GET /cgm/status` reports `{"kind":12,"e3":{...}}` (`model`, `serial`, `name`, `requests`, `lastCommand`, `firstRecord`, `stored`, `appVersion`, `calibrations`, `battery`, `signal`, link state); the commands are `cgmNew`, `cgmGlucose`, `cgmForceReading`, `cgmSignalLoss`, `e3On`, `e3Battery`, `e3Signal`, on HTTP and on the USB console alike. See [docs/WEB_AND_USB_API.md](docs/WEB_AND_USB_API.md#eversense-e3-control-surface).

The 18 requests and 36 registers are tabulated in [docs/PROTOCOL.md](docs/PROTOCOL.md#6-eversense-e3-transmitter-commands); the simulator's own notes (GATT, framing, persistence, what is not implemented) are in [docs/DEVICES.md](docs/DEVICES.md#eversense-e3).

### Unverified

The whole protocol was derived from [EversenseKit](https://github.com/loopandlearn/EversenseKit)'s parsers, not from a real transmitter, and no part of it has been compared against one. Where the simulator and EversenseKit disagree, **EversenseKit is right**. These behaviours in particular are guesses: do not "fix" them without evidence from real hardware.

- Answer bytes EversenseKit does not read: fixed-length answers are zero-padded, `ALERTS_STATUS` and `BG_RANGE` answer zeros, and registers the kit never touches hold plausible defaults.
- Anything in the keep-alive after its id: the push is `0x50` and its CRC, and nothing else.
- The firmware version string, `6.03` (register `0x000A`) — a made-up E3 firmware.
- `GLUCOSE_LOG` answers a single record, so a request for a range yields only its first record; a record outside the ring is answered with error code 5 rather than whatever a real transmitter uses.

Three divergences from the C reference in `crates/espsim-e3-diff` are internal and never reach the wire (how the app version is stored, the C core's alarm code, and clock-zone units); the differential test lists them where it relaxes the comparison. Everything else it checks byte for byte.

### Bench checklist

Not yet run: no phone has been paired to this simulator, and the last item cannot be settled without one.

- [ ] Scan on a test phone running Trio or Loop with EversenseKit, and see `D` plus the 7-digit serial.
- [ ] Connect; discover the service and find exactly two characteristics — no serial, no device information.
- [ ] Subscribe to the answer characteristic and watch `PING` answer the serial, `GET_DATETIME` answer a date and zone, `CURRENT_GLUCOSE` answer a reading.
- [ ] Watch `0x50` arrive about every 60 seconds while subscribed, and stop after disconnecting.
- [ ] See a new reading every 5 minutes, with `GLUCOSE_RANGE`'s first and last record advancing.
- [ ] Turn `cgmSignalLoss` on for half an hour: silence on the radio, readings still accumulating; turn it off and see the app backfill the gap.
- [ ] Reboot the board: same name, same serial, sensor id and ring intact.
- [ ] Set a new transmitter with `cgmNew`: the old link drops and the new name starts advertising.
- [ ] **A real EversenseKit sync — pending hardware.** Nothing so far proves the kit accepts this transmitter; that needs a phone, a real kit build, and an afternoon at the bench.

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
