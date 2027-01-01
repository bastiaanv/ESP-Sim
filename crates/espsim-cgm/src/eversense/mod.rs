//! Simulated Senseonics Eversense E3 transmitter core.
//!
//! TEST EQUIPMENT ONLY: the glucose readings are made up. Never let an app
//! that controls a real pump or pod read them. "Eversense" is Senseonics'
//! trademark; this is an independent tool.
//!
//! SPDX-License-Identifier: GPL-3.0-or-later

pub mod codec;
pub mod commands;
pub mod persist;
pub mod registers;

pub use persist::{decode_state, encode_state, E3_STATE_VERSION};

use alloc::format;
use alloc::vec::Vec;

pub const E3_SERIAL_LEN: usize = 7;
pub const E3_SENSOR_ID_LEN: usize = 10;
// The service and its two characteristics. NimBLE wants the 128-bit value
// reversed: c3230001-9308-47ae-ac12-3d030892a211,
// 6eb0f021-a7ba-7e7d-66c9-6d813f01d273 (write), and
// 6eb0f024-bd60-7aaa-25a7-0029573f4f23 (notify).
pub const E3_SVC_UUID_LE: [u8; 16] = [
    0x11, 0xa2, 0x92, 0x08, 0x03, 0x3d, 0x12, 0xac, 0xae, 0x47, 0x08, 0x93, 0x01, 0x00, 0x23, 0xc3,
];
pub const E3_REQ_UUID_LE: [u8; 16] = [
    0x73, 0xd2, 0x01, 0x3f, 0x81, 0x6d, 0xc9, 0x66, 0x7d, 0x7e, 0xba, 0xa7, 0x21, 0xf0, 0xb0, 0x6e,
];
pub const E3_RSP_UUID_LE: [u8; 16] = [
    0x23, 0x4f, 0x3f, 0x57, 0x29, 0x00, 0xa7, 0x25, 0xaa, 0x7a, 0x60, 0xbd, 0x24, 0xf0, 0xb0, 0x6e,
];
// Largest E3 answer: 16 bytes.
pub const TX_MAX: usize = 24;
// 12 hours of readings, one every 5 minutes.
pub const EV_STORE: usize = 144;
pub const EV_KEEPALIVE_EVERY: i64 = 60;
pub const EV_E3_SESSION: i64 = 180 * 86_400;
pub const READING_INTERVAL: i64 = 300;
pub const EV_TREND_DOWN_FAST: u8 = 1;
pub const EV_TREND_DOWN: u8 = 2;
pub const EV_TREND_FLAT: u8 = 4;
pub const EV_TREND_UP: u8 = 8;
pub const EV_TREND_UP_FAST: u8 = 16;
// The glucose wave completes one cycle an hour.
const WAVE_PERIOD: f64 = 3600.0;

#[derive(Clone, Copy, Debug, PartialEq, serde::Deserialize, serde::Serialize)]
pub struct E3Record {
    pub rec: u32,
    pub t: i64,
    pub glucose: u16,
    pub trend: u8,
}

#[derive(Clone, Debug, PartialEq, serde::Deserialize, serde::Serialize)]
pub struct E3State {
    pub serial: [u8; E3_SERIAL_LEN + 1],
    pub sensor_id: [u8; E3_SENSOR_ID_LEN],
    pub addr: [u8; 6],
    pub activated: i64,
    pub inserted: i64,
    pub clock_offset: i64,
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
    pub records: Vec<E3Record>, // oldest first
    pub last_rec: u32,
    pub next_reading: u32, // slot of the next reading due, counted from activation
    pub glucose: u16,
    pub trend: i8, // tenths of mg/dL per minute; the wave's amplitude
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
            records: Vec::new(),
            last_rec: 0,
            next_reading: 0,
            glucose: 120,
            trend: 0,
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

    pub fn record(&self, rec: u32) -> Option<&E3Record> {
        let first = self.records.first()?;
        let last = self.records.last()?;
        if rec < first.rec || rec > last.rec {
            return None;
        }
        self.records.get((rec - first.rec) as usize)
    }
}

pub trait E3Io {
    fn send(&mut self, data: &[u8]);
    fn now(&self) -> i64;
    fn disconnect(&mut self) {}
    fn advertise(&mut self, _on: bool, _name: &str, _addr: &[u8; 6]) {}
    fn log(&mut self, _msg: &str) {}
    // The versioned state blob after a change; the default lets the core run
    // without persistence.
    fn save(&mut self, _blob: &[u8]) {}
}

/// Where the serial ends: the C reference read it as a C string, so the air
/// and the logs carry the digits only, not a NUL-padded field.
pub fn serial_str_len(serial: &[u8; E3_SERIAL_LEN + 1]) -> usize {
    serial
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(E3_SERIAL_LEN)
        .min(E3_SERIAL_LEN)
}

pub struct Eversense<Io: E3Io> {
    pub st: E3State,
    pub io: Io,
    pub rng: Rng,
    pub tx: [u8; TX_MAX],
    pub tx_len: usize,
    pub mtu: u16,
    pub connected: bool,
    pub subscribed: bool,
    pub signal_loss: bool,
    pub advertising: bool,
    pub keepalive_due: bool,
    pub last_keepalive: i64,
    pub wave_t0: i64, // -1 until the first reading after the glucose was set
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
            connected: false,
            subscribed: false,
            signal_loss: false,
            advertising: false,
            keepalive_due: false,
            last_keepalive: 0,
            wave_t0: -1,
        }
    }

    /// Rebuild from a stored blob. A blob of another version, another size, or
    /// corrupt content is discarded and a fresh sensor takes its place — and
    /// is saved, as C's ev_new_sensor does.
    pub fn restore(io: Io, blob: &[u8], seed: u64) -> Self {
        let mut ev = Self::new(io, seed);
        match persist::decode_state(blob) {
            Some(st) => ev.st = st,
            None => ev.save(),
        }
        ev
    }

    fn save(&mut self) {
        let blob = persist::encode_state(&self.st);
        self.io.save(&blob);
    }

    pub fn now_tx(&self) -> i64 {
        self.io.now() + self.st.clock_offset
    }

    pub fn may_push(&self) -> bool {
        self.connected && self.subscribed
    }

    fn advertise(&mut self, on: bool) {
        if on == self.advertising {
            return;
        }
        self.advertising = on;
        let mut name = [0u8; 1 + E3_SERIAL_LEN];
        name[0] = b'D';
        let n = serial_str_len(&self.st.serial);
        name[1..1 + n].copy_from_slice(&self.st.serial[..n]);
        self.io.advertise(
            on,
            core::str::from_utf8(&name[..1 + n]).unwrap_or(""),
            &self.st.addr,
        );
    }

    // A connection ends the advertising set and any queued traffic.
    pub fn on_connect(&mut self) {
        self.connected = true;
        self.subscribed = false;
        self.mtu = 23;
        self.keepalive_due = false;
        self.tx_len = 0;
        self.advertise(false);
        self.io.log("phone connected");
    }

    pub fn on_disconnect(&mut self) {
        if !self.connected {
            return;
        }
        self.connected = false;
        self.subscribed = false;
        self.tx_len = 0;
        self.io.log("phone disconnected");
        self.tick();
    }

    pub fn on_subscribe(&mut self, on: bool) {
        self.subscribed = on;
        self.io
            .log(&format!("notifications {}", if on { "on" } else { "off" }));
    }

    // Signal loss keeps the readings coming; the radio goes quiet until it ends.
    pub fn set_signal_loss(&mut self, lost: bool) {
        self.signal_loss = lost;
        if lost && self.connected {
            self.io.disconnect();
        }
        self.tick();
    }

    // The panel's glucose: readings centre on it and the wave starts over.
    pub fn set_glucose(&mut self, glucose: u16, trend: i8) {
        self.st.glucose = glucose.clamp(40, 400);
        self.st.trend = trend;
        self.wave_t0 = -1;
        self.save();
    }

    pub fn add_reading(&mut self, glucose: u16) {
        let prev = self.st.records.last().copied();
        let mut t = self.now_tx();
        if let Some(p) = prev {
            if t <= p.t {
                t = p.t + 1; // never before the last one's, whatever the clock did
            }
        }
        self.st.last_rec += 1;
        self.st.records.push(E3Record {
            rec: self.st.last_rec,
            t,
            glucose,
            trend: prev.map_or(EV_TREND_FLAT, |p| trend_of(p.glucose, glucose)),
        });
        if self.st.records.len() > EV_STORE {
            self.st.records.copy_within(1.., 0);
            self.st.records.pop();
        }
        self.save();
        if self.may_push() {
            self.keepalive_due = true;
        }
    }

    // The radio side: the advertising set and the keep-alive timer.
    pub fn tick(&mut self) {
        self.advertise(!self.connected && !self.signal_loss);
        let now = self.now_tx();
        if self.may_push() && now - self.last_keepalive >= EV_KEEPALIVE_EVERY {
            self.keepalive_due = true;
        }
    }

    // Make the reading that is due on the five-minute schedule.
    pub fn poll(&mut self) {
        let now = self.now_tx();
        if now - self.st.activated >= EV_E3_SESSION {
            return; // the session is over; the radio keeps running
        }
        let n = if now > self.st.activated {
            ((now - self.st.activated) / READING_INTERVAL) as u32
        } else {
            0
        };
        if self.st.next_reading > n + 1 {
            // A slot ahead of the clock — a save from another interval, or the
            // clock moved back: the reading is due now, not hours away.
            self.io.log(&format!(
                "next reading was due at slot {}, now at {}: resetting",
                self.st.next_reading, n
            ));
            self.st.next_reading = n;
        }
        if self.st.records.is_empty() || n >= self.st.next_reading {
            let g = self.reading(n);
            // The save inside add_reading must see the advanced slot, or a
            // reboot at the same slot stores the reading twice.
            self.st.next_reading = n + 1;
            self.add_reading(g);
        }
    }

    fn reading(&mut self, n: u32) -> u16 {
        if self.st.trend == 0 {
            return self.st.glucose;
        }
        let t = self.st.activated + i64::from(n) * READING_INTERVAL;
        if self.wave_t0 < 0 {
            self.wave_t0 = t; // the wave starts at the first reading after the set
        }
        let slope = f64::from(self.st.trend) / 10.0; // mg/dL per minute
        let w = 2.0 * core::f64::consts::PI / WAVE_PERIOD;
        let amp = libm::fabs(slope) / (w * 60.0);
        let ph = w * (t - self.wave_t0) as f64;
        let g = libm::round(
            f64::from(self.st.glucose) + (if slope >= 0.0 { amp } else { -amp }) * libm::sin(ph),
        ) as i32;
        g.clamp(40, 400) as u16
    }
}

fn trend_of(prev: u16, now: u16) -> u8 {
    let d = i32::from(now) - i32::from(prev);
    if d <= -10 {
        EV_TREND_DOWN_FAST
    } else if d <= -5 {
        EV_TREND_DOWN
    } else if d < 5 {
        EV_TREND_FLAT
    } else if d < 10 {
        EV_TREND_UP
    } else {
        EV_TREND_UP_FAST
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // The only automated check these bytes can get: the firmware crate has no
    // host tests, and a reversed UUID is a silently wrong service.
    fn dashed(le: &[u8; 16]) -> alloc::string::String {
        use alloc::format;
        let mut be = *le;
        be.reverse();
        let hex: alloc::vec::Vec<alloc::string::String> =
            be.iter().map(|b| format!("{b:02x}")).collect();
        format!(
            "{}-{}-{}-{}-{}",
            hex[0..4].concat(),
            hex[4..6].concat(),
            hex[6..8].concat(),
            hex[8..10].concat(),
            hex[10..16].concat()
        )
    }

    #[test]
    fn uuid_constants_spell_the_documented_uuids() {
        assert_eq!(
            dashed(&E3_SVC_UUID_LE),
            "c3230001-9308-47ae-ac12-3d030892a211"
        );
        assert_eq!(
            dashed(&E3_REQ_UUID_LE),
            "6eb0f021-a7ba-7e7d-66c9-6d813f01d273"
        );
        assert_eq!(
            dashed(&E3_RSP_UUID_LE),
            "6eb0f024-bd60-7aaa-25a7-0029573f4f23"
        );
    }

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

    #[derive(Default)]
    struct NameIo {
        name: alloc::string::String,
    }

    impl E3Io for NameIo {
        fn send(&mut self, _data: &[u8]) {}
        fn now(&self) -> i64 {
            0
        }
        fn advertise(&mut self, _on: bool, name: &str, _addr: &[u8; 6]) {
            self.name.clear();
            self.name.push_str(name);
        }
    }

    fn advertised(serial: &[u8]) -> (alloc::string::String, alloc::string::String) {
        let mut ev = Eversense::new(NameIo::default(), 3);
        ev.st.serial = [0u8; E3_SERIAL_LEN + 1];
        ev.st.serial[..serial.len()].copy_from_slice(serial);
        ev.tick(); // not connected: the set goes up
        assert!(ev.advertising);
        let on_air = ev.io.name.clone();
        ev.on_connect(); // the teardown names the same transmitter
        (on_air, ev.io.name.clone())
    }

    // A short serial is a C string, not a NUL-padded field: the air carries
    // "D1234", not "D1234\0\0\0".
    #[test]
    fn short_serial_advertises_without_padding() {
        let (on_air, teardown) = advertised(b"1234");
        assert_eq!(on_air, "D1234");
        assert_eq!(teardown, on_air);
        assert_eq!(on_air.len(), 1 + serial_str_len(b"1234\0\0\0\0"));
    }

    #[test]
    fn full_serial_advertises_all_seven_digits() {
        let (on_air, teardown) = advertised(b"1234567");
        assert_eq!(on_air, "D1234567");
        assert_eq!(teardown, on_air);
        // Eight bytes of name plus the 3-byte flags and 18-byte UUID fill the
        // 31-byte advertisement exactly.
        assert_eq!(on_air.len(), 1 + E3_SERIAL_LEN);
    }
}
