//! Tandem pump state, traits, clock, profiles, notifications, and IOB.
//!
//! SPDX-License-Identifier: GPL-3.0-or-later

use alloc::alloc::{alloc_zeroed, handle_alloc_error, Layout};
use alloc::boxed::Box;
use alloc::vec::Vec;
use core::fmt::Write;
use espsim_crypto::{hmac_sha256, EcJpake};

use crate::frame::TdReassembly;
use crate::msgs::{TdChr, TdMsg};

pub const TD_SERVICE_UUID16: u16 = 0xfdfb;
pub const TD_STATE_MAGIC: u32 = 0x5444_4d31; // "TDM1"
pub const TD_STATE_VERSION: u16 = 2;
pub const TD_SERIAL_MAX: usize = 12;
pub const TD_KEY_MAX: usize = 64;

pub const TD_IDP_PROFILES_MAX: usize = 6;
pub const TD_IDP_SEGMENTS_MAX: usize = 16;
pub const TD_IDP_NAME: usize = 17;

pub const TD_ALERTS_MAX: usize = 8;
pub const TD_ALERT_LOW_INSULIN: u8 = 0;
pub const TD_ALERT_LOW_POWER: u8 = 2;
pub const TD_ALARM_OCCLUSION: u8 = 2;
pub const TD_ALARM_RESUME_PUMP: u8 = 18;
pub const TD_ALARM_RESUME_PUMP2: u8 = 23;

pub const TD_HISTORY_SAVED: usize = 96;
pub const TD_HISTORY_STORED: usize = 22;
pub const TD_HISTORY_RECORD: usize = 26;

pub const TD_IOB_BOLUSES_MAX: usize = 64;
pub const TD_IOB_DEVIATIONS_MAX: usize = 80;
pub const TD_CYCLE_EVENTS_MAX: usize = 8;
pub const TD_BASAL_CYCLE_MS: i64 = 5 * 60 * 1000;
pub const TD_EPOCH_UNIX: i64 = 1_199_145_600; // 2008-01-01T00:00:00Z

pub const TD_QE_ALERT: u32 = 1;
pub const TD_QE_ALARM: u32 = 2;
pub const TD_QE_REMINDER: u32 = 4;
pub const TD_QE_MALFUNCTION: u32 = 8;
pub const TD_QE_CGM_ALERT: u32 = 16;
pub const TD_QE_PUMP_SUSPEND: u32 = 64;
pub const TD_QE_PUMP_RESUME: u32 = 128;
pub const TD_QE_BASAL_CHANGE: u32 = 512;
pub const TD_QE_BOLUS_CHANGE: u32 = 1024;
pub const TD_QE_BATTERY: u32 = 65536;
pub const TD_QE_REMAINING_INSULIN: u32 = 262144;

pub const TD_BOLUS_SOURCE_BLUETOOTH: u8 = 8;
pub const TD_BOLUS_STOPPED: u8 = 0;
pub const TD_BOLUS_COMPLETED: u8 = 3;
pub const TD_ERROR_INVALID_AUTHENTICATION: u8 = 9;

pub fn td_chr_uuid(chr: TdChr) -> &'static str {
    match chr {
        TdChr::CurrentStatus => "7b83fff6-9f77-4e5c-8064-aae2c24838b9",
        TdChr::QualifyingEvents => "7b83fff7-9f77-4e5c-8064-aae2c24838b9",
        TdChr::HistoryLog => "7b83fff8-9f77-4e5c-8064-aae2c24838b9",
        TdChr::Authorization => "7b83fff9-9f77-4e5c-8064-aae2c24838b9",
        TdChr::Control => "7b83fffc-9f77-4e5c-8064-aae2c24838b9",
        TdChr::ControlStream => "7b83fffd-9f77-4e5c-8064-aae2c24838b9",
    }
}

pub fn td_chr_writable(chr: TdChr) -> bool {
    chr != TdChr::HistoryLog
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TdPairingState {
    NotDiscoverable = 0,
    Discoverable = 1,
    PairStep1 = 2,
    PairStep2 = 3,
}

impl TdPairingState {
    pub const fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::NotDiscoverable),
            1 => Some(Self::Discoverable),
            2 => Some(Self::PairStep1),
            3 => Some(Self::PairStep2),
            _ => None,
        }
    }
}

pub fn td_manufacturer_data(state: TdPairingState) -> [u8; 3] {
    let last = match state {
        TdPairingState::PairStep1 => 0x11,
        TdPairingState::PairStep2 => 0x12,
        _ => 0x10,
    };
    [0x00, 0x01, last]
}

/// Session key derivation: `HMAC-SHA256(HMAC-SHA256(nonce, secret), [0x01])`.
pub fn td_session_key(nonce: &[u8; 8], secret: &[u8; 32]) -> [u8; 32] {
    let prk = hmac_sha256(nonce, secret);
    hmac_sha256(&prk, &[0x01])
}

/// Milliseconds as seconds matching Go's `time.Duration.Seconds()` rounding.
#[inline]
pub fn td_seconds(ms: i64) -> f64 {
    (ms / 1000) as f64 + ((ms % 1000) * 1_000_000) as f64 / 1e9
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TdNote {
    None = 0,
    Reminder = 1,
    Alert = 2,
    Alarm = 3,
    CgmAlert = 4,
    Malfunction = 5,
}

impl TdNote {
    pub const fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::None),
            1 => Some(Self::Reminder),
            2 => Some(Self::Alert),
            3 => Some(Self::Alarm),
            4 => Some(Self::CgmAlert),
            5 => Some(Self::Malfunction),
            _ => None,
        }
    }

    pub const fn event_bit(self) -> u32 {
        match self {
            Self::Alarm => TD_QE_ALARM,
            Self::Malfunction => TD_QE_MALFUNCTION,
            Self::Reminder => TD_QE_REMINDER,
            Self::CgmAlert => TD_QE_CGM_ALERT,
            _ => TD_QE_ALERT,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TdIdpSegment {
    pub start_minute: u16,
    pub basal_rate: u16,
    pub carb_ratio: u32,
    pub target_bg: u16,
    pub isf: u16,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TdIdpProfile {
    pub id: u8,
    pub n_segments: u8,
    pub carb_entry: bool,
    pub name: [u8; TD_IDP_NAME],
    pub insulin_duration: u16,
    pub max_bolus: u16,
    pub segments: [TdIdpSegment; TD_IDP_SEGMENTS_MAX],
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TdAlert {
    pub id: u32,
    pub fault_id: u32,
    pub category: u8,
    pub bit: u8,
}

/// Persistent pump state (kept compact: `size_of::<TandemState>() <= 4096`).
#[derive(Clone)]
pub struct TandemState {
    pub magic: u32,
    pub version: u16,
    pub serial: [u8; TD_SERIAL_MAX],
    pub pairing_code: [u8; 8],
    pub pairing_state: u8,
    pub paired: bool,
    pub long_term_key: [u8; 32],
    pub api_major: u8,
    pub api_minor: u8,

    pub clock_adjust_s: i32,

    pub profile_rate: u16,
    pub temp_active: bool,
    pub temp_percent: u8,
    pub temp_rate_id: u16,
    pub temp_start_ms: i64,
    pub temp_end_ms: i64,
    pub next_temp_rate_id: u16,
    pub suspended: bool,
    pub basal_cycle: bool,

    pub bolus_active: bool,
    pub bolus_source: u8,
    pub bolus_type: i8,
    pub bolus_id: u32,
    pub bolus_total: u32,
    pub bolus_delivered: f64,
    pub bolus_start_ms: i64,
    pub next_bolus_id: u32,
    pub last_bolus_valid: bool,
    pub last_bolus_source: u8,
    pub last_bolus_type: i8,
    pub last_bolus_end_reason: u8,
    pub last_bolus_id: u32,
    pub last_bolus_requested: u32,
    pub last_bolus_delivered: f64,
    pub last_bolus_end_ms: i64,
    pub last_bolus_since_reset: u32,

    pub reservoir: f64,
    pub battery: u8,
    pub cgm_sensor_type: u8,

    pub closed_loop: bool,
    pub control_iq_mode: i8,
    pub weight: u8,
    pub total_daily_insulin: u8,
    pub max_bolus: u32,
    pub max_bolus_default: u32,
    pub max_basal: u32,
    pub max_basal_default: u32,
    pub quick_bolus_enabled: i8,
    pub quick_bolus_entry_type: i8,
    pub quick_bolus_units: u16,
    pub quick_bolus_carbs: u16,
    pub annun_quick_bolus: i8,
    pub annun_bolus: i8,
    pub annun_reminder: i8,
    pub annun_alert: i8,
    pub annun_alarm: i8,
    pub sleep_schedule_written: bool,
    pub profiles: [TdIdpProfile; TD_IDP_PROFILES_MAX],
    pub n_profiles: u8,

    pub alerts: [TdAlert; TD_ALERTS_MAX],
    pub n_alerts: u8,
    pub last_alert_id: u32,

    pub history_next: u32,
    pub history_count: u8,
    pub history: [[u8; TD_HISTORY_STORED]; TD_HISTORY_SAVED],
}

impl Default for TandemState {
    fn default() -> Self {
        let mut serial = [0u8; TD_SERIAL_MAX];
        serial[..8].copy_from_slice(b"11223344");
        let mut pairing_code = [0u8; 8];
        pairing_code[..6].copy_from_slice(b"123456");

        let mut profiles = [TdIdpProfile::default(); TD_IDP_PROFILES_MAX];
        profiles[0].id = 1;
        profiles[0].name[..9].copy_from_slice(b"Profile 1");
        profiles[0].insulin_duration = 300;
        profiles[0].max_bolus = 25000;
        profiles[0].carb_entry = true;
        profiles[0].n_segments = 1;
        profiles[0].segments[0] = TdIdpSegment {
            start_minute: 0,
            basal_rate: 850,
            carb_ratio: 10000,
            target_bg: 110,
            isf: 50,
        };

        Self {
            magic: TD_STATE_MAGIC,
            version: TD_STATE_VERSION,
            serial,
            pairing_code,
            pairing_state: TdPairingState::PairStep1 as u8,
            paired: false,
            long_term_key: [0u8; 32],
            api_major: 3,
            api_minor: 5,
            clock_adjust_s: 0,
            profile_rate: 850,
            temp_active: false,
            temp_percent: 0,
            temp_rate_id: 0,
            temp_start_ms: 0,
            temp_end_ms: 0,
            next_temp_rate_id: 0,
            suspended: false,
            basal_cycle: false,
            bolus_active: false,
            bolus_source: 0,
            bolus_type: 0,
            bolus_id: 0,
            bolus_total: 0,
            bolus_delivered: 0.0,
            bolus_start_ms: 0,
            next_bolus_id: 0,
            last_bolus_valid: false,
            last_bolus_source: 0,
            last_bolus_type: 0,
            last_bolus_end_reason: 0,
            last_bolus_id: 0,
            last_bolus_requested: 0,
            last_bolus_delivered: 0.0,
            last_bolus_end_ms: 0,
            last_bolus_since_reset: 0,
            reservoir: 200.0,
            battery: 85,
            cgm_sensor_type: 1,
            closed_loop: false,
            control_iq_mode: 0,
            weight: 70,
            total_daily_insulin: 40,
            max_bolus: 25000,
            max_bolus_default: 10000,
            max_basal: 5000,
            max_basal_default: 3000,
            quick_bolus_enabled: 1,
            quick_bolus_entry_type: 0,
            quick_bolus_units: 500,
            quick_bolus_carbs: 2000,
            annun_quick_bolus: 0,
            annun_bolus: 0,
            annun_reminder: 0,
            annun_alert: 0,
            annun_alarm: 0,
            sleep_schedule_written: false,
            profiles,
            n_profiles: 1,
            alerts: [TdAlert::default(); TD_ALERTS_MAX],
            n_alerts: 0,
            last_alert_id: 0,
            history_next: 1,
            history_count: 0,
            history: [[0u8; TD_HISTORY_STORED]; TD_HISTORY_SAVED],
        }
    }
}

impl TandemState {
    pub fn default_state() -> Self {
        Self::default()
    }

    /// Initialize `self` in-place to match [`Self::default()`] without placing
    /// a temporary `TandemState` on the stack.
    #[inline(never)]
    pub fn init_default(&mut self) {
        unsafe {
            core::ptr::write_bytes(self as *mut Self, 0, 1);
        }
        self.magic = TD_STATE_MAGIC;
        self.version = TD_STATE_VERSION;
        self.serial[..8].copy_from_slice(b"11223344");
        self.pairing_code[..6].copy_from_slice(b"123456");
        self.pairing_state = TdPairingState::PairStep1 as u8;
        self.api_major = 3;
        self.api_minor = 5;
        self.profile_rate = 850;
        self.reservoir = 200.0;
        self.battery = 85;
        self.cgm_sensor_type = 1;
        self.weight = 70;
        self.total_daily_insulin = 40;
        self.max_bolus = 25000;
        self.max_bolus_default = 10000;
        self.max_basal = 5000;
        self.max_basal_default = 3000;
        self.quick_bolus_enabled = 1;
        self.quick_bolus_units = 500;
        self.quick_bolus_carbs = 2000;
        self.profiles[0].id = 1;
        self.profiles[0].name[..9].copy_from_slice(b"Profile 1");
        self.profiles[0].insulin_duration = 300;
        self.profiles[0].max_bolus = 25000;
        self.profiles[0].carb_entry = true;
        self.profiles[0].n_segments = 1;
        self.profiles[0].segments[0] = TdIdpSegment {
            start_minute: 0,
            basal_rate: 850,
            carb_ratio: 10000,
            target_bg: 110,
            isf: 50,
        };
        self.n_profiles = 1;
        self.history_next = 1;
    }

    /// Initialize `self` in-place with a random serial and pairing code.
    #[inline(never)]
    pub fn init_fresh(&mut self, io: &mut dyn TandemIo) {
        self.init_default();
        let mut r = [0u8; 8];
        io.random(&mut r);
        let serial = 10_000_000u32
            + ((u32::from(r[0]) << 16 | u32::from(r[1]) << 8 | u32::from(r[2])) % 90_000_000u32);
        let code = (u32::from(r[3]) << 16 | u32::from(r[4]) << 8 | u32::from(r[5])) % 1_000_000u32;
        write_decimal(&mut self.serial[..8], serial);
        write_decimal(&mut self.pairing_code[..6], code);
    }

    /// Allocate and initialize a default [`TandemState`] directly on the heap.
    #[inline(never)]
    pub fn default_boxed() -> Box<Self> {
        let layout = Layout::new::<Self>();
        let raw = unsafe { alloc_zeroed(layout) as *mut Self };
        if raw.is_null() {
            handle_alloc_error(layout);
        }
        let mut st = unsafe { Box::from_raw(raw) };
        st.init_default();
        st
    }

    /// Allocate and initialize a fresh [`TandemState`] directly on the heap.
    #[inline(never)]
    pub fn fresh_boxed(io: &mut dyn TandemIo) -> Box<Self> {
        let mut st = Self::default_boxed();
        st.init_fresh(io);
        st
    }

    pub fn fresh(io: &mut dyn TandemIo) -> Self {
        let mut st = Self::default();
        let mut r = [0u8; 8];
        io.random(&mut r);
        let serial = 10_000_000u32
            + ((u32::from(r[0]) << 16 | u32::from(r[1]) << 8 | u32::from(r[2])) % 90_000_000u32);
        let code = (u32::from(r[3]) << 16 | u32::from(r[4]) << 8 | u32::from(r[5])) % 1_000_000u32;
        write_decimal(&mut st.serial[..8], serial);
        write_decimal(&mut st.pairing_code[..6], code);
        st
    }

    pub fn is_valid(&self) -> bool {
        let code_len = self
            .pairing_code
            .iter()
            .position(|&b| b == 0)
            .unwrap_or(self.pairing_code.len());
        if self.magic != TD_STATE_MAGIC
            || self.version != TD_STATE_VERSION
            || code_len != 6
            || self.pairing_state > TdPairingState::PairStep2 as u8
        {
            return false;
        }
        if usize::from(self.n_profiles) > TD_IDP_PROFILES_MAX
            || usize::from(self.n_alerts) > TD_ALERTS_MAX
            || usize::from(self.history_count) > TD_HISTORY_SAVED
            || self.history_next <= u32::from(self.history_count)
        {
            return false;
        }
        self.profiles
            .iter()
            .take(usize::from(self.n_profiles))
            .all(|p| usize::from(p.n_segments) <= TD_IDP_SEGMENTS_MAX)
    }

    pub fn serial_str(&self) -> &str {
        let len = self
            .serial
            .iter()
            .position(|&b| b == 0)
            .unwrap_or(self.serial.len());
        core::str::from_utf8(&self.serial[..len]).unwrap_or("")
    }

    pub fn pairing_code_str(&self) -> &str {
        let len = self
            .pairing_code
            .iter()
            .position(|&b| b == 0)
            .unwrap_or(self.pairing_code.len());
        core::str::from_utf8(&self.pairing_code[..len]).unwrap_or("")
    }

    pub fn advertised_name(&self, out: &mut [u8; 24]) -> usize {
        let s = self.serial_str().as_bytes();
        let tail = if s.len() > 3 { &s[s.len() - 3..] } else { s };
        let prefix = b"Tandem Mobi ";
        out.fill(0);
        out[..prefix.len()].copy_from_slice(prefix);
        let n = tail.len().min(out.len() - prefix.len());
        out[prefix.len()..prefix.len() + n].copy_from_slice(&tail[..n]);
        prefix.len() + n
    }
}

fn write_decimal(dst: &mut [u8], mut val: u32) {
    for b in dst.iter_mut().rev() {
        *b = b'0' + (val % 10) as u8;
        val /= 10;
    }
}

/// Platform callbacks required by [`TandemPump`].
pub trait TandemIo {
    fn now_ms(&self) -> i64;
    fn utc_offset_s(&self) -> i32;
    fn random(&mut self, out: &mut [u8]);
    fn notify(&mut self, chr: TdChr, data: &[u8]);
    fn disconnect(&mut self);
    fn save(&mut self, _state: &TandemState) {}
    fn log(&mut self, _msg: &str) {}
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TdJpakeStep {
    Idle,
    Await1b,
    Await2,
    Await3,
    Await4,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct TdIobDose {
    pub at_ms: i64,
    pub units: f64,
    pub bolus_id: u32,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct TdIob {
    pub iob_type: i32,
    pub mudaliar: f64,
    pub mudaliar_total: f64,
    pub time_remaining_ms: i64,
    pub swan6hr: f64,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct TdCycleEvent {
    pub at_ms: i64,
    pub units: f64,
    pub kind: u8,
}

#[derive(Clone)]
pub struct TdBasalCycle {
    pub through_ms: i64,
    pub next_ms: i64,
    pub rate: f64,
    pub events: [TdCycleEvent; TD_CYCLE_EVENTS_MAX],
    pub n_events: u8,
    pub daily_total: f64,
    pub daily_day: i64,
    pub pcm: u8,
    pub crossed_while_suspended: bool,
    pub segment: i8,
}

impl Default for TdBasalCycle {
    fn default() -> Self {
        Self {
            through_ms: 0,
            next_ms: 0,
            rate: 0.0,
            events: [TdCycleEvent::default(); TD_CYCLE_EVENTS_MAX],
            n_events: 0,
            daily_total: 0.0,
            daily_day: -1,
            pcm: 1,
            crossed_while_suspended: false,
            segment: -1,
        }
    }
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TdWorkflow {
    None = 0,
    ChangeCartridge = 1,
    FillTubing = 2,
}

#[derive(Clone, Default)]
pub struct TdCartridge {
    pub workflow: u8,
    pub change_tx_id: u8,
    pub fill_tx_id: u8,
    pub cannula_tx_id: u8,
    pub ready_to_change: bool,
    pub detecting: bool,
    pub loaded: bool,
    pub fill_button_down: bool,
    pub cannula_filling: bool,
    pub detect_step: u8,
    pub inserted_units: f64,
    pub fill_units: f64,
    pub cannula_units: f64,
    pub fill_held_since_ms: i64,
    pub ready_at_ms: i64,
    pub detect_at_ms: i64,
    pub fill_limit_at_ms: i64,
    pub cannula_at_ms: i64,
}

/// Decoded incoming request (after fragment reassembly and trailer stripping).
pub struct TdRequest<'a> {
    pub chr: TdChr,
    pub id: TdMsg,
    pub tx_id: u8,
    pub cargo: &'a [u8],
}

/// Complete Tandem pump simulator state machine.
pub struct TandemPump {
    pub st: TandemState,
    pub started_ms: i64,
    pub connected: bool,
    pub att_mtu: u16,
    pub subscribed: [bool; TdChr::COUNT],
    pub rx: [TdReassembly; TdChr::COUNT],

    pub authenticated: bool,
    pub auth_key: [u8; TD_KEY_MAX],
    pub auth_key_len: usize,

    pub jpake_step: TdJpakeStep,
    pub jpake: Option<EcJpake>,
    pub jpake_quick: bool,
    pub jpake_round2_failed: bool,
    pub jpake_client1: [u8; 330],
    pub jpake_server1: [u8; 330],
    pub jpake_secret: [u8; 32],
    pub jpake_nonce3: [u8; 8],

    pub dirty: bool,
    pub drifted: bool,
    pub saved_ms: i64,

    pub last_tick_ms: i64,
    pub battery_drain: f64,
    pub low_reservoir_raised: bool,
    pub low_battery_raised: bool,
    pub history_streams: u32,
    pub iob_boluses: [TdIobDose; TD_IOB_BOLUSES_MAX],
    pub iob_deviations: [TdIobDose; TD_IOB_DEVIATIONS_MAX],
    pub n_iob_boluses: u8,
    pub n_iob_deviations: u8,
    pub cycle: TdBasalCycle,
    pub cartridge: TdCartridge,

    pub history_ring: Option<Vec<[u8; TD_HISTORY_STORED]>>,
    pub history_capacity: u32,
    pub history_kept: u32,
}

impl TandemPump {
    pub fn log_msg(&self, io: &mut dyn TandemIo, msg: &str) {
        io.log(msg);
    }

    pub fn log_fmt(&self, io: &mut dyn TandemIo, args: core::fmt::Arguments<'_>) {
        struct BufWriter {
            buf: [u8; 160],
            len: usize,
        }
        impl Write for BufWriter {
            fn write_str(&mut self, s: &str) -> core::fmt::Result {
                let b = s.as_bytes();
                let take = b.len().min(self.buf.len() - self.len);
                self.buf[self.len..self.len + take].copy_from_slice(&b[..take]);
                self.len += take;
                Ok(())
            }
        }
        let mut w = BufWriter {
            buf: [0u8; 160],
            len: 0,
        };
        let _ = w.write_fmt(args);
        if let Ok(s) = core::str::from_utf8(&w.buf[..w.len]) {
            io.log(s);
        }
    }

    pub fn time_since_reset(&self, io: &dyn TandemIo) -> u32 {
        let ms = io.now_ms() - self.started_ms;
        if ms < 0 {
            0
        } else {
            (ms / 1000) as u32
        }
    }

    pub fn pump_time_at(&self, io: &dyn TandemIo, ms: i64) -> u32 {
        let s = ms / 1000 - TD_EPOCH_UNIX
            + i64::from(io.utc_offset_s())
            + i64::from(self.st.clock_adjust_s);
        if s < 0 {
            0
        } else {
            s as u32
        }
    }

    pub fn pump_time(&self, io: &dyn TandemIo) -> u32 {
        self.pump_time_at(io, io.now_ms())
    }

    pub fn pump_minute_at(&self, io: &dyn TandemIo, ms: i64) -> i32 {
        ((self.pump_time_at(io, ms) % 86400) / 60) as i32
    }

    pub fn changed(&mut self) {
        self.dirty = true;
    }

    pub fn profile_rate(&self) -> f64 {
        f64::from(self.st.profile_rate) / 1000.0
    }

    pub fn temp_rate(&self) -> f64 {
        self.profile_rate() * f64::from(self.st.temp_percent) / 100.0
    }

    pub fn idp_find_index(&self, id: u8) -> Option<usize> {
        (0..usize::from(self.st.n_profiles)).find(|&i| self.st.profiles[i].id == id)
    }

    pub fn idp_segment_in_force(idp: &TdIdpProfile, minute: i32) -> usize {
        let mut active = 0usize;
        for i in 0..usize::from(idp.n_segments) {
            if i32::from(idp.segments[i].start_minute) <= minute
                && idp.segments[i].start_minute >= idp.segments[active].start_minute
            {
                active = i;
            }
        }
        active
    }

    pub fn idp_follow(&mut self, minute: i32) {
        if self.st.n_profiles == 0 || self.st.profiles[0].n_segments == 0 {
            return;
        }
        let seg = Self::idp_segment_in_force(&self.st.profiles[0], minute);
        let rate = self.st.profiles[0].segments[seg].basal_rate;
        if rate != self.st.profile_rate {
            self.st.profile_rate = rate;
            self.changed();
        }
    }

    pub fn note_bits(&self, category: TdNote) -> u64 {
        let cat = category as u8;
        let mut mask = 0u64;
        for a in self.st.alerts.iter().take(usize::from(self.st.n_alerts)) {
            if a.category == cat && a.bit < 64 {
                mask |= 1u64 << a.bit;
            }
        }
        mask
    }

    fn standing(&self, category: TdNote, bit: u8) -> Option<TdAlert> {
        let cat = category as u8;
        self.st
            .alerts
            .iter()
            .take(usize::from(self.st.n_alerts))
            .find(|a| a.category == cat && a.bit == bit)
            .copied()
    }

    pub fn note_highest(&self) -> Option<TdAlert> {
        const ORDER: [TdNote; 5] = [
            TdNote::Malfunction,
            TdNote::Alarm,
            TdNote::Alert,
            TdNote::CgmAlert,
            TdNote::Reminder,
        ];
        for &cat in &ORDER {
            let mask = self.note_bits(cat);
            if mask != 0 {
                for bit in 0u8..64 {
                    if (mask & (1u64 << bit)) != 0 {
                        return Some(self.standing(cat, bit).unwrap_or(TdAlert {
                            id: 0,
                            fault_id: 0,
                            category: cat as u8,
                            bit,
                        }));
                    }
                }
            }
        }
        None
    }

    pub fn note_raise(
        &mut self,
        io: &mut dyn TandemIo,
        category: TdNote,
        bit: u8,
        fault_id: u32,
    ) -> Option<TdAlert> {
        if category == TdNote::None || bit > 63 || self.standing(category, bit).is_some() {
            return None;
        }
        if usize::from(self.st.n_alerts) == TD_ALERTS_MAX {
            self.log_fmt(
                io,
                format_args!("no room for another alert: {TD_ALERTS_MAX} stand"),
            );
            return None;
        }
        for i in 0..usize::from(self.st.n_alerts) {
            if self.st.alerts[i].id > self.st.last_alert_id {
                self.st.last_alert_id = self.st.alerts[i].id;
            }
        }
        self.st.last_alert_id += 1;
        let a = TdAlert {
            id: self.st.last_alert_id,
            fault_id,
            category: category as u8,
            bit,
        };
        let idx = usize::from(self.st.n_alerts);
        self.st.alerts[idx] = a;
        self.st.n_alerts += 1;
        self.changed();
        Some(a)
    }

    pub fn note_clear(&mut self, io: &dyn TandemIo, category: TdNote, bit: u8) {
        let now = io.now_ms();
        let cat = category as u8;
        let count = usize::from(self.st.n_alerts);
        let mut kept = 0usize;
        for i in 0..count {
            let a = self.st.alerts[i];
            if a.category == cat && a.bit == bit {
                self.history_note_cleared(io, &a, now);
            } else {
                self.st.alerts[kept] = a;
                kept += 1;
            }
        }
        self.st.n_alerts = kept as u8;
        self.changed();
    }

    pub fn raise(
        &mut self,
        io: &mut dyn TandemIo,
        category: TdNote,
        bit: u8,
        fault_id: u32,
    ) -> bool {
        let Some(a) = self.note_raise(io, category, bit, fault_id) else {
            return false;
        };
        let now = io.now_ms();
        self.history_note_activated(io, &a, now);
        self.qualifying_event(io, category.event_bit());
        true
    }

    const SWAN_MS: i64 = 6 * 3600 * 1000;

    fn insulin_duration_ms(&self) -> i64 {
        if self.st.n_profiles > 0 && self.st.profiles[0].insulin_duration > 0 {
            i64::from(self.st.profiles[0].insulin_duration) * 60_000
        } else {
            5 * 3600 * 1000
        }
    }

    fn dose_remaining(d: &TdIobDose, now: i64, duration: i64) -> f64 {
        let mut elapsed = now - d.at_ms;
        if elapsed >= duration {
            return 0.0;
        }
        if elapsed < 0 {
            elapsed = 0;
        }
        d.units * (1.0 - elapsed as f64 / duration as f64)
    }

    pub fn iob_read(&self, io: &dyn TandemIo) -> TdIob {
        let now = io.now_ms();
        let duration = self.insulin_duration_ms();
        let mut r = TdIob {
            iob_type: i32::from(self.st.closed_loop),
            ..TdIob::default()
        };
        for d in self
            .iob_boluses
            .iter()
            .take(usize::from(self.n_iob_boluses))
        {
            let left = Self::dose_remaining(d, now, duration);
            if left > 0.0 {
                r.mudaliar += left;
                r.mudaliar_total += d.units;
                let until = d.at_ms + duration - now;
                if until > r.time_remaining_ms {
                    r.time_remaining_ms = until;
                }
            }
            r.swan6hr += Self::dose_remaining(d, now, Self::SWAN_MS);
        }
        let deviations = self.iob_deviations.iter();
        for d in deviations.take(usize::from(self.n_iob_deviations)) {
            r.swan6hr += Self::dose_remaining(d, now, Self::SWAN_MS);
        }
        if r.swan6hr <= 0.0 || r.swan6hr.is_nan() {
            r.swan6hr = 0.0;
        }
        r
    }

    pub fn iob_displayed(&self, io: &dyn TandemIo) -> f64 {
        let r = self.iob_read(io);
        if r.iob_type == 1 {
            r.swan6hr
        } else {
            r.mudaliar
        }
    }

    fn make_room(doses: &mut [TdIobDose], n: &mut u8, now: i64, acts_ms: i64) {
        let max = doses.len();
        let mut kept = 0usize;
        for i in 0..usize::from(*n) {
            if now - doses[i].at_ms < acts_ms {
                doses[kept] = doses[i];
                kept += 1;
            }
        }
        if kept == max {
            doses.copy_within(1..kept, 0);
            kept -= 1;
        }
        *n = kept as u8;
    }

    pub fn iob_record_bolus(&mut self) {
        for i in 0..usize::from(self.n_iob_boluses) {
            if self.iob_boluses[i].bolus_id == self.st.bolus_id {
                self.iob_boluses[i].units = self.st.bolus_delivered;
                return;
            }
        }
        let acts = self.insulin_duration_ms().max(Self::SWAN_MS);
        if usize::from(self.n_iob_boluses) == TD_IOB_BOLUSES_MAX {
            Self::make_room(
                &mut self.iob_boluses,
                &mut self.n_iob_boluses,
                self.st.bolus_start_ms,
                acts,
            );
        }
        let idx = usize::from(self.n_iob_boluses);
        self.iob_boluses[idx] = TdIobDose {
            at_ms: self.st.bolus_start_ms,
            units: self.st.bolus_delivered,
            bolus_id: self.st.bolus_id,
        };
        self.n_iob_boluses += 1;
    }

    pub fn iob_record_deviation(&mut self, at_ms: i64, units: f64) {
        if units.abs() < 1e-9 {
            return;
        }
        if self.n_iob_deviations > 0 {
            let last = &mut self.iob_deviations[usize::from(self.n_iob_deviations) - 1];
            if at_ms - last.at_ms < TD_BASAL_CYCLE_MS {
                last.units += units;
                return;
            }
        }
        if usize::from(self.n_iob_deviations) == TD_IOB_DEVIATIONS_MAX {
            Self::make_room(
                &mut self.iob_deviations,
                &mut self.n_iob_deviations,
                at_ms,
                Self::SWAN_MS,
            );
        }
        let idx = usize::from(self.n_iob_deviations);
        self.iob_deviations[idx] = TdIobDose {
            at_ms,
            units,
            bolus_id: 0,
        };
        self.n_iob_deviations += 1;
    }

    pub fn set_reservoir(&mut self, units: f64) {
        self.st.reservoir = if units < 0.0 { 0.0 } else { units };
        self.changed();
    }

    pub fn set_battery(&mut self, percent: i32) {
        self.st.battery = percent.clamp(0, 100) as u8;
        self.changed();
    }
}
