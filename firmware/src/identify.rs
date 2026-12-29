//! Non-blocking board identification via onboard LED (GPIO / active-low GPIO / WS2812 RMT)
//! and optional OLED banner.
//!
//! SPDX-License-Identifier: GPL-3.0-or-later

use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, Ordering};
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::Duration;

use esp_idf_sys as sys;

use crate::config::{active_chip, ESPSIM_LED_GPIO, ESPSIM_LED_TYPE};
use crate::json_util;
use espsim_core::capabilities::Chip;

const PULSE_ON_MS: u64 = 120;
const PULSE_OFF_MS: u64 = 120;
const PAUSE_OFF_MS: u64 = 900;
const POLL_STEP_MS: u64 = 30;
const DEFAULT_DURATION_S: i64 = 15;
const DEFAULT_BRIGHTNESS: u8 = 40;

static IDENTIFY_GEN: AtomicU32 = AtomicU32::new(0);
static ACTIVE_BLINKS: AtomicU8 = AtomicU8::new(0);
static WORKER_STARTED: AtomicBool = AtomicBool::new(false);
static STATE: OnceLock<Mutex<IdentifyState>> = OnceLock::new();

#[derive(Clone, Copy)]
struct IdentifyState {
    blinks: u8,
    rgb: (u8, u8, u8),
    brightness: u8,
    deadline_ms: i64,
}

fn state_mutex() -> &'static Mutex<IdentifyState> {
    STATE.get_or_init(|| {
        Mutex::new(IdentifyState {
            blinks: 0,
            rgb: (0, 180, 255),
            brightness: DEFAULT_BRIGHTNESS,
            deadline_ms: 0,
        })
    })
}

fn default_color_for(blinks: u8) -> (u8, u8, u8) {
    const PALETTE: &[(u8, u8, u8)] = &[
        (0, 180, 255),  // #00B4FF Cyan
        (0, 230, 64),   // #00E640 Green
        (224, 48, 255), // #E030FF Magenta
        (255, 176, 0),  // #FFB000 Amber
        (255, 48, 48),  // #FF3030 Red
    ];
    let idx = usize::from(blinks.saturating_sub(1)) % PALETTE.len();
    PALETTE[idx]
}

fn parse_color(s: &str) -> Result<(u8, u8, u8), &'static str> {
    let t = s.trim();
    match t.to_ascii_lowercase().as_str() {
        "cyan" => return Ok((0, 180, 255)),
        "green" => return Ok((0, 230, 64)),
        "magenta" => return Ok((224, 48, 255)),
        "amber" | "yellow" => return Ok((255, 176, 0)),
        "red" => return Ok((255, 48, 48)),
        "blue" => return Ok((40, 110, 255)),
        "white" => return Ok((255, 255, 255)),
        _ => {}
    }
    let hex = t.strip_prefix('#').unwrap_or(t);
    if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(
            "color must be #RRGGBB or a name (cyan, green, magenta, amber, red, blue, white)",
        );
    }
    let r = u8::from_str_radix(&hex[0..2], 16).map_err(|_| "invalid red hex")?;
    let g = u8::from_str_radix(&hex[2..4], 16).map_err(|_| "invalid green hex")?;
    let b = u8::from_str_radix(&hex[4..6], 16).map_err(|_| "invalid blue hex")?;
    Ok((r, g, b))
}

fn now_monotonic_ms() -> i64 {
    unsafe { sys::esp_timer_get_time() / 1000 }
}

/// Returns the active identify blink count (`0` if inactive), for the OLED banner.
#[cfg_attr(not(feature = "display"), allow(dead_code))]
pub fn active_blinks() -> u8 {
    ACTIVE_BLINKS.load(Ordering::Relaxed)
}

struct GpioLed {
    pin: i32,
    active_low: bool,
}

impl GpioLed {
    fn new(pin: i32, active_low: bool) -> Self {
        unsafe {
            let _ = sys::gpio_reset_pin(pin);
            let _ = sys::gpio_set_direction(pin, sys::gpio_mode_t_GPIO_MODE_OUTPUT);
        }
        let led = Self { pin, active_low };
        led.set(false);
        led
    }

    fn set(&self, on: bool) {
        let level = u32::from(on ^ self.active_low);
        unsafe {
            let _ = sys::gpio_set_level(self.pin, level);
        }
    }
}

struct Ws2812Led {
    pin: i32,
    chan: sys::rmt_channel_handle_t,
    enc: sys::rmt_encoder_handle_t,
}

impl Ws2812Led {
    fn rmt_word(d0: u16, l0: u8, d1: u16, l1: u8) -> sys::rmt_symbol_word_t {
        sys::rmt_symbol_word_t {
            val: u32::from(d0)
                | (u32::from(l0 & 1) << 15)
                | (u32::from(d1) << 16)
                | (u32::from(l1 & 1) << 31),
        }
    }

    fn new(pin: i32) -> Option<Self> {
        let mut chan_cfg: sys::rmt_tx_channel_config_t = unsafe { core::mem::zeroed() };
        chan_cfg.gpio_num = pin;
        chan_cfg.clk_src = sys::soc_periph_rmt_clk_src_t_RMT_CLK_SRC_DEFAULT;
        chan_cfg.resolution_hz = 10_000_000; // 100 ns per tick
        chan_cfg.mem_block_symbols = 48;
        chan_cfg.trans_queue_depth = 4;

        let mut chan: sys::rmt_channel_handle_t = ptr::null_mut();
        if unsafe { sys::rmt_new_tx_channel(&chan_cfg, &mut chan) } != sys::ESP_OK {
            log::warn!("identify: failed to create RMT TX channel on GPIO {pin}");
            return None;
        }

        let mut enc_cfg: sys::rmt_bytes_encoder_config_t = unsafe { core::mem::zeroed() };
        // Standard WS2812B/SK6812 timings at 10 MHz (100 ns/tick):
        // T0H ~0.3us (3), T0L ~0.9us (9); T1H ~0.7us (7), T1L ~0.5us (5).
        enc_cfg.bit0 = Self::rmt_word(3, 1, 9, 0);
        enc_cfg.bit1 = Self::rmt_word(7, 1, 5, 0);
        enc_cfg.flags.set_msb_first(1);

        let mut enc: sys::rmt_encoder_handle_t = ptr::null_mut();
        if unsafe { sys::rmt_new_bytes_encoder(&enc_cfg, &mut enc) } != sys::ESP_OK {
            log::warn!("identify: failed to create RMT bytes encoder");
            return None;
        }
        if unsafe { sys::rmt_enable(chan) } != sys::ESP_OK {
            log::warn!("identify: failed to enable RMT TX channel");
            return None;
        }
        let led = Self { pin, chan, enc };
        led.set_rgb(0, 0, 0);
        // Allow WS2812/SK6812 reset latch (>280 us LOW) before the first pulse.
        thread::sleep(Duration::from_millis(1));
        Some(led)
    }

    fn set_rgb(&self, r: u8, g: u8, b: u8) {
        // WS2812 expects GRB byte order.
        let grb = [g, r, b];
        let tx_cfg: sys::rmt_transmit_config_t = unsafe { core::mem::zeroed() };
        let (tx_err, wait_err) = unsafe {
            let tx_err = sys::rmt_transmit(
                self.chan,
                self.enc,
                grb.as_ptr() as *const core::ffi::c_void,
                grb.len(),
                &tx_cfg,
            );
            let wait_err = sys::rmt_tx_wait_all_done(self.chan, 50);
            (tx_err, wait_err)
        };
        if tx_err != sys::ESP_OK || wait_err != sys::ESP_OK {
            log::warn!(
                "identify: RMT TX failed on GPIO {} (tx={}, wait={})",
                self.pin,
                tx_err,
                wait_err
            );
        }
    }
}

struct LedDriver {
    gpio: Option<GpioLed>,
    ws2812: Vec<Ws2812Led>,
}

impl LedDriver {
    fn init() -> Self {
        let mut gpio = None;
        let mut ws2812 = Vec::new();
        let pin = ESPSIM_LED_GPIO;

        match ESPSIM_LED_TYPE {
            "none" => {}
            "gpio" if pin >= 0 => {
                gpio = Some(GpioLed::new(pin, false));
            }
            "gpio_inv" if pin >= 0 => {
                gpio = Some(GpioLed::new(pin, true));
            }
            "ws2812" if pin >= 0 => {
                if let Some(w) = Ws2812Led::new(pin) {
                    ws2812.push(w);
                }
            }
            "auto" => match active_chip() {
                Chip::Esp32S3 => {
                    if pin >= 0 {
                        if let Some(w) = Ws2812Led::new(pin) {
                            ws2812.push(w);
                        }
                    } else {
                        // Pulse Seeed XIAO ESP32-S3 (active-low GPIO 21), DevKitC-1 v1.0
                        // (WS2812 GPIO 48), and DevKitC-1 v1.1 / N16R8 (WS2812 GPIO 38).
                        gpio = Some(GpioLed::new(21, true));
                        for p in [48, 38] {
                            if let Some(w) = Ws2812Led::new(p) {
                                ws2812.push(w);
                            }
                        }
                    }
                }
                Chip::Esp32C3 => {
                    let c3_pin = if pin >= 0 { pin } else { 8 };
                    gpio = Some(GpioLed::new(c3_pin, true));
                }
            },
            other => {
                log::warn!("identify: unknown ESPSIM_LED_TYPE '{other}' (pin {pin})");
            }
        }
        log::info!(
            "identify: LED ready (type={}, gpio={:?}, ws2812={:?})",
            ESPSIM_LED_TYPE,
            gpio.as_ref().map(|g| g.pin),
            ws2812.iter().map(|w| w.pin).collect::<Vec<_>>()
        );
        Self { gpio, ws2812 }
    }

    fn set(&self, on: bool, rgb: (u8, u8, u8), brightness: u8) {
        if let Some(ref g) = self.gpio {
            g.set(on);
        }
        for w in &self.ws2812 {
            if on {
                let scale = u16::from(brightness);
                let r = ((u16::from(rgb.0) * scale) / 100) as u8;
                let g = ((u16::from(rgb.1) * scale) / 100) as u8;
                let b = ((u16::from(rgb.2) * scale) / 100) as u8;
                w.set_rgb(r, g, b);
            } else {
                w.set_rgb(0, 0, 0);
            }
        }
    }

    fn off(&self) {
        self.set(false, (0, 0, 0), 0);
    }
}

fn sleep_until_change(gen: u32, total_ms: u64) -> bool {
    let mut left = total_ms;
    while left > 0 {
        if IDENTIFY_GEN.load(Ordering::Relaxed) != gen {
            return false;
        }
        let step = left.min(POLL_STEP_MS);
        thread::sleep(Duration::from_millis(step));
        left -= step;
    }
    IDENTIFY_GEN.load(Ordering::Relaxed) == gen
}

fn ensure_worker() {
    if WORKER_STARTED
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return;
    }
    let _ = thread::Builder::new()
        .name("identify".into())
        .stack_size(3072)
        .spawn(|| {
            let driver = LedDriver::init();
            loop {
                let gen = IDENTIFY_GEN.load(Ordering::Relaxed);
                let st = *state_mutex().lock().unwrap();
                let now = now_monotonic_ms();
                if st.blinks == 0 || now >= st.deadline_ms {
                    driver.off();
                    if st.blinks != 0 && ACTIVE_BLINKS.load(Ordering::Relaxed) != 0 {
                        ACTIVE_BLINKS.store(0, Ordering::Relaxed);
                    }
                    let _ = sleep_until_change(gen, 150);
                    continue;
                }

                let mut interrupted = false;
                for _ in 0..st.blinks {
                    if now_monotonic_ms() >= st.deadline_ms {
                        break;
                    }
                    driver.set(true, st.rgb, st.brightness);
                    if !sleep_until_change(gen, PULSE_ON_MS) {
                        interrupted = true;
                        break;
                    }
                    driver.off();
                    if !sleep_until_change(gen, PULSE_OFF_MS) {
                        interrupted = true;
                        break;
                    }
                }
                if !interrupted {
                    driver.off();
                    let _ = sleep_until_change(gen, PAUSE_OFF_MS);
                }
            }
        });
}

/// Handle `POST /identify` and USB `board.identify`.
pub fn command(body: &str) -> Result<String, &'static str> {
    let v = json_util::parse_json_obj(body).ok_or("bad json")?;
    let blinks_i = json_util::j_i64(&v, "blinks")
        .filter(|n| (0..=10).contains(n))
        .ok_or("blinks must be 0 to 10")?;
    let duration_s = match json_util::j_i64(&v, "duration_s") {
        Some(d) if (1..=60).contains(&d) => d,
        Some(_) => return Err("duration_s must be 1 to 60"),
        None => DEFAULT_DURATION_S,
    };
    let brightness = match json_util::j_i64(&v, "brightness") {
        Some(b) if (1..=100).contains(&b) => b as u8,
        Some(_) => return Err("brightness must be 1 to 100"),
        None => DEFAULT_BRIGHTNESS,
    };
    let blinks = blinks_i as u8;
    let rgb = match json_util::j_str(&v, "color") {
        Some(c) if !c.trim().is_empty() => parse_color(c)?,
        _ => default_color_for(blinks.max(1)),
    };

    let deadline_ms = if blinks > 0 {
        now_monotonic_ms().saturating_add(duration_s * 1000)
    } else {
        0
    };
    {
        let mut st = state_mutex().lock().unwrap();
        st.blinks = blinks;
        st.rgb = rgb;
        st.brightness = brightness;
        st.deadline_ms = deadline_ms;
    }
    ACTIVE_BLINKS.store(blinks, Ordering::Relaxed);
    IDENTIFY_GEN.fetch_add(1, Ordering::SeqCst);
    ensure_worker();

    let color_hex = format!("#{:02X}{:02X}{:02X}", rgb.0, rgb.1, rgb.2);
    Ok(serde_json::json!({
        "identifying": blinks > 0,
        "blinks": blinks,
        "duration_s": duration_s,
        "color": color_hex,
        "led": ESPSIM_LED_TYPE,
    })
    .to_string())
}
