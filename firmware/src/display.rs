//! SSD1306 72x40 I2C OLED status display driver (`display` feature).
//!
//! SPDX-License-Identifier: GPL-3.0-or-later

#[cfg(feature = "display")]
mod inner {
    use std::thread;
    use std::time::Duration;

    use esp_idf_sys as sys;
    use espsim_core::screen::{
        screen_render, ScreenInfo, SimStatus, SCREEN_BYTES, SCREEN_H, SCREEN_W,
    };

    use crate::config::{
        ESPSIM_DISPLAY_SCL, ESPSIM_DISPLAY_SDA, PUMP_DANA, PUMP_MEDTRUM, PUMP_NONE, PUMP_POD,
        PUMP_TANDEM, PUMP_YPSO,
    };

    const COL_OFFSET: u8 = 28;
    const FRAME_MS: u64 = 100;
    const STATUS_MS: i64 = 500;

    fn send_cmds(dev: sys::i2c_master_dev_handle_t, cmds: &[u8]) -> bool {
        let mut buf = [0u8; 32];
        buf[0] = 0x00;
        let n = cmds.len().min(31);
        buf[1..1 + n].copy_from_slice(&cmds[..n]);
        unsafe { sys::i2c_master_transmit(dev, buf.as_ptr(), 1 + n, 100) == sys::ESP_OK }
    }

    fn panel_init(dev: sys::i2c_master_dev_handle_t) -> bool {
        const INIT: &[u8] = &[
            0xAE, 0xD5, 0x80, 0xA8, 0x27, 0xD3, 0x00, 0x40, 0x8D, 0x14, 0x20, 0x00, 0xA1, 0xC8,
            0xDA, 0x12, 0x81, 0xCF, 0xD9, 0xF1, 0xDB, 0x40, 0xAD, 0x30, 0xA4, 0xA6, 0xAF,
        ];
        send_cmds(dev, INIT)
    }

    fn send_frame(dev: sys::i2c_master_dev_handle_t, fb: &[u8; SCREEN_BYTES]) -> bool {
        let window = [
            0x21,
            COL_OFFSET,
            COL_OFFSET + SCREEN_W as u8 - 1,
            0x22,
            0,
            (SCREEN_H / 8 - 1) as u8,
        ];
        if !send_cmds(dev, &window) {
            return false;
        }
        let mut buf = [0u8; 1 + SCREEN_BYTES];
        buf[0] = 0x40;
        buf[1..].copy_from_slice(fb);
        unsafe { sys::i2c_master_transmit(dev, buf.as_ptr(), buf.len(), 100) == sys::ESP_OK }
    }

    fn gather(pump_kind: u8, info: &mut ScreenInfo) {
        let id_n = crate::identify::active_blinks();
        if id_n > 0 {
            let tag = format!("ID #{id_n}");
            info.ssid.set(&tag);
            info.ip.set(&tag);
        } else {
            let (ssid, ip) = crate::wifi::net_status();
            info.ssid.set(&ssid);
            info.ip.set(&ip);
        }
        info.n_sims = 0;

        let mut s = SimStatus::default();
        match pump_kind {
            PUMP_YPSO => {
                #[cfg(feature = "pump-ypso")]
                crate::ypso_app::display_status(&mut s);
            }
            PUMP_MEDTRUM => {
                #[cfg(feature = "pump-medtrum")]
                crate::medtrum_app::display_status(&mut s);
            }
            PUMP_TANDEM => {
                #[cfg(feature = "pump-tandem")]
                crate::tandem_app::display_status(&mut s);
            }
            PUMP_DANA => {
                #[cfg(feature = "pump-dana")]
                crate::dana_app::display_status(&mut s);
            }
            PUMP_NONE => {}
            PUMP_POD => {
                #[cfg(feature = "pump-dash")]
                crate::pod_app::display_status(&mut s);
            }
            _ => {}
        }
        if !s.name.is_empty() {
            info.sims[usize::from(info.n_sims)] = s;
            info.n_sims += 1;
        }

        if let Some(cgm) = cgm_status() {
            info.sims[usize::from(info.n_sims)] = cgm;
            info.n_sims += 1;
        }
    }

    // The CGM block. The persisted kind answers first; when it says none the
    // E3 may still be running, since the panel's choice lives in the
    // Eversense adapter rather than in the Dexcom/Air state machine.
    fn cgm_status() -> Option<SimStatus> {
        let mut s = SimStatus::default();
        if crate::cgm_app::display_status(&mut s) {
            return Some(s);
        }
        #[cfg(feature = "cgm-eversense")]
        {
            let mut e3 = SimStatus::default();
            if crate::eversense_app::display_status(&mut e3) {
                return Some(e3);
            }
        }
        None
    }

    pub fn start(pump_kind: u8) {
        let mut bus_cfg = unsafe { std::mem::zeroed::<sys::i2c_master_bus_config_t>() };
        bus_cfg.i2c_port = -1;
        bus_cfg.sda_io_num = ESPSIM_DISPLAY_SDA;
        bus_cfg.scl_io_num = ESPSIM_DISPLAY_SCL;
        bus_cfg.__bindgen_anon_1.clk_source = sys::soc_periph_i2c_clk_src_t_I2C_CLK_SRC_DEFAULT;
        bus_cfg.glitch_ignore_cnt = 7;
        bus_cfg.flags.set_enable_internal_pullup(1);

        let mut bus: sys::i2c_master_bus_handle_t = std::ptr::null_mut();
        if unsafe { sys::i2c_new_master_bus(&bus_cfg, &mut bus) } != sys::ESP_OK {
            log::warn!(
                "display: no I2C bus on GPIO {ESPSIM_DISPLAY_SDA}/{ESPSIM_DISPLAY_SCL}: no screen"
            );
            return;
        }
        let mut addr = 0u16;
        for a in [0x3Cu16, 0x3Du16] {
            if unsafe { sys::i2c_master_probe(bus, a, 50) } == sys::ESP_OK {
                addr = a;
                break;
            }
        }
        if addr == 0 {
            log::info!(
                "display: no screen at 0x3C/0x3D on GPIO {ESPSIM_DISPLAY_SDA}/{ESPSIM_DISPLAY_SCL}"
            );
            unsafe {
                let _ = sys::i2c_del_master_bus(bus);
            }
            return;
        }
        let dev_cfg = sys::i2c_device_config_t {
            dev_addr_length: sys::i2c_addr_bit_len_t_I2C_ADDR_BIT_LEN_7,
            device_address: addr,
            scl_speed_hz: 400_000,
            scl_wait_us: 0,
            flags: unsafe { std::mem::zeroed() },
        };
        let mut dev: sys::i2c_master_dev_handle_t = std::ptr::null_mut();
        if unsafe { sys::i2c_master_bus_add_device(bus, &dev_cfg, &mut dev) } != sys::ESP_OK
            || !panel_init(dev)
        {
            log::warn!("display: screen at 0x{addr:02X} did not start");
            return;
        }
        log::info!("display: screen at 0x{addr:02X}");
        let dev_ptr = dev as usize;
        let _ = thread::Builder::new()
            .name("display".into())
            .stack_size(3072)
            .spawn(move || {
                let dev = dev_ptr as sys::i2c_master_dev_handle_t;
                let mut info = ScreenInfo::default();
                let mut fb = [0u8; SCREEN_BYTES];
                let mut shown = [0u8; SCREEN_BYTES];
                let start_ms = unsafe { sys::esp_timer_get_time() / 1000 };
                let mut asked = -STATUS_MS;
                let mut sent = false;
                loop {
                    let now = unsafe { sys::esp_timer_get_time() / 1000 };
                    if now - asked >= STATUS_MS {
                        gather(pump_kind, &mut info);
                        asked = now;
                    }
                    screen_render(&mut fb, &info, (now - start_ms) as u32);
                    if (!sent || fb != shown) && send_frame(dev, &fb) {
                        shown = fb;
                        sent = true;
                    }
                    thread::sleep(Duration::from_millis(FRAME_MS));
                }
            });
    }
}

#[cfg(feature = "display")]
pub use inner::start;

#[cfg(not(feature = "display"))]
pub fn start(_pump_kind: u8) {}
