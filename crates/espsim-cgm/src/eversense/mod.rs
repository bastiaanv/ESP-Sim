//! Simulated Senseonics Eversense E3 transmitter core.
//!
//! TEST EQUIPMENT ONLY: the glucose readings are made up. Never let an app
//! that controls a real pump or pod read them. "Eversense" is Senseonics'
//! trademark; this is an independent tool.
//!
//! SPDX-License-Identifier: GPL-3.0-or-later

pub mod codec;
pub mod commands;
pub mod registers;

pub const E3_SERIAL_LEN: usize = 7;
pub const E3_SENSOR_ID_LEN: usize = 10;
// Largest E3 answer: 16 bytes.
pub const TX_MAX: usize = 24;

#[derive(Clone, Debug)]
pub struct E3State {
    pub serial: [u8; E3_SERIAL_LEN + 1],
    pub sensor_id: [u8; E3_SENSOR_ID_LEN],
    pub addr: [u8; 6],
    pub activated: i64,
    pub inserted: i64,
    pub clock_offset: i32,
    pub tz_offset: i16, // minutes east of UTC; signed so negative zones read back
    pub battery: u8,
    pub signal: u8,
    pub app_version: [u8; 4],
    pub disconnect_secs: u16,
    pub vibrate: bool,
    pub rate_fall: u8,
    pub rate_rise: u8,
    pub pred_fall: u8,
    pub pred_rise: u8,
    pub rate_fall_on: bool,
    pub rate_rise_on: bool,
    pub pred_fall_on: bool,
    pub pred_rise_on: bool,
    pub high_alarm_on: bool,
    pub repeat_low: u8,
    pub repeat_high: u8,
    pub target_low: u16,
    pub target_high: u16,
    pub low_alarm: u16,
    pub high_alarm: u16,
    pub calibrations: u16,
    pub last_cal_t: u32,
    pub last_cal: u16,
    // Seam — the next milestone adds the 144-entry record ring (oldest first)
    // and the last-record number here.
}

#[derive(Clone, Copy, Debug)]
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self(if seed == 0 {
            0x9e37_79b9_7f4a_7c15
        } else {
            seed
        })
    }

    // xorshift64*
    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    pub fn fill(&mut self, out: &mut [u8]) {
        for b in out {
            *b = self.next_u64() as u8;
        }
    }
}

impl Default for E3State {
    fn default() -> Self {
        Self {
            serial: [0u8; E3_SERIAL_LEN + 1],
            sensor_id: [0u8; E3_SENSOR_ID_LEN],
            addr: [0u8; 6],
            activated: 0,
            inserted: 0,
            clock_offset: 0,
            tz_offset: 0,
            battery: 95,
            signal: 80,
            app_version: [0; 4],
            disconnect_secs: 300,
            vibrate: true,
            rate_fall: 25,
            rate_rise: 25,
            pred_fall: 20,
            pred_rise: 20,
            rate_fall_on: false,
            rate_rise_on: false,
            pred_fall_on: false,
            pred_rise_on: false,
            high_alarm_on: true,
            repeat_low: 15,
            repeat_high: 30,
            target_low: 70,
            target_high: 180,
            low_alarm: 65,
            high_alarm: 250,
            calibrations: 0,
            last_cal_t: 0,
            last_cal: 0,
        }
    }
}

impl E3State {
    pub fn fresh(rng: &mut Rng, now: i64) -> Self {
        let mut st = Self::default();
        st.serial[0] = b'9';
        let mut n = rng.next_u64() % 1_000_000;
        for b in st.serial[1..E3_SERIAL_LEN].iter_mut().rev() {
            *b = b'0' + (n % 10) as u8;
            n /= 10;
        }
        rng.fill(&mut st.sensor_id);
        rng.fill(&mut st.addr);
        st.addr[5] |= 0xC0; // NimBLE random-static address type
        st.activated = now;
        st.inserted = now;
        st
    }
}

pub trait E3Io {
    fn send(&mut self, data: &[u8]);
    fn now(&self) -> i64;
    fn disconnect(&mut self) {}
    fn advertise(&mut self, _on: bool, _name: &str, _addr: &[u8; 6]) {}
    fn log(&mut self, _msg: &str) {}
}

pub struct Eversense<Io: E3Io> {
    pub st: E3State,
    pub io: Io,
    pub rng: Rng,
    pub tx: [u8; TX_MAX],
    pub tx_len: usize,
    pub mtu: u16,
}

impl<Io: E3Io> Eversense<Io> {
    pub fn new(io: Io, seed: u64) -> Self {
        let mut rng = Rng::new(seed);
        let now = io.now();
        let st = E3State::fresh(&mut rng, now);
        Self {
            st,
            io,
            rng,
            tx: [0u8; TX_MAX],
            tx_len: 0,
            mtu: 23, // BLE's default ATT MTU until the peer negotiates one
        }
    }

    pub fn now_tx(&self) -> i64 {
        self.io.now() + i64::from(self.st.clock_offset)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TestIo {
        now: i64,
    }

    impl E3Io for TestIo {
        fn send(&mut self, _data: &[u8]) {}
        fn now(&self) -> i64 {
            self.now
        }
    }

    #[test]
    fn fresh_seeds_documented_defaults() {
        let now = 1_786_801_642;
        let st = E3State::fresh(&mut Rng::new(42), now);
        assert_eq!(st.activated, now);
        assert_eq!(st.inserted, now);
        assert_eq!(st.battery, 95);
        assert_eq!(st.signal, 80);
        assert_eq!(st.app_version, [0u8; 4]);
        assert_eq!(st.disconnect_secs, 300);
        assert!(st.vibrate);
        assert_eq!((st.rate_fall, st.rate_rise), (25u8, 25u8));
        assert_eq!((st.pred_fall, st.pred_rise), (20u8, 20u8));
        assert!(!st.rate_fall_on && !st.rate_rise_on);
        assert!(!st.pred_fall_on && !st.pred_rise_on);
        assert!(st.high_alarm_on);
        assert_eq!((st.repeat_low, st.repeat_high), (15u8, 30u8));
        assert_eq!((st.target_low, st.target_high), (70u16, 180u16));
        assert_eq!((st.low_alarm, st.high_alarm), (65u16, 250u16));
        assert_eq!(st.calibrations, 0);
        assert_eq!(st.last_cal_t, 0);
        assert_eq!(st.last_cal, 0);
        assert_eq!(st.clock_offset, 0);
        assert_eq!(st.tz_offset, 0);
    }

    #[test]
    fn serial_is_nine_followed_by_six_digits() {
        let st = E3State::fresh(&mut Rng::new(1), 0);
        assert_eq!(st.serial[0], b'9');
        assert!(st.serial[1..E3_SERIAL_LEN]
            .iter()
            .all(|b| b.is_ascii_digit()));
        assert_eq!(st.serial[E3_SERIAL_LEN], 0);
    }

    #[test]
    fn addr_carries_static_address_type() {
        let st = E3State::fresh(&mut Rng::new(2), 0);
        assert_eq!(st.addr[5] & 0xC0, 0xC0);
    }

    #[test]
    fn rng_is_deterministic_and_nonzero_from_seed_zero() {
        let mut a = Rng::new(42);
        let mut b = Rng::new(42);
        for _ in 0..8 {
            assert_eq!(a.next_u64(), b.next_u64());
        }
        let mut z = Rng::new(0);
        assert_ne!(z.next_u64(), 0);
    }

    #[test]
    fn now_tx_adds_clock_offset() {
        let mut ev = Eversense::new(TestIo { now: 1000 }, 7);
        assert_eq!(ev.now_tx(), 1000);
        ev.st.clock_offset = 5;
        assert_eq!(ev.now_tx(), 1005);
        ev.st.clock_offset = -5;
        assert_eq!(ev.now_tx(), 995);
    }
}
