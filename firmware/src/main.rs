//! ESP-Sim Rust firmware entrypoint for ESP32-S3 and ESP32-C3 (ESP-IDF v5.5).
//!
//! TEST EQUIPMENT ONLY: it delivers no insulin, and what it reports is made
//! up. Never use it, or an app paired to it, for therapy.
//!
//! SPDX-License-Identifier: GPL-3.0-or-later

mod ble;
mod cgm_app;
mod config;
mod dana_app;
mod display;
mod dns;
#[cfg(feature = "cgm-eversense")]
mod eversense_app;
mod http;
mod identify;
mod json_util;
mod medtrum_app;
mod pod_app;
mod remote;
mod router;
mod store;
mod tandem_app;
mod usb;
mod wifi;
mod ypso_app;

use std::thread;
use std::time::Duration;

use esp_idf_sys as sys;

use config::{
    default_pump_id, pump_compiled, ESPSIM_BUILD_EPOCH, ESPSIM_TZ, PUMP_DANA, PUMP_MEDTRUM,
    PUMP_NONE, PUMP_POD, PUMP_TANDEM, PUMP_YPSO,
};

fn set_clock(pod_saved_s: Option<i64>) {
    if json_util::now_s() > 1_700_000_000 {
        return;
    }
    let mut t = ESPSIM_BUILD_EPOCH;
    if let Some(ps) = pod_saved_s {
        if ps > t {
            t = ps;
        }
    }
    if let Some(saved) = store::load_clock() {
        if saved > t {
            t = saved;
        }
    }
    json_util::set_system_time_s(t);
    log::warn!("no network time yet: clock picks up from its last save ({t})");
}

fn spawn_clock_task() {
    let _ = thread::Builder::new()
        .name("clock".into())
        .stack_size(3072)
        .spawn(|| loop {
            let now = json_util::now_s();
            if now > 1_700_000_000 {
                store::save_clock(now);
            }
            let (free, min) = unsafe {
                (
                    sys::esp_get_free_heap_size(),
                    sys::esp_get_minimum_free_heap_size(),
                )
            };
            log::info!("heap: {free} bytes free, {min} at the lowest since boot");
            thread::sleep(Duration::from_secs(5 * 60));
        });
}

fn main() {
    sys::link_patches();
    remote::init_log();
    log::warn!(
        "ESP-Sim Rust firmware ({}). TEST EQUIPMENT: delivers nothing; never use for therapy.",
        config::active_chip().as_str()
    );

    store::init();
    let err = unsafe { sys::esp_event_loop_create_default() };
    assert_eq!(
        err,
        sys::ESP_OK,
        "esp_event_loop_create_default failed: {err}"
    );

    let tz = store::load_tz().unwrap_or_else(|| ESPSIM_TZ.to_string());
    json_util::set_tz_env(&tz);

    let pod_saved_s = pod_app::saved_timestamp_s();
    set_clock(pod_saved_s);

    let mut pump = store::load_pump();
    if !pump_compiled(pump) {
        let fallback = default_pump_id();
        log::warn!(
            "saved pump {} not compiled in; falling back to {}",
            config::pump_name(pump),
            config::pump_name(fallback)
        );
        pump = fallback;
    }
    router::set_boot_pump(pump);

    match pump {
        PUMP_POD if cfg!(feature = "pump-dash") => {
            pod_app::start();
            ble::start(PUMP_POD, 0, None);
        }
        PUMP_YPSO => {
            #[cfg(feature = "pump-ypso")]
            {
                let (fw, name, mac) = ypso_app::start();
                if let Some(m) = mac {
                    let err = unsafe {
                        sys::esp_iface_mac_addr_set(m.as_ptr(), sys::esp_mac_type_t_ESP_MAC_BT)
                    };
                    if err != sys::ESP_OK {
                        log::warn!("esp_iface_mac_addr_set(BT) failed: {err}");
                    }
                }
                ble::start(PUMP_YPSO, fw, Some(&name));
            }
            #[cfg(not(feature = "pump-ypso"))]
            ble::start(pump, 0, None);
        }
        PUMP_TANDEM => {
            #[cfg(feature = "pump-tandem")]
            {
                let name = tandem_app::start();
                ble::start(PUMP_TANDEM, 0, Some(&name));
                tandem_app::advertise_and_spawn();
            }
            #[cfg(not(feature = "pump-tandem"))]
            ble::start(pump, 0, None);
        }
        PUMP_DANA => {
            #[cfg(feature = "pump-dana")]
            {
                let (name, passkey) = dana_app::start();
                ble::dana_set_passkey(passkey);
                ble::start(PUMP_DANA, 0, Some(&name));
                dana_app::spawn_task();
            }
            #[cfg(not(feature = "pump-dana"))]
            ble::start(pump, 0, None);
        }
        PUMP_MEDTRUM => {
            ble::start(PUMP_MEDTRUM, 0, None);
        }
        PUMP_NONE => {
            log::warn!("pump: disabled (No pump)");
            ble::start(PUMP_NONE, 0, None);
        }
        _ => {
            // CGM-only build
            ble::start(PUMP_NONE, 0, None);
        }
    }

    cgm_app::start();
    #[cfg(feature = "cgm-eversense")]
    eversense_app::start();
    if pump == PUMP_MEDTRUM {
        medtrum_app::start();
    }

    spawn_clock_task();
    wifi::start();
    http::start();
    usb::start();
    if pump == PUMP_POD {
        pod_app::spawn_task();
    }
    display::start(pump);
    remote::start_ota_rollback_check();
}
