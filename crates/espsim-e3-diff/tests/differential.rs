//! Drives the vendored C `eversense.c` and the Rust E3 core through the same
//! scripted request sequence with the same clock and the same random stream,
//! and requires identical notification bytes.
//!
//! The sequences are the C harness's own (`test/host/test_eversense.c`):
//! one sealed write, one service, exactly one notification per request.
//!
//! TEST EQUIPMENT ONLY: the glucose readings are made up. Never let an app
//! that controls a real pump or pod read them. "Eversense" is Senseonics'
//! trademark; this is an independent tool.
//!
//! SPDX-License-Identifier: GPL-3.0-or-later

use espsim_cgm::eversense::{codec, E3Io, Eversense};
use espsim_e3_diff::ffi;
use std::ffi::c_int;
use std::sync::{Mutex, MutexGuard};

/// The C shim holds one global model; serialise the tests that drive it.
static LOCK: Mutex<()> = Mutex::new(());

fn lock() -> MutexGuard<'static, ()> {
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

const NOW: i64 = 1_767_225_600;

/// BinaryOperations.generateChecksumCRC16 the way the kit writes it:
/// MSB-first CCITT-FALSE (0x1021, init 0xFFFF), appended little-endian.
fn kit_crc(data: &[u8]) -> u16 {
    let mut crc: u16 = 0xffff;
    for &b in data {
        let mut b = b;
        for _ in 0..8 {
            let x = (crc >> 15) ^ u16::from(b >> 7);
            crc <<= 1;
            if x != 0 {
                crc ^= 4129;
            }
            b <<= 1;
        }
    }
    crc
}

fn kit_seal(body: &[u8]) -> Vec<u8> {
    let mut out = body.to_vec();
    let crc = kit_crc(body);
    out.extend_from_slice(&crc.to_le_bytes());
    out
}

struct MockIo {
    now: i64,
    sent: Vec<Vec<u8>>,
    advertises: Vec<(bool, String)>,
    disconnects: usize,
    saves: usize,
}

impl E3Io for MockIo {
    fn send(&mut self, data: &[u8]) {
        self.sent.push(data.to_vec());
    }

    fn now(&self) -> i64 {
        self.now
    }

    fn disconnect(&mut self) {
        self.disconnects += 1;
    }

    fn advertise(&mut self, on: bool, name: &str, _addr: &[u8; 6]) {
        self.advertises.push((on, name.to_string()));
    }

    fn log(&mut self, _msg: &str) {}

    fn save(&mut self, _blob: &[u8]) {
        self.saves += 1;
    }
}

/// One transmitter, both implementations, driven in lockstep.
struct Both {
    ev: Eversense<MockIo>,
}

impl Both {
    fn new(seed: u64) -> Both {
        unsafe {
            ffi::shim_e3_new(seed, NOW);
            ffi::shim_tick();
            ffi::shim_connect();
            ffi::shim_set_mtu(23);
            ffi::shim_subscribe(true);
        }
        let mut ev = Eversense::new(
            MockIo {
                now: NOW,
                sent: Vec::new(),
                advertises: Vec::new(),
                disconnects: 0,
                saves: 0,
            },
            seed,
        );
        ev.tick();
        ev.on_connect();
        ev.on_subscribe(true);
        Both { ev }
    }

    fn set_now(&mut self, now: i64) {
        self.ev.io.now = now;
        unsafe {
            ffi::shim_set_now(now);
        }
    }

    fn c_sent(&self, from: usize) -> Vec<Vec<u8>> {
        let n = unsafe { ffi::shim_n_sent() } as usize;
        let mut out = Vec::new();
        for i in from..n {
            let len = unsafe { ffi::shim_sent_len(i as c_int) };
            let mut buf = vec![0u8; len];
            let got = unsafe { ffi::shim_sent_copy(i as c_int, buf.as_mut_ptr(), len) };
            assert_eq!(got, len);
            out.push(buf);
        }
        out
    }

    /// One sealed write, one service on both sides; require the
    /// notifications to match byte-for-byte, and return them (the Rust
    /// side, identical to the C side by the assertion).
    fn ask(&mut self, body: &[u8]) -> Vec<Vec<u8>> {
        let req = kit_seal(body);
        let rb = self.ev.io.sent.len();
        let cb = unsafe { ffi::shim_n_sent() } as usize;
        self.ev.on_write(&req);
        unsafe {
            ffi::shim_write(req.as_ptr(), req.len());
        }
        self.ev.service();
        unsafe {
            ffi::shim_service();
        }
        let r = &self.ev.io.sent[rb..];
        let c = self.c_sent(cb);
        let cmd = body.first().copied().unwrap_or(0);
        assert_eq!(
            r.len(),
            c.len(),
            "command 0x{cmd:02x}: notification count diverged (rust {}, c {})",
            r.len(),
            c.len()
        );
        for (a, b) in r.iter().zip(&c) {
            assert_eq!(a, b, "command 0x{cmd:02x}: notification bytes diverged");
        }
        r.to_vec()
    }

    fn reg(&mut self, cmd: u8, addr: u16, value: &[u8]) -> Vec<Vec<u8>> {
        let mut body = vec![cmd, addr as u8, (addr >> 8) as u8, 0];
        body.extend_from_slice(value);
        self.ask(&body)
    }

    /// A raw write (no sealing) on both sides.
    fn write_raw(&mut self, req: &[u8]) {
        self.ev.on_write(req);
        unsafe {
            ffi::shim_write(req.as_ptr(), req.len());
        }
    }

    /// Service both sides; whatever goes out must be identical.
    fn service(&mut self) -> Vec<Vec<u8>> {
        let rb = self.ev.io.sent.len();
        let cb = unsafe { ffi::shim_n_sent() } as usize;
        self.ev.service();
        unsafe {
            ffi::shim_service();
        }
        let r = &self.ev.io.sent[rb..];
        let c = self.c_sent(cb);
        assert_eq!(
            r.len(),
            c.len(),
            "notification count diverged (rust {}, c {})",
            r.len(),
            c.len()
        );
        for (a, b) in r.iter().zip(&c) {
            assert_eq!(a, b, "notification bytes diverged");
        }
        r.to_vec()
    }

    fn tick_both(&mut self) {
        self.ev.tick();
        unsafe {
            ffi::shim_tick();
        }
    }

    fn add_reading(&mut self, glucose: u16) {
        self.ev.add_reading(glucose);
        unsafe {
            ffi::shim_add_reading(glucose);
        }
    }

    /// Every piece of state the two cores keep must match, field by field.
    /// Documented exceptions: the app version (C stores the formatted string,
    /// the Rust core the written bytes) and the alarm code (a C internal the
    /// E3 wire never shows). The zone differs in units: C seconds, Rust
    /// minutes.
    fn cmp_state(&self) {
        let st = &self.ev.st;
        let mut b = [0u8; 8];
        unsafe {
            ffi::shim_serial(b.as_mut_ptr());
        }
        assert_eq!(b, st.serial, "serial");
        let mut b = [0u8; 10];
        unsafe {
            ffi::shim_sensor_id(b.as_mut_ptr());
        }
        assert_eq!(b, st.sensor_id, "sensor id");
        let mut b = [0u8; 6];
        unsafe {
            ffi::shim_addr(b.as_mut_ptr());
        }
        assert_eq!(b, st.addr, "addr");
        assert_eq!(
            unsafe { ffi::shim_clock_offset() },
            i64::from(st.clock_offset),
            "clock offset"
        );
        assert_eq!(
            unsafe { ffi::shim_tz_offset() },
            i32::from(st.tz_offset) * 60,
            "tz offset"
        );
        assert_eq!(unsafe { ffi::shim_battery() }, st.battery, "battery");
        assert_eq!(unsafe { ffi::shim_signal() }, st.signal, "signal");
        assert_eq!(unsafe { ffi::shim_vibrate() }, st.vibrate, "vibrate");
        assert_eq!(
            unsafe { ffi::shim_ble_disconnect() },
            st.disconnect_secs,
            "ble disconnect"
        );
        assert_eq!(unsafe { ffi::shim_rate_fall() }, st.rate_fall, "rate fall");
        assert_eq!(unsafe { ffi::shim_rate_rise() }, st.rate_rise, "rate rise");
        assert_eq!(
            unsafe { ffi::shim_rate_fall_on() },
            st.rate_fall_on,
            "rate fall on"
        );
        assert_eq!(
            unsafe { ffi::shim_rate_rise_on() },
            st.rate_rise_on,
            "rate rise on"
        );
        assert_eq!(
            unsafe { ffi::shim_pred_low_time() },
            st.pred_fall,
            "pred fall time"
        );
        assert_eq!(
            unsafe { ffi::shim_pred_high_time() },
            st.pred_rise,
            "pred rise time"
        );
        assert_eq!(
            unsafe { ffi::shim_pred_low_on() },
            st.pred_fall_on,
            "pred fall on"
        );
        assert_eq!(
            unsafe { ffi::shim_pred_high_on() },
            st.pred_rise_on,
            "pred rise on"
        );
        assert_eq!(
            unsafe { ffi::shim_high_alarm_on() },
            st.high_alarm_on,
            "high alarm on"
        );
        assert_eq!(
            unsafe { ffi::shim_high_alarm() },
            st.high_alarm,
            "high alarm"
        );
        assert_eq!(unsafe { ffi::shim_low_alarm() }, st.low_alarm, "low alarm");
        assert_eq!(
            unsafe { ffi::shim_high_repeat() },
            st.repeat_high,
            "high repeat"
        );
        assert_eq!(
            unsafe { ffi::shim_low_repeat() },
            st.repeat_low,
            "low repeat"
        );
        assert_eq!(
            unsafe { ffi::shim_low_target() },
            st.target_low,
            "low target"
        );
        assert_eq!(
            unsafe { ffi::shim_high_target() },
            st.target_high,
            "high target"
        );
        assert_eq!(
            unsafe { ffi::shim_calibrations() },
            st.calibrations,
            "calibrations"
        );
        assert_eq!(
            unsafe { ffi::shim_last_cal_t() },
            st.last_cal_t,
            "last cal t"
        );
        assert_eq!(unsafe { ffi::shim_last_cal() }, st.last_cal, "last cal");
        assert_eq!(
            unsafe { ffi::shim_n_rec() },
            st.records.len() as u16,
            "record count"
        );
        assert_eq!(unsafe { ffi::shim_last_rec() }, st.last_rec, "last rec");
        for (i, r) in st.records.iter().enumerate() {
            let (mut rec, mut t, mut g, mut tr) = (0u32, 0u32, 0u16, 0u8);
            unsafe {
                ffi::shim_record(i as u16, &mut rec, &mut t, &mut g, &mut tr);
            }
            assert_eq!(
                (rec, t as i64, g, tr),
                (r.rec, r.t, r.glucose, r.trend),
                "record {i}"
            );
        }
        assert_eq!(
            unsafe { ffi::shim_advertising() },
            self.ev.advertising,
            "advertising"
        );
        let mut name = [0i8; 16];
        unsafe {
            ffi::shim_adv_name(name.as_mut_ptr());
        }
        let c_name: Vec<u8> = name
            .iter()
            .take_while(|&&b| b != 0)
            .map(|&b| b as u8)
            .collect();
        let r_name = self
            .ev
            .io
            .advertises
            .last()
            .map(|(_, n)| n.as_str())
            .unwrap_or("");
        assert_eq!(String::from_utf8(c_name).unwrap(), r_name, "adv name");
        assert_eq!(
            unsafe { ffi::shim_disconnects() } as usize,
            self.ev.io.disconnects,
            "disconnects"
        );
        assert_eq!(
            unsafe { ffi::shim_saves() } as usize,
            self.ev.io.saves,
            "saves"
        );
    }
}

#[test]
fn random_stream_matches() {
    let _g = lock();
    for seed in [0u64, 1, 42, 0x9e37_79b9_7f4a_7c15, u64::MAX] {
        let both = Both::new(seed);
        let mut c_serial = [0u8; 8];
        let mut c_sensor = [0u8; 10];
        let mut c_addr = [0u8; 6];
        unsafe {
            ffi::shim_serial(c_serial.as_mut_ptr());
            ffi::shim_sensor_id(c_sensor.as_mut_ptr());
            ffi::shim_addr(c_addr.as_mut_ptr());
            ffi::shim_destroy();
        }
        assert_eq!(c_serial, both.ev.st.serial, "seed {seed}");
        assert_eq!(c_sensor, both.ev.st.sensor_id, "seed {seed}");
        assert_eq!(c_addr, both.ev.st.addr, "seed {seed}");
    }
}

#[test]
fn smoke_bonding_and_ping() {
    let _g = lock();
    let mut both = Both::new(7);

    let n = both.ask(&[0x69]); // save bonding
    assert_eq!(n.len(), 1);
    assert_eq!(n[0][0], 0xe9);

    let n = both.ask(&[0x01]); // ping
    assert_eq!(n.len(), 1);
    assert_eq!(n[0][0], 0x81);
    let serial: u32 = std::str::from_utf8(&both.ev.st.serial[..7])
        .unwrap()
        .parse()
        .unwrap();
    assert_eq!(u32::from_le_bytes(n[0][1..5].try_into().unwrap()), serial);

    unsafe {
        ffi::shim_destroy();
    }
}

/// The payload of an answer: type byte off, CRC off.
fn data(n: &[u8]) -> &[u8] {
    assert!(n.len() >= 3, "answer too short");
    &n[1..n.len() - 2]
}

fn err_code(n: &[u8]) -> u8 {
    assert_eq!(n[0], 0x80, "not an error answer");
    n[2]
}

fn le16(d: &[u8], i: usize) -> u16 {
    u16::from_le_bytes(d[i..i + 2].try_into().unwrap())
}

fn le24(d: &[u8], i: usize) -> u32 {
    u32::from_le_bytes([d[i], d[i + 1], d[i + 2], 0])
}

/// The C and Rust datetime codecs agree on every timestamp of the harness's
/// walk (from 2000-01-01, odd seconds included) plus the edges of the format's
/// domain. Pre-2000 is out of the domain: the year field counts from 2000, so
/// get_datetime never returns below 946 684 800 and the wire never sees less.
#[test]
fn datetime_codec_sweep() {
    let _g = lock();
    let mut ts = vec![946_684_800i64, 946_684_801, 2_000_000_000, 4_000_000_000];
    let mut t = 946_684_800i64;
    let end = 946_684_800 + 40 * 365 * 86400;
    while t < end {
        ts.push(t);
        t += 86400 * 37 + 3601 * 5 + 2;
    }
    for &t in &ts {
        let mut c_dt = [0u8; 4];
        let mut r_dt = [0u8; 4];
        unsafe {
            ffi::shim_put_datetime(c_dt.as_mut_ptr(), t);
        }
        codec::put_datetime(&mut r_dt, t);
        assert_eq!(c_dt, r_dt, "put_datetime({t})");
        let c_back = unsafe { ffi::shim_get_datetime(c_dt.as_ptr()) };
        let r_back = codec::get_datetime(&r_dt);
        assert_eq!(c_back, r_back.unwrap_or(0), "get_datetime({t})");
        assert_eq!(c_back, t - t % 2, "seconds halved {t}");
    }
    // The harness's known vector: 2026-08-15 13:47:22 UTC.
    let mut dt = [0u8; 4];
    unsafe {
        ffi::shim_put_datetime(dt.as_mut_ptr(), 1_786_801_642);
    }
    assert_eq!(dt, [0x0f, 0x35, 0xeb, 0x6d]);
    unsafe {
        ffi::shim_destroy();
    }
}

/// The full sync sequence from the C harness: bonding, ping, datetimes
/// (including a negative zone), every register read, every writable register
/// write, the error answers, alerts, diag enter/exit, calibration, and the
/// queued-answer drop.
#[test]
fn sync_sequence() {
    let _g = lock();
    let mut both = Both::new(42);
    let serial_str = std::str::from_utf8(&both.ev.st.serial[..7])
        .unwrap()
        .to_string();

    // While advertising, the name is the serial; the kit looks for "Dnnnnnnn".
    assert_eq!(
        both.ev.io.advertises.first().unwrap().1,
        format!("D{serial_str}")
    );

    let n = both.ask(&[0x69]); // save bonding
    assert_eq!(n.len(), 1);
    assert_eq!(n[0][0], 0xe9);
    assert!(data(&n[0]).is_empty());

    let n = both.ask(&[0x01]); // ping: the serial as a number
    assert_eq!(n[0][0], 0x81);
    assert_eq!(
        u32::from_le_bytes(data(&n[0]).try_into().unwrap()),
        serial_str.parse::<u32>().unwrap()
    );

    // Datetime: the fresh clock, then a set with a negative zone.
    let mut dt = [0u8; 4];
    codec::put_datetime(&mut dt, NOW);
    let n = both.ask(&[0x19]);
    assert_eq!(n[0][0], 0x99);
    let d = data(&n[0]);
    assert_eq!(d.len(), 7);
    assert_eq!(&d[..4], &dt);
    assert_eq!(&d[4..], &[0, 0, 0]);

    let mut body = vec![0x07u8];
    codec::put_datetime(&mut dt, NOW + 90);
    body.extend_from_slice(&dt);
    body.extend_from_slice(&codec::encode_time(5, 30, 0));
    body.push(0xff);
    let n = both.ask(&body);
    assert_eq!(n[0][0], 0x87);
    assert!(data(&n[0]).is_empty());
    assert_eq!(both.ev.st.clock_offset, 90);
    assert_eq!(both.ev.st.tz_offset, -330);
    assert_eq!(unsafe { ffi::shim_tz_offset() }, -19800);

    codec::put_datetime(&mut dt, NOW + 90);
    let n = both.ask(&[0x19]);
    let d = data(&n[0]);
    assert_eq!(&d[..4], &dt);
    assert_eq!(&d[4..6], &codec::encode_time(5, 30, 0));
    assert_eq!(d[6], 0xff);

    // Every register read: the answer echoes the address and carries the
    // value; the known ones must be the documented bytes.
    let reads: &[(u16, u8, usize)] = &[
        (0x000a, 0x2e, 4),
        (0x00a2, 0x2e, 4),
        (0x0137, 0x2a, 1),
        (0x0406, 0x2a, 1),
        (0x040a, 0x2a, 1),
        (0x0470, 0x2c, 2),
        (0x0472, 0x2c, 2),
        (0x0496, 0x2a, 1),
        (0x049d, 0x2c, 2),
        (0x088c, 0x2e, 4),
        (0x0890, 0x2c, 2),
        (0x0892, 0x2c, 2),
        (0x089c, 0x2a, 1),
        (0x08a1, 0x2c, 2),
        (0x08a3, 0x2c, 2),
        (0x08a5, 0x2c, 2),
        (0x08b2, 0x2c, 2),
        (0x0902, 0x2a, 1),
        (0x1011, 0x2a, 1),
        (0x1012, 0x2a, 1),
        (0x1021, 0x2a, 1),
        (0x1022, 0x2a, 1),
        (0x1025, 0x2a, 1),
        (0x1026, 0x2a, 1),
        (0x1027, 0x2a, 1),
        (0x1028, 0x2a, 1),
        (0x1029, 0x2a, 1),
        (0x1032, 0x2a, 1),
        (0x1033, 0x2a, 1),
        (0x1102, 0x2c, 2),
        (0x1104, 0x2c, 2),
        (0x110a, 0x2c, 2),
        (0x110c, 0x2c, 2),
        (0x110e, 0x2a, 1),
        (0x110f, 0x2a, 1),
    ];
    for &(addr, cmd, width) in reads {
        let n = both.reg(cmd, addr, &[]);
        assert_eq!(n.len(), 1, "read 0x{addr:04x}");
        assert_eq!(n[0][0], cmd | 0x80, "read 0x{addr:04x}");
        let d = data(&n[0]);
        assert_eq!(d.len(), 3 + width, "read 0x{addr:04x}");
        assert_eq!(
            d[..3],
            [(addr & 0xff) as u8, (addr >> 8) as u8, 0],
            "read 0x{addr:04x} echoes the address"
        );
    }
    let n = both.reg(0x2e, 0x000a, &[]);
    assert_eq!(&data(&n[0])[3..7], b"6.03");
    let n = both.reg(0x2a, 0x0406, &[]);
    assert_eq!(data(&n[0])[3], 10); // the battery step index, not the percent
    let n = both.reg(0x2c, 0x049d, &[]);
    assert_eq!(le16(data(&n[0]), 3), 800); // signal: percent times ten
    let n = both.reg(0x2e, 0x088c, &[]);
    assert_eq!(data(&n[0])[3..7], both.ev.st.sensor_id[..4]);

    // Every writable register: write a distinctive value, read it back.
    let writes: &[(u16, u8, &[u8])] = &[
        (0x0902, 0x2b, &[0x00]),
        (0x08b2, 0x2d, &[0x60, 0x01]),
        (0x1011, 0x2b, &[30]),
        (0x1012, 0x2b, &[40]),
        (0x1025, 0x2b, &[0x00]),
        (0x1026, 0x2b, &[0x00]),
        (0x1021, 0x2b, &[25]),
        (0x1022, 0x2b, &[30]),
        (0x1027, 0x2b, &[0x00]),
        (0x1028, 0x2b, &[0x00]),
        (0x1029, 0x2b, &[0x00]),
        (0x1032, 0x2b, &[20]),
        (0x110e, 0x2b, &[25]),
        (0x1033, 0x2b, &[35]),
        (0x110f, 0x2b, &[40]),
        (0x1102, 0x2d, &[80, 0]),
        (0x1104, 0x2d, &[200, 0]),
        (0x110a, 0x2d, &[70, 0]),
        (0x110c, 0x2d, &[4, 1]),
    ];
    for &(addr, cmd, value) in writes {
        let n = both.reg(cmd, addr, value);
        assert_eq!(n.len(), 1, "write 0x{addr:04x}");
        assert_eq!(n[0][0], cmd | 0x80, "write 0x{addr:04x}");
        assert_eq!(
            data(&n[0]),
            [(addr & 0xff) as u8, (addr >> 8) as u8, 0],
            "write 0x{addr:04x} echoes the address"
        );
        let rcmd = if value.len() == 1 { 0x2a } else { 0x2c };
        let n = both.reg(rcmd, addr, &[]);
        let mut want = vec![(addr & 0xff) as u8, (addr >> 8) as u8, 0];
        want.extend_from_slice(value);
        assert_eq!(data(&n[0]), want, "read back 0x{addr:04x}");
    }

    // The app version is write-only: C stores the formatted string, the Rust
    // core the written bytes; reading it back is an unknown register on both.
    let n = both.reg(0x2f, 0x0b4b, &[1, 0, 0, 8]);
    assert_eq!(n[0][0], 0xaf);
    let n = both.reg(0x2e, 0x0b4b, &[]);
    assert_eq!(err_code(&n[0]), 3);

    both.cmp_state();

    // Error answers.
    let n = both.reg(0x2a, 0x0006, &[]); // unknown register
    assert_eq!(err_code(&n[0]), 3);
    assert_eq!(data(&n[0]), [0x2a, 3, 0]);

    let n = both.reg(0x2c, 0x0406, &[]); // battery is one byte
    assert_eq!(err_code(&n[0]), 3);

    let n = both.reg(0x2b, 0x1102, &[80]); // low target takes two bytes
    assert_eq!(err_code(&n[0]), 3);

    let n = both.reg(0x2f, 0x1234, &[1, 2, 3, 4]); // unknown register
    assert_eq!(err_code(&n[0]), 3);

    both.write_raw(&[0x01, 0xaa, 0xbb]); // bad CRC
    let n = both.service();
    assert_eq!(n.len(), 1);
    assert_eq!(err_code(&n[0]), 4);

    let n = both.ask(&[0x02]); // unknown command
    assert_eq!(err_code(&n[0]), 3);

    // An empty write is ignored: no request, no answer.
    both.write_raw(&[]);
    assert!(both.service().is_empty());

    // Alerts status: thirteen flag bytes, none set.
    let n = both.ask(&[0x10]);
    assert_eq!(n[0][0], 0x90);
    assert_eq!(data(&n[0]), [0u8; 13]);

    // Diag enter and exit.
    let n = both.ask(&[0x76]);
    assert_eq!(n[0][0], 0xf6);
    assert!(data(&n[0]).is_empty());
    let n = both.ask(&[0x77]);
    assert_eq!(n[0][0], 0xf7);
    assert!(data(&n[0]).is_empty());

    // Calibration: the harness's body, 112 mg/dL at the earlier of the two
    // timestamps in it.
    let mut cal = vec![0x3cu8];
    codec::put_datetime(&mut dt, NOW - 60);
    cal.extend_from_slice(&dt);
    codec::put_datetime(&mut dt, NOW);
    cal.extend_from_slice(&dt);
    cal.extend_from_slice(&[112, 0, 0, 0, 0x55]);
    let n = both.ask(&cal);
    assert_eq!(n[0][0], 0xbc);
    assert_eq!(unsafe { ffi::shim_calibrations() }, 1);
    assert_eq!(unsafe { ffi::shim_last_cal() }, 112);
    assert_eq!(unsafe { ffi::shim_last_cal_t() }, (NOW - 60) as u32);
    let n = both.reg(0x2c, 0x08a1, &[]); // the count is readable
    assert_eq!(le16(data(&n[0]), 3), 1);
    both.cmp_state();

    // A second request before the first answer went out drops that answer.
    both.write_raw(&kit_seal(&[0x01]));
    both.write_raw(&kit_seal(&[0x69]));
    let n = both.service();
    assert_eq!(n.len(), 1);
    assert_eq!(n[0][0], 0xe9); // the bonding answer; the ping was dropped

    both.cmp_state();
    unsafe {
        ffi::shim_destroy();
    }
}

/// The glucose sequence: empty current and range, readings over time, the log
/// asked by index, the 144-record ring, keep-alive on reading and on the 60 s
/// timer, the session cut-off (poll-only: the wire keeps answering), and
/// signal loss with the reconnect.
#[test]
fn glucose_sequence() {
    let _g = lock();
    let mut both = Both::new(42);

    // The empty set: current glucose and range with nothing recorded.
    let n = both.ask(&[0x08]);
    assert_eq!(n[0][0], 0x88);
    assert_eq!(data(&n[0]), [0u8; 13]);
    let n = both.ask(&[0x0e]);
    assert_eq!(n[0][0], 0x8e);
    let d = data(&n[0]);
    assert_eq!(d.len(), 6);
    assert_eq!(le24(d, 3), 0);

    // Readings over time; the keep-alive waits for a service without an
    // answer pending, exactly as the harness does.
    let g = [100u16, 104, 111, 125];
    for &value in &g {
        both.set_now(both.ev.io.now + 300);
        both.add_reading(value);
    }
    let n = both.ask(&[0x08]); // current glucose: the last record
    assert_eq!(n[0][0], 0x88);
    let d = data(&n[0]);
    assert_eq!(d.len(), 13);
    assert_eq!(le24(d, 0), 4);
    assert_eq!(le16(d, 8), 125);
    assert_eq!(d[12], 16); // trend up fast
    assert_eq!(
        codec::get_datetime(&d[3..7].try_into().unwrap()),
        Some(both.ev.io.now)
    );

    // Range: first and last record numbers.
    let n = both.ask(&[0x0e]);
    let d = data(&n[0]);
    assert_eq!((le24(d, 0), le24(d, 3)), (1, 4));

    // Each record of the range, asked by its index; the kit sends the index
    // twice and only the first counts.
    for i in 1..=4u32 {
        let q = [0x70, i as u8, 0, 0, i as u8, 0, 0];
        let n = both.ask(&q);
        assert_eq!(n[0][0], 0xf0);
        let d = data(&n[0]);
        assert_eq!(d.len(), 9);
        assert_eq!(le24(d, 0), i);
        assert_eq!(le16(d, 7), g[i as usize - 1]);
    }

    // The set knows no record 9.
    let n = both.ask(&[0x70, 9, 0, 0, 9, 0, 0]);
    assert_eq!(err_code(&n[0]), 5);
    assert_eq!(data(&n[0]), [0x70, 5, 0]);

    // The keep-alive goes out with each reading and once a minute.
    both.set_now(both.ev.io.now + 300);
    both.add_reading(130);
    let n = both.service();
    assert_eq!(n.len(), 1);
    assert_eq!(n[0][0], 0x50);
    assert_eq!(n[0].len(), 3);
    both.set_now(both.ev.io.now + 60);
    both.tick_both();
    let n = both.service();
    assert_eq!(n.len(), 1);
    assert_eq!(n[0][0], 0x50);
    assert!(both.service().is_empty()); // nothing else is due

    // The 144-record ring: overflow drops the oldest, numbering continues.
    for i in 0..145u32 {
        both.set_now(both.ev.io.now + 300);
        both.add_reading(100 + (i % 50) as u16);
    }
    both.cmp_state(); // the ring itself: count, numbering, trends, saves
    let n = both.ask(&[0x0e]);
    let d = data(&n[0]);
    assert_eq!((le24(d, 0), le24(d, 3)), (7, 150));

    // Session cut-off: the Rust core stops making readings after 180 days,
    // but only in its own scheduler; on the wire both keep answering and
    // storing, which is what this shows.
    both.set_now(NOW + 180 * 86400 + 3600);
    both.tick_both();
    let n = both.service();
    assert_eq!(n.len(), 1); // the keep-alive the jump made due
    assert_eq!(n[0][0], 0x50);
    let n = both.ask(&[0x08]);
    assert_eq!(n[0][0], 0x88);
    both.add_reading(160);
    let n = both.ask(&[0x0e]);
    assert_eq!(le24(data(&n[0]), 3), 151); // the reading still lands

    // Signal loss: the link drops, the radio goes quiet, writes are ignored.
    unsafe {
        ffi::shim_set_signal_loss(true);
    }
    both.ev.set_signal_loss(true);
    both.ev.on_disconnect(); // the shim's disconnect callback dropped the C link
    assert_eq!(both.ev.io.disconnects, 1);
    assert_eq!(unsafe { ffi::shim_disconnects() }, 1);
    assert!(!both.ev.advertising);
    assert!(!unsafe { ffi::shim_advertising() });
    both.write_raw(&kit_seal(&[0x01]));
    assert!(both.service().is_empty()); // a write on a dead link is ignored
    unsafe {
        ffi::shim_set_signal_loss(false);
    }
    both.ev.set_signal_loss(false);
    assert!(both.ev.advertising);
    assert!(unsafe { ffi::shim_advertising() });

    // Reconnect and everything still lines up.
    unsafe {
        ffi::shim_connect();
        ffi::shim_subscribe(true);
    }
    both.ev.on_connect();
    both.ev.on_subscribe(true);
    both.cmp_state();
    unsafe {
        ffi::shim_destroy();
    }
}
