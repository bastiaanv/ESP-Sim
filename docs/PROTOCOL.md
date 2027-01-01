# ESP-Sim Control & Configuration Protocol

This document is the specification for ESP-Sim's two-tier declarative protocol:

1. **Compile-time build constants** (`ESPSIM_*`) — baked into the firmware binary via `crates/espsim-core/src/build_consts.rs`, shared between `firmware/build.rs` and `tools/espsim-config`.
2. **Runtime control & declarative device settings** — served over both HTTP and the optional USB Serial/JTAG JSON-Lines bridge (`usb-control`) via `crates/espsim-core/src/settings.rs`, `crates/espsim-protocol`, and `firmware/src/router.rs`.

For command payload examples and HTTP/USB client snippets, see [`docs/WEB_AND_USB_API.md`](WEB_AND_USB_API.md). For BLE device protocols, see [`docs/DEVICES.md`](DEVICES.md).

---

## 1. Architecture Overview

```text
Compile time:
  crates/espsim-core/src/build_consts.rs
    ├── firmware/build.rs        (included via #[path], emits cargo:rustc-env)
    └── tools/espsim-config      (CLI list-constants / --const, codegen, TOML, TUI)

Runtime:
  crates/espsim-core/src/settings.rs     (#![no_std] SettingKind / SettingSpec)
  crates/espsim-protocol/src/lib.rs      (DTOs, LineAccumulator, CommandRoute)
    ├── firmware/src/http.rs             (HTTP server -> router::handle_route)
    ├── firmware/src/usb.rs              (USB JSON-Lines -> router::handle_route)
    ├── firmware/src/router.rs           (dispatches active pump/CGM adapter)
    └── firmware/web/pages/pump.html     (auto-renders /device/settings UI card)
```

---

## 2. Compile-Time Build Constants (`build_consts`)

Source of truth: [`crates/espsim-core/src/build_consts.rs`](../crates/espsim-core/src/build_consts.rs).

### Self-containment constraint

`build_consts.rs` **must** remain `#![no_std]` and completely self-contained (no `crate::...` imports, only optional `#[cfg_attr(feature = "serde", ...)]`). This allows `firmware/build.rs` to include it directly:

```rust
#[allow(dead_code, unexpected_cfgs)]
#[path = "../crates/espsim-core/src/build_consts.rs"]
mod build_consts;
```

Because `firmware/build.rs` iterates `build_consts::ALL` and calls `emit_env(spec.env_var, spec.default_for(is_c3))`, adding a constant to `ALL` automatically emits `cargo:rerun-if-env-changed=<ENV>` and `cargo:rustc-env=<ENV>=<VALUE>`.

### Data model

- `ConstOwner`: `PumpDash`, `PumpO5`, `PumpYpso`, `PumpMedtrum`, `PumpTandem`, `PumpDana`, `CgmDexcom`, `CgmAir`, `Display`, `BoardWifi`, `BoardSystem`.
  - `DEVICE_OWNERS` — device/feature owners surfaced inline from the main TUI list.
  - `BOARD_OWNERS` — `BoardWifi`, `BoardSystem` (always shown under **Board Configuration**).
- `ConstKind` (serialized with `#[serde(tag = "type", rename_all = "snake_case")]`):
  - `Int { min: i64, max: i64, unit: &'static str }`
  - `Text { max_len: usize, allow_empty: bool, empty_label: &'static str, placeholder: &'static str }`
  - `Enum { options: &'static [&'static str] }`
- `BuildConstSpec`: `env_var`, `key` (dotted name), `owner`, `label`, `kind`, `default_s3`, `default_c3`, `description`, plus `default_for(is_c3: bool)`.
- Lookup helpers: `find(key_or_env)` (case-insensitive match on either `key` or `env_var`), `for_owner(owner)`, and `owner_has_constants(owner)`.

### Registered `ESPSIM_*` constants

| Env var | Dotted key | Owner | Type / bounds | S3 default | C3 default | Description |
|---|---|---|---|---|---|---|
| `ESPSIM_MEDTRUM_MODEL` | `medtrum.model` | `PumpMedtrum` | `enum(200U\|300U)` | `200U` | `200U` | Default Medtrum Nano patch capacity on first boot |
| `ESPSIM_TANDEM_HISTORY` | `tandem.history` | `PumpTandem` | `int(96..=4000 records)` | `1024` | `256` | Ring buffer capacity for Tandem history log records |
| `ESPSIM_DANA_SERIAL` | `dana.serial` | `PumpDana` | `text(0..=10)`, empty = `(random)` | `""` | `""` | Default Dana-i advertised serial (`AAA00000AA`) on first boot |
| `ESPSIM_DANA_PAIRING_CODE` | `dana.pairing_code` | `PumpDana` | `text(0..=6)`, empty = `(random)` | `123456` | `123456` | Default 6-digit Dana-i Bluetooth passkey on first boot |
| `ESPSIM_DANA_RESERVOIR_U` | `dana.reservoir_u` | `PumpDana` | `int(0..=300 U)` | `300` | `300` | Initial Dana-i reservoir fill level in units |
| `ESPSIM_DANA_BASAL_PROFILE` | `dana.basal_profile` | `PumpDana` | `enum(A\|B\|C\|D)` | `A` | `A` | Initial active Dana-i basal profile slot |
| `ESPSIM_DANA_BASAL_RATES` | `dana.basal_rates` | `PumpDana` | `text(1..=160)` | `0.50` | `0.50` | Initial Dana-i basal schedule (1 flat rate or 24 comma-separated U/h) |
| `ESPSIM_DISPLAY_SDA` | `display.sda` | `Display` | `int(0..=48 GPIO)` | `5` | `5` | I2C SDA pin for the optional SSD1306 72x40 OLED |
| `ESPSIM_DISPLAY_SCL` | `display.scl` | `Display` | `int(0..=48 GPIO)` | `6` | `6` | I2C SCL pin for the optional SSD1306 72x40 OLED |
| `ESPSIM_AP_SSID_PREFIX` | `wifi.ap_ssid_prefix` | `BoardWifi` | `text(1..=27)` | `ESP-Sim-Pod` | `ESP-Sim-Pod` | SoftAP SSID prefix (suffixed with `-XXXX`) |
| `ESPSIM_AP_PASSWORD` | `wifi.ap_password` | `BoardWifi` | `text(1..=16)` (validated `8..=16`) | `esp-sim-pod` | `esp-sim-pod` | WPA2 password for the fallback SoftAP |
| `ESPSIM_WIFI_JOIN_TIMEOUT` | `wifi.join_timeout_s` | `BoardWifi` | `int(15..=600 s)` | `60` | `60` | Seconds to wait for saved Wi-Fi before falling back to SoftAP |
| `ESPSIM_LOG_KB` | `system.log_kb` | `BoardSystem` | `int(4..=64 KB)` | `32` | `16` | Circular RAM log buffer size exposed at `GET /log` |
| `ESPSIM_TZ` | `system.tz` | `BoardSystem` | `text(1..=63)` | `UTC0` | `UTC0` | Default POSIX timezone string compiled into the firmware |
| `ESPSIM_LED_TYPE` | `led.type` | `BoardSystem` | `enum(auto\|ws2812\|gpio\|gpio_inv\|none)` | `auto` | `auto` | Identify LED driver (`auto`: XIAO GPIO 21 + DevKitC WS2812 GPIO 48 & 38 on S3, GPIO 8 on C3) |
| `ESPSIM_LED_GPIO` | `led.gpio` | `BoardSystem` | `int(-1..=48 GPIO)` | `-1` | `-1` | GPIO pin override for identify LED (`-1` uses `auto` defaults) |

`firmware/build.rs` also emits `ESPSIM_BUILD_EPOCH` automatically from the build host Unix clock.

### Configurator integration (`tools/espsim-config`)

- **CLI:**
  - `espsim-config list-constants [--json]` prints all entries from `build_consts::ALL`.
  - `espsim-config configure ... --const KEY=VALUE` overrides any registered constant by dotted key or `ESPSIM_*` name (legacy flags such as `--dana-*`, `--medtrum-model`, and `--tandem-history` remain supported).
  - `espsim-config print-features espsim.toml --json` outputs the resolved Cargo feature flags and `env` map.
- **`espsim.toml` storage:** The 14 original constants map to the existing typed fields in `BoardConfig` / `FeaturesConfig` for backwards compatibility. Additional constants (`led.type`, `led.gpio`, and any new entries added to `build_consts::ALL`) are stored automatically in the optional `[constants]` TOML table (omitted when empty).
- **Multi-board discovery & identify:** `espsim-config detect --probe [--identify]` probes every connected serial port in parallel using a non-invasive USB JSON-Lines `hello` first (no DTR/RTS reset), classifying each board as `ESP-Sim`, `Unflashed`, or `Unreachable` and falling back to `esptool.py` / `espflash` when USB control does not respond. `espsim-config identify [--port <PORT>] [--blinks N] [--color #RRGGBB]` blinks LEDs on demand.
- **Codegen (`codegen::build_plan`):** Iterates `build_consts::ALL` and populates `env` (skipping `ConstOwner::Display` when `features.display` is `false`).
- **TUI (`tui.rs`):**
  - Renders `[e] Configure` inline on every checked/enabled configurable device row; pressing `e` opens `Screen::Constants(owner)` (or `Screen::ConfigureCaresensAir` for the replay path).
  - **Device** row under **Target Board** opens **Select Connected Board** (`Screen::SelectBoard`) when multiple boards are plugged in, showing `ESP-Sim` vs `Unflashed` badges and LED blink/color cues (`#1` Cyan 1×, `#2` Green 2×, `#3` Magenta 3×, `#4` Amber 4×, `#5` Red 5×).
  - LEDs only blink when requested via `i: identify` in the bottom footer bar (no auto-blink on startup, re-probe, or opening `SelectBoard`), blinking only the currently selected board (or the highlighted board inside `SelectBoard`).
  - **Board Configuration** always exposes `Wi-Fi Settings` and `System Settings`.
  - Selecting a constant displays its `env:` name, dotted `key`, S3/C3 `default`, `type` bounds, and `description` in the **Setting** pane.
  - Launches an asynchronous multi-board probe on startup (non-blocking, without auto-blinking) and on `d`, syncing the target chip to the selected board (`ProbeSync::Always`).
  - When a connected board's chip is known, **Chip** is auto-synced and locked to that board (and unlocked when no board is connected or the chip is unknown). **Flash** (`f`) remains guarded against any chip mismatch as defense-in-depth.

---

## 3. Runtime Control & Transport Protocol (`espsim-protocol`)

Source of truth: [`crates/espsim-protocol/src/lib.rs`](../crates/espsim-protocol/src/lib.rs).

### Protocol constants & framing

- `PROTOCOL_VERSION: u32 = 1` (announced in `hello`).
- `MAX_LINE_BYTES: usize = 4096` (excluding `\r`/`\n` line terminator).
- `LineAccumulator` buffers incoming USB Serial/JTAG bytes across arbitrary reads, strips trailing `\r`, discards blank lines, and returns `FrameError::LineTooLong` or `FrameError::InvalidUtf8` without poisoning subsequent frames.
- **USB JSON mode:** Serial logs stay plain text until the host sends a valid `hello` request. After `hello`, `LineAccumulator::enable_json_mode()` activates unsolicited `UsbEvent::Log` JSON wrapping. Hosts **must** match replies by `id` because unsolicited events can interleave at any time.

### Message types

- **`UsbRequest`** (host → board):
  ```json
  { "id": 1, "cmd": "device.settings.get", "params": {} }
  ```
- **`UsbReply`** (board → host, echoes `id`):
  - Success: `{ "id": 1, "ok": true, "data": ... }`
  - Error: `{ "id": 1, "ok": false, "error": "..." }`
- **`UsbEvent`** (board → host, unsolicited, no `id`):
  - `{ "ev": "log", "line": "..." }`
  - `{ "ev": "conn", "dev": "...", "state": "..." }`
- **`CapabilitiesReport`** (returned by `GET /capabilities` and inside `hello`):
  - `chip` (`"esp32-s3"` / `"esp32-c3"` — note: `serde(rename_all = "kebab-case")`), `pumps[]`, `cgms[]`, `virtual_person`, `display`, `usb_control`, `air_replay`, `firmware_version`.
- **`HelloResponse`**:
  - `protocol_version`, `capabilities`, `commands[]` (from `CommandRoute::all_usb_commands()`).

### Unified `CommandRoute` table

Every HTTP API endpoint and USB command resolves to a single `CommandRoute` handled by `firmware/src/router.rs`:

| `CommandRoute` | HTTP method & path | USB command(s) | Notes / body cap |
|---|---|---|---|
| `Hello` | — | `hello` | Enables USB JSON event mode; returns `HelloResponse` |
| `Capabilities` | `GET /capabilities` | `capabilities` | Returns `CapabilitiesReport` |
| `PodStatus` | `GET /status` | `status`, `pod.status` | Omnipod DASH / O5 status |
| `PodCommand` | `POST /command` | `pod.command` | 512 B cap |
| `YpsoStatus` | `GET /ypso` | `ypso.status` | YpsoPump status |
| `YpsoCommand` | `POST /ypso` | `ypso.command` | 512 B cap; also accepts `pumpSelect` |
| `PatchStatus` | `GET /patch` | `patch.status` | Medtrum Nano status |
| `PatchCommand` | `POST /patch` | `patch.command` | 512 B cap |
| `PatchLog` | `GET /patch/log` | `patch.log` | Query `?before=N&max=M` |
| `TandemStatus` | `GET /tandem` | `tandem.status` | Tandem Mobi status |
| `TandemCommand` | `POST /tandem` | `tandem.command` | 512 B cap |
| `DanaStatus` | `GET /dana` | `dana.status` | Sooil Dana-i status |
| `DanaCommand` | `POST /dana` | `dana.command` | 512 B cap |
| `CgmStatus` | `GET /cgm/status`, `GET /g7/status` | `cgm.status`, `g7.status` | Dexcom G6/G7, virtual person, CareSens Air, Eversense E3 (`kind` 12) |
| `CgmCommand` | `POST /cgm/command`, `POST /g7/command` | `cgm.command`, `g7.command` | 512 B cap; E3 requests carry `kind` 12 |
| `SettingsStatus` | `GET /settings/status` | `settings.status` | Wi-Fi/AP, IP, clock, TZ, firmware, pump, SRAM/PSRAM |
| `SettingsWifi` | `POST /settings/wifi`, `POST /wifi` | `settings.wifi`, `wifi.set` | 512 B cap; saves creds and restarts |
| `SettingsForget` | `POST /settings/forget` | `settings.forget`, `forget` | Clears saved Wi-Fi and restarts |
| `SettingsReboot` | `POST /settings/reboot` | `settings.reboot`, `reboot` | Flushes Medtrum & Dana-i state and restarts |
| `SettingsPump` | `POST /settings/pump` | `settings.pump` | 512 B cap; switches active pump (`pumpSelect`) |
| `DeviceSettingsGet` | `GET /device/settings` | `device.settings.get` | Returns `DeviceSettingsReport` |
| `DeviceSettingsSet` | `POST /device/settings` | `device.settings.set` | **2048 B** HTTP body cap; atomic single or batch patch |
| `BoardIdentify` | `POST /identify` | `board.identify` | 512 B cap; LED color/blink pattern + OLED `ID #N` banner |
| `TzGet` | `GET /tz` | `tz.get` | Current POSIX `TZ` string |
| `TzSet` | `POST /tz` | `tz.set` | 512 B cap; updates `TZ` in NVS |
| `LogRead` | `GET /log` | `log` | Query `?since=N`; HTTP sets `X-Log-Next` header |

HTTP-only developer routes: `GET /ypsohistory` (plain text) and `POST /ota` (streaming raw `.bin` upload, 60 s rollback).

---

## 4. Declarative Runtime Device Settings (`/device/settings`)

Sources of truth: [`crates/espsim-core/src/settings.rs`](../crates/espsim-core/src/settings.rs) and [`crates/espsim-protocol/src/lib.rs`](../crates/espsim-protocol/src/lib.rs).

### Schema

`espsim-core` defines `#![no_std]` descriptors without `serde/alloc` dependencies:

- `SettingKind` (`#[serde(tag = "type", rename_all = "snake_case")]`):
  - `Bool`
  - `Int { min: i64, max: i64, step: i64, unit: &'static str }`
  - `Float { min: f64, max: f64, step: f64, unit: &'static str }`
  - `Text { max_len: usize, placeholder: &'static str }`
  - `Enum { options: &'static [&'static str] }`
- `SettingSpec`: `key`, `label`, `group`, `kind`, `requires_reboot`, `description`.

`espsim-protocol` combines each `SettingSpec` with its live JSON `value` into a flattened `SettingEntry` inside `DeviceSettingsReport`:

```json
{
  "device": "dana",
  "settings": [
    {
      "key": "battery",
      "label": "Battery",
      "group": "State",
      "type": "int",
      "min": 0,
      "max": 100,
      "step": 1,
      "unit": "%",
      "requires_reboot": false,
      "description": "Reported battery percentage.",
      "value": 100
    }
  ]
}
```

`restarting` is omitted when `false` (`#[serde(skip_serializing_if = "core::ops::Not::not")]`) and set to `true` only when a modified setting with `requires_reboot: true` triggers a reboot.

### Patch format & validation semantics

`espsim_protocol::parse_settings_patch(body)` accepts either:

- **Single update:** `{"key": "clock_offset_min", "value": -5}`
- **Batch update:** `{"values": {"battery": 90, "clock_offset_min": 0}}`

Adapters validate **every** entry in a patch before mutating state (atomic validation). Invalid keys, wrong JSON types, empty `values`, or out-of-range values return HTTP `400` (or USB `ok: false`).

For settings with `requires_reboot: true` (currently Dana-i `serial` and `pairing_code`), bonds are forgotten and `http::restart_soon()` (~1 s delay) is triggered **only** when the new value actually differs from the current value.

### Exposed settings by active device

| Active device (`device`) | Exposed `key`s |
|---|---|
| `pod` (Omnipod DASH / O5) | `reservoir`, `active_minutes`, `alerts`, `fault`, `crash_next` |
| `ypso` (YpsoPump) | `reservoir`, `battery`, `suspended`, `open_pairing`, `basal_profile` |
| `medtrum` (Medtrum Nano) | `serial`, `model`, `reservoir`, `state` |
| `tandem` (Tandem Mobi) | `pairing_code`, `pairing_state`, `reservoir`, `battery`, `basal_cycle` |
| `dana` (Sooil Dana-i) | `serial` (`requires_reboot`), `pairing_code` (`requires_reboot`), `reservoir`, `battery`, `suspended`, `clock_offset_min`, `max_bolus`, `max_daily`, `max_basal`, `basal_profile`, `basal_rates` |
| `none` (No pump) | `[]` (empty array; `POST` returns `400`) |

### Web UI auto-renderer contract

`#devSettingsCard` in [`firmware/web/pages/pump.html`](../firmware/web/pages/pump.html) fetches `GET /device/settings` on load and after pump selection:

- Hides the card when `settings` is empty.
- Groups settings in declaration order and renders native inputs for `bool`, `int`, `float`, `text`, and `enum` with unit labels, descriptions, and a `reboot` badge when `requires_reboot` is `true`.
- Sends only changed keys in `POST /device/settings` as `{"values": {...}}`, requiring a second tap to confirm if any modified key has `requires_reboot: true`.
- Builds DOM strictly with `document.createElement` / `textContent` (no `innerHTML`).

---

## 5. Maintenance & Extension Checklist

Whenever you change any of the layers below, update the corresponding documentation in the **same** change:

### Adding or changing a compile-time constant
1. Add/update the entry in [`crates/espsim-core/src/build_consts.rs`](../crates/espsim-core/src/build_consts.rs) (keep it self-contained and `#![no_std]`).
2. Read the emitted env var in `firmware/src/config.rs` (`env!("ESPSIM_...")`).
3. Add a typed field in `tools/espsim-config/src/config.rs` only if needed — otherwise `SimConfig.constants` handles storage, validation, `codegen`, and the TUI automatically.
4. Update the table in Section 2 of this file (`docs/PROTOCOL.md`).

### Adding or changing a runtime device setting
1. Update the adapter's `SETTINGS` slice, `build_settings_report`, and `set_settings` in `firmware/src/*_app.rs` (keeping `#[cfg(not(feature = "..."))]` stubs in sync).
2. Keep `firmware/web/pages/pump.html` free of device-specific branches — it auto-renders from `GET /device/settings`.
3. Update Section 4 of this file (`docs/PROTOCOL.md`) and the Declarative Device Settings bullet in [`docs/WEB_AND_USB_API.md`](WEB_AND_USB_API.md).

### Adding or changing a `CommandRoute`, HTTP route, or USB command
1. Update `CommandRoute::{from_usb_cmd, from_http, all_usb_commands}` and unit tests in [`crates/espsim-protocol/src/lib.rs`](../crates/espsim-protocol/src/lib.rs).
2. Register the URI in `firmware/src/http.rs` (checking `max_uri_handlers` and body size cap) and dispatch in `firmware/src/router.rs`.
3. Update Section 3 of this file (`docs/PROTOCOL.md`), [`docs/WEB_AND_USB_API.md`](WEB_AND_USB_API.md), and [`.agents/skills/espsim-control/SKILL.md`](../.agents/skills/espsim-control/SKILL.md) if transport behavior or supported commands changed.

### Adding or changing an Eversense E3 command or register
1. Add the command to `answer` in [`crates/espsim-cgm/src/eversense/commands.rs`](../crates/espsim-cgm/src/eversense/commands.rs), or the register to `read`/`write` in [`registers.rs`](../crates/espsim-cgm/src/eversense/registers.rs).
2. If the C simulator can answer it too, add the same scripted request to `crates/espsim-e3-diff/tests/differential.rs` so the bytes stay compared.
3. Update Section 6 of this file (`docs/PROTOCOL.md`) and the bullet list in [`docs/DEVICES.md`](DEVICES.md#eversense-e3).

---

## 6. Eversense E3 Transmitter Commands

Source of truth: [`crates/espsim-cgm/src/eversense/`](../crates/espsim-cgm/src/eversense) (`commands.rs`, `registers.rs`, `codec.rs`). The BLE side — service `c3230001-9308-47ae-ac12-3d030892a211`, request `6eb0f021-a7ba-7e7d-66c9-6d813f01d273`, response `6eb0f024-bd60-7aaa-25a7-0029573f4f23` — is in [`docs/DEVICES.md`](DEVICES.md#eversense-e3).

Unlike the control protocol above, these bytes go to and from the simulated transmitter over GATT, in the E3's own framing.

### Request & answer framing

- A request is `command, arguments…, CRC-16/CCITT-FALSE` (poly `0x1021`, init `0xffff`, no final xor, MSB-first) over every byte before it, appended **little-endian**. Anything shorter than a command byte and its CRC (3 bytes) is answered with error 5.
- An answer repeats the command with bit 7 set (`0x01` → `0x81`), in **one** notification. Fixed-length answers are zero-padded to their length.
- A failure is `0x80, command, code, 0x00, CRC`: code 3 unknown command or register (or a register read at the wrong width), 4 bad CRC, 5 bad length.
- One answer per request, held until the next service tick. A request that arrives before the previous answer went out drops that answer (logged); an answer whose length plus the 3-byte ATT notification header exceeds the negotiated MTU is dropped rather than truncated.
- While a central is subscribed, `0x50` (3 bytes: id + CRC) is pushed every 60 seconds, and again when a reading lands. There is one outstanding push at a time.

### Requests

| Command | Answer | Arguments | Answer body |
|---|---|---|---|
| `0x01` PING | `0x81` | — | serial as `u32` LE (the 7 digits, which must parse as a number) |
| `0x07` SET_DATETIME | `0x87` | 7 B: date 2, time 2, zone minutes 2, sign 1 | — (stores the offset from the board clock and the zone; non-zero sign byte = negative zone) |
| `0x08` CURRENT_GLUCOSE | `0x88` | — | 14 B: record `u24` @1, date 2 @4, time 2 @6, glucose `u16` @9, trend 1 @13 |
| `0x0E` GLUCOSE_RANGE | `0x8E` | — | 7 B: first record `u24` @1, last record `u24` @4 (`0`/`0` when the ring is empty) |
| `0x10` ALERTS_STATUS | `0x90` | — | 14 B, zeros (see the alarm registers below) |
| `0x17` BG_RANGE | `0x97` | — | 5 B, zeros |
| `0x19` GET_DATETIME | `0x99` | — | 8 B: date 2, time 2, zone minutes 2 (`encode_time`), sign 1 |
| `0x2A` READ_1 | `0xAA` | register `u24` | address `u24` @1, value 1 B @4 |
| `0x2C` READ_2 | `0xAC` | register `u24` | address `u24` @1, value 2 B @4 |
| `0x2E` READ_4 | `0xAE` | register `u24` | address `u24` @1, value 4 B @4 |
| `0x2B` WRITE_1 | `0xAB` | register `u24`, value 1 B | address `u24` @1 |
| `0x2D` WRITE_2 | `0xAD` | register `u24`, value 2 B | address `u24` @1 |
| `0x2F` WRITE_4 | `0xAF` | register `u24`, value 4 B | address `u24` @1 |
| `0x3C` CALIBRATE | `0xBC` | 10 B: date 2, time 2, 4 unused, glucose `u16` @8 | — (counts a calibration, keeps the last value and date) |
| `0x69` SAVE_BONDING | `0xE9` | — | — (accepted, nothing is bonded) |
| `0x70` GLUCOSE_LOG | `0xF0` | record `u24`, sent twice by the kit (the first counts) | 10 B: record `u24` @1, date 2 @4, time 2 @6, glucose `u16` @8; error 5 for a record outside the ring |
| `0x76` ENTER_DIAG | `0xF6` | — | — |
| `0x77` EXIT_DIAG | `0xF7` | — | — |
| `0x50` keep-alive (push only) | — | — | 3 B: `0x50` + CRC |

Dates are two packed bytes — day `b0 & 0x1f`, month `(b0 >> 5) + 8·(b1 & 1)`, year `2000 + (b1 >> 1)` — and times are two more: second `2·(b0 & 0x1f)`, minute `((b0 >> 5) & 7) + 8·(b1 & 7)`, hour `b1 >> 3`. A four-byte date+time field is date then time. Seconds are therefore even.

### Register map

`0x55` is the one-byte "true"; every other value is "off". Register addresses are `u24` arguments, and anything above `0xffff` is error 3.

| Address | Width | Access | Default | Value |
|---|---|---|---|---|
| `0x000A` | 4 | R | `"6.03"` | Software version, ASCII (a made-up E3 firmware) |
| `0x00A2` | 4 | R | `"0001"` | Software version, extension |
| `0x0137` | 1 | R | `0` | MMA features (none) |
| `0x0406` | 1 | R | — | Battery as an index into `0, 5, 10, 25, 35, 45, 55, 65, 75, 85, 95, 100 %` |
| `0x040A` | 1 | R | `0` | Calibration readiness: always ready |
| `0x0470` | 2 | R | — | Next calibration date (last calibration + 24 h, or insertion) |
| `0x0472` | 2 | R | — | Next calibration time |
| `0x0496` | 1 | R | `0x55` | One calibration per phase |
| `0x049D` | 2 | R | — | Raw signal, panel percent × 10 |
| `0x088C` | 4 | R | random | Sensor id, its first 4 bytes |
| `0x0890` | 2 | R | — | Insertion date |
| `0x0892` | 2 | R | — | Insertion time |
| `0x089C` | 1 | R | `2` | Calibration phase: daily |
| `0x08A1` | 2 | R | `0` | Calibrations in this phase (counts `0x3C`) |
| `0x08A3` | 2 | R | — | Last calibration date |
| `0x08A5` | 2 | R | — | Last calibration time |
| `0x08B2` | 2 | R/W | `300` | BLE disconnect reminder, seconds |
| `0x0902` | 1 | R/W | `0x55` | Vibrate |
| `0x0B4B` | 4 | R/W | — | App version, stored as written (the panel renders it) |
| `0x1011` | 1 | R/W | `25` | Rate-fall threshold, mg/dL per minute |
| `0x1012` | 1 | R/W | `25` | Rate-rise threshold |
| `0x1021` | 1 | R/W | `20` | Predicted-fall time, minutes |
| `0x1022` | 1 | R/W | `20` | Predicted-rise time |
| `0x1025` | 1 | R/W | `0` | Rate-fall alert on |
| `0x1026` | 1 | R/W | `0` | Rate-rise alert on |
| `0x1027` | 1 | R/W | `0` | Predicted-low alert on |
| `0x1028` | 1 | R/W | `0` | Predicted-high alert on |
| `0x1029` | 1 | R/W | `0x55` | High alert on |
| `0x1032` | 1 | R/W | `15` | Low repeat, day, minutes |
| `0x1033` | 1 | R/W | `30` | High repeat, day, minutes |
| `0x1102` | 2 | R/W | `70` | Low target, mg/dL |
| `0x1104` | 2 | R/W | `180` | High target, mg/dL |
| `0x110A` | 2 | R/W | `65` | Low alert, mg/dL |
| `0x110C` | 2 | R/W | `250` | High alert, mg/dL |
| `0x110E` | 1 | R/W | `15` | Low repeat, night, minutes (shares the day value) |
| `0x110F` | 1 | R/W | `30` | High repeat, night, minutes (shares the day value) |

A read at the wrong width for the register, a write to a read-only register, and any address not in the table are error 3. Nothing alerts: the registers hold what the app wrote and read it back.

`/cgm/status` reports the transmitter as `{"kind": 12, "e3": {…}}` when the panel selected it; the command names, `cgmGlucose` included, are in [`docs/WEB_AND_USB_API.md`](WEB_AND_USB_API.md).
