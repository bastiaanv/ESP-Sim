# Web UI, HTTP API & USB Serial/JTAG Protocol

`ESP-Sim-RS` exposes the existing HTTP web panel and JSON API as its primary interface, plus an optional feature-gated (`usb-control`) JSON-Lines bridge over USB Serial/JTAG. Both transports share a single command router (`espsim-protocol` + `firmware/src/router.rs`).

---

## Web Pages

All HTML pages are assembled from modular per-device partials in `firmware/web/` (including only compiled-in pumps and CGMs), minified, and gzip-compressed at build time by `firmware/build.rs`, then served with `ETag` (derived from `app_elf_sha256`) and `304 Not Modified` on matching `If-None-Match`. `/` and `/pump` also fetch `GET /capabilities` on load as a runtime guard.

| Page | Description | Aliases |
|---|---|---|
| `/` | Home overview (active pump & CGM status, firmware info, pod comms counters) | |
| `/cgm` | CGM selector, sensor configuration (G6, G7, CareSens Air), glucose source | `/g7` → `/cgm` |
| `/pump` | Pump selector and Omnipod / YpsoPump / Medtrum / Tandem / Dana-i controls | `/pod`, `/medtrum` → `/pump` |
| `/settings` | Wi-Fi, clock, memory/PSRAM, firmware version, and reboot | |
| `/setup` | Captive portal Wi-Fi setup or dismiss sheet | |

---

## HTTP JSON API

| Endpoint | Method | Purpose |
|---|---|---|
| `/capabilities` | `GET` | Compiled-in chip, pumps, CGMs, `virtual_person`, `display`, `usb_control`, `air_replay`, `firmware_version` |
| `/status`, `/command` | `GET`, `POST` | Omnipod DASH / O5 status and commands (`changeReservoir`, `setActiveTime`, `setAlerts`, `setFault`, `crashNextCommand`, `resetPod`) |
| `/ypso` | `GET`, `POST` | YpsoPump status/commands and `pumpSelect` switcher |
| `/patch`, `/patch/log` | `GET`, `POST` | Medtrum Nano status/commands and record log (`?before=N&max=M`) |
| `/tandem` | `GET`, `POST` | Tandem Mobi status and commands (`tandemPairingCode`, `tandemPairingState`, `tandemForget`, `tandemNew`, `tandemReservoir`, `tandemBattery`, `tandemBasalCycle`, `tandemRaise`, `tandemCartridgeInsert`, `tandemFillButton`) |
| `/dana` | `GET`, `POST` | Sooil Dana-i status and commands (`danaSuspend`, `danaRefill`, `danaPrime`, `danaSetReservoir`, `danaSetBattery`, `danaAlarm`, `danaClearAlarm`, `danaSetClockOffset`, `danaSetLimits`, `danaForgetBonds`, `danaReset`, `danaNewPump`) |
| `/cgm/status`, `/cgm/command` | `GET`, `POST` | Dexcom G6/G7, virtual person, CareSens Air and Eversense E3 status/commands (also aliased at `/g7/*`) |
| `/settings/status` | `GET` | Wi-Fi/AP state, IP, clock, TZ, firmware metadata, active pump, internal SRAM & PSRAM stats |
| `/settings/wifi`, `/wifi` | `POST` | Save `{"ssid": "...", "password": "..."}` (empty clears) and reboot |
| `/settings/forget` | `POST` | Clear saved Wi-Fi credentials and reboot |
| `/settings/reboot` | `POST` | Flush Medtrum and Dana-i state and reboot |
| `/settings/pump` | `POST` | Same as `POST /ypso` (including `pumpSelect`) |
| `/device/settings` | `GET`, `POST` | Declarative runtime settings schema + current values for the active device, and atomic single/batch updates |
| `/identify` | `POST` | Blink onboard LED (and OLED `ID #N` banner) to visually identify the board (`blinks`, `duration_s`, `color`, `brightness`) |
| `/tz` | `GET`, `POST` | Read or update POSIX `TZ` string (stored in NVS; YpsoPump clock follows) |
| `/ypsohistory` | `GET` | YpsoPump event log (newest first, plain text) |
| `/log` | `GET` | Circular RAM log (`?since=N`; `X-Log-Next` header gives next offset) |
| `/ota` | `POST` | Upload raw `.bin` firmware image to inactive OTA slot (auto-rolls back if not up for 60 s) |

### Over-the-air updates & remote log

Once the board is on a trusted network:

```bash
# Read board log
curl -sS "http://<board-ip>/log?since=0"

# Upload firmware image (must be the raw .bin produced by espflash save-image)
espflash save-image --chip esp32s3 \
  firmware/target/xtensa-esp32s3-espidf/release/espsim-firmware \
  /tmp/espsim-s3.bin
curl -X POST --data-binary @/tmp/espsim-s3.bin "http://<board-ip>/ota"
```

You can also use `cargo run -p espsim-config -- ota <board-ip>` or `tools/remote.sh`.

> Anyone on the same network can read `/log` and upload `/ota`; keep the board on a trusted network.

---

## Captive Portal & Wi-Fi Fallback

- **No saved Wi-Fi** → starts SoftAP `ESP-Sim-Pod-XXXX` (password `esp-sim-pod`, configurable via `ESPSIM_AP_PASSWORD`) at `http://192.168.4.1/`.
- **Saved network unreachable for 60 s** (`ESPSIM_WIFI_JOIN_TIMEOUT`) → falls back to SoftAP and retries the saved network every 2 minutes (for up to 20 s) when no clients are attached to the AP.
- **Captive DNS** (UDP port 53) runs while SoftAP is active and answers every `A` query with `192.168.4.1`.
- **OS probes** (handled by `crates/espsim-core/src/portal.rs`, wildcard `/*` registered last):
  - Before dismissal: Apple `/hotspot-detect.html` serves `/setup`; Android `/generate_204`/`/gen_204`, Windows `/connecttest.txt`/`/ncsi.txt`, `/fwlink`, and `/` redirect (`302`) to `/setup`.
  - Dismissal (`POST /setup/dismiss` or valid `POST /setup/wifi`) sets `setup=done; Path=/; Max-Age=604800`.
  - After dismissal or STA join: OS probes get their expected success responses (`Success`, `204`, `Microsoft Connect Test`, `Microsoft NCSI`), `/` serves the panel, and unknown paths return `404`.

---

## USB Serial/JTAG JSON-Lines (`usb-control`)

When built with `--features usb-control` (enabled by default), the board speaks newline-delimited JSON over its built-in USB Serial/JTAG port (`115200 8N1`). Normal log output stays plain text until a host sends `hello`, after which log lines are wrapped as `{"ev":"log","line":"..."}`.

### Example session

```json
{"id":1,"cmd":"hello"}
{"id":2,"cmd":"capabilities"}
{"id":3,"cmd":"wifi.set","params":{"ssid":"MyNetwork","password":"MyPassword"}}
{"id":4,"cmd":"settings.status"}
```

Each request echoes its `id`:

```json
{"id":2,"ok":true,"data":{"chip":"esp32-s3","pumps":["dash","omnipod5","ypsopump","medtrum","tandem","dana"],"cgms":["dexcom","caresens-air"],"virtual_person":true,"display":false,"usb_control":true,"air_replay":false,"firmware_version":"0.1.0"}}
```

### Supported USB commands

`hello`, `capabilities`, `status` / `pod.status`, `pod.command`, `ypso.status`, `ypso.command`, `patch.status`, `patch.command`, `patch.log`, `tandem.status`, `tandem.command`, `dana.status`, `dana.command`, `cgm.status`, `cgm.command`, `settings.status`, `settings.wifi` / `wifi.set`, `settings.forget` / `forget`, `settings.reboot` / `reboot`, `settings.pump`, `device.settings.get`, `device.settings.set`, `board.identify`, `tz.get`, `tz.set`, `log`.

### Transport Notes for Scripts & Agents

- **USB Serial/JTAG (`115200 8N1`):** send `{"id":1,"cmd":"hello"}\n` first to verify connectivity, `capabilities.pumps`, and the exact `commands` list. Once `hello` is received, firmware log lines are wrapped as unsolicited `{"ev":"log","line":"..."}` JSON events interleaved with replies — **always match replies by `"id"`**.
- **Reboots & USB re-enumeration:** `settings.pump`, `settings.reboot`, `settings.wifi`, and `settings.forget` trigger an `esp_restart()` after ~1 s. The USB Serial/JTAG port drops and re-enumerates; wait ~4–5 s and retry opening the port.
- **HTTP limits & encoding:** `POST` command bodies are capped at `512` bytes (`2048` bytes for `POST /device/settings`; streaming upload for `POST /ota`). HTML pages are gzip-compressed (`curl --compressed`). Prefer `GET /capabilities` over hardcoding compiled devices.
- **Extensibility:** additional simulators compiled into newer builds advertise themselves dynamically in `capabilities.pumps` and `hello.commands`.

### Minimal Python USB JSON-Lines Client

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
    ser.write((json.dumps(msg) + "\n").encode("utf-8"))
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

### Command Payload Reference

All HTTP `POST` routes and USB `*.command` calls accept the JSON object below (on USB, pass it as `"params"`).

- **Board identification** (`POST /identify` or USB `board.identify`):
  - `{"blinks": 1..=10, "duration_s": 1..=60, "color": "#00B4FF", "brightness": 1..=100}` (`duration_s` defaults to `15`, `brightness` defaults to `15`, `color` defaults to the index palette or accepts `#RRGGBB` / `cyan` / `green` / `magenta` / `amber` / `red` / `blue` / `white`).
  - `{"blinks": 0}` stops blinking immediately and turns the LED off.
  - On ESP32-S3 with `ESPSIM_LED_TYPE=auto`, pulses XIAO ESP32-S3 active-low GPIO 21 and DevKitC-1 WS2812 GPIO 48 & 38 (RMT). On ESP32-C3, pulses active-low GPIO 8. Boards with `display` also show `ID #N` on OLED line 1 while active.
- **Declarative Device Settings** (`GET`/`POST /device/settings` or USB `device.settings.get`/`device.settings.set`):
  - `GET` returns `{"device":"<slug>","settings":[...]}`. When `No pump` is active, `"device":"none"` and `"settings":[]` are returned. All compiled pumps expose declarative settings:
    - **Omnipod DASH / O5** (`"pod"`): `reservoir`, `active_minutes`, `alerts`, `fault`, `crash_next`.
    - **YpsoPump** (`"ypso"`): `reservoir`, `battery`, `suspended`, `open_pairing`, `basal_profile`.
    - **Medtrum Nano** (`"medtrum"`): `serial`, `model`, `reservoir`, `state`.
    - **Tandem Mobi** (`"tandem"`): `pairing_code`, `pairing_state`, `reservoir`, `battery`, `basal_cycle`.
    - **Sooil Dana-i** (`"dana"`): `serial`, `pairing_code`, `reservoir`, `battery`, `suspended`, `clock_offset_min`, `max_bolus`, `max_daily`, `max_basal`, `basal_profile`, `basal_rates`.
  - Each setting entry includes `key`, `label`, `group`, `type` (`"bool"`, `"int"`, `"float"`, `"text"`, or `"enum"`), type-specific bounds (`min`/`max`/`step`/`unit`, `max_len`/`placeholder`, or `options`), `requires_reboot`, `description`, and current `value`.
  - `POST` accepts either a single update `{"key":"clock_offset_min","value":-5}` or a batch `{"values":{"battery":90,"clock_offset_min":0}}`. All values are validated before applying. Changing a setting with `"requires_reboot": true` (e.g. Dana-i `serial` or `pairing_code`) forgets the device's Bluetooth bonds, schedules a restart, and returns `"restarting": true`.
- **Pump switching** (`POST /settings/pump` or USB `settings.pump`):
  - `{"command":"pumpSelect","pump":0,"podType":0|1}` (Omnipod DASH = `0`, Omnipod 5 = `1`)
  - `{"command":"pumpSelect","pump":1,"fw":0..4,"fresh":false}` (YpsoPump)
  - `{"command":"pumpSelect","pump":2}` (Medtrum Nano)
  - `{"command":"pumpSelect","pump":3}` (Tandem Mobi)
  - `{"command":"pumpSelect","pump":4}` (Sooil Dana-i)
  - `{"command":"pumpSelect","pump":255}` (No pump)
- **Omnipod** (`POST /command` / `pod.command`):
  - `changeReservoir`: `{"command":"changeReservoir","value":0..200}`
  - `setActiveTime`: `{"command":"setActiveTime","value":<minutes>}`
  - `setAlerts`: `{"command":"setAlerts","value":<bitmask>}`
  - `setFault`: `{"command":"setFault","value":<code|0>}` (`0` clears)
  - `crashNextCommand`: `{"command":"crashNextCommand","beforeProcessing":true|false}`
  - `setPodType`: `{"command":"setPodType","value":0|1}`
  - `resetPod`: `{"command":"resetPod"}`
- **YpsoPump** (`POST /ypso` / `ypso.command`):
  - `ypsoReservoir`: `{"command":"ypsoReservoir","hundredths":-1..30000}` (`-1` = no cartridge)
  - `ypsoCartridge` / `ypsoPrimeLine` / `ypsoFillCannula`: `{"command":"...","hundredths":1..30000}`
  - `ypsoBattery`: `{"command":"ypsoBattery","level":0..6}` (`0..5` = 0–100%, `6` = invalid)
  - `ypsoSuspend`: `{"command":"ypsoSuspend","on":true|false}`
  - `ypsoOpen`: `{"command":"ypsoOpen","on":true|false}`
  - `ypsoReboot`: `{"command":"ypsoReboot"}`
  - `ypsoForgetBonds`: `{"command":"ypsoForgetBonds"}`
- **Medtrum Nano** (`POST /patch` / `patch.command`):
  - `medtrumSetSerial`: `{"command":"medtrumSetSerial","sn":"4A12D828"}` (8 hex digits)
  - `medtrumNewSerial`: `{"command":"medtrumNewSerial"}`
  - `medtrumSetModel`: `{"command":"medtrumSetModel","units":200|300}`
  - `medtrumSetReservoir`: `{"command":"medtrumSetReservoir","units":0..300}`
  - `medtrumSetState`: `{"command":"medtrumSetState","state":0..255}`
  - `medtrumSetFault`: `{"command":"medtrumSetFault","state":0..255}`
  - `medtrumCrash`: `{"command":"medtrumCrash"}`
  - `medtrumReset`: `{"command":"medtrumReset"}`
- **Tandem Mobi** (`POST /tandem` / `tandem.command`):
  - `tandemPairingCode`: `{"command":"tandemPairingCode","code":"123456"}`
  - `tandemPairingState`: `{"command":"tandemPairingState","state":0..3}`
  - `tandemForget`: `{"command":"tandemForget"}`
  - `tandemNew`: `{"command":"tandemNew"}`
  - `tandemReservoir`: `{"command":"tandemReservoir","units":0..300}`
  - `tandemBattery`: `{"command":"tandemBattery","percent":0..100}`
  - `tandemBasalCycle`: `{"command":"tandemBasalCycle","on":true|false}`
  - `tandemRaise`: `{"command":"tandemRaise","category":1..5,"bit":0..63,"fault":0}`
  - `tandemCartridgeInsert`: `{"command":"tandemCartridgeInsert","units":<float>}`
  - `tandemFillButton`: `{"command":"tandemFillButton","down":true|false}`
- **Sooil Dana-i** (`POST /dana` / `dana.command`):
  - `danaSuspend`: `{"command":"danaSuspend","on":true|false}`
  - `danaRefill`: `{"command":"danaRefill","units":0..300}` (clears `primed` until tube primed)
  - `danaPrime`: `{"command":"danaPrime","units":0..20,"cannula":true|false}` (tube prime `>= 4 U` sets `primed`)
  - `danaSetReservoir`: `{"command":"danaSetReservoir","units":0..300}`
  - `danaSetBattery`: `{"command":"danaSetBattery","percent":0..100}`
  - `danaAlarm`: `{"command":"danaAlarm","code":1..255}`
  - `danaClearAlarm`: `{"command":"danaClearAlarm"}`
  - `danaSetClockOffset`: `{"command":"danaSetClockOffset","minutes":-1440..1440}` (or `"seconds":-86400..86400`; shifts pump clock relative to board time without a time-change event)
  - `danaSetLimits`: `{"command":"danaSetLimits","maxBolus":0..80,"maxDaily":0..300,"maxBasal":0..30}`
  - `danaForgetBonds`: `{"command":"danaForgetBonds"}`
  - `danaReset`: `{"command":"danaReset"}` (keeps advertised name and pairing code)
  - `danaNewPump`: `{"command":"danaNewPump"}` (new name/code, forgets bonds, restarts)
- **CGM & CareSens Air** (`POST /cgm/command` / `cgm.command`):
  - `cgmNew`: `{"command":"cgmNew","kind":0|6|7|10|12}` (optional `id` for G6, `serial`/`pin`/`replay`/`ahead` for Air, `serial` — 4 to 7 digits — for the Eversense E3)
  - `cgmGlucose`: `{"command":"cgmGlucose","glucose":40..400,"trend":-50..50}`
  - `cgmState`: `{"command":"cgmState","state":0..255}`
  - `cgmSignalLoss`: `{"command":"cgmSignalLoss","on":true|false}`
  - `cgmPattern`: `{"command":"cgmPattern","pattern":0|1,"source":0|1,"isf":0..400,"icr":0..100,"basalNeed":0..500}`
  - `cgmEat`: `{"command":"cgmEat","grams":1..200}`
  - `cgmExercise`: `{"command":"cgmExercise","minutes":5..240}`
  - `cgmAnubis`: `{"command":"cgmAnubis","on":true|false}`
  - `cgmBattery`: `{"command":"cgmBattery","level":0..2}`
  - `cgmForceAdvertise`, `cgmStopAdvertise`, `cgmForceReading`, `cgmSkipWarmup`
  - CareSens Air: `airPin` (`pin`), `airRules` (`deviceChanges`, `maxConns`, `refusePrevious`, `sameRepairCounts`), `airBehaviour` (`sw` 13..15, `handshakeResult` 0..3, `acceptStart`, `acceptTime`, `pushHeld`), `airSwitches` (`gap`, `crcError`, `ended`), `airKey` (`key` — 32 chars or 64 hex, empty clears), `airNoValue` (`on`: records go out with a device error), `airHangUp` (`on`), `airBurst` (`on`), `airForgetBond` (`resetChanges`), `airReset`.

### Eversense E3 control surface

The E3 answers the CGM commands through `POST /cgm/command` (HTTP) and `cgm.command` (serial console). It runs beside the Dexcom/Air state machine: `cgmNew` with `kind:12` selects it, and from then on the shared commands below go to it instead of the Dexcom/Air CGM.

While the E3 is on, `GET /cgm/status` (and USB `cgm.status`) answers `{"kind":12,"e3":{...}}` with:

| Key | Meaning |
|---|---|
| `model` | `"E3"` |
| `serial`, `name` | the transmitter serial and the advertised name (`D<serial>`) |
| `connected`, `notify`, `mtu`, `advertising` | link state of the E3's own advertising set |
| `requests`, `lastCommand` | request writes the radio has handed over since boot, and the last one by name (`ping`, `setDateTime`, `currentGlucose`, `glucoseRange`, `alertsStatus`, `bgRange`, `getDateTime`, `read1`/`write1`, `read2`/`write2`, `read4`/`write4`, `calibrate`, `saveBonding`, `glucoseLog`, `enterDiag`/`exitDiag`) |
| `stored`, `firstRecord`, `lastRecord`, `lastRecordT` | readings kept (12 h of five-minute readings) and the first/last record number and transmitter time |
| `battery`, `signal` | percent |
| `clockOffset` | the transmitter clock's offset from the board's |
| `appVersion`, `calibrations`, `lastCalibration`, `lastCalibrationT` | as the app wrote them: `"a.b.c.d"` (`"0.0.0.0"` until the app sends one), the calibration count, and the last calibration's value and transmitter time |
| `activated`, `glucose`, `trend` | session start, the last reading, and the configured wave amplitude (tenths of mg/dL per minute) |

A record or calibration that does not exist yet reads `0`. While the E3 is off, `GET /cgm/status` answers `{"kind":0}`.

The E3's own commands:

- `cgmNew`: `{"command":"cgmNew","kind":12,"serial":"9001234"}` starts a new transmitter (`serial` optional, 4 to 7 digits); `kind` `0|6|7|10` puts it away.
- `e3On`: `{"command":"e3On","on":true|false}` — the firmware switch: `false` withdraws the advertising set and drops a live link, `true` brings the stored transmitter back.
- `e3Battery`: `{"command":"e3Battery","percent":0..100}`
- `e3Signal`: `{"command":"e3Signal","percent":0..100}`
- `cgmGlucose`: `{"command":"cgmGlucose","glucose":40..400,"trend":-50..50}` — the readings centre on this value
- `cgmSignalLoss`: `{"command":"cgmSignalLoss","on":true|false}` — keeps the readings coming, silences the radio
- `cgmForceReading`: `{"command":"cgmForceReading"}` — one extra reading now, random glucose

`e3On`, `e3Battery` and `e3Signal` answer `the Eversense E3 is not running` when it is off; `cgmGlucose`, `cgmSignalLoss` and `cgmForceReading` go to the Dexcom/Air CGM in that case.

