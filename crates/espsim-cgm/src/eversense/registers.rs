//! The E3 serial-flash register map: addresses, widths, and defaults.
//!
//! TEST EQUIPMENT ONLY: simulator code for bench testing against EversenseKit,
//! never for therapy. "Eversense" is Senseonics' trademark; this is an
//! independent tool.
//!
//! SPDX-License-Identifier: GPL-3.0-or-later

use super::codec;
use super::E3State;

// The E3's "true" in a one-byte register.
pub const ON: u8 = 0x55;

const VERSION: &[u8; 4] = b"6.03";
const VERSION_EXT: &[u8; 4] = b"0001";
const CAL_READY: u8 = 0;
const CAL_PHASE_DAILY: u8 = 2;

const BATTERY_STEPS: [u8; 12] = [0, 5, 10, 25, 35, 45, 55, 65, 75, 85, 95, 100];

pub const REG_SW_VERSION: u16 = 0x000A;
pub const REG_SW_VERSION_EXT: u16 = 0x00A2;
pub const REG_MMA_FEATURES: u16 = 0x0137;
pub const REG_BATTERY: u16 = 0x0406;
pub const REG_CAL_READINESS: u16 = 0x040A;
pub const REG_NEXT_CAL_DATE: u16 = 0x0470;
pub const REG_NEXT_CAL_TIME: u16 = 0x0472;
pub const REG_ONE_CAL_PHASE: u16 = 0x0496;
pub const REG_SIGNAL_RAW: u16 = 0x049D;
pub const REG_SENSOR_ID: u16 = 0x088C;
pub const REG_INSERTION_DATE: u16 = 0x0890;
pub const REG_INSERTION_TIME: u16 = 0x0892;
pub const REG_CAL_PHASE: u16 = 0x089C;
pub const REG_CALS_IN_PHASE: u16 = 0x08A1;
pub const REG_LAST_CAL_DATE: u16 = 0x08A3;
pub const REG_LAST_CAL_TIME: u16 = 0x08A5;
pub const REG_BLE_DISCONNECT: u16 = 0x08B2;
pub const REG_VIBRATE: u16 = 0x0902;
pub const REG_APP_VERSION: u16 = 0x0B4B;
pub const REG_RATE_FALL: u16 = 0x1011;
pub const REG_RATE_RISE: u16 = 0x1012;
pub const REG_PRED_FALL_TIME: u16 = 0x1021;
pub const REG_PRED_RISE_TIME: u16 = 0x1022;
pub const REG_RATE_FALL_ON: u16 = 0x1025;
pub const REG_RATE_RISE_ON: u16 = 0x1026;
pub const REG_PRED_LOW_ON: u16 = 0x1027;
pub const REG_PRED_HIGH_ON: u16 = 0x1028;
pub const REG_HIGH_ALARM_ON: u16 = 0x1029;
pub const REG_LOW_REPEAT_DAY: u16 = 0x1032;
pub const REG_HIGH_REPEAT_DAY: u16 = 0x1033;
pub const REG_LOW_TARGET: u16 = 0x1102;
pub const REG_HIGH_TARGET: u16 = 0x1104;
pub const REG_LOW_ALARM: u16 = 0x110A;
pub const REG_HIGH_ALARM: u16 = 0x110C;
pub const REG_LOW_REPEAT_NIGHT: u16 = 0x110E;
pub const REG_HIGH_REPEAT_NIGHT: u16 = 0x110F;

fn battery_level(percent: u8) -> u8 {
    let mut level = 0;
    for (i, &step) in BATTERY_STEPS.iter().enumerate() {
        if percent >= step {
            level = i as u8;
        }
    }
    level
}

fn put16(v: &mut [u8; 4], x: u16) {
    v[..2].copy_from_slice(&x.to_le_bytes());
}

fn bool_byte(on: bool) -> u8 {
    if on {
        ON
    } else {
        0
    }
}

// A register's value into v (little-endian); its width, 0 for one EversenseKit does not use.
pub fn read(st: &E3State, addr: u16, v: &mut [u8; 4]) -> usize {
    let inserted = st.inserted + i64::from(st.clock_offset);
    let last_cal = if st.last_cal_t != 0 {
        i64::from(st.last_cal_t)
    } else {
        inserted
    };
    let mut dt = [0u8; 4];
    match addr {
        REG_SW_VERSION => {
            v[..4].copy_from_slice(VERSION);
            4
        }
        REG_SW_VERSION_EXT => {
            v[..4].copy_from_slice(VERSION_EXT);
            4
        }
        REG_SENSOR_ID => {
            v[..4].copy_from_slice(&st.sensor_id[..4]);
            4
        }
        REG_MMA_FEATURES => {
            v[0] = 0;
            1
        }
        REG_BATTERY => {
            v[0] = battery_level(st.battery);
            1
        }
        REG_CAL_READINESS => {
            v[0] = CAL_READY;
            1
        }
        REG_CAL_PHASE => {
            v[0] = CAL_PHASE_DAILY;
            1
        }
        REG_ONE_CAL_PHASE => {
            v[0] = ON;
            1
        }
        REG_CALS_IN_PHASE => {
            put16(v, st.calibrations);
            2
        }
        REG_SIGNAL_RAW => {
            put16(v, u16::from(st.signal) * 10);
            2
        }
        REG_INSERTION_DATE => {
            codec::put_datetime(&mut dt, inserted);
            v[..2].copy_from_slice(&dt[..2]);
            2
        }
        REG_INSERTION_TIME => {
            codec::put_datetime(&mut dt, inserted);
            v[..2].copy_from_slice(&dt[2..]);
            2
        }
        REG_LAST_CAL_DATE => {
            codec::put_datetime(&mut dt, last_cal);
            v[..2].copy_from_slice(&dt[..2]);
            2
        }
        REG_LAST_CAL_TIME => {
            codec::put_datetime(&mut dt, last_cal);
            v[..2].copy_from_slice(&dt[2..]);
            2
        }
        REG_NEXT_CAL_DATE => {
            codec::put_datetime(&mut dt, last_cal + 86400);
            v[..2].copy_from_slice(&dt[..2]);
            2
        }
        REG_NEXT_CAL_TIME => {
            codec::put_datetime(&mut dt, last_cal + 86400);
            v[..2].copy_from_slice(&dt[2..]);
            2
        }
        REG_BLE_DISCONNECT => {
            put16(v, st.disconnect_secs);
            2
        }
        REG_VIBRATE => {
            v[0] = bool_byte(st.vibrate);
            1
        }
        REG_LOW_TARGET => {
            put16(v, st.target_low);
            2
        }
        REG_HIGH_TARGET => {
            put16(v, st.target_high);
            2
        }
        REG_RATE_FALL => {
            v[0] = st.rate_fall;
            1
        }
        REG_RATE_RISE => {
            v[0] = st.rate_rise;
            1
        }
        REG_RATE_FALL_ON => {
            v[0] = bool_byte(st.rate_fall_on);
            1
        }
        REG_RATE_RISE_ON => {
            v[0] = bool_byte(st.rate_rise_on);
            1
        }
        REG_PRED_FALL_TIME => {
            v[0] = st.pred_fall;
            1
        }
        REG_PRED_RISE_TIME => {
            v[0] = st.pred_rise;
            1
        }
        REG_PRED_LOW_ON => {
            v[0] = bool_byte(st.pred_fall_on);
            1
        }
        REG_PRED_HIGH_ON => {
            v[0] = bool_byte(st.pred_rise_on);
            1
        }
        REG_HIGH_ALARM_ON => {
            v[0] = bool_byte(st.high_alarm_on);
            1
        }
        REG_HIGH_ALARM => {
            put16(v, st.high_alarm);
            2
        }
        REG_LOW_ALARM => {
            put16(v, st.low_alarm);
            2
        }
        REG_LOW_REPEAT_DAY | REG_LOW_REPEAT_NIGHT => {
            v[0] = st.repeat_low;
            1
        }
        REG_HIGH_REPEAT_DAY | REG_HIGH_REPEAT_NIGHT => {
            v[0] = st.repeat_high;
            1
        }
        _ => 0,
    }
}

pub fn write(st: &mut E3State, addr: u16, v: &[u8]) -> bool {
    if v.len() == 4 && addr == REG_APP_VERSION {
        // Stored raw; rendering is display-side.
        st.app_version.copy_from_slice(v);
        return true;
    }
    if v.len() == 2 {
        let w = u16::from_le_bytes([v[0], v[1]]);
        return match addr {
            REG_BLE_DISCONNECT => {
                st.disconnect_secs = w;
                true
            }
            REG_LOW_TARGET => {
                st.target_low = w;
                true
            }
            REG_HIGH_TARGET => {
                st.target_high = w;
                true
            }
            REG_HIGH_ALARM => {
                st.high_alarm = w;
                true
            }
            REG_LOW_ALARM => {
                st.low_alarm = w;
                true
            }
            _ => false,
        };
    }
    if v.len() != 1 {
        return false;
    }
    let on = v[0] == ON;
    match addr {
        REG_VIBRATE => {
            st.vibrate = on;
            true
        }
        REG_RATE_FALL => {
            st.rate_fall = v[0];
            true
        }
        REG_RATE_RISE => {
            st.rate_rise = v[0];
            true
        }
        REG_RATE_FALL_ON => {
            st.rate_fall_on = on;
            true
        }
        REG_RATE_RISE_ON => {
            st.rate_rise_on = on;
            true
        }
        REG_PRED_FALL_TIME => {
            st.pred_fall = v[0];
            true
        }
        REG_PRED_RISE_TIME => {
            st.pred_rise = v[0];
            true
        }
        REG_PRED_LOW_ON => {
            st.pred_fall_on = on;
            true
        }
        REG_PRED_HIGH_ON => {
            st.pred_rise_on = on;
            true
        }
        REG_HIGH_ALARM_ON => {
            st.high_alarm_on = on;
            true
        }
        REG_LOW_REPEAT_DAY | REG_LOW_REPEAT_NIGHT => {
            st.repeat_low = v[0];
            true
        }
        REG_HIGH_REPEAT_DAY | REG_HIGH_REPEAT_NIGHT => {
            st.repeat_high = v[0];
            true
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn battery_level_steps() {
        assert_eq!(battery_level(0), 0);
        assert_eq!(battery_level(4), 0);
        assert_eq!(battery_level(5), 1);
        assert_eq!(battery_level(9), 1);
        assert_eq!(battery_level(10), 2);
        assert_eq!(battery_level(24), 2);
        assert_eq!(battery_level(25), 3);
        assert_eq!(battery_level(35), 4);
        assert_eq!(battery_level(94), 9);
        assert_eq!(battery_level(95), 10);
        assert_eq!(battery_level(99), 10);
        assert_eq!(battery_level(100), 11);
        assert_eq!(battery_level(255), 11);
    }

    #[test]
    fn fixed_registers() {
        let st = E3State::default();
        let mut v = [0u8; 4];
        assert_eq!(read(&st, REG_SW_VERSION, &mut v), 4);
        assert_eq!(&v[..4], &b"6.03"[..]);
        assert_eq!(read(&st, REG_SW_VERSION_EXT, &mut v), 4);
        assert_eq!(&v[..4], &b"0001"[..]);
        assert_eq!(read(&st, REG_MMA_FEATURES, &mut v), 1);
        assert_eq!(v[0], 0);
        assert_eq!(read(&st, REG_CAL_READINESS, &mut v), 1);
        assert_eq!(v[0], 0);
        assert_eq!(read(&st, REG_CAL_PHASE, &mut v), 1);
        assert_eq!(v[0], 2);
        assert_eq!(read(&st, REG_ONE_CAL_PHASE, &mut v), 1);
        assert_eq!(v[0], ON);
        assert_eq!(read(&st, REG_SENSOR_ID, &mut v), 4);
        assert_eq!(&v[..4], &st.sensor_id[..4]);
        // The app version is write-only.
        assert_eq!(read(&st, REG_APP_VERSION, &mut v), 0);
        assert_eq!(read(&st, 0x1234, &mut v), 0);
    }

    #[test]
    fn signal_raw_is_percent_times_ten() {
        let mut st = E3State::default();
        let mut v = [0u8; 4];
        st.signal = 80;
        assert_eq!(read(&st, REG_SIGNAL_RAW, &mut v), 2);
        assert_eq!(u16::from_le_bytes([v[0], v[1]]), 800);
        st.signal = 0;
        assert_eq!(read(&st, REG_SIGNAL_RAW, &mut v), 2);
        assert_eq!(u16::from_le_bytes([v[0], v[1]]), 0);
    }

    #[test]
    fn insertion_and_calibration_packing() {
        let mut st = E3State::default();
        let mut v = [0u8; 4];
        let t = 1_786_801_642i64;
        st.inserted = t;
        let mut dt = [0u8; 4];
        codec::put_datetime(&mut dt, t);
        assert_eq!(read(&st, REG_INSERTION_DATE, &mut v), 2);
        assert_eq!(&v[..2], &dt[..2]);
        assert_eq!(read(&st, REG_INSERTION_TIME, &mut v), 2);
        assert_eq!(&v[..2], &dt[2..]);
        // Before any calibration, the last-cal registers fall back to the insertion time.
        assert_eq!(read(&st, REG_LAST_CAL_DATE, &mut v), 2);
        assert_eq!(&v[..2], &dt[..2]);
        codec::put_datetime(&mut dt, t + 86400);
        assert_eq!(read(&st, REG_NEXT_CAL_DATE, &mut v), 2);
        assert_eq!(&v[..2], &dt[..2]);
        let cal = t + 3600;
        st.last_cal_t = cal as u32;
        st.last_cal = 120;
        codec::put_datetime(&mut dt, cal);
        assert_eq!(read(&st, REG_LAST_CAL_TIME, &mut v), 2);
        assert_eq!(&v[..2], &dt[2..]);
        codec::put_datetime(&mut dt, cal + 86400);
        assert_eq!(read(&st, REG_NEXT_CAL_TIME, &mut v), 2);
        assert_eq!(&v[..2], &dt[2..]);
        // The clock offset shifts the insertion registers.
        st.clock_offset = 60;
        codec::put_datetime(&mut dt, t + 60);
        assert_eq!(read(&st, REG_INSERTION_DATE, &mut v), 2);
        assert_eq!(&v[..2], &dt[..2]);
        st.calibrations = 300;
        assert_eq!(read(&st, REG_CALS_IN_PHASE, &mut v), 2);
        assert_eq!(u16::from_le_bytes([v[0], v[1]]), 300);
    }

    #[test]
    fn writable_registers_round_trip() {
        let mut st = E3State::default();
        let mut v = [0u8; 4];
        for (addr, value) in [
            (REG_BLE_DISCONNECT, 123u16),
            (REG_LOW_TARGET, 71),
            (REG_HIGH_TARGET, 181),
            (REG_LOW_ALARM, 66),
            (REG_HIGH_ALARM, 251),
        ] {
            assert!(write(&mut st, addr, &value.to_le_bytes()));
            assert_eq!(read(&st, addr, &mut v), 2);
            assert_eq!(u16::from_le_bytes([v[0], v[1]]), value);
        }
        for (addr, value) in [
            (REG_RATE_FALL, 30u8),
            (REG_RATE_RISE, 31),
            (REG_PRED_FALL_TIME, 21),
            (REG_PRED_RISE_TIME, 22),
        ] {
            assert!(write(&mut st, addr, &[value]));
            assert_eq!(read(&st, addr, &mut v), 1);
            assert_eq!(v[0], value);
        }
        for addr in [
            REG_VIBRATE,
            REG_RATE_FALL_ON,
            REG_RATE_RISE_ON,
            REG_PRED_LOW_ON,
            REG_PRED_HIGH_ON,
            REG_HIGH_ALARM_ON,
        ] {
            assert!(write(&mut st, addr, &[0x00]));
            assert_eq!(read(&st, addr, &mut v), 1);
            assert_eq!(v[0], 0x00);
            assert!(write(&mut st, addr, &[ON]));
            assert_eq!(read(&st, addr, &mut v), 1);
            assert_eq!(v[0], ON);
        }
    }

    #[test]
    fn shared_repeat_registers() {
        let mut st = E3State::default();
        let mut v = [0u8; 4];
        assert!(write(&mut st, REG_LOW_REPEAT_DAY, &[20]));
        assert_eq!(read(&st, REG_LOW_REPEAT_DAY, &mut v), 1);
        assert_eq!(v[0], 20);
        assert_eq!(read(&st, REG_LOW_REPEAT_NIGHT, &mut v), 1);
        assert_eq!(v[0], 20);
        assert!(write(&mut st, REG_LOW_REPEAT_NIGHT, &[21]));
        assert_eq!(read(&st, REG_LOW_REPEAT_DAY, &mut v), 1);
        assert_eq!(v[0], 21);
        assert!(write(&mut st, REG_HIGH_REPEAT_DAY, &[40]));
        assert_eq!(read(&st, REG_HIGH_REPEAT_NIGHT, &mut v), 1);
        assert_eq!(v[0], 40);
        assert!(write(&mut st, REG_HIGH_REPEAT_NIGHT, &[41]));
        assert_eq!(read(&st, REG_HIGH_REPEAT_DAY, &mut v), 1);
        assert_eq!(v[0], 41);
    }

    #[test]
    fn unknown_or_miswidth_writes_are_rejected() {
        let mut st = E3State::default();
        assert!(!write(&mut st, REG_SW_VERSION, &[0x55]));
        assert!(!write(&mut st, REG_APP_VERSION, &[1]));
        assert!(write(&mut st, REG_APP_VERSION, &[1, 2, 3, 4]));
        assert_eq!(st.app_version, [1, 2, 3, 4]);
        assert!(!write(&mut st, REG_RATE_FALL, &[1, 2]));
        assert!(!write(&mut st, REG_BLE_DISCONNECT, &[1]));
        assert!(!write(&mut st, REG_RATE_FALL, &[1, 2, 3, 4]));
        assert!(!write(&mut st, 0x1234, &[1]));
    }
}
