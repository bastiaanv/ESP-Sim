//! Host tests for the simulated Senseonics Eversense E3 transmitter. The
//! harness below is the EversenseKit side: its CRC, date packing and ask()
//! do not reuse the crate's codec.
//!
//! TEST EQUIPMENT ONLY: the glucose readings are made up. Never let an app
//! that controls a real pump or pod read them. "Eversense" is Senseonics'
//! trademark; this is an independent tool.
//!
//! SPDX-License-Identifier: GPL-3.0-or-later

#![cfg(feature = "eversense")]

use espsim_cgm::eversense::codec;
use espsim_cgm::eversense::{
    encode_state, E3Io, E3State, Eversense, Rng, E3_SERIAL_LEN, E3_STATE_VERSION, EV_E3_SESSION,
    EV_STORE, EV_TREND_DOWN, EV_TREND_DOWN_FAST, EV_TREND_FLAT, EV_TREND_UP, EV_TREND_UP_FAST,
};

// BinaryOperations.generateChecksumCRC16, written the way the kit writes it:
// bit by bit, MSB first, xor the 0x1021 polynomial (4129) on each set bit.
fn kit_crc(data: &[u8]) -> u16 {
    let mut crc: u16 = 0xFFFF;
    for &byte in data {
        let mut b = u16::from(byte);
        for _ in 0..8 {
            let x = (crc >> 15) ^ (b >> 7);
            crc <<= 1;
            if x != 0 {
                crc ^= 4129;
            }
            b = (b << 1) & 0xFF;
        }
    }
    crc
}

fn kit_seal(body: &[u8]) -> Vec<u8> {
    let mut out = body.to_vec();
    let crc = kit_crc(body);
    out.push((crc & 0xFF) as u8);
    out.push((crc >> 8) as u8);
    out
}

// Hinnant's civil-days algorithm, written independently of the crate's.
fn kit_days_from_civil(y: i64, m: u8, d: u8) -> i64 {
    let y = y - i64::from(m <= 2);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = if m > 2 {
        i64::from(m) - 3
    } else {
        i64::from(m) + 9
    };
    let doy = (153 * mp + 2) / 5 + i64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn kit_civil_from_days(z: i64) -> (i64, u8, u8) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    (y + i64::from(m <= 2), m as u8, d as u8)
}

// BinaryOperations.toDateArray / toTimeArray: the second field is the
// seconds within the minute, so an odd second is lost.
fn kit_datetime_bytes(unix: i64) -> [u8; 4] {
    let days = unix.div_euclid(86400);
    let sec = unix.rem_euclid(86400);
    let (y, m, d) = kit_civil_from_days(days);
    let mi = sec / 60 % 60;
    let s = sec % 60;
    [
        d | (m & 7) << 5,
        (((y - 2000) << 1) | i64::from(m >= 8)) as u8,
        ((s / 2) | ((mi & 7) << 5)) as u8,
        (((sec / 3600) << 3) | (mi >> 3)) as u8,
    ]
}

// BinaryOperations.toDateComponents / toTimeComponents.
fn kit_datetime(p: &[u8]) -> (i64, u8, u8, u8, u8, u8) {
    (
        i64::from(p[1] >> 1) + 2000,
        (p[0] >> 5) + if p[1] & 1 != 0 { 8 } else { 0 },
        p[0] & 31,
        p[3] >> 3,
        ((p[3] & 7) << 3) | (p[2] >> 5),
        (p[2] & 31) * 2,
    )
}

fn kit_unix(y: i64, mo: u8, d: u8, h: u8, mi: u8, s: u8) -> i64 {
    kit_days_from_civil(y, mo, d) * 86400 + i64::from(h) * 3600 + i64::from(mi) * 60 + i64::from(s)
}

const NOW: i64 = 1_767_225_600; // 2026-01-01

struct MockIo {
    now: i64,
    sent: Vec<Vec<u8>>,
    logs: Vec<String>,
    advertises: Vec<(bool, String)>,
    saves: Vec<Vec<u8>>,
}

impl E3Io for MockIo {
    fn send(&mut self, data: &[u8]) {
        self.sent.push(data.to_vec());
    }

    fn now(&self) -> i64 {
        self.now
    }

    fn advertise(&mut self, on: bool, name: &str, _addr: &[u8; 6]) {
        self.advertises.push((on, name.to_string()));
    }

    fn log(&mut self, msg: &str) {
        self.logs.push(msg.to_string());
    }

    fn save(&mut self, blob: &[u8]) {
        self.saves.push(blob.to_vec());
    }
}

fn mock_io(now: i64) -> MockIo {
    MockIo {
        now,
        sent: vec![],
        logs: vec![],
        advertises: vec![],
        saves: vec![],
    }
}

fn fresh(seed: u64) -> Eversense<MockIo> {
    Eversense::new(mock_io(NOW), seed)
}

// The C fresh_model: a fresh transmitter, connected and subscribed.
fn connected(ev: &mut Eversense<MockIo>) {
    ev.tick();
    ev.on_connect();
    ev.on_subscribe(true);
}

#[derive(Debug)]
enum Answer {
    Data(Vec<u8>),
    Error(Vec<u8>),
    CountMismatch,
    BadFrame,
}

// e3_ask: one write, exactly one notification; verify its CRC, then hand
// back what parseResponse gets (type byte and CRC stripped).
fn ask(ev: &mut Eversense<MockIo>, body: &[u8], want_type: u8) -> Answer {
    let req = kit_seal(body);
    let before = ev.io.sent.len();
    ev.on_write(&req);
    ev.service();
    if ev.io.sent.len() != before + 1 {
        return Answer::CountMismatch;
    }
    let p = ev.io.sent[before].clone();
    let n = p.len();
    if n >= 1 && p[0] == 0x80 {
        return Answer::Error(p);
    }
    if n < 3
        || p[0] != want_type
        || kit_crc(&p[..n - 2]) != u16::from_le_bytes([p[n - 2], p[n - 1]])
    {
        return Answer::BadFrame;
    }
    Answer::Data(p[1..n - 2].to_vec())
}

// e3_reg: request {cmd, addr_lo, addr_hi, 0, value…}; the answer echoes the address.
fn reg(ev: &mut Eversense<MockIo>, cmd: u8, addr: u16, value: &[u8]) -> Vec<u8> {
    let mut body = vec![cmd, (addr & 0xFF) as u8, (addr >> 8) as u8, 0];
    body.extend_from_slice(value);
    let d = data(ask(ev, &body, cmd | 0x80));
    assert_eq!(&d[..3], &[addr as u8, (addr >> 8) as u8, 0][..]);
    d
}

fn data(a: Answer) -> Vec<u8> {
    match a {
        Answer::Data(d) => d,
        other => panic!("expected a data answer, got {other:?}"),
    }
}

fn err_code(a: Answer) -> u16 {
    match a {
        Answer::Error(p) => u16::from_le_bytes([p[2], p[3]]),
        other => panic!("expected an error answer, got {other:?}"),
    }
}

// The ping serial is digits; EversenseKit reads it as a number.
fn serial_u32(st: &E3State) -> u32 {
    core::str::from_utf8(&st.serial[..E3_SERIAL_LEN])
        .unwrap()
        .parse()
        .unwrap()
}

// Two 2-byte registers packed as a date and a time.
fn packed_datetime(ev: &mut Eversense<MockIo>, date_addr: u16, time_addr: u16) -> [u8; 4] {
    let mut out = [0u8; 4];
    out[..2].copy_from_slice(&reg(ev, 0x2C, date_addr, &[])[3..5]);
    out[2..].copy_from_slice(&reg(ev, 0x2C, time_addr, &[])[3..5]);
    out
}

#[test]
fn test_e3_dates_and_crc() {
    // CRC-16/CCITT-FALSE's check value, through both CRCs.
    assert_eq!(codec::crc16(b"123456789"), 0x29B1);
    assert_eq!(kit_crc(b"123456789"), 0x29B1);
    assert_eq!(codec::crc16(&[0x01]), kit_crc(&[0x01]));

    // Structured and pseudo-random inputs through both CRCs.
    let mut x = 0x2545_F491_4F6C_DD1D_u64;
    for len in [0usize, 1, 2, 3, 9, 17, 64] {
        let mut buf = Vec::new();
        for _ in 0..len {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            buf.push((x >> 24) as u8);
        }
        assert_eq!(codec::crc16(&buf), kit_crc(&buf));
    }
    for i in 0..=255u32 {
        let buf: Vec<u8> = (0..16).map(|k| (i + k * 7) as u8).collect();
        assert_eq!(codec::crc16(&buf), kit_crc(&buf));
    }

    // 2026-08-15 13:47:22 UTC: toDateArray / toTimeArray give 0f 35 eb 6d.
    let mut dt = [0u8; 4];
    codec::put_datetime(&mut dt, 1_786_801_642);
    assert_eq!(dt, [0x0f, 0x35, 0xeb, 0x6d]);
    assert_eq!(codec::get_datetime(&dt), Some(1_786_801_642));
    assert_eq!(kit_datetime(&dt), (2026, 8, 15, 13, 47, 22));

    let mut t = 946_684_800i64;
    let end = 946_684_800 + 40 * 365 * 86400;
    while t < end {
        codec::put_datetime(&mut dt, t);
        assert_eq!(codec::get_datetime(&dt), Some(t - t % 2));
        assert_eq!(dt, kit_datetime_bytes(t));
        let (y, mo, d, h, mi, s) = kit_datetime(&dt);
        assert_eq!(kit_unix(y, mo, d, h, mi, s), t - t % 2);
        t += 86400 * 37 + 3601 * 5 + 2;
    }

    // The round-trip of an odd second loses it.
    codec::put_datetime(&mut dt, 1_786_801_643);
    assert_eq!(codec::get_datetime(&dt), Some(1_786_801_642));
    assert_eq!(
        kit_datetime_bytes(1_786_801_643),
        kit_datetime_bytes(1_786_801_642)
    );
}

// BinaryOperations.toTimeArray / toTimeZoneArray for whole minutes.
fn kit_time_bytes(h: u8, mi: u8) -> [u8; 2] {
    [(mi & 7) << 5, (h << 3) | ((mi & 56) >> 3)]
}

fn le16(d: &[u8], i: usize) -> u16 {
    u16::from_le_bytes([d[i], d[i + 1]])
}

fn le24(d: &[u8], i: usize) -> u32 {
    u32::from(d[i]) | (u32::from(d[i + 1]) << 8) | (u32::from(d[i + 2]) << 16)
}

fn dt4(d: &[u8]) -> [u8; 4] {
    d[..4].try_into().unwrap()
}

#[test]
fn test_e3_sync() {
    let mut ev = fresh(42);
    connected(&mut ev);

    // Save bonding: an empty data answer.
    assert!(data(ask(&mut ev, &[0x69], 0xE9)).is_empty());

    // Ping: the serial as a u32, matching the state.
    let ping = data(ask(&mut ev, &[0x01], 0x81));
    assert_eq!(ping.len(), 4);
    assert_eq!(u32::from_le_bytes(dt4(&ping)), serial_u32(&ev.st));

    // GetCurrentDateTime: date, time, zone, sign.
    let get_dt = data(ask(&mut ev, &[0x19], 0x99));
    assert_eq!(get_dt.len(), 7);
    assert_eq!(codec::get_datetime(&dt4(&get_dt)), Some(NOW));
    assert_eq!(&get_dt[4..], &[0, 0, 0]);

    // SetCurrentDateTime from a phone at UTC-05:30, 90 s ahead of the board.
    let mut set = vec![0x07];
    set.extend_from_slice(&kit_datetime_bytes(NOW + 90));
    set.extend_from_slice(&kit_time_bytes(5, 30));
    set.push(255);
    assert!(data(ask(&mut ev, &set, 0x87)).is_empty());
    assert_eq!(ev.st.clock_offset, 90);
    assert_eq!(ev.st.tz_offset, -330);

    // Read it back: the clock moved, and the negative zone reads back with its sign.
    let get_dt = data(ask(&mut ev, &[0x19], 0x99));
    assert_eq!(codec::get_datetime(&dt4(&get_dt)), Some(NOW + 90));
    assert_eq!(&get_dt[4..6], &kit_time_bytes(5, 30));
    assert_eq!(get_dt[6], 255);

    sync_registers(&mut ev);
    sync_errors_alerts_diag_cal(&mut ev);
}

// Errors, alerts, diagnostics, calibration, the empty glucose set, the
// keep-alive shape, and the queued-answer drop.
fn sync_errors_alerts_diag_cal(ev: &mut Eversense<MockIo>) {
    // Unknown register -> error 3.
    assert_eq!(err_code(ask(ev, &[0x2A, 0x06, 0x00, 0x00], 0xAA)), 3);
    // Wrong width: BATTERY is one byte, read as two -> error 3.
    assert_eq!(err_code(ask(ev, &[0x2C, 0x06, 0x04, 0x00], 0xAC)), 3);

    // Bad CRC -> error 4; the request bytes are not sealed by the harness.
    let before = ev.io.sent.len();
    ev.on_write(&[0x01, 0x00, 0x00]);
    ev.service();
    assert_eq!(ev.io.sent.len(), before + 1);
    let p = &ev.io.sent[before];
    assert_eq!(p[0], 0x80);
    assert_eq!(u16::from_le_bytes([p[2], p[3]]), 4);

    // Short request -> error 5.
    ev.on_write(&[0x01]);
    ev.service();
    let p = ev.io.sent.last().unwrap();
    assert_eq!(p[0], 0x80);
    assert_eq!(u16::from_le_bytes([p[2], p[3]]), 5);

    // Unknown command -> error 3.
    assert_eq!(err_code(ask(ev, &[0xEE], 0xEE)), 3);

    // Alerts status: thirteen zero bytes.
    let d = data(ask(ev, &[0x10], 0x90));
    assert_eq!(d.len(), 13);
    assert!(d.iter().all(|&b| b == 0));

    // Diagnostics: enter and exit, both empty data answers.
    assert!(data(ask(ev, &[0x76], 0xF6)).is_empty());
    assert!(data(ask(ev, &[0x77], 0xF7)).is_empty());

    // Calibration: fewer than ten bytes -> error 5, and nothing is recorded.
    assert_eq!(
        err_code(ask(ev, &[0x3C, 0, 0, 0, 0, 0, 0, 0, 0, 0], 0xBC)),
        5
    );
    assert_eq!(ev.st.calibrations, 0);
    // A full calibration keeps the first timestamp and the glucose value.
    let mut cal = vec![0x3C];
    cal.extend_from_slice(&kit_datetime_bytes(NOW - 60));
    cal.extend_from_slice(&kit_datetime_bytes(NOW));
    cal.extend_from_slice(&[112, 0, 0, 0, 0x55]);
    assert!(data(ask(ev, &cal, 0xBC)).is_empty());
    assert_eq!(ev.st.calibrations, 1);
    assert_eq!(ev.st.last_cal, 112);
    assert_eq!(ev.st.last_cal_t, (NOW - 60) as u32);
    assert_eq!(le16(&reg(ev, 0x2C, 0x08A1, &[]), 3), 1);
    assert_eq!(
        packed_datetime(ev, 0x08A3, 0x08A5),
        kit_datetime_bytes(NOW - 60)
    );
    assert_eq!(
        packed_datetime(ev, 0x0470, 0x0472),
        kit_datetime_bytes(NOW - 60 + 86400)
    );
    assert_eq!(reg(ev, 0x2A, 0x089C, &[])[3], 2);

    // The empty glucose set.
    let d = data(ask(ev, &[0x0E], 0x8E));
    assert_eq!(d.len(), 6);
    assert_eq!(le24(&d, 0), 0);
    assert_eq!(le24(&d, 3), 0);
    let d = data(ask(ev, &[0x08], 0x88));
    assert_eq!(d.len(), 13);
    assert!(d.iter().all(|&b| b == 0));
    // The empty set knows no record: glucose log -> error 5.
    assert_eq!(err_code(ask(ev, &[0x70, 1, 0, 0, 1, 0, 0], 0xF0)), 5);

    // Keep-alive packet shape: [0x50, crc_lo, crc_hi].
    let mut ka = [0u8; 8];
    assert_eq!(codec::keepalive(&mut ka), 3);
    assert_eq!(ka[0], 0x50);
    let crc = kit_crc(&[0x50]);
    assert_eq!(ka[1], (crc & 0xFF) as u8);
    assert_eq!(ka[2], (crc >> 8) as u8);

    // A request before the last answer went out drops that answer; only the
    // second one is sent.
    let before = ev.io.sent.len();
    ev.on_write(&kit_seal(&[0x69]));
    ev.on_write(&kit_seal(&[0x01]));
    ev.service();
    assert_eq!(ev.io.sent.len(), before + 1);
    assert_eq!(ev.io.sent[before][0], 0x81);
    assert!(ev.io.logs.iter().any(|l| l.contains("dropped")));
}

// Every register from the assignment table: reads against the defaults, then
// each writable one written and read back. clock_offset is 90 from the basics.
fn sync_registers(ev: &mut Eversense<MockIo>) {
    // Identification and read-only status.
    let d = reg(ev, 0x2E, 0x000A, &[]);
    assert_eq!(&d[3..], b"6.03");
    let d = reg(ev, 0x2E, 0x00A2, &[]);
    assert_eq!(&d[3..], b"0001");
    assert_eq!(reg(ev, 0x2A, 0x0137, &[])[3], 0);
    assert_eq!(reg(ev, 0x2A, 0x0406, &[])[3], 10);
    assert_eq!(reg(ev, 0x2A, 0x040A, &[])[3], 0);
    assert_eq!(reg(ev, 0x2A, 0x0496, &[])[3], 0x55);
    assert_eq!(reg(ev, 0x2A, 0x089C, &[])[3], 2);
    assert_eq!(le16(&reg(ev, 0x2C, 0x08A1, &[]), 3), 0);
    assert_eq!(le16(&reg(ev, 0x2C, 0x049D, &[]), 3), 800);
    let d = reg(ev, 0x2E, 0x088C, &[]);
    assert_eq!(&d[3..], &ev.st.sensor_id[..4]);

    // The battery level follows the percentage.
    ev.st.battery = 30;
    assert_eq!(reg(ev, 0x2A, 0x0406, &[])[3], 3);
    ev.st.battery = 95;

    // Insertion, last-cal and next-cal dates.
    let ins = packed_datetime(ev, 0x0890, 0x0892);
    assert_eq!(ins, kit_datetime_bytes(NOW + 90));
    assert_eq!(packed_datetime(ev, 0x08A3, 0x08A5), ins);
    assert_eq!(
        packed_datetime(ev, 0x0470, 0x0472),
        kit_datetime_bytes(NOW + 90 + 86400)
    );

    // App version is stored raw; EversenseKit writes [1,0,0,8] for "8.0.1" and
    // never reads the register back.
    let d = reg(ev, 0x2F, 0x0B4B, &[1, 0, 0, 8]);
    assert_eq!(d.len(), 3);
    assert_eq!(ev.st.app_version, [1, 0, 0, 8]);

    // Vibrate: on by default; off and on again, each read back.
    assert_eq!(reg(ev, 0x2A, 0x0902, &[])[3], 0x55);
    reg(ev, 0x2B, 0x0902, &[0]);
    assert!(!ev.st.vibrate);
    assert_eq!(reg(ev, 0x2A, 0x0902, &[])[3], 0);
    reg(ev, 0x2B, 0x0902, &[0x55]);
    assert!(ev.st.vibrate);
    assert_eq!(reg(ev, 0x2A, 0x0902, &[])[3], 0x55);

    // Rate-of-change thresholds.
    assert_eq!(reg(ev, 0x2A, 0x1011, &[])[3], 25);
    assert_eq!(reg(ev, 0x2A, 0x1012, &[])[3], 25);
    reg(ev, 0x2B, 0x1012, &[30]);
    assert_eq!(ev.st.rate_rise, 30);
    assert_eq!(reg(ev, 0x2A, 0x1012, &[])[3], 30);
    reg(ev, 0x2B, 0x1011, &[26]);
    assert_eq!(ev.st.rate_fall, 26);
    assert_eq!(reg(ev, 0x2A, 0x1011, &[])[3], 26);

    assert_eq!(reg(ev, 0x2A, 0x1025, &[])[3], 0);
    reg(ev, 0x2B, 0x1025, &[0x55]);
    assert!(ev.st.rate_fall_on);
    assert_eq!(reg(ev, 0x2A, 0x1025, &[])[3], 0x55);
    assert_eq!(reg(ev, 0x2A, 0x1026, &[])[3], 0);
    reg(ev, 0x2B, 0x1026, &[0x55]);
    assert!(ev.st.rate_rise_on);
    assert_eq!(reg(ev, 0x2A, 0x1026, &[])[3], 0x55);

    // Predictive low/high times and their alarms.
    assert_eq!(reg(ev, 0x2A, 0x1021, &[])[3], 20);
    assert_eq!(reg(ev, 0x2A, 0x1022, &[])[3], 20);
    reg(ev, 0x2B, 0x1021, &[21]);
    assert_eq!(ev.st.pred_fall, 21);
    assert_eq!(reg(ev, 0x2A, 0x1021, &[])[3], 21);
    reg(ev, 0x2B, 0x1022, &[22]);
    assert_eq!(ev.st.pred_rise, 22);
    assert_eq!(reg(ev, 0x2A, 0x1022, &[])[3], 22);
    assert_eq!(reg(ev, 0x2A, 0x1027, &[])[3], 0);
    reg(ev, 0x2B, 0x1027, &[0x55]);
    assert!(ev.st.pred_fall_on);
    assert_eq!(reg(ev, 0x2A, 0x1027, &[])[3], 0x55);
    assert_eq!(reg(ev, 0x2A, 0x1028, &[])[3], 0);
    reg(ev, 0x2B, 0x1028, &[0x55]);
    assert!(ev.st.pred_rise_on);
    assert_eq!(reg(ev, 0x2A, 0x1028, &[])[3], 0x55);

    // High alarm on by default; off and on again.
    assert_eq!(reg(ev, 0x2A, 0x1029, &[])[3], 0x55);
    reg(ev, 0x2B, 0x1029, &[0]);
    assert!(!ev.st.high_alarm_on);
    assert_eq!(reg(ev, 0x2A, 0x1029, &[])[3], 0);
    reg(ev, 0x2B, 0x1029, &[0x55]);
    assert!(ev.st.high_alarm_on);
    assert_eq!(reg(ev, 0x2A, 0x1029, &[])[3], 0x55);

    // Low/high repeat: day and night are the same value.
    assert_eq!(reg(ev, 0x2A, 0x1032, &[])[3], 15);
    assert_eq!(reg(ev, 0x2A, 0x110E, &[])[3], 15);
    reg(ev, 0x2B, 0x1032, &[20]);
    assert_eq!(ev.st.repeat_low, 20);
    assert_eq!(reg(ev, 0x2A, 0x1032, &[])[3], 20);
    assert_eq!(reg(ev, 0x2A, 0x110E, &[])[3], 20);
    reg(ev, 0x2B, 0x110E, &[21]);
    assert_eq!(ev.st.repeat_low, 21);
    assert_eq!(reg(ev, 0x2A, 0x1032, &[])[3], 21);
    assert_eq!(reg(ev, 0x2A, 0x1033, &[])[3], 30);
    assert_eq!(reg(ev, 0x2A, 0x110F, &[])[3], 30);
    reg(ev, 0x2B, 0x110F, &[45]);
    assert_eq!(ev.st.repeat_high, 45);
    assert_eq!(reg(ev, 0x2A, 0x1033, &[])[3], 45);
    assert_eq!(reg(ev, 0x2A, 0x110F, &[])[3], 45);

    // Two-byte targets and alarms.
    assert_eq!(le16(&reg(ev, 0x2C, 0x1102, &[]), 3), 70);
    assert_eq!(le16(&reg(ev, 0x2C, 0x1104, &[]), 3), 180);
    reg(ev, 0x2D, 0x1102, &[71, 0]);
    assert_eq!(ev.st.target_low, 71);
    assert_eq!(le16(&reg(ev, 0x2C, 0x1102, &[]), 3), 71);
    reg(ev, 0x2D, 0x1104, &[181, 0]);
    assert_eq!(ev.st.target_high, 181);
    assert_eq!(le16(&reg(ev, 0x2C, 0x1104, &[]), 3), 181);
    assert_eq!(le16(&reg(ev, 0x2C, 0x110A, &[]), 3), 65);
    assert_eq!(le16(&reg(ev, 0x2C, 0x110C, &[]), 3), 250);
    reg(ev, 0x2D, 0x110A, &[60, 0]);
    assert_eq!(ev.st.low_alarm, 60);
    assert_eq!(le16(&reg(ev, 0x2C, 0x110A, &[]), 3), 60);
    reg(ev, 0x2D, 0x110C, &[240, 0]);
    assert_eq!(ev.st.high_alarm, 240);
    assert_eq!(le16(&reg(ev, 0x2C, 0x110C, &[]), 3), 240);

    // BLE disconnect seconds; written to a value different from the default so
    // the read-back proves the write took.
    assert_eq!(le16(&reg(ev, 0x2C, 0x08B2, &[]), 3), 300);
    reg(ev, 0x2D, 0x08B2, &[0x90, 0x01]);
    assert_eq!(ev.st.disconnect_secs, 400);
    assert_eq!(le16(&reg(ev, 0x2C, 0x08B2, &[]), 3), 400);
}

// The E3 glucose path end to end: the range empty and filled, the current
// glucose with its trend, every record of the range, the unknown-record
// error, and the keep-alive pushes.
#[test]
fn test_e3_glucose() {
    let mut ev = fresh(42);
    connected(&mut ev);

    // The empty set: six payload bytes, last record number 0.
    let d = data(ask(&mut ev, &[0x0E], 0x8E));
    assert_eq!(d.len(), 6);
    assert_eq!(le24(&d, 3), 0);

    let g = [100u16, 104, 111, 125];
    for &value in &g {
        ev.io.now += 300;
        ev.add_reading(value);
    }

    // Current glucose: the last record — datetime, glucose, trend.
    let d = data(ask(&mut ev, &[0x08], 0x88));
    assert!(d.len() >= 13);
    assert_eq!(le16(&d, 8), 125);
    assert_eq!(d[12], EV_TREND_UP_FAST);
    assert_eq!(codec::get_datetime(&dt4(&d[3..7])), Some(ev.io.now));

    // Range: the first and last record numbers.
    let d = data(ask(&mut ev, &[0x0E], 0x8E));
    assert_eq!(d.len(), 6);
    let from = le24(&d, 0);
    let to = le24(&d, 3);
    assert_eq!((from, to), (1, 4));

    // Each record of the range, asked by its index twice.
    for i in from..=to {
        let q = [0x70, i as u8, 0, 0, i as u8, 0, 0];
        let d = data(ask(&mut ev, &q, 0xF0));
        assert!(d.len() >= 9);
        assert_eq!(le24(&d, 0), i);
        assert_eq!(le16(&d, 7), g[i as usize - 1]);
        let r = ev.st.record(i).unwrap();
        assert_eq!(codec::get_datetime(&dt4(&d[3..7])), Some(r.t));
    }

    // The set knows no record 9.
    assert_eq!(err_code(ask(&mut ev, &[0x70, 9, 0, 0, 9, 0, 0], 0xF0)), 5);

    // The keep-alive goes out with each reading and once a minute.
    ev.io.sent.clear();
    ev.io.now += 300;
    ev.add_reading(130);
    ev.service();
    assert_eq!(ev.io.sent.len(), 1);
    assert_eq!(ev.io.sent[0][0], 0x50);
    assert_eq!(ev.io.sent[0].len(), 3);
    ev.io.now += 60;
    ev.tick();
    ev.service();
    assert_eq!(ev.io.sent.len(), 2);
    assert_eq!(ev.io.sent[1][0], 0x50);
    ev.service();
    assert_eq!(ev.io.sent.len(), 2); // nothing else is due
                                     // E3 alarms are status flags, not pushes: the status answer is the only packet.
    let d = data(ask(&mut ev, &[0x10], 0x90));
    assert_eq!(d.len(), 13);
    assert_eq!(ev.io.sent.len(), 3);
}

// The 144-record ring: overflow drops the oldest, numbering continues.
#[test]
fn test_e3_ring() {
    let mut ev = fresh(7);
    connected(&mut ev);
    for i in 0..145 {
        ev.io.now += 300;
        ev.add_reading(100 + i as u16);
    }
    assert_eq!(ev.st.records.len(), EV_STORE);
    assert_eq!(ev.st.last_rec, 145);
    assert_eq!(ev.st.records[0].rec, 2);
    assert_eq!(ev.st.records.last().unwrap().rec, 145);
    let d = data(ask(&mut ev, &[0x0E], 0x8E));
    assert_eq!(le24(&d, 0), 2);
    assert_eq!(le24(&d, 3), 145);
    assert_eq!(err_code(ask(&mut ev, &[0x70, 1, 0, 0, 1, 0, 0], 0xF0)), 5);
    let d = data(ask(&mut ev, &[0x70, 2, 0, 0, 2, 0, 0], 0xF0));
    assert_eq!(le24(&d, 0), 2);
    assert_eq!(le16(&d, 7), 101);
}

// A saved next-reading slot far ahead of the clock is reset; a reading is
// never stamped earlier than the last one.
#[test]
fn test_e3_schedule_reset() {
    let mut ev = fresh(11);
    ev.st.next_reading = 1000;
    ev.poll();
    assert_eq!(ev.st.records.len(), 1);
    assert_eq!(ev.st.next_reading, 1);
    assert!(ev.io.logs.iter().any(|l| l.contains("resetting")));

    ev.io.now += 600;
    ev.add_reading(100);
    ev.io.now -= 900; // the clock moves back before the first reading
    ev.add_reading(101);
    assert_eq!(ev.st.records.last().unwrap().t, NOW + 601);
}

// Signal loss: readings keep coming, the radio goes off and back on.
#[test]
fn test_e3_signal_loss() {
    let mut ev = fresh(13);
    ev.tick();
    assert!(ev.advertising);
    ev.set_signal_loss(true);
    assert!(!ev.advertising);
    for _ in 0..2 {
        ev.io.now += 300;
        ev.poll();
    }
    assert_eq!(ev.st.records.len(), 2);
    ev.set_signal_loss(false);
    assert!(ev.advertising);
    let name = format!(
        "D{}",
        core::str::from_utf8(&ev.st.serial[..E3_SERIAL_LEN]).unwrap()
    );
    assert!(ev.io.advertises.contains(&(true, name.clone())));
    assert!(ev.io.advertises.contains(&(false, name)));
}

// Past 180 days the session is over: no more readings.
#[test]
fn test_e3_session() {
    let mut ev = fresh(17);
    ev.io.now = NOW + EV_E3_SESSION - 300;
    ev.poll();
    assert_eq!(ev.st.records.len(), 1);
    ev.io.now = NOW + EV_E3_SESSION;
    ev.poll();
    ev.io.now += 86_400;
    ev.poll();
    assert_eq!(ev.st.records.len(), 1);
}

// The trend arrows: every threshold boundary of the change since the
// previous record; the first record is flat.
#[test]
fn test_e3_trend() {
    let cases = [
        (200u16, 189, EV_TREND_DOWN_FAST),
        (200, 190, EV_TREND_DOWN_FAST),
        (200, 191, EV_TREND_DOWN),
        (200, 194, EV_TREND_DOWN),
        (200, 195, EV_TREND_DOWN),
        (200, 196, EV_TREND_FLAT),
        (200, 200, EV_TREND_FLAT),
        (200, 204, EV_TREND_FLAT),
        (200, 205, EV_TREND_UP),
        (200, 209, EV_TREND_UP),
        (200, 210, EV_TREND_UP_FAST),
        (200, 211, EV_TREND_UP_FAST),
    ];
    for &(prev, now, want) in &cases {
        let mut ev = fresh(19);
        ev.add_reading(prev);
        assert_eq!(ev.st.records[0].trend, EV_TREND_FLAT);
        ev.add_reading(now);
        assert_eq!(ev.st.records[1].trend, want);
    }
}

// The glucose source: a set value, plus a slow sine around it when a trend
// is set — one cycle an hour, peaking a quarter-hour after the wave starts.
#[test]
fn test_e3_glucose_source() {
    let mut ev = fresh(23);
    ev.set_glucose(150, 0);
    ev.poll();
    assert_eq!(ev.st.records[0].glucose, 150);

    ev.set_glucose(120, 2);
    ev.io.now += 300;
    ev.poll();
    assert_eq!(ev.st.records[1].glucose, 120);
    ev.io.now += 900;
    ev.poll();
    assert_eq!(ev.st.records[2].glucose, 122);
    ev.io.now += 1800;
    ev.poll();
    assert_eq!(ev.st.records[3].glucose, 118);
}

// Keep-alive gating: pushes only while connected and subscribed; a new
// connection clears the queued push.
#[test]
fn test_e3_keepalive_gating() {
    // Not connected: a reading stores, nothing goes out.
    let mut ev = fresh(29);
    ev.add_reading(100);
    ev.service();
    assert!(ev.io.sent.is_empty());

    // Connected but not subscribed: still nothing.
    ev.on_connect();
    ev.add_reading(101);
    ev.service();
    assert!(ev.io.sent.is_empty());

    // Subscribed: the next reading pushes, and the minute timer takes over.
    ev.on_subscribe(true);
    ev.add_reading(102);
    ev.service();
    assert_eq!(ev.io.sent.len(), 1);
    assert_eq!(ev.io.sent[0][0], 0x50);
    ev.io.now += 60;
    ev.tick();
    ev.service();
    assert_eq!(ev.io.sent.len(), 2);

    ev.on_connect();
    assert!(!ev.keepalive_due);
    ev.service();
    assert_eq!(ev.io.sent.len(), 2);
}

// A full sensor — settings written over the wire, a calibration, the clock,
// a ring past its capacity, the panel glucose — restores field for field.
#[test]
fn test_e3_state_round_trip() {
    let mut ev = fresh(42);
    connected(&mut ev);
    reg(&mut ev, 0x2B, 0x0902, &[0]); // vibrate off
    reg(&mut ev, 0x2D, 0x08B2, &[0x90, 0x01]); // BLE disconnect 400 s
    reg(&mut ev, 0x2D, 0x1102, &[71, 0]); // low target
    reg(&mut ev, 0x2B, 0x1012, &[30]); // rate of rise
    reg(&mut ev, 0x2F, 0x0B4B, &[1, 0, 0, 8]); // app version
    let mut cal = vec![0x3C];
    cal.extend_from_slice(&kit_datetime_bytes(NOW - 60));
    cal.extend_from_slice(&kit_datetime_bytes(NOW));
    cal.extend_from_slice(&[112, 0, 0, 0, 0x55]);
    ask(&mut ev, &cal, 0xBC);
    let mut set = vec![0x07];
    set.extend_from_slice(&kit_datetime_bytes(NOW + 90));
    set.extend_from_slice(&kit_time_bytes(5, 30));
    set.push(255);
    ask(&mut ev, &set, 0x87);
    for i in 0..150 {
        ev.io.now += 300;
        ev.add_reading(100 + i as u16);
    }
    ev.set_glucose(150, -2);

    let blob = ev.io.saves.last().cloned().unwrap();
    assert_eq!(blob[0], E3_STATE_VERSION);

    let mut back = Eversense::restore(mock_io(NOW), &blob, 42);
    connected(&mut back);
    assert_eq!(back.st, ev.st);
    assert_eq!(encode_state(&back.st), blob);
    assert!(back.io.saves.is_empty()); // a good blob is not a change
    let d = data(ask(&mut back, &[0x01], 0x81));
    assert_eq!(u32::from_le_bytes(dt4(&d)), serial_u32(&ev.st));
}

// Another version, another size, or corrupt content: a fresh sensor takes
// the place and is saved over the bad blob, as C's ev_new_sensor does.
#[test]
fn test_e3_restore_bad_blob_makes_fresh() {
    let mut ev = fresh(42);
    ev.add_reading(110);
    let blob = ev.io.saves.last().cloned().unwrap();

    let mut wrong_version = blob.clone();
    wrong_version[0] ^= 1;
    let mut short = blob.clone();
    short.truncate(short.len() - 1);
    let mut long = blob.clone();
    long.push(0xA5);
    let mut flipped = blob.clone();
    let mid = flipped.len() / 2;
    flipped[mid] ^= 0x40;

    let want = E3State::fresh(&mut Rng::new(43), NOW);
    for bad in [&wrong_version, &short, &long, &flipped] {
        let f = Eversense::restore(mock_io(NOW), bad, 43);
        assert_eq!(f.st, want);
        assert_ne!(f.st.serial, ev.st.serial);
        assert_ne!(f.st.addr, ev.st.addr);
        assert_eq!(f.io.saves.len(), 1);
        assert_eq!(f.io.saves[0], encode_state(&want));
    }
}

// Every C save site saves exactly once; rejected commands and reads never
// save. C's ev_init does not save; only ev_new_sensor does.
#[test]
fn test_e3_saves_on_every_change() {
    let mut ev = fresh(42);
    assert!(ev.io.saves.is_empty());
    connected(&mut ev);

    // Register writes: one save each, only when the write takes.
    reg(&mut ev, 0x2B, 0x0902, &[0]);
    assert_eq!(ev.io.saves.len(), 1);
    reg(&mut ev, 0x2D, 0x1102, &[71, 0]);
    assert_eq!(ev.io.saves.len(), 2);
    reg(&mut ev, 0x2F, 0x0B4B, &[1, 0, 0, 8]);
    assert_eq!(ev.io.saves.len(), 3);
    ask(&mut ev, &[0x2B, 0x34, 0x12, 0x00, 0x55], 0xAB); // unknown register
    assert_eq!(ev.io.saves.len(), 3);

    // Calibration and the clock; too-short forms are errors and save nothing.
    ask(&mut ev, &[0x3C, 0, 0, 0, 0, 0, 0, 0, 0, 0], 0xBC);
    ask(&mut ev, &[0x07, 0, 0, 0, 0], 0x87);
    assert_eq!(ev.io.saves.len(), 3);
    let mut cal = vec![0x3C];
    cal.extend_from_slice(&kit_datetime_bytes(NOW));
    cal.extend_from_slice(&kit_datetime_bytes(NOW));
    cal.extend_from_slice(&[112, 0, 0, 0, 0x55]);
    ask(&mut ev, &cal, 0xBC);
    assert_eq!(ev.io.saves.len(), 4);
    let mut set = vec![0x07];
    set.extend_from_slice(&kit_datetime_bytes(NOW));
    set.extend_from_slice(&kit_time_bytes(0, 0));
    set.push(0);
    ask(&mut ev, &set, 0x87);
    assert_eq!(ev.io.saves.len(), 5);

    // A stored reading and the panel glucose.
    ev.add_reading(110);
    assert_eq!(ev.io.saves.len(), 6);
    ev.set_glucose(140, 0);
    assert_eq!(ev.io.saves.len(), 7);

    // Reads: bonding, diagnostics, ping, clock, registers, glucose — none save.
    for body in [
        vec![0x69],
        vec![0x76],
        vec![0x77],
        vec![0x01],
        vec![0x19],
        vec![0x2A, 0x06, 0x04, 0],
        vec![0x08],
        vec![0x0E],
        vec![0x10],
        vec![0x17],
    ] {
        ask(&mut ev, &body, body[0] | 0x80);
    }
    assert_eq!(ev.io.saves.len(), 7);
}

// The default store does nothing; every change still works without one.
#[test]
fn test_e3_runs_without_a_store() {
    struct PlainIo {
        now: i64,
    }
    impl E3Io for PlainIo {
        fn send(&mut self, _data: &[u8]) {}
        fn now(&self) -> i64 {
            self.now
        }
    }
    let mut ev = Eversense::new(PlainIo { now: NOW }, 31);
    ev.on_connect();
    ev.on_subscribe(true);
    ev.on_write(&kit_seal(&[0x2B, 0x02, 0x09, 0x00, 0x00])); // vibrate off
    ev.service();
    ev.add_reading(110);
    ev.set_glucose(140, 0);
    ev.io = PlainIo { now: NOW + 300 };
    ev.st.next_reading = 2; // the slot ahead: poll stores nothing new
    ev.poll();
    assert!(!ev.st.vibrate);
    assert_eq!(ev.st.records.len(), 1);
    assert_eq!(ev.st.records[0].glucose, 110);
    assert_eq!(ev.st.glucose, 140);
}
