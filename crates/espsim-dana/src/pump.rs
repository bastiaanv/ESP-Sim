//! The pump's state, and what is done to it on the pump itself.
//!
//! Insulin is in hundredths of a unit (`cu`), rates in hundredths per hour.
//!
//! SPDX-License-Identifier: GPL-3.0-or-later

use alloc::collections::VecDeque;
use alloc::vec::Vec;

use crate::codec::{Cipher, Reassembler, CHUNK};
use crate::{alarm, time};

/// Records kept of each history.
pub const HISTORY_CAP: usize = 256;
pub const PROFILES: usize = 4;
/// A tube prime of this much lifts the "not primed" block. A real pump accepted
/// a bolus after 4.00 U; the lowest amount that does it is not known.
pub const PRIME_ENOUGH_CU: u32 = 400;
/// Insulin on board counts down evenly over this long. That fits what a real
/// pump reported, closely but not exactly.
const IOB_SECS: i64 = 4 * 3600;

/// Review history (`0x1F`) record types.
pub(crate) mod record {
    pub const BOLUS: u8 = 0x02;
    pub const PRIME: u8 = 0x04;
    pub const REFILL: u8 = 0x05;
    pub const TEMP_BASAL: u8 = 0x08;
    pub const SUSPEND: u8 = 0x09;
    pub const ALARM: u8 = 0x0A;
    pub const BASAL_HOUR: u8 = 0x0B;
}

/// Event history (`0xC2`) codes.
pub(crate) mod event {
    pub const TEMP_START: u8 = 1;
    pub const TEMP_STOP: u8 = 2;
    pub const EXTENDED_START: u8 = 3;
    pub const EXTENDED_STOP: u8 = 4;
    pub const BOLUS: u8 = 5;
    pub const DUAL_BOLUS: u8 = 6;
    pub const DUAL_EXTENDED_START: u8 = 7;
    pub const DUAL_EXTENDED_STOP: u8 = 8;
    pub const SUSPEND_ON: u8 = 9;
    pub const SUSPEND_OFF: u8 = 10;
    pub const REFILL: u8 = 11;
    pub const PRIME_TUBE: u8 = 12;
    pub const PROFILE_CHANGE: u8 = 13;
    pub const PRIME_CANNULA: u8 = 15;
    pub const TIME_CHANGE: u8 = 16;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    pub max_basal_cu_h: u16,
    pub max_bolus_cu: u16,
    pub max_daily_cu: u16,
    pub profiles: [[u16; 24]; PROFILES],
    pub profile: u8,
    /// The user options as `0x72` answers them.
    pub user_options: [u8; 20],
    /// Hours east of UTC.
    pub timezone: i8,
}

impl Default for Settings {
    fn default() -> Self {
        #[rustfmt::skip]
        let user_options = [
            0, 0, 1, 15, 15, 1, 0, 8, 20, // 24 h, beep, 15 s screen, mg/dl, 8 h shutdown, 20 U low
            30, 0, 0x2C, 0x01,            // cannula 0.30 U, refill 300 U
            1, 0, 0, 0, 0,                // selectable languages
            100, 0,                       // target glucose
        ];
        Self {
            max_basal_cu_h: 300,
            max_bolus_cu: 2500,
            max_daily_cu: 10_000,
            profiles: [[50; 24]; PROFILES],
            profile: 0,
            user_options,
            timezone: 0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TempBasal {
    pub percent: u16,
    pub start_ms: i64,
    pub end_ms: i64,
}

/// An extended bolus, or the extended part of a dual bolus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Extended {
    pub amount_cu: u16,
    pub delivered_cu: u16,
    pub half_hours: u8,
    pub start_ms: i64,
    pub dual: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Bolus {
    pub amount_cu: u16,
    pub delivered_cu: u16,
    pub start_ms: i64,
    pub step_ms: u32,
    pub next_ms: i64,
    pub dual: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Total {
    Basal,
    Bolus,
}

/// What the pump shows, for a panel or a screen.
#[derive(Debug, Clone, Copy)]
pub struct Status {
    pub reservoir_cu: u32,
    pub battery: u8,
    pub basal_cu_h: u16,
    pub temp: Option<TempBasal>,
    pub extended: Option<Extended>,
    /// Amount and delivered so far.
    pub bolus: Option<(u16, u16)>,
    pub daily_cu: u32,
    pub suspended: bool,
    pub primed: bool,
    pub daily_max_reached: bool,
    pub alarm: Option<u8>,
    pub connected: bool,
}

#[derive(Debug)]
pub struct DanaPump {
    pub(crate) name: [u8; 10],
    pub(crate) key: [u8; 6],
    pub settings: Settings,
    pub(crate) reservoir_cu: u32,
    pub(crate) battery: u8,
    pub(crate) suspended: bool,
    pub(crate) primed: bool,
    pub(crate) alarm: Option<u8>,
    pub(crate) temp: Option<TempBasal>,
    pub(crate) extended: Option<Extended>,
    pub(crate) bolus: Option<Bolus>,
    pub(crate) last_bolus: (i64, u16),
    /// Bolus and extended bolus insulin by the minute, `(seconds, cu)`, for
    /// the insulin on board.
    pub(crate) doses: VecDeque<(i64, u16)>,
    /// Pump clock minus the caller's clock.
    pub(crate) clock_offset_ms: i64,
    pub(crate) last_ms: i64,
    pub(crate) day: i64,
    pub(crate) daily_basal_cu: u32,
    pub(crate) daily_bolus_cu: u32,
    /// Basal owed but not yet a whole hundredth, in cu/h * % * ms.
    pub(crate) basal_owed: u64,
    pub(crate) hour_basal_cu: u16,
    pub(crate) records: VecDeque<[u8; 10]>,
    pub(crate) events: VecDeque<[u8; 11]>,
    pub(crate) next_event: u16,

    // The link. Not saved.
    pub(crate) connected: bool,
    pub(crate) cipher: Option<Cipher>,
    pub(crate) rx: Reassembler,
    pub(crate) tx: VecDeque<Vec<u8>>,
}

impl DanaPump {
    /// `name` is what the pump advertises: three letters, five digits, two
    /// letters. `key` is the six-digit pairing key.
    pub fn new(name: [u8; 10], key: [u8; 6], now_ms: i64) -> Self {
        Self {
            name,
            key,
            settings: Settings::default(),
            reservoir_cu: 30_000,
            battery: 100,
            suspended: false,
            primed: true,
            alarm: None,
            temp: None,
            extended: None,
            bolus: None,
            last_bolus: (0, 0),
            doses: VecDeque::new(),
            clock_offset_ms: 0,
            last_ms: now_ms,
            day: now_ms.div_euclid(86_400_000),
            daily_basal_cu: 0,
            daily_bolus_cu: 0,
            basal_owed: 0,
            hour_basal_cu: 0,
            records: VecDeque::new(),
            events: VecDeque::new(),
            next_event: 0,
            connected: false,
            cipher: None,
            rx: Reassembler::default(),
            tx: VecDeque::new(),
        }
    }

    pub fn name(&self) -> &[u8; 10] {
        &self.name
    }

    pub fn set_name(&mut self, name: [u8; 10]) {
        self.name = name;
    }

    pub fn key(&self) -> &[u8; 6] {
        &self.key
    }

    pub fn set_key(&mut self, key: [u8; 6]) {
        self.key = key;
    }

    pub fn status(&self) -> Status {
        Status {
            reservoir_cu: self.reservoir_cu,
            battery: self.battery,
            basal_cu_h: self.scheduled_rate(self.pump_ms(self.last_ms)),
            temp: self.temp,
            extended: self.extended,
            bolus: self.bolus.map(|b| (b.amount_cu, b.delivered_cu)),
            daily_cu: self.daily_total_cu(),
            suspended: self.suspended,
            primed: self.primed,
            daily_max_reached: self.daily_max_reached(),
            alarm: self.alarm,
            connected: self.connected,
        }
    }

    // ---- derived ------------------------------------------------------------

    pub(crate) fn pump_ms(&self, now_ms: i64) -> i64 {
        now_ms.saturating_add(self.clock_offset_ms)
    }

    /// The pump's UTC time in seconds.
    pub(crate) fn secs(&self) -> i64 {
        self.pump_ms(self.last_ms).div_euclid(1000)
    }

    pub(crate) fn local_ms(&self, pump_ms: i64) -> i64 {
        pump_ms + i64::from(self.settings.timezone) * 3_600_000
    }

    pub(crate) fn scheduled_rate(&self, pump_ms: i64) -> u16 {
        let hour = self.local_ms(pump_ms).div_euclid(3_600_000).rem_euclid(24);
        let p = usize::from(self.settings.profile) % PROFILES;
        self.settings.profiles[p][hour as usize]
    }

    pub(crate) fn daily_total_cu(&self) -> u32 {
        self.daily_basal_cu + self.daily_bolus_cu
    }

    pub(crate) fn daily_max_reached(&self) -> bool {
        self.daily_total_cu() >= u32::from(self.settings.max_daily_cu)
    }

    /// No insulin of any kind goes out.
    pub(crate) fn stopped(&self) -> bool {
        self.suspended
            || !self.primed
            || self.daily_max_reached()
            || self.reservoir_cu == 0
            || self.alarm_halts()
    }

    /// An alarm on the screen that means nothing can be delivered. A warning,
    /// such as a low battery, does not.
    pub(crate) fn alarm_halts(&self) -> bool {
        matches!(
            self.alarm,
            Some(
                alarm::BATTERY_EMPTY
                    | alarm::PUMP_ERROR
                    | alarm::OCCLUSION
                    | alarm::SHUTDOWN
                    | alarm::EMPTY_RESERVOIR
                    | alarm::CHECK_SHAFT
            )
        )
    }

    /// Byte 15 of the status.
    pub(crate) fn error_state(&self) -> u8 {
        u8::from(self.suspended)
            | (u8::from(self.daily_max_reached()) << 1)
            | (u8::from(!self.primed) << 4)
    }

    pub(crate) fn add_dose(&mut self, cu: u16) {
        let now = self.secs();
        while self.doses.front().is_some_and(|d| now - d.0 >= IOB_SECS) {
            self.doses.pop_front();
        }
        match self.doses.back_mut() {
            Some(d) if d.0 / 60 == now / 60 => d.1 = d.1.saturating_add(cu),
            // The bound holds even if the clock is set back again and again.
            _ => {
                if self.doses.len() >= HISTORY_CAP {
                    self.doses.pop_front();
                }
                self.doses.push_back((now, cu));
            }
        }
    }

    pub(crate) fn iob_cu(&self) -> u32 {
        let now = self.secs();
        let left: i64 = self
            .doses
            .iter()
            .map(|&(at, cu)| i64::from(cu) * (IOB_SECS - (now - at).clamp(0, IOB_SECS)))
            .sum();
        ((left + IOB_SECS / 2) / IOB_SECS) as u32
    }

    // ---- history ------------------------------------------------------------

    pub(crate) fn push_record(&mut self, kind: u8, at_secs: i64, code: u8, value: u16) {
        let mut r = [0u8; 10];
        r[0] = kind;
        r[1..7].copy_from_slice(&time::to_bytes(at_secs));
        r[7] = code;
        r[8..10].copy_from_slice(&value.to_be_bytes());
        if self.records.len() >= HISTORY_CAP {
            self.records.pop_front();
        }
        self.records.push_back(r);
    }

    pub(crate) fn push_event(&mut self, code: u8, at_secs: i64, p1: u16, p2: u16) {
        let mut e = [0u8; 11];
        e[0..2].copy_from_slice(&self.next_event.to_be_bytes());
        e[2] = code;
        e[3..7].copy_from_slice(&(at_secs.clamp(0, i64::from(u32::MAX)) as u32).to_be_bytes());
        e[7..9].copy_from_slice(&p1.to_be_bytes());
        e[9..11].copy_from_slice(&p2.to_be_bytes());
        self.next_event = self.next_event.wrapping_add(1);
        if self.events.len() >= HISTORY_CAP {
            self.events.pop_front();
        }
        self.events.push_back(e);
    }

    /// The reservoir as a history value.
    fn reservoir_value(&self) -> u16 {
        self.reservoir_cu.min(u32::from(u16::MAX)) as u16
    }

    // ---- things done on the pump, or by the pump ----------------------------

    /// Stop delivery. Ends a running bolus and extended bolus; a resume does
    /// not start them again.
    pub fn suspend(&mut self) {
        if self.suspended {
            return;
        }
        self.end_boluses();
        self.suspended = true;
        let (at, value) = (self.secs(), self.reservoir_value());
        self.push_record(record::SUSPEND, at, b'O', value);
        self.push_event(event::SUSPEND_ON, at, 0, 0);
    }

    pub fn resume(&mut self) {
        if !self.suspended {
            return;
        }
        self.suspended = false;
        let (at, value) = (self.secs(), self.reservoir_value());
        self.push_record(record::SUSPEND, at, b'F', value);
        self.push_event(event::SUSPEND_OFF, at, 0, 0);
    }

    /// A new reservoir. Cancels a temp basal, and nothing is delivered until
    /// the tube has been primed.
    pub fn refill(&mut self, amount_cu: u16) {
        self.end_boluses();
        self.cancel_temp();
        self.reservoir_cu = u32::from(amount_cu);
        self.primed = false;
        let at = self.secs();
        self.push_record(record::REFILL, at, b'R', amount_cu);
        self.push_event(event::REFILL, at, amount_cu, 0);
    }

    pub fn prime_tube(&mut self, amount_cu: u16) {
        self.prime(amount_cu, b'P', event::PRIME_TUBE);
        if u32::from(amount_cu) >= PRIME_ENOUGH_CU {
            self.primed = true;
        }
    }

    pub fn prime_cannula(&mut self, amount_cu: u16) {
        self.prime(amount_cu, b'C', event::PRIME_CANNULA);
    }

    fn prime(&mut self, amount_cu: u16, letter: u8, code: u8) {
        self.reservoir_cu = self.reservoir_cu.saturating_sub(u32::from(amount_cu));
        let at = self.secs();
        self.push_record(record::PRIME, at, letter, amount_cu);
        self.push_event(code, at, amount_cu, 0);
    }

    pub fn set_reservoir(&mut self, amount_cu: u32) {
        self.reservoir_cu = amount_cu.min(u32::from(u16::MAX));
    }

    pub fn set_battery(&mut self, percent: u8) {
        self.battery = percent.min(100);
    }

    pub fn clock_offset_ms(&self) -> i64 {
        self.clock_offset_ms
    }

    pub fn pump_time_secs(&self) -> i64 {
        self.secs()
    }

    /// Shift the simulated pump clock relative to the caller's clock without
    /// recording a time-change event (models unannounced RTC drift).
    pub fn set_clock_offset_ms(&mut self, offset_ms: i64) {
        self.clock_offset_ms = offset_ms;
        self.day = self
            .local_ms(self.pump_ms(self.last_ms))
            .div_euclid(86_400_000);
    }

    /// Put an alarm on the screen. Delivery of a bolus ends, a connected app
    /// gets the message, and no new connection is accepted until it is cleared.
    pub fn raise_alarm(&mut self, code: u8) {
        self.end_boluses();
        self.alarm = Some(code);
        // The history's letter. The ones for codes without a known letter show
        // as "check".
        let letter = match code {
            alarm::OCCLUSION => b'O',
            alarm::BATTERY_EMPTY | alarm::LOW_BATTERY => b'B',
            alarm::SHUTDOWN => b'S',
            alarm::BASAL_COMPARE => b'P',
            alarm::LOW_RESERVOIR | alarm::EMPTY_RESERVOIR => b'R',
            alarm::BASAL_MAX => b'M',
            alarm::DAILY_MAX => b'D',
            _ => b'C',
        };
        let (at, value) = (self.secs(), self.reservoir_value());
        self.push_record(record::ALARM, at, letter, value);
        self.notify(0x03, &[code, 0]);
    }

    /// Clear the alarm from the pump's screen. A cause that is still there,
    /// such as the daily maximum, keeps delivery stopped.
    pub fn clear_alarm(&mut self) {
        self.alarm = None;
    }

    // ---- link ---------------------------------------------------------------

    pub fn connect(&mut self) {
        self.disconnect();
        self.connected = true;
    }

    /// Delivery goes on: a real pump finishes a bolus without the phone.
    pub fn disconnect(&mut self) {
        self.connected = false;
        self.cipher = None;
        self.rx.clear();
        self.tx.clear();
    }

    /// The next notification, at most [`CHUNK`] bytes.
    pub fn pop_notification(&mut self) -> Option<Vec<u8>> {
        self.tx.pop_front()
    }

    pub(crate) fn send_frame(&mut self, frame: &[u8]) {
        for chunk in frame.chunks(CHUNK) {
            self.tx.push_back(chunk.to_vec());
        }
    }
}
