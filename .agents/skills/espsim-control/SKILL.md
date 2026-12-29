---
name: espsim-control
description: Control, configure, flash, and inspect an ESP-Sim board over USB Serial/JTAG (JSON-Lines) or HTTP when testing insulin pump or CGM drivers. Use when interacting with a connected ESP32-S3 or ESP32-C3 running ESP-Sim firmware.
---

# ESP-Sim Control Skill

Use this skill to discover, drive, inspect, or flash a connected ESP-Sim board (ESP32-S3 or ESP32-C3) without launching the interactive TUI.

> **Test equipment only.** Simulated pumps deliver no insulin and simulated CGMs report synthetic readings. Never connect a phone controlling a real pump to a simulated CGM.

## 1. Discover the Board & Capabilities

- **USB Serial/JTAG (`115200 8N1`):** run `cargo run -p espsim-config -- detect --probe --identify` (probes all connected boards non-invasively as `ESP-Sim` vs `Unflashed` and blinks LEDs) or `espflash list-ports` and look for Espressif VID:PID `303A:1001` (`/dev/cu.usbmodem*` on macOS, `/dev/ttyACM*` on Linux).
- **HTTP:** use the board's LAN IP (printed on serial at boot) or `http://192.168.4.1` when the board is in SoftAP mode.
- **Always query capabilities first:**
  - USB: send `{"id":1,"cmd":"hello"}\n` — returns `capabilities` (`chip`, `pumps`, `cgms`, `virtual_person`, `display`, `usb_control`, `air_replay`, `firmware_version`) and the exact `commands` list.
  - HTTP: `GET /capabilities` and `GET /settings/status` (active `pump`, `ip`, `clock`, `memory`).

Do not assume a specific pump is compiled in — check `capabilities.pumps` and `commands`.

## 2. Drive the Board

### Over USB Serial/JTAG (JSON-Lines)
- One JSON object per line ending in `\n`.
- After `hello`, firmware logs arrive as unsolicited `{"ev":"log","line":"..."}` lines interleaved with command replies. **Always match replies by `"id"`.**
- Commands that restart the board (`settings.pump`, `settings.reboot`, `settings.wifi`, `settings.forget`) drop USB briefly while the chip re-enumerates. Wait ~4–5 s and retry opening the port.

```python
import json, time, serial

def open_port(port, timeout=15):
    end = time.time() + timeout
    while time.time() < end:
        try:
            return serial.Serial(port, 115200, timeout=0.3)
        except Exception:
            time.sleep(0.3)
    raise RuntimeError(f"Could not open {port}")

def rpc(ser, req_id, cmd, params=None, timeout=6.0):
    msg = {"id": req_id, "cmd": cmd}
    if params is not None:
        msg["params"] = params
    ser.write((json.dumps(msg) + "\n").encode())
    ser.flush()
    end = time.time() + timeout
    while time.time() < end:
        line = ser.readline().decode("utf-8", "replace").strip()
        if line.startswith("{"):
            obj = json.loads(line)
            if obj.get("id") == req_id:
                return obj
    raise TimeoutError(f"No reply for id={req_id} cmd={cmd}")
```

### Over HTTP
- Send `Content-Type: application/json` for `POST` commands (body limit: 512 bytes, except `POST /ota`).
- HTML pages (`/`, `/pump`, `/cgm`, `/settings`) are gzipped (`curl --compressed`).
- Stream logs with `GET /log?since=<offset>` (read `X-Log-Next` response header for the next offset).

### Command Naming
- Switch active pump: `settings.pump` / `POST /settings/pump` with `{"command":"pumpSelect","pump":<id>, ...}`.
- Read/control devices via `<dev>.status` / `<dev>.command` (USB) or `GET`/`POST` HTTP routes (`pod`, `ypso`, `patch`, `tandem`, `dana`, `cgm`, or any additional pump reported in `hello.commands`).
- Declarative runtime settings: `device.settings.get` / `device.settings.set` (`GET`/`POST /device/settings`; 2048 B HTTP POST body cap).
- Identify a board visually: `board.identify` / `POST /identify` with `{"blinks": 1..=10, "color": "#00B4FF", "duration_s": 15}` (`blinks: 0` stops).
- See `docs/PROTOCOL.md` and `docs/WEB_AND_USB_API.md` in the ESP-Sim repository for full payload shapes and ranges.

## 3. BLE Coexistence Constraint

One board shares a single ESP32 radio between pump (adv set 0) and CGM (adv set 1). The controller accepts **one BLE link per phone** across both sets: disconnect and wait for the disconnect callback before connecting to the other device, or use two boards.

## 4. Build & Flash Non-Interactively

- **Configure without TUI:** `cargo run -p espsim-config -- configure --chip <esp32s3|esp32c3> --pumps <list> --cgms <list> --output espsim.toml`
- **Build prerequisites:** `espup` (`cargo +esp`), Rust `ldproxy` + `espflash` CLIs (`cargo install ldproxy espflash` — not any Docker container named `ldproxy`), and Python 3.12 or 3.13 (not 3.14+).
- **Backup first:** before writing to flash, save a full backup outside any repo using ESP-IDF's bundled `esptool.py` (`read_flash 0x0 <size> <file>`) and verify the partition table at `0x8000` keeps `nvs` at `0x9000` (`0x6000` bytes).
- **Preserve NVS when flashing:** use `espflash flash --partition-table firmware/partitions.csv ...` (or `partitions_4mb.csv` on C3). If `espflash` hits a serial error on macOS, write bootloader (`0x0`), partition table (`0x8000`), and app (`0x20000`) with `esptool.py -b 921600` after erasing `otadata` (`0x10000`, `0x2000`).
- **Bootloader & reset recovery:**
  - Use `--before usb_reset` for USB Serial/JTAG boards.
  - On `No serial data received`, ask the user to hold **BOOT**, tap **RST**, and release **BOOT**.
  - If the board stays in `boot:0x0 (DOWNLOAD(USB/UART0))` after flashing, run `esptool.py --before no_reset --after watchdog_reset chip_id`.
- **Wi-Fi OTA:** `POST http://<board-ip>/ota` with the raw `.bin` from `espflash save-image` (60 s auto-rollback).
