# Hardware & BLE Coexistence Notes

## Supported Boards

### ESP32-S3 (Recommended — All-in)
- **Flash:** 8 MB or larger (`firmware/partitions.csv`: two 3 MB OTA app slots).
- **RAM:** 512 KB internal SRAM; optional 8 MB octal PSRAM (`sdkconfig.defaults.esp32s3`, `CONFIG_SPIRAM_IGNORE_NOTFOUND=y`).
- **Build:** runs all 6 pumps, both CGMs, virtual person, and USB control comfortably at **~55%** of an OTA slot (`1,735,088 / 3,145,728 B`).
- **Console:** built-in USB Serial/JTAG (`CONFIG_ESP_CONSOLE_USB_SERIAL_JTAG=y`).

### ESP32-C3 (Compact — Feature-Selected)
- **Flash:** 4 MB (`firmware/partitions_4mb.csv`: two 1.94 MB / `2,031,616 B` OTA app slots).
- **RAM:** 400 KB internal SRAM, no PSRAM. `firmware/sdkconfig.defaults.esp32c3` places Wi-Fi, BT controller, FreeRTOS, and heap code in flash (not IRAM) and reduces static RX buffers from 10 to 6 so Wi-Fi and BLE run together.
- **Log & history defaults:** 16 KB RAM log (`ESPSIM_LOG_KB=16`), 256 Tandem history entries (`ESPSIM_TANDEM_HISTORY=256`), 256 Medtrum log records.
- **Feature selection:** use `espsim-config` to pick the pumps and CGMs that fit your flash/SRAM budget.

### Optional 0.42" SSD1306 OLED (`display` feature)
Many ESP32-C3 boards include a 72×40 SSD1306 OLED on I2C at `0x3C` (default GPIO5 SDA / GPIO6 SCL, overridable with `ESPSIM_DISPLAY_SDA` / `ESPSIM_DISPLAY_SCL`). It is enabled by default in C3 presets and optional on S3. If no panel responds at `0x3C`/`0x3D`, boot continues normally.

Display layout (long text scrolls):
- **Line 1:** Wi-Fi SSID and IP address (3 s each)
- **Line 2:** active simulators (e.g. `DASH+G7`)
- **Lines 3–4:** each simulator in turn (3 s each) — name, `conn`/`adv` (or pairing code: G6 transmitter ID, G7 suffix after `DXCM`, CareSens Air 6-digit PIN, Dana-i 6-digit pairing code), and state (`unpaired`, `120.50U left`, `142 mg/dL`, YpsoPump `PIN`)

---

## Linux USB Serial/JTAG Permissions

If `espflash` reports `Permission denied` on `/dev/ttyACM0`, install a udev rule that sorts **before** `73-seat-late.rules` so `TAG+="uaccess"` applies immediately:

```bash
echo 'SUBSYSTEM=="tty", ATTRS{idVendor}=="303a", MODE="0660", TAG+="uaccess"' \
  | sudo tee /etc/udev/rules.d/70-espressif.rules \
  && sudo udevadm control --reload-rules \
  && sudo udevadm trigger /dev/ttyACM0
```

Verify with `getfacl /dev/ttyACM0` (should show `user:<you>:rw-`).

---

## One BLE Link per Phone

One board shares a single radio between the simulated pump (advertising set 0) and CGM (advertising set 1). The ESP32 Bluetooth controller (RivieraWaves link layer in ROM) accepts **one link per central device** across both sets: while a phone is connected to the pump it cannot connect to the CGM simultaneously, and vice versa. The second connect times out on the phone (Android status 147 / 133, HCI `0x3E`) with no host event logged. Two different centrals (e.g., phone + watch) are unaffected.

### Guidance for driver/app authors

1. Close one link before opening the other: `disconnect()`, **wait for the disconnect callback**, `close()`, then connect to the other device.
2. Retry a failed connect once after ~0.5 s.
3. Or use two boards (one pump, one CGM).

To help, the firmware keeps CareSens Air's post-read disconnect enabled by default, automatically restarts idle advertising sets via `AdvWatch`, and logs advertising state transitions.

---

## Stack & Memory Notes

- `CONFIG_ESP_MAIN_TASK_STACK_SIZE=20480` (freed when `main()` returns after spawning tasks).
- `CONFIG_BT_NIMBLE_HOST_TASK_STACK_SIZE=8192` (pump/CGM protocol callbacks run on the host task).
- `CONFIG_BT_NIMBLE_DEFER_CONN_EVENTS_UNTIL_CONNECT=n` (links are taken up early on `ADV_COMPLETE` reason 0 to avoid dropping immediate ATT MTU requests).
- Simulator states (`DashShared`, `YpsoPump`, `TandemPump`, `MedtrumPatch`, `DanaPump`, `Cgm`, `Air`) are heap-allocated (`Box`) and `start()`/`load_*()` marked `#[inline(never)]`.
