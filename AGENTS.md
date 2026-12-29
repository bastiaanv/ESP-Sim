# AGENTS.md

Instructions for coding agents working in **ESP-Sim** (`rust-port`).

> **Test equipment only.** Simulated pumps deliver no insulin and simulated CGMs report synthetic readings. Never use this project (or an app paired to it) for therapy, and never connect a phone controlling a real pump to a simulated CGM.

## Guardrails

- Never commit real pump/CGM serial numbers, pairing keys, vendor keys, or bench captures. Use synthetic values only (e.g., `SIM00000AA`, `ZZSIM0012345`).
- Commit messages follow `type(scope): message` with **no** co-author or attribution trailers.
- Keep `firmware/Cargo.lock` in sync whenever `firmware/Cargo.toml` changes (CI builds with `--locked`).
- Whenever you modify the control protocol (`crates/espsim-protocol`), runtime device settings (`crates/espsim-core/src/settings.rs`, `/device/settings`), or compile-time build constants (`crates/espsim-core/src/build_consts.rs`, `firmware/build.rs`, `espsim-config`), update [`docs/PROTOCOL.md`](docs/PROTOCOL.md) and [`docs/WEB_AND_USB_API.md`](docs/WEB_AND_USB_API.md) (and [`.agents/skills/espsim-control/SKILL.md`](.agents/skills/espsim-control/SKILL.md) if USB/HTTP commands or transport rules change) in the same change.

## Repository Layout & Checks

`firmware/` is excluded from the root Cargo workspace so host tests run without ESP-IDF. Run checks across **both**:

```bash
cargo fmt --all --check
(cd firmware && cargo fmt --check)
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

Key directories:
- `crates/espsim-{core,crypto,protocol,dashpod,ypso,medtrum,tandem,dana,cgm}` — pure `#![no_std]` device cores and helpers
- `firmware/` — ESP-IDF v5.5 target binary (NimBLE FFI, HTTP server, NVS, OTA, OLED, USB Serial/JTAG bridge)
- `tools/espsim-config/` — TUI + CLI configurator, budget estimator, and Cargo feature generator

## Installing Prerequisites (Non-Interactive)

1. **ESP Rust toolchain** (used for **both** ESP32-S3 and ESP32-C3; avoid newer nightly `rustc` which breaks `libc` in `std`):
   ```bash
   cargo install espup
   espup install
   ```
2. **Linker wrapper & flasher CLIs**:
   ```bash
   cargo install ldproxy espflash
   ```
   `ldproxy` must be the Rust `esp-rs` linker CLI binary — not any unrelated Docker container of the same name.
3. **Python 3.12 or 3.13** for ESP-IDF v5.5 (3.14+/3.15 are unsupported):
   ```bash
   uv python install 3.13
   # Ensure that bin/ directory (containing python3 -> python3.13) is first on PATH
   ```
4. **Linux only:** add `/etc/udev/rules.d/70-espressif.rules` for `/dev/ttyACM*` access (see `docs/HARDWARE.md`).

## Configuring & Building Without the TUI

Do **not** launch the interactive `espsim-config` TUI from an agent session. Use its CLI subcommands:

```bash
cargo run -p espsim-config -- configure \
  --chip esp32s3 --pumps dash,o5,ypso,medtrum,tandem,dana --cgms dexcom,person,air --output espsim.toml
cargo run -p espsim-config -- list-constants
cargo run -p espsim-config -- validate espsim.toml
cargo run -p espsim-config -- print-features espsim.toml --json
```

Use `--const KEY=VALUE` on `configure` to override any compile-time `ESPSIM_*` constant by dotted key or env var name (see [`docs/PROTOCOL.md`](docs/PROTOCOL.md)).

Build the firmware from `firmware/` using `cargo +esp`:

```bash
# If ~/export-esp.sh exists, source it for ESP32-S3. Otherwise set:
export PATH="<python3.13-bin>:<esp-toolchain>/xtensa-esp-elf/*/xtensa-esp-elf/bin:$HOME/.cargo/bin:$PATH"
export LIBCLANG_PATH="<esp-toolchain>/xtensa-esp32-elf-clang/*/esp-clang/lib"

cd firmware
# ESP32-S3 (default all-in, 8 MB+ flash)
MCU=esp32s3 ESP_IDF_SDKCONFIG_DEFAULTS="$PWD/sdkconfig.defaults;$PWD/sdkconfig.defaults.esp32s3" \
  cargo +esp build --release --locked --target xtensa-esp32s3-espidf

# ESP32-C3 (4 MB flash — pass feature flags from espsim-config)
MCU=esp32c3 ESP_IDF_SDKCONFIG_DEFAULTS="$PWD/sdkconfig.defaults;$PWD/sdkconfig.defaults.esp32c3" \
  cargo +esp build --release --locked --target riscv32imc-esp-espidf \
  --no-default-features --features esp32c3,pump-dash,pump-o5,cgm-dexcom,cgm-person,display,usb-control
```

## Flashing & Hardware Workflow

### 1. Detect the connected board
```bash
espflash list-ports
```
Built-in Espressif USB Serial/JTAG uses VID:PID `303A:1001` (`/dev/cu.usbmodem*` on macOS, `/dev/ttyACM*` on Linux).

### 2. Back up flash before the first write (mandatory)
Save outside the repo (e.g., `~/backups/`). ESP-IDF's bundled `esptool.py` lives under `firmware/.embuild/espressif/python_env/*/bin/`:

```bash
PY=firmware/.embuild/espressif/python_env/*/bin/python
ESPTOOL=firmware/.embuild/espressif/python_env/*/bin/esptool.py

$PY $ESPTOOL --chip esp32s3 --port <PORT> -b 921600 --before usb_reset --after no_reset \
  read_flash 0x0 0x1000000 ~/backups/esp32s3-backup.bin   # 0x400000 for 4 MB, 0x800000 for 8 MB
shasum -a 256 ~/backups/esp32s3-backup.bin
```
Confirm the backup file matches the exact flash size and that the partition table at `0x8000` has `nvs` at `0x9000` (`0x6000` bytes) before overwriting anything.

### 3. Flash while preserving NVS
- **Standard (`espflash`):**
  ```bash
  espflash flash --port <PORT> --partition-table firmware/partitions.csv \
    firmware/target/xtensa-esp32s3-espidf/release/espsim-firmware
  ```
  (Use `firmware/partitions_4mb.csv` for 4 MB ESP32-C3 boards.)
- **Fallback with `esptool.py`** (reliable on macOS if `espflash` reports serial `Device error` / EIO):
  ```bash
  espflash partition-table --to-binary firmware/partitions.csv -o /tmp/espsim-pt.bin
  espflash save-image --chip esp32s3 --flash-size 16mb --partition-table firmware/partitions.csv \
    firmware/target/xtensa-esp32s3-espidf/release/espsim-firmware /tmp/espsim-app.bin

  # Erase otadata (0x10000, 0x2000) so bootloader boots ota_0 without touching nvs (0x9000)
  $PY $ESPTOOL --chip esp32s3 --port <PORT> -b 921600 --before no_reset --after no_reset erase_region 0x10000 0x2000
  $PY $ESPTOOL --chip esp32s3 --port <PORT> -b 921600 --before no_reset --after hard_reset \
    write_flash --flash_mode dio --flash_freq 80m --flash_size 16MB \
    0x0 firmware/target/xtensa-esp32s3-espidf/release/build/esp-idf-sys-*/out/build/bootloader/bootloader.bin \
    0x8000 /tmp/espsim-pt.bin \
    0x20000 /tmp/espsim-app.bin
  ```
- **Over Wi-Fi (OTA):** `POST http://<board-ip>/ota` with the raw `.bin` from `espflash save-image` (60 s automatic rollback).

### 4. Bootloader mode & reset recovery
- Use `--before usb_reset` on USB Serial/JTAG boards.
- If connecting times out with `No serial data received`, ask the user to hold **BOOT**, tap **RST**, release **BOOT** (or replug USB).
- If the board stays stuck in `boot:0x0 (DOWNLOAD(USB/UART0))` after flashing, kick it into the app:
  ```bash
  $PY $ESPTOOL --chip esp32s3 --port <PORT> --before no_reset --after watchdog_reset chip_id
  ```

## Where to Read Next

- **Control protocol, declarative runtime settings, and compile-time build constants:** read [`docs/PROTOCOL.md`](docs/PROTOCOL.md) (update it whenever changing protocol routes, settings, or `ESPSIM_*` constants).
- **USB Serial/JTAG & HTTP control API:** read [`docs/WEB_AND_USB_API.md`](docs/WEB_AND_USB_API.md) before driving a board over serial or HTTP.
- **Cross-repo agent skill:** [`.agents/skills/espsim-control/SKILL.md`](.agents/skills/espsim-control/SKILL.md) (for driving an ESP-Sim board from other repos).
- **Device protocols & unverified behaviors:** [`docs/DEVICES.md`](docs/DEVICES.md).
- **Hardware, OLED, memory, and 1-BLE-link-per-phone limit:** [`docs/HARDWARE.md`](docs/HARDWARE.md).
- **Port architecture & binary sizes:** [`docs/RUST_PORT.md`](docs/RUST_PORT.md).
