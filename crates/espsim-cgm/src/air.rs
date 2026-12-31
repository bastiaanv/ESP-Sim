//! Simulated i-SENS CareSens Air CGM core.
//!
//! TEST EQUIPMENT ONLY: the raw readings are made up from the panel's glucose
//! by a synthetic mapping that is NOT the vendor's. Never let an app that
//! controls a real pump or pod read them. Not medical advice.
//!
//! Frame layouts follow Juggluco (GPL-3.0-or-later, Copyright (C) 2021 Jaap
//! Korthals Altes), mirrored for the sensor side. The vendor app key is NOT
//! included in this repository.
//!
//! SPDX-License-Identifier: GPL-3.0-or-later

use alloc::format;
use alloc::string::String;
use core::fmt::Write;

use espsim_crypto::{aes256_cbc_encrypt_pkcs7, crc16_ccitt_false};

use crate::air_adc_table::{
    AIR_ADC_BANDS, AIR_ADC_BAND_FIRST, AIR_ADC_BAND_STEP, AIR_ADC_TABLE, AIR_ADC_TABLE_HI,
    AIR_ADC_TABLE_LO,
};
#[cfg(feature = "air-replay")]
use crate::air_replay::{
    air_cal_name, AirReplay, AirReplayExp, AIR_EXP_ABOVE, AIR_EXP_BELOW, AIR_EXP_NUMBER,
    AIR_EXP_STATE,
};

pub const AIR_SERIAL_LEN: usize = 12;
pub const AIR_STORE: usize = 144;
pub const AIR_SAMPLES: usize = 30;
pub const AIR_INTERVAL: i64 = 300;
pub const AIR_RECORD_LEN: usize = 84;
pub const AIR_INFO_LEN: usize = 726;
pub const AIR_APPINFO_LEN: usize = 41;
pub const AIR_APPINFO_LEN_OLD: usize = 30;
pub const AIR_HANDSHAKE_LEN: usize = 35;
pub const AIR_AUTH_LEN: usize = 18;
pub const AIR_KEY_LEN: usize = 32;
pub const AIR_CONNS: usize = 2;
pub const AIR_PREVIOUS: usize = 4;
pub const AIR_SESSION: i64 = 15 * 86_400;
pub const AIR_STATE_VERSION: u8 = 2;
pub const AIR_HANG_UP_TICKS: u8 = 3;

pub const AIR_ADC_BASE: u16 = 1987;
pub const AIR_ADC_PER_MGDL_X100: u16 = 1349;

pub const AIR_ACCEPT_START: u8 = 0x01;
pub const AIR_ACCEPT_TIME: u8 = 0x02;

pub const AIR_WRITE_OK: i32 = 0;
pub const AIR_WRITE_AUTH: i32 = 1;
pub const AIR_WRITE_IGNORED: i32 = 2;

pub const AIR_BURST_PERIOD: i64 = 60;
pub const AIR_BURST_LEN: i64 = 5;

pub const AIR_KEY_NONE: u8 = 0;
pub const AIR_KEY_PASSED: u8 = 1;
pub const AIR_KEY_FAILED: u8 = 2;
pub const AIR_KEY_SKIPPED: u8 = 3;
pub const AIR_KEY_LEGACY: u8 = 4;

pub const AIR_INFO_CHUNKS: [u16; 5] = [72, 157, 205, 205, 87];

const BURST: usize = 6;
const AIR_ADV_GRACE: i64 = 3;

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AirChr {
    Info1 = 0,
    Model = 1,
    Serial = 2,
    Fw = 3,
    Hw = 4,
    Sw = 5,
    Manufacturer = 6,
    Records = 7,
    Control = 8,
    Handshake = 9,
}

pub const AIR_CHR_COUNT: usize = 10;

impl AirChr {
    #[inline]
    pub fn secure(self) -> bool {
        matches!(self, Self::Records | Self::Control)
    }

    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::Info1),
            1 => Some(Self::Model),
            2 => Some(Self::Serial),
            3 => Some(Self::Fw),
            4 => Some(Self::Hw),
            5 => Some(Self::Sw),
            6 => Some(Self::Manufacturer),
            7 => Some(Self::Records),
            8 => Some(Self::Control),
            9 => Some(Self::Handshake),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AirPeer {
    pub kind: u8, // 0 public, 1 random
    pub val: [u8; 6],
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AirRec {
    pub seq: u32,
    pub t: u32,
    pub glucose: u16,
    pub g0: u16,
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum AirBond {
    #[default]
    Ok = 0,
    First = 1,
    Same = 2,
    Change = 3,
    RefuseLimit = 4,
    RefusePrevious = 5,
    RefuseStale = 6,
    RefuseUnauth = 7,
}

pub fn air_bond_name(b: AirBond) -> &'static str {
    match b {
        AirBond::Ok => "bond holder reconnected",
        AirBond::First => "first pairing",
        AirBond::Same => "bond holder paired again",
        AirBond::Change => "device change",
        AirBond::RefuseLimit => "refused: Device Change limit exceeded",
        AirBond::RefusePrevious => "refused: earlier bond holder (switching back fails)",
        AirBond::RefuseStale => "refused: keys this sensor does not hold",
        AirBond::RefuseUnauth => "refused: paired without the PIN",
    }
}

#[derive(Clone, Debug)]
pub struct AirState {
    pub version: u8,
    pub serial: [u8; AIR_SERIAL_LEN + 1],
    pub pin: u32,
    pub sw: u8,
    pub addr: [u8; 6],
    pub activated: i64,
    pub clock_synced: bool,
    pub clock_offset: i64,
    pub user_id: u32,
    pub started: bool,
    pub bonded: bool,
    pub peer: AirPeer,
    pub changes_used: u8,
    pub n_prev: u8,
    pub prev: [AirPeer; AIR_PREVIOUS],
    pub device_changes: u8,
    pub refuse_previous: bool,
    pub same_repair_counts: bool,
    pub max_conns: u8,
    pub accept: u8,
    pub push_held: bool,
    pub handshake_result: u8,
    pub gap: bool,
    pub crc_error: bool,
    pub ended: bool,
    pub n_rec: u16,
    pub rec: [AirRec; AIR_STORE],
    pub last_seq: u32,
    pub replay: bool,
}

impl Default for AirState {
    fn default() -> Self {
        Self {
            version: AIR_STATE_VERSION,
            serial: [0u8; AIR_SERIAL_LEN + 1],
            pin: 0,
            sw: 15,
            addr: [0u8; 6],
            activated: 0,
            clock_synced: false,
            clock_offset: 0,
            user_id: 0,
            started: false,
            bonded: false,
            peer: AirPeer::default(),
            changes_used: 0,
            n_prev: 0,
            prev: [AirPeer::default(); AIR_PREVIOUS],
            device_changes: 1,
            refuse_previous: true,
            same_repair_counts: false,
            max_conns: 1,
            accept: AIR_ACCEPT_START | AIR_ACCEPT_TIME,
            push_held: false,
            handshake_result: 0,
            gap: false,
            crc_error: false,
            ended: false,
            n_rec: 0,
            rec: [AirRec::default(); AIR_STORE],
            last_seq: 0,
            replay: false,
        }
    }
}

pub trait AirIo {
    fn send(&mut self, conn: usize, chr: AirChr, data: &[u8]);
    fn disconnect(&mut self, conn: usize);
    fn advertise(&mut self, on: bool, name: &str, addr: &[u8; 6]);
    fn now(&self) -> i64;
    fn random(&mut self, out: &mut [u8]);
    fn forget_bond(&mut self, _peer: &AirPeer) {}
    fn save(&mut self, _st: &AirState) {}
    fn log(&mut self, _msg: &str) {}
    fn adv_active(&self) -> Option<bool> {
        None
    }
}

#[derive(Clone, Copy, Debug)]
pub struct AirConn {
    pub used: bool,
    pub encrypted: bool,
    pub pairing: bool,
    pub key_failed: bool,
    pub asked: bool,
    pub notify: u16,
    pub mtu: u16,
    pub peer: AirPeer,
    pub id: AirPeer,
    pub id_known: bool,
    pub req_last: u32,
    pub info_pos: i16,
    pub send_left: u16,
    pub send_after: u32,
    pub last_rx: i64,
    pub done_at: i64,
    pub quiet: u8,
}

impl Default for AirConn {
    fn default() -> Self {
        Self {
            used: false,
            encrypted: false,
            pairing: false,
            key_failed: false,
            asked: false,
            notify: 0,
            mtu: 0,
            peer: AirPeer::default(),
            id: AirPeer::default(),
            id_known: false,
            req_last: 0,
            info_pos: -1,
            send_left: 0,
            send_after: 0,
            last_rx: 0,
            done_at: 0,
            quiet: 0,
        }
    }
}

pub struct Air<'a> {
    pub st: AirState,
    pub conn: [AirConn; AIR_CONNS],
    pub key: [u8; AIR_KEY_LEN],
    pub key_set: bool,
    pub key_check: u8,
    pub on: bool,
    pub signal_loss: bool,
    pub advertising: bool,
    pub guard_count: u16,
    pub guard_last: String,
    pub adv_lost_since: i64,
    pub hang_up: bool,
    /// No value: the records from `err_from` up to `err_to` go out with an error in their error byte,
    /// so a reader has no number for them. By number, so a record read again later says the same.
    /// Not kept over a restart. `err_to` below `err_from`: none.
    err_from: u32,
    err_to: u32,
    pub burst: bool,
    pub last_bond: AirBond,
    pub last_bond_t: i64,
    #[cfg(feature = "air-replay")]
    pub replay_data: Option<&'a AirReplay<'a>>,
    #[cfg(not(feature = "air-replay"))]
    _phantom: core::marker::PhantomData<&'a ()>,
}

#[inline]
fn put16(p: &mut [u8], v: u16) {
    let b = v.to_le_bytes();
    p[0] = b[0];
    p[1] = b[1];
}

#[inline]
fn put32(p: &mut [u8], v: u32) {
    p[..4].copy_from_slice(&v.to_le_bytes());
}

#[inline]
fn putf(p: &mut [u8], f: f32) {
    put32(p, f.to_bits());
}

#[inline]
fn get32(p: &[u8]) -> u32 {
    u32::from_le_bytes([p[0], p[1], p[2], p[3]])
}

fn cstr(buf: &[u8]) -> &str {
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    core::str::from_utf8(&buf[..end]).unwrap_or("")
}

fn copy_cstr(dst: &mut [u8], s: &str) {
    dst.fill(0);
    let max = dst.len().saturating_sub(1);
    let n = s.len().min(max);
    dst[..n].copy_from_slice(&s.as_bytes()[..n]);
}

/// CRC-16/CCITT-FALSE: poly 0x1021, init 0xFFFF; `"123456789"` -> `0x29B1`.
pub fn air_crc16(p: &[u8]) -> u16 {
    crc16_ccitt_false(p)
}

pub fn air_valid_serial(s: &str) -> bool {
    let n = s.len();
    (10..=AIR_SERIAL_LEN).contains(&n)
        && s.bytes()
            .all(|c| c.is_ascii_digit() || c.is_ascii_uppercase())
}

pub fn air_name(st: &AirState) -> String {
    let s = cstr(&st.serial);
    let tail = if s.len() >= 4 { &s[s.len() - 4..] } else { s };
    format!("CSAir {tail}")
}

pub fn air_sensor_time(st: &AirState, now: i64) -> u32 {
    if st.clock_synced {
        (now + st.clock_offset) as u32
    } else if now > st.activated {
        (now - st.activated) as u32
    } else {
        0
    }
}

pub fn air_burst_second(st: &AirState) -> i32 {
    let s = st.activated % AIR_BURST_PERIOD;
    (if s < 0 { s + AIR_BURST_PERIOD } else { s }) as i32
}

fn random_pin(io: &mut dyn AirIo) -> u32 {
    let mut b = [0u8; 4];
    io.random(&mut b);
    100_000 + (u32::from_ne_bytes(b) % 900_000)
}

pub fn air_state_fresh(serial: Option<&str>, pin: u32, now: i64, io: &mut dyn AirIo) -> AirState {
    let mut st = AirState::default();
    if let Some(s) = serial.filter(|s| air_valid_serial(s)) {
        copy_cstr(&mut st.serial, s);
    } else {
        let mut b = [0u8; 4];
        io.random(&mut b);
        let gen = format!("ZZSIM{:07}", u32::from_ne_bytes(b) % 10_000_000);
        copy_cstr(&mut st.serial, &gen);
    }
    st.pin = if (1..=999_999).contains(&pin) {
        pin
    } else {
        random_pin(io)
    };
    st.sw = 15;
    io.random(&mut st.addr);
    st.addr[5] |= 0xc0;
    st.activated = now;
    st.device_changes = 1;
    st.refuse_previous = true;
    st.max_conns = 1;
    st.accept = AIR_ACCEPT_START | AIR_ACCEPT_TIME;
    st
}

pub fn air_auth_frame(key: &[u8; AIR_KEY_LEN], serial: &str, out: &mut [u8; AIR_AUTH_LEN]) -> bool {
    let n = serial.len();
    if !(6..16).contains(&n) {
        return false;
    }
    let sb = serial.as_bytes();
    let mut iv = [0u8; 16];
    iv[0..6].copy_from_slice(&sb[n - 6..n]);
    iv[6..12].copy_from_slice(&sb[n - 6..n]);
    iv[12..16].copy_from_slice(&sb[n - 4..n]);
    let mut ct = [0u8; 16];
    let Some(written) = aes256_cbc_encrypt_pkcs7(key, &iv, sb, &mut ct) else {
        return false;
    };
    if written != 16 {
        return false;
    }
    out[0] = 0xc0;
    out[1] = 0x01;
    out[2..18].copy_from_slice(&ct);
    true
}

fn info_crc(out: &mut [u8; AIR_INFO_LEN], corrupt: bool) {
    let mut crc = air_crc16(&out[..AIR_INFO_LEN - 2]);
    if corrupt {
        crc ^= 0x5a5a;
    }
    out[AIR_INFO_LEN - 2] = (crc >> 8) as u8;
    out[AIR_INFO_LEN - 1] = crc as u8;
}

pub fn air_info_blob(st: &AirState, corrupt: bool, out: &mut [u8; AIR_INFO_LEN]) {
    out.fill(0);
    out[0] = 3;
    putf(&mut out[1..5], f32::from(AIR_ADC_BASE));
    putf(&mut out[5..9], 5.0);
    putf(&mut out[9..13], f32::from(AIR_ADC_PER_MGDL_X100) / 100.0);
    putf(&mut out[13..17], 0.99);
    putf(&mut out[17..21], 60.0);
    putf(&mut out[21..25], 1.0);
    out[25..35].copy_from_slice(b"SIMLOT0001");
    let s = cstr(&st.serial).as_bytes();
    let sn = s.len().min(12);
    out[35..35 + sn].copy_from_slice(&s[..sn]);
    out[47..53].copy_from_slice(b"991231");
    put16(&mut out[53..55], 7200);
    put16(&mut out[55..57], AIR_INTERVAL as u16);
    put16(&mut out[57..59], 300);
    out[59] = 10;
    out[60] = 18;
    put16(&mut out[61..63], 1);
    putf(&mut out[63..67], 500.0);
    putf(&mut out[67..71], 40.0);
    out[71] = 2;
    for (i, slot) in out.iter_mut().enumerate().take(AIR_INFO_LEN - 2).skip(72) {
        *slot = i.wrapping_mul(7) as u8;
    }
    info_crc(out, corrupt);
}

#[cfg(feature = "air-replay")]
pub fn air_replay_info_blob(rp: &AirReplay<'_>, corrupt: bool, out: &mut [u8; AIR_INFO_LEN]) {
    for (i, slot) in out.iter_mut().enumerate().take(AIR_INFO_LEN - 2) {
        *slot = i.wrapping_mul(7) as u8;
    }
    out[..rp.info.len()].copy_from_slice(rp.info);
    info_crc(out, corrupt);
}

pub fn air_adc_band(seq: u32) -> usize {
    if seq < AIR_ADC_BAND_FIRST {
        return 0;
    }
    let b = 1 + (seq - AIR_ADC_BAND_FIRST) / AIR_ADC_BAND_STEP;
    (b as usize).min(AIR_ADC_BANDS - 1)
}

pub fn air_adc_of(seq: u32, g10: i32) -> u16 {
    let row = &AIR_ADC_TABLE[air_adc_band(seq)];
    let n = (AIR_ADC_TABLE_HI - AIR_ADC_TABLE_LO) as i32;
    let k10 = g10 - (AIR_ADC_TABLE_LO as i32) * 10;
    let k = if k10 < 0 {
        0
    } else if k10 >= n * 10 {
        n - 1
    } else {
        k10 / 10
    };
    let a = i32::from(row[k as usize]);
    let b = i32::from(row[(k + 1) as usize]);
    let v = a + (b - a) * (k10 - k * 10) / 10;
    v.clamp(0, 65_535) as u16
}

pub fn air_adc(r: &AirRec, i: usize) -> u16 {
    let g10 = i32::from(r.g0) * 10
        + (i32::from(r.glucose) - i32::from(r.g0)) * 10 * (i as i32 + 1) / (AIR_SAMPLES as i32);
    let mut x = r.seq.wrapping_mul(2_654_435_761) ^ ((i as u32) + 1).wrapping_mul(40_503);
    x ^= x >> 13;
    x = x.wrapping_mul(0x5bd1_e995);
    x ^= x >> 15;
    let noise = (x % 9) as i32 - 4;
    let v = i32::from(air_adc_of(r.seq, g10)) + noise;
    v.clamp(0, 65_535) as u16
}

pub fn air_record_frame(st: &AirState, r: &AirRec, out: &mut [u8; AIR_RECORD_LEN]) -> usize {
    out.fill(0);
    out[0] = 0xc5;
    out[1] = 0x01;
    out[2] = 0;
    out[3] = 1;
    put32(&mut out[4..8], u32::from(st.n_rec));
    put32(&mut out[8..12], 0);
    put32(&mut out[12..16], r.seq);
    put32(&mut out[16..20], r.t);
    put16(&mut out[20..22], 3000);
    put16(&mut out[22..24], 3350);
    for i in 0..AIR_SAMPLES {
        put16(&mut out[24 + 2 * i..26 + 2 * i], air_adc(r, i));
    }
    AIR_RECORD_LEN
}

#[cfg(feature = "air-replay")]
pub fn air_replay_frame(
    st: &AirState,
    rp: &AirReplay<'_>,
    r: &AirRec,
    out: &mut [u8; AIR_RECORD_LEN],
) -> usize {
    air_record_frame(st, r, out);
    if let Some(rr) = rp.record(r.seq) {
        put16(&mut out[22..24], rr.temp_c100);
        for i in 0..AIR_SAMPLES {
            put16(&mut out[24 + 2 * i..26 + 2 * i], rr.adc[i]);
        }
    }
    AIR_RECORD_LEN
}

#[cfg(feature = "air-replay")]
fn exp_words(e: &AirReplayExp) -> String {
    match e.kind {
        AIR_EXP_NUMBER => format!("{} mg/dL", e.value),
        AIR_EXP_BELOW => String::from("below range"),
        AIR_EXP_ABOVE => String::from("above range"),
        AIR_EXP_STATE => format!("sensor state {}", e.value),
        _ => String::from("no reading"),
    }
}

fn peer_text(p: &AirPeer) -> String {
    format!(
        "{:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X}",
        p.val[5], p.val[4], p.val[3], p.val[2], p.val[1], p.val[0]
    )
}

impl<'a> Air<'a> {
    pub fn new(st: AirState, on: bool) -> Self {
        Self {
            st,
            conn: [AirConn::default(); AIR_CONNS],
            key: [0u8; AIR_KEY_LEN],
            key_set: false,
            key_check: AIR_KEY_NONE,
            on,
            signal_loss: false,
            advertising: false,
            guard_count: 0,
            guard_last: String::new(),
            adv_lost_since: 0,
            hang_up: true,
            err_from: 1,
            err_to: 0,
            burst: true,
            last_bond: AirBond::Ok,
            last_bond_t: 0,
            #[cfg(feature = "air-replay")]
            replay_data: None,
            #[cfg(not(feature = "air-replay"))]
            _phantom: core::marker::PhantomData,
        }
    }

    pub fn replaying(&self) -> bool {
        #[cfg(feature = "air-replay")]
        {
            self.st.replay && self.replay_data.is_some()
        }
        #[cfg(not(feature = "air-replay"))]
        {
            false
        }
    }

    fn guard(&mut self, io: &mut dyn AirIo, msg: String) {
        io.log(&format!("READ-ONLY GUARD: {msg}"));
        self.guard_last = msg;
        self.guard_count = self.guard_count.saturating_add(1);
    }

    fn n_used(&self) -> usize {
        self.conn.iter().filter(|k| k.used).count()
    }

    fn notifying(&self, conn: usize, chr: AirChr) -> bool {
        self.conn[conn].used && (self.conn[conn].notify & (1u16 << (chr as u8))) != 0
    }

    fn send(&self, io: &mut dyn AirIo, conn: usize, chr: AirChr, p: &[u8]) {
        if !self.notifying(conn, chr) {
            io.log(&format!(
                "link {conn}: not subscribed to {}, {} bytes not sent",
                chr as u8,
                p.len()
            ));
            return;
        }
        if self.conn[conn].mtu != 0 && p.len() + 3 > usize::from(self.conn[conn].mtu) {
            io.log(&format!(
                "link {conn}: {} bytes do not fit the MTU {}: cut short",
                p.len(),
                self.conn[conn].mtu
            ));
        }
        io.send(conn, chr, p);
    }

    fn advertise(&mut self, io: &mut dyn AirIo, on: bool) {
        if self.advertising == on {
            return;
        }
        self.advertising = on;
        let name = air_name(&self.st);
        io.advertise(on, &name, &self.st.addr);
    }

    fn session_over(&self, io: &dyn AirIo) -> bool {
        self.st.ended || io.now() - self.st.activated >= AIR_SESSION
    }

    fn in_burst(&self, now: i64) -> bool {
        if !self.burst {
            return true;
        }
        let mut into = (now - i64::from(air_burst_second(&self.st))) % AIR_BURST_PERIOD;
        if into < 0 {
            into += AIR_BURST_PERIOD;
        }
        into < AIR_BURST_LEN
    }

    pub fn set_key(&mut self, key: Option<&[u8; AIR_KEY_LEN]>) {
        match key {
            Some(k) => {
                self.key = *k;
                self.key_set = true;
            }
            None => {
                self.key.fill(0);
                self.key_set = false;
            }
        }
    }

    pub fn tick(&mut self, io: &mut dyn AirIo) {
        if !self.on {
            self.advertise(io, false);
            return;
        }
        if self.advertising && io.adv_active() == Some(false) {
            let now = io.now();
            if self.adv_lost_since == 0 {
                self.adv_lost_since = now;
            } else if now - self.adv_lost_since >= AIR_ADV_GRACE {
                io.log("advertising had stopped with no connection (one that never came up?): advertising again");
                self.advertising = false;
                self.adv_lost_since = 0;
            }
        } else {
            self.adv_lost_since = 0;
        }
        let max_c = if self.st.max_conns != 0 {
            usize::from(self.st.max_conns)
        } else {
            1
        };
        let room = !self.signal_loss && self.n_used() < max_c;
        let now = io.now();
        self.advertise(io, room && self.in_burst(now));
    }

    fn push_record(&self, io: &mut dyn AirIo, c: usize, r: &AirRec) {
        let mut f = [0u8; AIR_RECORD_LEN];
        #[cfg(feature = "air-replay")]
        if let Some(rp) = self.replay_data.filter(|_| self.st.replay) {
            air_replay_frame(&self.st, rp, r, &mut f);
            self.mark_no_value(r, &mut f);
            self.send(io, c, AirChr::Records, &f);
            return;
        }
        air_record_frame(&self.st, r, &mut f);
        self.mark_no_value(r, &mut f);
        self.send(io, c, AirChr::Records, &f);
    }

    /// The error byte of a record made while the "no value" switch was on.
    fn mark_no_value(&self, r: &AirRec, f: &mut [u8; AIR_RECORD_LEN]) {
        if (self.err_from..=self.err_to).contains(&r.seq) {
            f[2] = 1; // any code but 0 is "no value"
        }
    }

    pub fn service(&mut self, io: &mut dyn AirIo) {
        for c in 0..AIR_CONNS {
            let mut budget = BURST;
            while self.conn[c].used && self.conn[c].info_pos >= 0 && budget > 0 {
                let mut blob = [0u8; AIR_INFO_LEN];
                #[cfg(feature = "air-replay")]
                if let Some(rp) = self.replay_data.filter(|_| self.st.replay) {
                    air_replay_info_blob(rp, self.st.crc_error, &mut blob);
                } else {
                    air_info_blob(&self.st, self.st.crc_error, &mut blob);
                }
                #[cfg(not(feature = "air-replay"))]
                air_info_blob(&self.st, self.st.crc_error, &mut blob);

                let mtu = self.conn[c].mtu;
                let mut room = if mtu > 8 {
                    usize::from(mtu - 3 - 2)
                } else {
                    20
                };
                room = room.min(242);
                let pos = self.conn[c].info_pos as usize;
                let mut chunk_end = 0usize;
                for &sz in &AIR_INFO_CHUNKS {
                    chunk_end += usize::from(sz);
                    if pos < chunk_end {
                        break;
                    }
                }
                if pos < AIR_INFO_LEN && chunk_end - pos < room {
                    room = chunk_end - pos;
                } else if pos < AIR_INFO_LEN && chunk_end - pos > room {
                    io.log(&format!(
                        "link {c}: MTU {mtu} splits a sensor-info chunk: an app copying 72/157/205 will not rebuild it"
                    ));
                }
                if pos >= AIR_INFO_LEN {
                    self.send(io, c, AirChr::Control, &[0xc2, 0x03]);
                    self.conn[c].info_pos = -1;
                    io.log(&format!(
                        "link {c}: sensor info sent{}",
                        if self.st.crc_error {
                            " (with a wrong CRC: panel switch)"
                        } else {
                            ""
                        }
                    ));
                    break;
                }
                let n = (AIR_INFO_LEN - pos).min(room);
                let mut f = [0u8; 2 + 242];
                f[0] = 0xc2;
                f[1] = if pos == 0 { 0x01 } else { 0x02 };
                f[2..2 + n].copy_from_slice(&blob[pos..pos + n]);
                self.send(io, c, AirChr::Control, &f[..n + 2]);
                self.conn[c].info_pos += n as i16;
                budget -= 1;
            }

            while self.conn[c].used && self.conn[c].send_left != 0 && budget > 0 {
                let send_after = self.conn[c].send_after;
                let found = self.st.rec[..usize::from(self.st.n_rec)]
                    .iter()
                    .find(|r| r.seq > send_after)
                    .copied();
                let Some(r) = found else {
                    self.conn[c].send_left = 0;
                    break;
                };
                self.push_record(io, c, &r);
                self.conn[c].send_after = r.seq;
                self.conn[c].send_left -= 1;
                budget -= 1;
                if self.conn[c].send_left == 0 {
                    io.log(&format!("link {c}: records sent up to {}", r.seq));
                    self.conn[c].done_at = io.now();
                    self.conn[c].quiet = 0;
                }
            }

            if self.hang_up
                && !self.st.push_held
                && self.conn[c].used
                && self.conn[c].done_at != 0
                && self.conn[c].send_left == 0
                && self.conn[c].info_pos < 0
                && budget == BURST
            {
                self.conn[c].quiet = self.conn[c].quiet.saturating_add(1);
                if self.conn[c].quiet >= AIR_HANG_UP_TICKS {
                    io.log(&format!(
                        "link {c}: records delivered: hanging up (one link per phone on this board)"
                    ));
                    self.conn[c].done_at = 0;
                    io.disconnect(c);
                }
            }
        }
    }

    pub fn shown_now(&self) -> Option<String> {
        #[cfg(feature = "air-replay")]
        {
            let rp = self.replay_data.filter(|_| self.st.replay)?;
            if self.st.n_rec != 0 {
                let seq = self.st.rec[usize::from(self.st.n_rec) - 1].seq;
                if let Some(e) = rp.expected(seq) {
                    return Some(exp_words(&e));
                }
                Some(String::from("not in the recording"))
            } else {
                Some(String::from("no record yet"))
            }
        }
        #[cfg(not(feature = "air-replay"))]
        {
            None
        }
    }

    fn store(&mut self, seq: u32, glucose: u16, g0: u16) {
        let made = self.st.activated + i64::from(seq - 1) * AIR_INTERVAL;
        #[cfg_attr(not(feature = "air-replay"), allow(unused_mut))]
        let mut r = AirRec {
            seq,
            t: air_sensor_time(&self.st, made),
            glucose,
            g0,
        };
        #[cfg(feature = "air-replay")]
        if let Some(rp) = self.replay_data.filter(|_| self.st.replay) {
            if let Some(rr) = rp.record(seq) {
                r.t = (self.st.activated + (i64::from(rr.t) - i64::from(rp.start))) as u32;
                r.glucose = 0;
                r.g0 = 0;
            }
        }
        if usize::from(self.st.n_rec) == AIR_STORE {
            self.st.rec.copy_within(1..AIR_STORE, 0);
            self.st.n_rec -= 1;
        }
        self.st.rec[usize::from(self.st.n_rec)] = r;
        self.st.n_rec += 1;
    }

    fn count_after(&self, last: u32) -> u16 {
        self.st.rec[..usize::from(self.st.n_rec)]
            .iter()
            .filter(|r| r.seq > last)
            .count() as u16
    }

    #[cfg_attr(not(feature = "air-replay"), allow(unused_mut))]
    pub fn add_reading(&mut self, io: &mut dyn AirIo, mut seq: u32, glucose: u16) {
        #[cfg(feature = "air-replay")]
        if let Some(rp) = self.replay_data.filter(|_| self.st.replay) {
            if seq <= 1 {
                return;
            }
            seq -= 1;
            if seq > rp.count {
                if self.st.last_seq < rp.count + 1 {
                    io.log(&format!("the recording has no more records ({})", rp.count));
                    self.st.last_seq = rp.count + 1;
                }
                return;
            }
        }
        if !self.on || seq <= self.st.last_seq {
            return;
        }
        if self.session_over(io) {
            self.st.last_seq = seq;
            return;
        }
        let mut g0 = if self.st.n_rec != 0 {
            self.st.rec[usize::from(self.st.n_rec) - 1].glucose
        } else {
            glucose
        };
        let mut from = self.st.last_seq + 1;
        if seq - from >= AIR_STORE as u32 {
            from = seq - AIR_STORE as u32 + 1;
        }
        for s in from..=seq {
            if self.st.gap {
                continue;
            }
            let g = if s == seq { glucose } else { g0 };
            self.store(s, g, g0);
            g0 = g;
        }
        self.st.last_seq = seq;
        let gap_msg = if self.st.gap {
            " (gap switch: not stored)"
        } else {
            ""
        };
        #[cfg(feature = "air-replay")]
        if let Some(rp) = self.replay_data.filter(|_| self.st.replay) {
            if let Some(e) = rp.expected(seq) {
                io.log(&format!(
                    "record {seq}: replayed; an app should show {}, calibration {}{gap_msg}",
                    exp_words(&e),
                    air_cal_name(e.cal)
                ));
            } else {
                io.log(&format!(
                    "record {seq}: replayed (this recording has no expected values){gap_msg}"
                ));
            }
            io.save(&self.st);
            self.notify_held_links();
            return;
        }
        io.log(&format!(
            "record {seq}: {glucose} mg/dL as synthetic ADC{gap_msg}"
        ));
        io.save(&self.st);
        self.notify_held_links();
    }

    fn notify_held_links(&mut self) {
        if !self.st.push_held {
            return;
        }
        for c in 0..AIR_CONNS {
            if self.conn[c].used
                && self.conn[c].encrypted
                && self.conn[c].asked
                && !self.conn[c].key_failed
            {
                let after = self.conn[c].send_after;
                self.conn[c].send_left = self.count_after(after);
            }
        }
    }

    pub fn on_connect(&mut self, io: &mut dyn AirIo, conn: usize, peer: Option<&AirPeer>) -> bool {
        if conn >= AIR_CONNS || !self.on {
            return false;
        }
        self.advertise(io, false);
        self.adv_lost_since = 0;
        let max_c = if self.st.max_conns != 0 {
            usize::from(self.st.max_conns)
        } else {
            1
        };
        if self.n_used() >= max_c {
            io.log(
                "a second central connected while one is in: refused (one connection at a time)",
            );
            return false;
        }
        self.conn[conn] = AirConn {
            used: true,
            info_pos: -1,
            mtu: 23,
            peer: peer.copied().unwrap_or_default(),
            ..AirConn::default()
        };
        io.log(&format!(
            "central connected (link {conn}, ..{:02X})",
            peer.map_or(0, |p| p.val[0])
        ));
        true
    }

    pub fn on_disconnect(&mut self, io: &mut dyn AirIo, conn: usize) {
        if conn >= AIR_CONNS || !self.conn[conn].used {
            return;
        }
        self.conn[conn] = AirConn::default();
        io.log(&format!("central disconnected (link {conn})"));
    }

    pub fn on_mtu(&mut self, io: &mut dyn AirIo, conn: usize, mtu: u16) {
        if conn < AIR_CONNS && self.conn[conn].used {
            self.conn[conn].mtu = mtu;
            if usize::from(mtu) < AIR_RECORD_LEN + 3 {
                io.log(&format!(
                    "link {conn}: MTU {mtu} is too small for an 84-byte record"
                ));
            }
        }
    }

    pub fn on_subscribe(&mut self, conn: usize, chr: AirChr, on: bool) {
        if conn >= AIR_CONNS || !self.conn[conn].used {
            return;
        }
        let bit = 1u16 << (chr as u8);
        if on {
            self.conn[conn].notify |= bit;
        } else {
            self.conn[conn].notify &= !bit;
        }
    }

    fn was_previous(&self, p: &AirPeer) -> bool {
        self.st.prev[..usize::from(self.st.n_prev)].contains(p)
    }

    fn remember_previous(&mut self, p: &AirPeer) {
        if self.was_previous(p) {
            return;
        }
        if usize::from(self.st.n_prev) == AIR_PREVIOUS {
            self.st.prev.copy_within(1..AIR_PREVIOUS, 0);
            self.st.n_prev -= 1;
        }
        self.st.prev[usize::from(self.st.n_prev)] = *p;
        self.st.n_prev += 1;
    }

    pub fn on_identity(&mut self, io: &mut dyn AirIo, conn: usize, id: &AirPeer) {
        if conn >= AIR_CONNS || !self.conn[conn].used {
            return;
        }
        let pv = self.conn[conn].peer.val[0];
        self.conn[conn].id = *id;
        self.conn[conn].id_known = true;
        io.log(&format!(
            "link {conn}: ..{pv:02X} resolved to the identity ..{:02X}",
            id.val[0]
        ));
    }

    pub fn pair_allowed(&self, io: &mut dyn AirIo, conn: usize) -> bool {
        if conn >= AIR_CONNS || !self.conn[conn].used {
            return false;
        }
        let st = &self.st;
        let k = &self.conn[conn];
        let p = if k.id_known { &k.id } else { &k.peer };
        if st.bonded && *p == st.peer {
            if st.same_repair_counts && st.changes_used >= st.device_changes {
                io.log(&format!(
                    "pairing refused: the bond holder pairing again would use a change ({} of {} used)",
                    st.changes_used, st.device_changes
                ));
                return false;
            }
        } else if st.bonded {
            if st.refuse_previous && self.was_previous(p) {
                io.log(&format!(
                    "pairing refused: ..{:02X} held the bond before (switching back fails)",
                    p.val[0]
                ));
                return false;
            }
            if st.changes_used >= st.device_changes {
                io.log(&format!(
                    "pairing refused: Device Change limit exceeded ({} of {} used)",
                    st.changes_used, st.device_changes
                ));
                return false;
            }
        }
        true
    }

    pub fn may_pair(&mut self, io: &mut dyn AirIo, conn: usize) -> bool {
        if !self.pair_allowed(io, conn) {
            return false;
        }
        self.conn[conn].pairing = true;
        io.log(&format!("pairing: the PIN is {:06}", self.st.pin));
        true
    }

    fn decide(&self, id: &AirPeer, authenticated: bool, new_pairing: bool) -> AirBond {
        let st = &self.st;
        if !authenticated {
            return AirBond::RefuseUnauth;
        }
        if !new_pairing {
            return if st.bonded && *id == st.peer {
                AirBond::Ok
            } else {
                AirBond::RefuseStale
            };
        }
        if !st.bonded {
            return AirBond::First;
        }
        if *id == st.peer {
            if !st.same_repair_counts {
                return AirBond::Same;
            }
            return if st.changes_used < st.device_changes {
                AirBond::Change
            } else {
                AirBond::RefuseLimit
            };
        }
        if st.refuse_previous && self.was_previous(id) {
            return AirBond::RefusePrevious;
        }
        if st.changes_used < st.device_changes {
            AirBond::Change
        } else {
            AirBond::RefuseLimit
        }
    }

    pub fn on_encrypted(
        &mut self,
        io: &mut dyn AirIo,
        conn: usize,
        id: &AirPeer,
        authenticated: bool,
        new_pairing: bool,
    ) -> AirBond {
        if conn >= AIR_CONNS || !self.conn[conn].used {
            return AirBond::RefuseStale;
        }
        let is_new = new_pairing || self.conn[conn].pairing;
        let b = self.decide(id, authenticated, is_new);
        self.last_bond = b;
        self.last_bond_t = io.now();
        if b >= AirBond::RefuseLimit {
            io.log(&format!(
                "link {conn} (..{:02X}): {}",
                id.val[0],
                air_bond_name(b)
            ));
            if !(self.st.bonded && *id == self.st.peer) {
                io.forget_bond(id);
            }
            io.disconnect(conn);
            return b;
        }
        if b == AirBond::Change && *id != self.st.peer {
            let old = self.st.peer;
            self.remember_previous(&old);
            io.forget_bond(&old);
            for (c, other) in self.conn.iter().enumerate() {
                if c != conn && other.used && other.encrypted {
                    io.disconnect(c);
                }
            }
        }
        if b == AirBond::Change {
            self.st.changes_used += 1;
        }
        if b != AirBond::Ok {
            self.st.bonded = true;
            self.st.peer = *id;
            io.save(&self.st);
        }
        self.conn[conn].encrypted = true;
        self.conn[conn].pairing = false;
        io.log(&format!(
            "link {conn} (..{:02X}): {}",
            id.val[0],
            air_bond_name(b)
        ));
        if b == AirBond::Change {
            io.log(&format!(
                "device changes used: {} of {}",
                self.st.changes_used, self.st.device_changes
            ));
        }
        b
    }

    fn app_info(&mut self, io: &mut dyn AirIo, c: usize, p: &[u8], now: i64) {
        if self.session_over(io) {
            io.log(&format!(
                "link {c}: C0 01 answered with CC 02: the sensor has ended"
            ));
            self.send(io, c, AirChr::Control, &[0xcc, 0x02]);
            return;
        }
        let mut check = 1u8;
        if self.st.sw < 14 {
            self.key_check = AIR_KEY_LEGACY;
        } else if !self.key_set {
            self.key_check = AIR_KEY_SKIPPED;
            io.log(&format!(
                "link {c}: no app key entered: the C0 01 key check is skipped"
            ));
        } else {
            let mut want = [0u8; AIR_AUTH_LEN];
            let ok = p.len() == AIR_AUTH_LEN
                && air_auth_frame(&self.key, cstr(&self.st.serial), &mut want)
                && want == p;
            self.key_check = if ok { AIR_KEY_PASSED } else { AIR_KEY_FAILED };
            check = u8::from(ok);
            self.conn[c].key_failed = !ok;
            io.log(&format!(
                "link {c}: C0 01 key check {}",
                if ok {
                    "passed"
                } else {
                    "FAILED: no records on this link"
                }
            ));
        }
        let mut f = [0u8; AIR_APPINFO_LEN];
        f[0] = 0xc0;
        f[1] = 0x01;
        put32(&mut f[2..6], air_sensor_time(&self.st, now));
        put32(&mut f[6..10], self.st.user_id);
        f[10] = AIR_SAMPLES as u8;
        put16(&mut f[11..13], 10_000);
        f[30] = 0;
        f[31] = check;
        let len = if self.st.sw >= 15 {
            AIR_APPINFO_LEN
        } else {
            AIR_APPINFO_LEN_OLD
        };
        self.send(io, c, AirChr::Control, &f[..len]);
    }

    fn start_info(&mut self, io: &mut dyn AirIo, c: usize, p: &[u8], now: i64) {
        let user = if p.len() >= 6 { get32(&p[2..6]) } else { 0 };
        if (self.st.accept & AIR_ACCEPT_START) != 0 {
            self.st.user_id = user;
            if !self.st.started {
                self.st.started = true;
                io.log(&format!("link {c}: C0 02 start, user id {user}"));
            }
            io.save(&self.st);
        } else {
            self.guard(
                io,
                format!("C0 02 (set app info / start, user id {user}) not accepted: not applied"),
            );
        }
        let mut f = [0u8; 14];
        f[0] = 0xc0;
        f[1] = 0x02;
        #[allow(unused_mut)]
        let mut eapp = 0.075f32;
        #[allow(unused_mut)]
        let mut vref = 1.50f32;
        #[cfg(feature = "air-replay")]
        if let Some(rp) = self.replay_data.filter(|_| self.st.replay) {
            eapp = rp.eapp;
            vref = rp.vref;
        }
        if self.st.sw >= 13 {
            putf(&mut f[2..6], eapp);
            putf(&mut f[6..10], vref);
        } else {
            put32(&mut f[2..6], (eapp * 1e7) as u32);
            put32(&mut f[6..10], (vref * 1e7) as u32);
        }
        let elapsed = if now > self.st.activated {
            (now - self.st.activated) as u32
        } else {
            0
        };
        put32(&mut f[10..14], elapsed);
        self.send(io, c, AirChr::Control, &f);
    }

    fn time_sync(&mut self, io: &mut dyn AirIo, c: usize, p: &[u8], now: i64) {
        if p.len() < 6 {
            io.log(&format!("link {c}: C3 02 too short ({} bytes)", p.len()));
            return;
        }
        let t = get32(&p[2..6]);
        if (self.st.accept & AIR_ACCEPT_TIME) != 0 {
            self.st.clock_offset = i64::from(t) - now;
            self.st.clock_synced = true;
            io.save(&self.st);
            io.log(&format!(
                "link {c}: C3 02 time sync to {t} ({:+} s from the board)",
                self.st.clock_offset
            ));
        } else {
            self.guard(
                io,
                format!("C3 02 time sync to {t} not accepted: not applied"),
            );
        }
        self.send(io, c, AirChr::Control, &[0xc3, 0x02]);
    }

    fn control(&mut self, io: &mut dyn AirIo, c: usize, p: &[u8], now: i64) {
        let op = p[0];
        let sub = p.get(1).copied().unwrap_or(0);
        if op == 0xc0 && sub == 0x01 {
            self.app_info(io, c, p, now);
        } else if op == 0xc0 && sub == 0x02 {
            self.start_info(io, c, p, now);
        } else if op == 0xc2 && sub == 0x01 {
            self.conn[c].info_pos = 0;
        } else if op == 0xc3 && sub == 0x02 {
            self.time_sync(io, c, p, now);
        } else if matches!(op, 0xc6 | 0xcc | 0xcd) {
            let desc = match op {
                0xc6 => "set time / app info",
                0xcc => "sensor end",
                _ => "transmitter reset",
            };
            self.guard(
                io,
                format!(
                    "{op:02X} {sub:02X} ({desc}) from the central: not a command the sim accepts"
                ),
            );
        } else {
            self.guard(
                io,
                format!(
                    "unknown control command {op:02X} {sub:02X} ({} bytes): ignored",
                    p.len()
                ),
            );
        }
    }

    fn records(&mut self, io: &mut dyn AirIo, c: usize, p: &[u8]) {
        if self.conn[c].key_failed {
            io.log(&format!(
                "link {c}: record request refused: the key check failed"
            ));
            return;
        }
        let op = p[0];
        let sub = p.get(1).copied().unwrap_or(0);
        if op == 0xc4 && sub == 0x01 {
            let last = if p.len() >= 6 { get32(&p[2..6]) } else { 0 };
            let cnt = if self.session_over(io) {
                0
            } else {
                self.count_after(last)
            };
            self.conn[c].req_last = last;
            self.conn[c].asked = true;
            let mut f = [0xc4, 0x01, 0, 0];
            put16(&mut f[2..4], cnt);
            self.send(io, c, AirChr::Records, &f);
            self.conn[c].done_at = if cnt != 0 { 0 } else { io.now() };
            io.log(&format!("link {c}: C4 01 from {last}: {cnt} records"));
        } else if op == 0xc5 && sub == 0x01 {
            if !self.conn[c].asked {
                io.log(&format!("link {c}: C5 01 before C4 01: nothing to send"));
                return;
            }
            let req = self.conn[c].req_last;
            self.conn[c].send_after = req;
            self.conn[c].send_left = if self.session_over(io) {
                0
            } else {
                self.count_after(req)
            };
        } else {
            self.guard(
                io,
                format!(
                    "unknown record command {op:02X} {sub:02X} ({} bytes): ignored",
                    p.len()
                ),
            );
        }
    }

    fn handshake(&mut self, io: &mut dyn AirIo, c: usize, p: &[u8]) {
        if p.len() < 2 || p[0] != 0xc0 || p[1] != 0x03 {
            self.guard(
                io,
                format!(
                    "unknown handshake command {:02X} {:02X}: ignored",
                    p.first().copied().unwrap_or(0),
                    p.get(1).copied().unwrap_or(0)
                ),
            );
            return;
        }
        let mut f = [0u8; AIR_HANDSHAKE_LEN];
        f[0] = 0xc0;
        f[1] = 0x03;
        let id_len = p.len().saturating_sub(2).min(AIR_HANDSHAKE_LEN - 3);
        f[2..2 + id_len].copy_from_slice(&p[2..2 + id_len]);
        f[AIR_HANDSHAKE_LEN - 1] = self.st.handshake_result;
        let unused = p.len() >= AIR_HANDSHAKE_LEN && p[34] != 0;
        io.log(&format!(
            "link {c}: C0 03 handshake ({} sensor) answered {}",
            if unused { "unused" } else { "used" },
            self.st.handshake_result
        ));
        self.send(io, c, AirChr::Handshake, &f);
    }

    pub fn on_write(&mut self, io: &mut dyn AirIo, conn: usize, chr: AirChr, p: &[u8]) -> i32 {
        if conn >= AIR_CONNS || !self.conn[conn].used || p.is_empty() {
            return AIR_WRITE_IGNORED;
        }
        if chr.secure() && !self.conn[conn].encrypted {
            io.log(&format!(
                "link {conn}: write to {} before the bond: insufficient authentication",
                chr as u8
            ));
            return AIR_WRITE_AUTH;
        }
        let now = io.now();
        self.conn[conn].last_rx = now;
        self.conn[conn].quiet = 0;
        match chr {
            AirChr::Control => self.control(io, conn, p, now),
            AirChr::Records => self.records(io, conn, p),
            AirChr::Handshake => self.handshake(io, conn, p),
            _ => return AIR_WRITE_IGNORED,
        }
        AIR_WRITE_OK
    }

    pub fn on_read(&self, _conn: usize, chr: AirChr, out: &mut [u8]) -> usize {
        let sw_s = format!("{}.{}", self.st.sw / 10, self.st.sw % 10);
        let s = match chr {
            AirChr::Info1 => "SIM",
            AirChr::Model => "SIM-AIR",
            AirChr::Serial => cstr(&self.st.serial),
            AirChr::Fw => "500.300.1.5",
            AirChr::Hw => "1.0",
            AirChr::Sw => sw_s.as_str(),
            AirChr::Manufacturer => "ESP-Sim (simulated)",
            _ => return 0,
        };
        let n = s.len().min(out.len());
        out[..n].copy_from_slice(&s.as_bytes()[..n]);
        n
    }

    fn hang_up_all(&mut self, io: &mut dyn AirIo) {
        for (c, link) in self.conn.iter().enumerate() {
            if link.used {
                io.disconnect(c);
            }
        }
    }

    pub fn new_sensor(&mut self, io: &mut dyn AirIo, serial: Option<&str>, pin: u32) {
        self.hang_up_all(io);
        self.advertise(io, false);
        if self.st.bonded {
            io.forget_bond(&self.st.peer);
        }
        let old = self.st.clone();
        self.st = air_state_fresh(serial, pin, io.now(), io);
        if old.version == AIR_STATE_VERSION {
            self.st.device_changes = old.device_changes;
            self.st.refuse_previous = old.refuse_previous;
            self.st.same_repair_counts = old.same_repair_counts;
            self.st.max_conns = if old.max_conns != 0 { old.max_conns } else { 1 };
            self.st.accept = old.accept;
            self.st.push_held = old.push_held;
            self.st.sw = if old.sw != 0 { old.sw } else { 15 };
        }
        self.key_check = AIR_KEY_NONE;
        self.guard_count = 0;
        self.guard_last.clear();
        io.save(&self.st);
        io.log(&format!(
            "new CareSens Air (simulated) {}, PIN {:06}",
            air_name(&self.st),
            self.st.pin
        ));
    }

    pub fn set_on(&mut self, io: &mut dyn AirIo, on: bool) {
        self.on = on;
        if !on {
            self.hang_up_all(io);
            self.advertise(io, false);
        }
    }

    pub fn set_signal_loss(&mut self, io: &mut dyn AirIo, on: bool) {
        self.signal_loss = on;
        if on {
            self.hang_up_all(io);
        }
    }

    pub fn set_pin(&mut self, io: &mut dyn AirIo, pin: u32) {
        if (1..=999_999).contains(&pin) {
            self.st.pin = pin;
            io.save(&self.st);
        }
    }

    pub fn set_switches(&mut self, io: &mut dyn AirIo, gap: bool, crc_error: bool, ended: bool) {
        self.st.gap = gap;
        self.st.crc_error = crc_error;
        self.st.ended = ended;
        io.save(&self.st);
    }

    pub fn set_hang_up(&mut self, io: &mut dyn AirIo, on: bool) {
        self.hang_up = on;
        io.log(&format!(
            "hang up after the records: {}",
            if on { "on" } else { "off" }
        ));
    }

    /// Whether the records made now go out without a value.
    pub fn no_value(&self) -> bool {
        self.err_to == u32::MAX
    }

    /// Records without a value from the next one on (`on`), or with one again.
    pub fn set_no_value(&mut self, io: &mut dyn AirIo, on: bool) {
        if on == self.no_value() {
            return;
        }
        if on {
            self.err_from = self.st.last_seq + 1;
            self.err_to = u32::MAX;
        } else {
            self.err_to = self.st.last_seq;
        }
        io.log(if on {
            "records without a value: on, from the next one"
        } else {
            "records without a value: off"
        });
    }

    pub fn set_burst(&mut self, io: &mut dyn AirIo, on: bool) {
        self.burst = on;
        if on {
            io.log(&format!(
                "advertising: a burst of {AIR_BURST_LEN} s each minute at second {}, as the sensor",
                air_burst_second(&self.st)
            ));
        } else {
            io.log("advertising: always (no burst)");
        }
    }

    pub fn set_rules(
        &mut self,
        io: &mut dyn AirIo,
        device_changes: u8,
        refuse_previous: bool,
        same_repair_counts: bool,
        max_conns: u8,
    ) {
        self.st.device_changes = device_changes;
        self.st.refuse_previous = refuse_previous;
        self.st.same_repair_counts = same_repair_counts;
        self.st.max_conns = if max_conns >= 2 { 2 } else { 1 };
        io.save(&self.st);
    }

    pub fn set_behaviour(
        &mut self,
        io: &mut dyn AirIo,
        sw: u8,
        accept: u8,
        push_held: bool,
        handshake_result: u8,
    ) {
        if (10..=19).contains(&sw) {
            self.st.sw = sw;
        }
        self.st.accept = accept & (AIR_ACCEPT_START | AIR_ACCEPT_TIME);
        self.st.push_held = push_held;
        self.st.handshake_result = if handshake_result <= 3 {
            handshake_result
        } else {
            0
        };
        io.save(&self.st);
    }

    pub fn forget_bond(&mut self, io: &mut dyn AirIo, reset_changes: bool) {
        if self.st.bonded {
            io.forget_bond(&self.st.peer);
        }
        self.st.bonded = false;
        self.st.peer = AirPeer::default();
        if reset_changes {
            self.st.changes_used = 0;
            self.st.n_prev = 0;
        }
        self.hang_up_all(io);
        io.save(&self.st);
        io.log(&format!(
            "bond slot emptied{}",
            if reset_changes {
                ", device-change counter reset"
            } else {
                ""
            }
        ));
    }

    #[cfg(feature = "air-replay")]
    pub fn set_replay_data(&mut self, io: &mut dyn AirIo, r: Option<&'a AirReplay<'a>>) {
        self.replay_data = r;
        if self.st.replay && r.is_none() {
            io.log("this Air was replaying a recording, and this firmware has none: synthetic values instead");
        }
    }

    #[cfg(feature = "air-replay")]
    pub fn start_replay(&mut self, io: &mut dyn AirIo, ahead: u16) -> bool {
        let Some(rp) = self.replay_data else {
            return false;
        };
        let ahead = ahead.min((AIR_STORE - 1) as u16);
        self.st.replay = true;
        self.st.activated = io.now() - i64::from(ahead) * AIR_INTERVAL;
        self.st.clock_synced = true;
        self.st.clock_offset = 0;
        self.st.n_rec = 0;
        self.st.last_seq = 0;
        io.save(&self.st);
        io.log(&format!(
            "replaying the built-in recording ({} records), started {ahead} records ago",
            rp.count
        ));
        true
    }

    pub fn reset(&mut self, io: &mut dyn AirIo) {
        for (c, link) in self.conn.iter().enumerate() {
            if link.used {
                self.send(io, c, AirChr::Control, &[0xcd, 0x02]);
            }
        }
        io.log("transmitter reset (CD 02)");
        self.forget_bond(io, false);
    }

    pub fn status_json(&self, io: &dyn AirIo) -> String {
        let st = &self.st;
        const CHECKS: [&str; 5] = ["none", "passed", "failed", "skipped", "legacy"];
        let name = air_name(st);
        let addr = peer_text(&AirPeer {
            kind: 1,
            val: st.addr,
        });
        let peer = if st.bonded {
            peer_text(&st.peer)
        } else {
            String::new()
        };
        let first = if st.n_rec != 0 { st.rec[0].seq } else { 0 };
        let last = if st.n_rec != 0 {
            st.rec[usize::from(st.n_rec) - 1].seq
        } else {
            0
        };
        let guard_esc: String = self
            .guard_last
            .chars()
            .map(|c| if c == '"' || c == '\\' { '\'' } else { c })
            .collect();

        #[cfg(feature = "air-replay")]
        let (replay_avail, replay_records, exp_json) = {
            let avail = self.replay_data.is_some();
            let recs = self.replay_data.map_or(0, |r| r.count);
            let ej = if let Some(rp) = self.replay_data.filter(|_| self.st.replay) {
                if st.n_rec != 0 {
                    let seq = st.rec[usize::from(st.n_rec) - 1].seq;
                    if let Some(e) = rp.expected(seq) {
                        format!(
                            "{{\"seq\":{seq},\"show\":\"{}\",\"trend\":{},\"calibration\":\"{}\"}}",
                            exp_words(&e),
                            e.trend,
                            air_cal_name(e.cal)
                        )
                    } else {
                        String::from("null")
                    }
                } else {
                    String::from("null")
                }
            } else {
                String::from("null")
            };
            (avail, recs, ej)
        };
        #[cfg(not(feature = "air-replay"))]
        let (replay_avail, replay_records, exp_json) = (false, 0u32, String::from("null"));

        let check_s = CHECKS[usize::from(self.key_check.min(4))];
        let last_bond = if self.last_bond_t != 0 {
            air_bond_name(self.last_bond)
        } else {
            ""
        };
        let adv = io.adv_active().unwrap_or(self.advertising);

        let mut out = String::with_capacity(768);
        let _ = write!(
            out,
            "{{\"serial\":\"{}\",\"name\":\"{}\",\"addr\":\"{}\",\"pin\":\"{:06}\",\"sw\":\"{}.{}\",\
             \"bonded\":{},\"bondPeer\":\"{}\",\"changesUsed\":{},\"deviceChanges\":{},\"previous\":{},\
             \"refusePrevious\":{},\"sameRepairCounts\":{},\"maxConns\":{},\"conns\":{},\
             \"keySet\":{},\"keyCheck\":\"{}\",\"lastBond\":\"{}\",\"lastBondT\":{},\
             \"stored\":{},\"firstSeq\":{},\"lastSeq\":{},\"clockSynced\":{},\"started\":{},\
             \"acceptStart\":{},\"acceptTime\":{},\"pushHeld\":{},\"handshakeResult\":{},\
             \"gap\":{},\"crcError\":{},\"ended\":{},\"guardCount\":{},\"guardLast\":\"{}\",\
             \"replay\":{},\"replayAvailable\":{},\"replayRecords\":{},\"hangUp\":{},\"noValue\":{},\
             \"burst\":{},\"burstSecond\":{},\"expected\":{},\"advertising\":{}}}",
            cstr(&st.serial),
            name,
            addr,
            st.pin,
            st.sw / 10,
            st.sw % 10,
            st.bonded,
            peer,
            st.changes_used,
            st.device_changes,
            st.n_prev,
            st.refuse_previous,
            st.same_repair_counts,
            if st.max_conns != 0 { st.max_conns } else { 1 },
            self.n_used(),
            self.key_set,
            check_s,
            last_bond,
            self.last_bond_t,
            st.n_rec,
            first,
            last,
            st.clock_synced,
            st.started,
            (st.accept & AIR_ACCEPT_START) != 0,
            (st.accept & AIR_ACCEPT_TIME) != 0,
            st.push_held,
            st.handshake_result,
            st.gap,
            st.crc_error,
            self.session_over(io),
            self.guard_count,
            guard_esc,
            self.replaying(),
            replay_avail,
            replay_records,
            self.hang_up,
            self.no_value(),
            self.burst,
            air_burst_second(st),
            exp_json,
            adv,
        );
        out
    }
}
