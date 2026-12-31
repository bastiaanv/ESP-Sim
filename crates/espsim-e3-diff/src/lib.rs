//! Differential tests against the C reference implementation: the vendored
//! `c/eversense.c` driven through the same scripted requests, clock and random
//! stream as the Rust E3 core, with every notification compared byte-for-byte.
//!
//! TEST EQUIPMENT ONLY: the glucose readings are made up. Never let an app
//! that controls a real pump or pod read them. "Eversense" is Senseonics'
//! trademark; this is an independent tool.
//!
//! SPDX-License-Identifier: GPL-3.0-or-later

pub mod ffi {
    use core::ffi::c_int;

    extern "C" {
        pub fn shim_e3_new(seed: u64, now: i64);
        pub fn shim_destroy();

        pub fn shim_set_now(now: i64);
        pub fn shim_connect();
        pub fn shim_disconnect();
        pub fn shim_set_mtu(mtu: u16);
        pub fn shim_subscribe(on: bool);
        pub fn shim_tick();
        pub fn shim_service();

        pub fn shim_write(p: *const u8, n: usize);
        pub fn shim_add_reading(glucose: u16);
        pub fn shim_set_battery(percent: u8);
        pub fn shim_set_signal_loss(lost: bool);
        pub fn shim_set_alarm(code: u8);

        pub fn shim_n_sent() -> c_int;
        pub fn shim_sent_len(i: c_int) -> usize;
        pub fn shim_sent_copy(i: c_int, out: *mut u8, cap: usize) -> usize;

        pub fn shim_advertising() -> bool;
        pub fn shim_adv_name(out: *mut i8);
        pub fn shim_disconnects() -> c_int;
        pub fn shim_saves() -> c_int;

        pub fn shim_serial(out: *mut u8);
        pub fn shim_sensor_id(out: *mut u8);
        pub fn shim_addr(out: *mut u8);
        pub fn shim_clock_offset() -> i64;
        pub fn shim_tz_offset() -> i32;
        pub fn shim_battery() -> u8;
        pub fn shim_signal() -> u8;
        pub fn shim_vibrate() -> bool;
        pub fn shim_ble_disconnect() -> u16;
        pub fn shim_rate_fall() -> u8;
        pub fn shim_rate_rise() -> u8;
        pub fn shim_rate_fall_on() -> bool;
        pub fn shim_rate_rise_on() -> bool;
        pub fn shim_pred_low_time() -> u8;
        pub fn shim_pred_high_time() -> u8;
        pub fn shim_pred_low_on() -> bool;
        pub fn shim_pred_high_on() -> bool;
        pub fn shim_high_alarm_on() -> bool;
        pub fn shim_high_alarm() -> u16;
        pub fn shim_low_alarm() -> u16;
        pub fn shim_high_repeat() -> u8;
        pub fn shim_low_repeat() -> u8;
        pub fn shim_low_target() -> u16;
        pub fn shim_high_target() -> u16;
        pub fn shim_calibrations() -> u16;
        pub fn shim_last_cal_t() -> u32;
        pub fn shim_last_cal() -> u16;
        pub fn shim_app_version(out: *mut i8);
        pub fn shim_n_rec() -> u16;
        pub fn shim_last_rec() -> u32;
        pub fn shim_record(i: u16, rec: *mut u32, t: *mut u32, glucose: *mut u16, trend: *mut u8);

        pub fn shim_put_datetime(out: *mut u8, unix_s: i64);
        pub fn shim_get_datetime(dt: *const u8) -> i64;
    }
}
