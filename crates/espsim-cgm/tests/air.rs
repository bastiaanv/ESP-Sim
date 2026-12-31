//! Host tests for the simulated CareSens Air CGM.
//! Ported from `test/host/test_air.c`.
//!
//! SPDX-License-Identifier: GPL-3.0-or-later

#![cfg(feature = "air")]

use aes::cipher::{BlockDecrypt, KeyInit};
use aes::Aes256;
use espsim_cgm::air::*;
use espsim_cgm::air_adc_table::{
    AIR_ADC_BANDS, AIR_ADC_BAND_FIRST, AIR_ADC_BAND_STEP, AIR_ADC_TABLE, AIR_ADC_TABLE_HI,
    AIR_ADC_TABLE_LO,
};
#[cfg(feature = "air-replay")]
use espsim_cgm::air_replay::*;
use espsim_cgm::{
    cgm_current_state, cgm_name, cgm_state_fresh, Cgm, CgmChr, CgmIo, CgmKind, CgmReading,
    CGM_STATE_OK,
};

const TEST_KEY: &[u8; 32] = b"TEST-ONLY-not-the-vendor-key-000";
const SERIAL: &str = "ZZSIM0012345";

const PHONE: AirPeer = AirPeer {
    kind: 1,
    val: [0x11, 0x22, 0x33, 0x44, 0x55, 0xc6],
};
const WATCH: AirPeer = AirPeer {
    kind: 0,
    val: [0xa1, 0xa2, 0xa3, 0xa4, 0xa5, 0xa6],
};
const OTHER: AirPeer = AirPeer {
    kind: 1,
    val: [0xb1, 0xb2, 0xb3, 0xb4, 0xb5, 0xf6],
};

fn hex(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len() / 2);
    let mut i = 0;
    while i + 1 < b.len() {
        let hi = (b[i] as char).to_digit(16).unwrap() as u8;
        let lo = (b[i + 1] as char).to_digit(16).unwrap() as u8;
        out.push((hi << 4) | lo);
        i += 2;
    }
    out
}

fn le16(p: &[u8]) -> u16 {
    u16::from_le_bytes([p[0], p[1]])
}

fn le32(p: &[u8]) -> u32 {
    u32::from_le_bytes([p[0], p[1], p[2], p[3]])
}

fn cstr(buf: &[u8]) -> &str {
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    std::str::from_utf8(&buf[..end]).unwrap()
}

struct FakeAirIo {
    now: i64,
    sent: Vec<(usize, AirChr, Vec<u8>)>,
    advertising: bool,
    wanted: bool,
    adv_name: String,
    adv_starts: i32,
    disconnects: [i32; AIR_CONNS],
    pending_disconnects: Vec<usize>,
    forgets: i32,
    forgot: AirPeer,
    saves: i32,
    rng_state: u64,
}

impl FakeAirIo {
    fn new(now: i64) -> Self {
        Self {
            now,
            sent: Vec::new(),
            advertising: false,
            wanted: false,
            adv_name: String::new(),
            adv_starts: 0,
            disconnects: [0; AIR_CONNS],
            pending_disconnects: Vec::new(),
            forgets: 0,
            forgot: AirPeer::default(),
            saves: 0,
            rng_state: 0x9876_5432_10fe_dcba,
        }
    }

    fn clear(&mut self) {
        self.sent.clear();
    }

    fn flush_disconnects(&mut self, a: &mut Air<'_>) {
        while let Some(c) = self.pending_disconnects.pop() {
            a.on_disconnect(self, c);
        }
    }

    fn records_sent(&self) -> Vec<u32> {
        self.sent
            .iter()
            .filter(|(_, ch, p)| *ch == AirChr::Records && !p.is_empty() && p[0] == 0xc5)
            .map(|(_, _, p)| le32(&p[12..16]))
            .collect()
    }
}

impl AirIo for FakeAirIo {
    fn send(&mut self, conn: usize, chr: AirChr, data: &[u8]) {
        self.sent.push((conn, chr, data.to_vec()));
    }

    fn disconnect(&mut self, conn: usize) {
        self.disconnects[conn] += 1;
        self.pending_disconnects.push(conn);
    }

    fn advertise(&mut self, on: bool, name: &str, _addr: &[u8; 6]) {
        if on {
            self.adv_starts += 1;
        }
        self.advertising = on;
        self.wanted = on;
        self.adv_name = name.to_string();
    }

    fn now(&self) -> i64 {
        self.now
    }

    fn random(&mut self, out: &mut [u8]) {
        for b in out.iter_mut() {
            let mut x = self.rng_state;
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            self.rng_state = x;
            *b = (x & 0xff) as u8;
        }
    }

    fn forget_bond(&mut self, peer: &AirPeer) {
        self.forgets += 1;
        self.forgot = *peer;
    }

    fn save(&mut self, _st: &AirState) {
        self.saves += 1;
    }

    fn adv_active(&self) -> Option<bool> {
        Some(self.advertising)
    }
}

fn fresh<'a>() -> (Air<'a>, FakeAirIo) {
    let mut io = FakeAirIo::new(1_700_000_000);
    let st = air_state_fresh(Some(SERIAL), 123_456, io.now, &mut io);
    let mut a = Air::new(st, true);
    a.hang_up = false;
    a.burst = false;
    (a, io)
}

fn connect_from(a: &mut Air<'_>, io: &mut FakeAirIo, conn: usize, peer: &AirPeer) -> bool {
    io.advertising = false;
    a.on_connect(io, conn, Some(peer))
}

fn link_up(a: &mut Air<'_>, io: &mut FakeAirIo, conn: usize, peer: &AirPeer) {
    assert!(connect_from(a, io, conn, peer));
    a.on_mtu(io, conn, 247);
    for c in 0..AIR_CHR_COUNT {
        a.on_subscribe(conn, AirChr::from_u8(c as u8).unwrap(), true);
    }
}

fn pair(a: &mut Air<'_>, io: &mut FakeAirIo, conn: usize, peer: &AirPeer) -> AirBond {
    link_up(a, io, conn, peer);
    if !a.may_pair(io, conn) {
        return AirBond::RefuseLimit;
    }
    let b = a.on_encrypted(io, conn, peer, true, true);
    io.flush_disconnects(a);
    b
}

fn write(a: &mut Air<'_>, io: &mut FakeAirIo, conn: usize, chr: AirChr, h: &str) {
    let b = hex(h);
    assert_eq!(a.on_write(io, conn, chr, &b), AIR_WRITE_OK);
}

fn add_readings(a: &mut Air<'_>, io: &mut FakeAirIo, from: u32, to: u32, g: u16) {
    for s in from..=to {
        io.now = a.st.activated + i64::from(s - 1) * AIR_INTERVAL;
        a.add_reading(io, s, g);
    }
}

fn drain(a: &mut Air<'_>, io: &mut FakeAirIo) {
    for _ in 0..100 {
        a.service(io);
        io.flush_disconnects(a);
    }
}

fn svc(a: &mut Air<'_>, io: &mut FakeAirIo, n: usize) {
    for _ in 0..n {
        a.service(io);
        io.flush_disconnects(a);
    }
}

fn bonded<'a>() -> (Air<'a>, FakeAirIo) {
    let (mut a, mut io) = fresh();
    assert_eq!(pair(&mut a, &mut io, 0, &PHONE), AirBond::First);
    io.clear();
    (a, io)
}

#[test]
fn test_adc_table() {
    for row in AIR_ADC_TABLE.iter().take(AIR_ADC_BANDS) {
        for k in 1..=(AIR_ADC_TABLE_HI - AIR_ADC_TABLE_LO) {
            assert!(row[k] > row[k - 1]);
        }
    }
    assert_eq!(air_adc_band(1), 0);
    assert_eq!(air_adc_band(AIR_ADC_BAND_FIRST - 1), 0);
    assert_eq!(air_adc_band(AIR_ADC_BAND_FIRST), 1);
    assert_eq!(air_adc_band(AIR_ADC_BAND_FIRST + AIR_ADC_BAND_STEP), 2);
    assert_eq!(air_adc_band(100_000), AIR_ADC_BANDS - 1);
    for g in AIR_ADC_TABLE_LO..=AIR_ADC_TABLE_HI {
        assert_eq!(
            air_adc_of(500, (g * 10) as i32),
            AIR_ADC_TABLE[air_adc_band(500)][g - AIR_ADC_TABLE_LO]
        );
    }
    let mid = air_adc_of(500, 1345);
    let lo = air_adc_of(500, 1340);
    let hi = air_adc_of(500, 1350);
    assert!(mid >= lo && mid <= hi);
    assert!(air_adc_of(500, 300) < air_adc_of(500, 400));
    assert!(air_adc_of(500, 4200) > air_adc_of(500, 4000));
}

#[test]
fn test_crc() {
    assert_eq!(air_crc16(b"123456789"), 0x29b1);
    assert_eq!(air_crc16(&[]), 0xffff);
    let buf: Vec<u8> = (0..300).map(|i| (i * 37 + 11) as u8).collect();
    let mut total = 0xffffu32;
    for &b in &buf {
        let i2 = (((total << 8) | (total >> 8)) & 0xffff) ^ u32::from(b);
        let i10 = i2 ^ ((i2 & 0xff) >> 4);
        let i11 = i10 ^ ((i10 << 12) & 0xffff);
        total = i11 ^ (((i11 & 0xff) << 5) & 0xffff);
    }
    assert_eq!(air_crc16(&buf), total as u16);
}

#[test]
fn test_auth_frame() {
    let mut f = [0u8; AIR_AUTH_LEN];
    assert!(air_auth_frame(TEST_KEY, SERIAL, &mut f));
    let want = hex("c001ebc94cb7a92bf9afc90af6703377d67d");
    assert_eq!(f.as_slice(), want.as_slice());

    let cipher = Aes256::new(TEST_KEY.into());
    let raw: [u8; 16] = f[2..18].try_into().unwrap();
    let mut block: aes::Block = raw.into();
    cipher.decrypt_block(&mut block);
    let iv = b"0123450123452345";
    let mut plain = [0u8; 16];
    for i in 0..16 {
        plain[i] = block[i] ^ iv[i];
    }
    assert_eq!(&plain[..12], SERIAL.as_bytes());
    assert_eq!(plain[12], 4);
    assert_eq!(plain[15], 4);
    assert!(!air_auth_frame(TEST_KEY, "SHORT", &mut f));
}

#[test]
fn test_info_blob() {
    let mut io = FakeAirIo::new(0);
    let st = air_state_fresh(Some(SERIAL), 1, 0, &mut io);
    let mut b = [0u8; AIR_INFO_LEN];
    air_info_blob(&st, false, &mut b);
    let crc = u16::from_be_bytes([b[AIR_INFO_LEN - 2], b[AIR_INFO_LEN - 1]]);
    assert_eq!(air_crc16(&b[..AIR_INFO_LEN - 2]), crc);
    assert_eq!(&b[35..47], SERIAL.as_bytes());
    assert_eq!(b[71], 2);
    assert_eq!(le16(&b[53..55]), 7200);
    assert_eq!(le16(&b[57..59]), 300);
    assert_eq!(b[59], 10);
    assert_eq!(b[60], 18);
    assert_eq!(le16(&b[61..63]), 1);
    assert_eq!(le16(&b[55..57]), AIR_INTERVAL as u16);

    air_info_blob(&st, true, &mut b);
    let crc_bad = u16::from_be_bytes([b[AIR_INFO_LEN - 2], b[AIR_INFO_LEN - 1]]);
    assert_ne!(air_crc16(&b[..AIR_INFO_LEN - 2]), crc_bad);
}

#[test]
fn test_identity() {
    let (mut a, mut io) = fresh();
    assert_eq!(air_name(&a.st), "CSAir 2345");
    let st = air_state_fresh(None, 0, 0, &mut io);
    assert!(cstr(&st.serial).starts_with("ZZSIM") && cstr(&st.serial).len() == 12);
    assert!((100_000..=999_999).contains(&st.pin));
    assert_eq!(st.addr[5] & 0xc0, 0xc0);
    assert!(
        st.device_changes == 1 && st.refuse_previous && !st.same_repair_counts && st.max_conns == 1
    );
    assert!(
        !air_valid_serial("abc") && !air_valid_serial("ZZSIM00123456") && air_valid_serial(SERIAL)
    );

    let mut out = [0u8; 32];
    let n = a.on_read(0, AirChr::Serial, &mut out);
    assert_eq!(&out[..n], SERIAL.as_bytes());
    let n = a.on_read(0, AirChr::Sw, &mut out);
    assert_eq!(&out[..n], b"1.5");
    let n = a.on_read(0, AirChr::Fw, &mut out);
    assert!(std::str::from_utf8(&out[..n]).unwrap() >= "500.300.1.1");

    a.tick(&mut io);
    assert!(io.advertising && io.adv_name == "CSAir 2345");
    assert!(connect_from(&mut a, &mut io, 0, &PHONE));
    a.tick(&mut io);
    assert!(!io.advertising);
    a.set_signal_loss(&mut io, true);
    io.flush_disconnects(&mut a);
    a.tick(&mut io);
    assert!(!io.advertising && !a.conn[0].used);
}

#[test]
fn test_bond_rules() {
    let (mut a, mut io) = fresh();
    link_up(&mut a, &mut io, 0, &PHONE);
    assert_eq!(
        a.on_write(&mut io, 0, AirChr::Control, &[0xc0, 0x01]),
        AIR_WRITE_AUTH
    );
    assert_eq!(
        a.on_write(&mut io, 0, AirChr::Records, &[0xc0, 0x01]),
        AIR_WRITE_AUTH
    );
    assert_eq!(
        a.on_encrypted(&mut io, 0, &PHONE, false, true),
        AirBond::RefuseUnauth
    );
    io.flush_disconnects(&mut a);
    assert_eq!(io.disconnects[0], 1);
    assert!(!a.st.bonded);

    assert_eq!(pair(&mut a, &mut io, 0, &PHONE), AirBond::First);
    assert!(a.st.bonded && a.st.changes_used == 0);
    a.on_disconnect(&mut io, 0);

    link_up(&mut a, &mut io, 0, &PHONE);
    assert_eq!(a.on_encrypted(&mut io, 0, &PHONE, true, false), AirBond::Ok);
    a.on_disconnect(&mut io, 0);

    io.forgets = 0;
    link_up(&mut a, &mut io, 0, &OTHER);
    assert_eq!(
        a.on_encrypted(&mut io, 0, &OTHER, true, false),
        AirBond::RefuseStale
    );
    io.flush_disconnects(&mut a);
    assert_eq!(io.forgets, 1);
    assert_eq!(io.forgot, OTHER);

    io.forgets = 0;
    assert_eq!(pair(&mut a, &mut io, 0, &WATCH), AirBond::Change);
    assert_eq!(a.st.changes_used, 1);
    assert_eq!(a.st.peer, WATCH);
    assert_eq!(io.forgets, 1);
    assert_eq!(io.forgot, PHONE);
    a.on_disconnect(&mut io, 0);

    link_up(&mut a, &mut io, 0, &PHONE);
    assert!(!a.may_pair(&mut io, 0));
    a.on_disconnect(&mut io, 0);

    link_up(&mut a, &mut io, 0, &OTHER);
    a.st.device_changes = 5;
    assert!(a.may_pair(&mut io, 0));
    assert_eq!(
        a.on_encrypted(&mut io, 0, &PHONE, true, true),
        AirBond::RefusePrevious
    );
    io.flush_disconnects(&mut a);
    a.st.device_changes = 1;

    assert_eq!(pair(&mut a, &mut io, 0, &OTHER), AirBond::RefuseLimit);
    a.on_disconnect(&mut io, 0);
    link_up(&mut a, &mut io, 0, &OTHER);
    a.may_pair(&mut io, 0);
    assert_eq!(
        a.on_encrypted(&mut io, 0, &OTHER, true, true),
        AirBond::RefuseLimit
    );
    io.flush_disconnects(&mut a);
    assert_eq!(a.st.peer, WATCH);

    link_up(&mut a, &mut io, 0, &WATCH);
    assert_eq!(a.on_encrypted(&mut io, 0, &WATCH, true, false), AirBond::Ok);
    a.on_disconnect(&mut io, 0);

    assert_eq!(pair(&mut a, &mut io, 0, &WATCH), AirBond::Same);
    a.on_disconnect(&mut io, 0);
    assert_eq!(a.st.changes_used, 1);

    a.set_rules(&mut io, 2, true, true, 1);
    assert_eq!(pair(&mut a, &mut io, 0, &WATCH), AirBond::Change);
    a.on_disconnect(&mut io, 0);
    assert_eq!(a.st.changes_used, 2);
    assert_eq!(pair(&mut a, &mut io, 0, &WATCH), AirBond::RefuseLimit);
    a.on_disconnect(&mut io, 0);

    let (mut a, mut io) = fresh();
    a.set_rules(&mut io, 3, false, false, 1);
    assert_eq!(pair(&mut a, &mut io, 0, &PHONE), AirBond::First);
    a.on_disconnect(&mut io, 0);
    assert_eq!(pair(&mut a, &mut io, 0, &WATCH), AirBond::Change);
    a.on_disconnect(&mut io, 0);
    assert_eq!(pair(&mut a, &mut io, 0, &PHONE), AirBond::Change);
    a.on_disconnect(&mut io, 0);
    assert_eq!(a.st.changes_used, 2);

    let (mut a, mut io) = fresh();
    a.set_rules(&mut io, 0, true, false, 1);
    assert_eq!(pair(&mut a, &mut io, 0, &PHONE), AirBond::First);
    a.on_disconnect(&mut io, 0);
    assert_eq!(pair(&mut a, &mut io, 0, &WATCH), AirBond::RefuseLimit);
    a.on_disconnect(&mut io, 0);

    a.forget_bond(&mut io, true);
    io.flush_disconnects(&mut a);
    assert!(!a.st.bonded && a.st.changes_used == 0);
    assert_eq!(pair(&mut a, &mut io, 0, &WATCH), AirBond::First);
}

#[test]
fn test_advertising_recovers() {
    let (mut a, mut io) = fresh();
    a.tick(&mut io);
    assert!(io.advertising);
    io.adv_starts = 0;
    io.advertising = false;
    for _ in 0..3 {
        io.now += 1;
        a.tick(&mut io);
        assert_eq!(io.adv_starts, 0);
    }
    io.now += 1;
    a.tick(&mut io);
    assert_eq!(io.adv_starts, 1);
    assert!(io.advertising);

    io.adv_starts = 0;
    assert!(connect_from(&mut a, &mut io, 0, &PHONE));
    for _ in 0..10 {
        io.now += 1;
        a.tick(&mut io);
    }
    assert_eq!(io.adv_starts, 0);
    assert!(!io.advertising);

    a.set_signal_loss(&mut io, true);
    io.flush_disconnects(&mut a);
    for _ in 0..10 {
        io.now += 1;
        a.tick(&mut io);
    }
    assert_eq!(io.adv_starts, 0);
}

#[test]
fn test_burst() {
    let (a0, mut io) = fresh();
    assert!(!a0.burst);
    let st = air_state_fresh(Some(SERIAL), 123_456, io.now, &mut io);
    let mut a = Air::new(st, true);
    a.hang_up = false;
    assert!(a.burst);
    let sec = air_burst_second(&a.st);
    assert!((0..AIR_BURST_PERIOD as i32).contains(&sec));
    assert_eq!(sec, (a.st.activated % AIR_BURST_PERIOD) as i32);

    a.st.clock_synced = true;
    for seq in 1..=3u32 {
        io.now = a.st.activated + i64::from(seq - 1) * 300;
        a.add_reading(&mut io, seq, 120);
        a.tick(&mut io);
        assert!(io.advertising);
        assert_eq!(a.st.n_rec, seq as u16);
        assert_eq!(a.st.rec[seq as usize - 1].t, io.now as u32);
        io.now -= 1;
        a.tick(&mut io);
        assert!(!io.advertising);
    }

    let mut later = a.st.clone();
    later.activated += 17;
    assert_eq!(
        air_burst_second(&later),
        (sec + 17) % AIR_BURST_PERIOD as i32
    );

    io.now = 1_700_000_040 + i64::from(sec) + AIR_BURST_LEN;
    let mut on_ticks = 0;
    let mut starts = 0;
    let mut was = false;
    for _ in 0..(2 * AIR_BURST_PERIOD) {
        a.tick(&mut io);
        if io.advertising {
            on_ticks += 1;
            assert!(((io.now - i64::from(sec)) % AIR_BURST_PERIOD) < AIR_BURST_LEN);
        }
        if io.advertising && !was {
            starts += 1;
        }
        was = io.advertising;
        io.now += 1;
    }
    assert_eq!(on_ticks, 2 * AIR_BURST_LEN);
    assert_eq!(starts, 2);

    while !io.advertising {
        io.now += 1;
        a.tick(&mut io);
    }
    assert!(connect_from(&mut a, &mut io, 0, &PHONE));
    assert!(!io.wanted);
    for _ in 0..(2 * AIR_BURST_PERIOD) {
        io.now += 1;
        a.tick(&mut io);
        assert!(!io.advertising && !io.wanted);
    }
    a.on_disconnect(&mut io, 0);

    a.set_burst(&mut io, false);
    for _ in 0..AIR_BURST_PERIOD {
        io.now += 1;
        a.tick(&mut io);
        assert!(io.advertising);
    }
    let js = a.status_json(&io);
    assert!(js.contains("\"burst\":false") && js.contains("\"burstSecond\":"));
}

#[test]
fn test_private_holder() {
    let pub_p = AirPeer {
        kind: 0,
        val: [0xe0, 0x4e, 0x01, 0x02, 0x03, 0x04],
    };
    let rpa1 = AirPeer {
        kind: 1,
        val: [0xd1, 0x11, 0x22, 0x33, 0x44, 0x55],
    };
    let rpa2 = AirPeer {
        kind: 1,
        val: [0xc8, 0x66, 0x77, 0x88, 0x99, 0x4a],
    };
    let (mut a, mut io) = fresh();
    a.set_rules(&mut io, 1, true, false, 1);
    link_up(&mut a, &mut io, 0, &rpa1);
    assert!(a.may_pair(&mut io, 0));
    assert_eq!(
        a.on_encrypted(&mut io, 0, &pub_p, true, true),
        AirBond::First
    );
    a.on_disconnect(&mut io, 0);
    a.st.changes_used = 1;

    link_up(&mut a, &mut io, 0, &rpa2);
    assert!(!a.pair_allowed(&mut io, 0));
    a.on_disconnect(&mut io, 0);

    link_up(&mut a, &mut io, 0, &rpa2);
    a.on_identity(&mut io, 0, &pub_p);
    assert!(a.pair_allowed(&mut io, 0));
    assert!(a.may_pair(&mut io, 0));
    assert_eq!(
        a.on_encrypted(&mut io, 0, &pub_p, true, true),
        AirBond::Same
    );
    assert_eq!(a.st.changes_used, 1);
    assert_eq!(a.st.peer, pub_p);
    a.on_disconnect(&mut io, 0);

    a.set_rules(&mut io, 1, true, true, 1);
    io.forgets = 0;
    link_up(&mut a, &mut io, 0, &rpa1);
    a.on_identity(&mut io, 0, &pub_p);
    assert!(!a.pair_allowed(&mut io, 0));
    assert!(!a.may_pair(&mut io, 0));
    assert!(a.st.bonded && a.st.changes_used == 1 && a.st.peer == pub_p);
    assert_eq!(io.forgets, 0);
    a.on_disconnect(&mut io, 0);

    a.set_rules(&mut io, 2, true, true, 1);
    link_up(&mut a, &mut io, 0, &rpa1);
    a.on_identity(&mut io, 0, &pub_p);
    assert!(a.may_pair(&mut io, 0));
    assert_eq!(
        a.on_encrypted(&mut io, 0, &pub_p, true, true),
        AirBond::Change
    );
    assert_eq!(a.st.changes_used, 2);
    a.on_disconnect(&mut io, 0);
}

#[test]
fn test_connections() {
    let (mut a, mut io) = fresh();
    assert!(connect_from(&mut a, &mut io, 0, &PHONE));
    assert!(!connect_from(&mut a, &mut io, 1, &WATCH));
    a.set_rules(&mut io, 1, true, false, 2);
    a.tick(&mut io);
    assert!(io.advertising);
    assert!(connect_from(&mut a, &mut io, 1, &WATCH));
    a.tick(&mut io);
    assert!(!io.advertising);
    a.on_disconnect(&mut io, 0);
    a.on_disconnect(&mut io, 1);
    assert_eq!(pair(&mut a, &mut io, 0, &PHONE), AirBond::First);
    assert_eq!(pair(&mut a, &mut io, 1, &WATCH), AirBond::Change);
    assert!(!a.conn[0].used && a.conn[1].used);
}

#[test]
fn test_handshake() {
    let (mut a, mut io) = bonded();
    let mut b = [0u8; AIR_HANDSHAKE_LEN];
    b[..7].copy_from_slice(b"\xc0\x03csair");
    b[34] = 1;
    assert_eq!(a.on_write(&mut io, 0, AirChr::Handshake, &b), AIR_WRITE_OK);
    assert_eq!(io.sent.len(), 1);
    assert_eq!(io.sent[0].1, AirChr::Handshake);
    assert_eq!(io.sent[0].2.len(), AIR_HANDSHAKE_LEN);
    assert_eq!(&io.sent[0].2[..7], b"\xc0\x03csair");
    assert_eq!(io.sent[0].2[34], 0);

    let (mut a, mut io) = fresh();
    link_up(&mut a, &mut io, 0, &PHONE);
    a.st.handshake_result = 1;
    assert_eq!(a.on_write(&mut io, 0, AirChr::Handshake, &b), AIR_WRITE_OK);
    assert_eq!(io.sent.len(), 1);
    assert_eq!(io.sent[0].2[34], 1);
}

#[test]
fn test_app_info() {
    let (mut a, mut io) = bonded();
    io.now = a.st.activated + 1000;
    let mut f = [0u8; AIR_AUTH_LEN];
    air_auth_frame(TEST_KEY, SERIAL, &mut f);
    assert_eq!(a.on_write(&mut io, 0, AirChr::Control, &f), AIR_WRITE_OK);
    assert_eq!(io.sent.len(), 1);
    assert_eq!(io.sent[0].1, AirChr::Control);
    assert_eq!(io.sent[0].2.len(), AIR_APPINFO_LEN);
    let r = &io.sent[0].2;
    assert_eq!(r[0], 0xc0);
    assert_eq!(r[1], 0x01);
    assert_eq!(le32(&r[2..6]), 1000);
    assert_eq!(r[10], 30);
    assert_eq!(le16(&r[11..13]), 10_000);
    assert_eq!(r[30], 0);
    assert_eq!(r[31], 1);
    assert_eq!(a.key_check, AIR_KEY_SKIPPED);

    a.set_key(Some(TEST_KEY));
    io.clear();
    assert_eq!(a.on_write(&mut io, 0, AirChr::Control, &f), AIR_WRITE_OK);
    assert_eq!(io.sent[0].2[31], 1);
    assert_eq!(a.key_check, AIR_KEY_PASSED);

    f[5] ^= 1;
    io.clear();
    a.on_write(&mut io, 0, AirChr::Control, &f);
    assert_eq!(io.sent[0].2[31], 0);
    assert_eq!(a.key_check, AIR_KEY_FAILED);
    add_readings(&mut a, &mut io, 1, 3, 120);
    io.clear();
    write(&mut a, &mut io, 0, AirChr::Records, "c40100000000");
    assert_eq!(io.sent.len(), 0);

    let (mut a, mut io) = bonded();
    a.st.sw = 13;
    write(
        &mut a,
        &mut io,
        0,
        AirChr::Control,
        "c001102700000000010000",
    );
    assert_eq!(a.key_check, AIR_KEY_LEGACY);
    assert_eq!(io.sent.len(), 1);
    assert_eq!(io.sent[0].2.len(), AIR_APPINFO_LEN_OLD);
    assert_eq!(AIR_APPINFO_LEN_OLD, 30);
    assert_eq!(AIR_APPINFO_LEN, 41);
}

#[test]
fn test_start_and_time() {
    let (mut a, mut io) = bonded();
    io.now = a.st.activated + 600;
    write(&mut a, &mut io, 0, AirChr::Control, "c00200000000");
    assert_eq!(io.sent.len(), 1);
    assert_eq!(io.sent[0].2.len(), 14);
    assert_eq!(&io.sent[0].2[..2], &[0xc0, 0x02]);
    let eapp = f32::from_bits(le32(&io.sent[0].2[2..6]));
    assert!(eapp > 0.074 && eapp < 0.076);
    assert_eq!(le32(&io.sent[0].2[10..14]), 600);
    assert!(a.st.started);

    io.clear();
    write(&mut a, &mut io, 0, AirChr::Control, "c302f0e1d2c3");
    assert_eq!(io.sent.len(), 1);
    assert_eq!(&io.sent[0].2[..2], &[0xc3, 0x02]);
    assert!(a.st.clock_synced);
    assert_eq!(air_sensor_time(&a.st, io.now), 0xc3d2_e1f0);
    io.now += 10;
    assert_eq!(air_sensor_time(&a.st, io.now), 0xc3d2_e1f0 + 10);
}

#[test]
fn test_guard() {
    let (mut a, mut io) = bonded();
    a.set_behaviour(&mut io, 15, 0, false, 0);
    write(&mut a, &mut io, 0, AirChr::Control, "c302f0e1d2c3");
    assert!(!a.st.clock_synced && a.guard_count == 1);
    assert_eq!(io.sent.len(), 1);
    write(&mut a, &mut io, 0, AirChr::Control, "c00207000000");
    assert!(!a.st.started && a.st.user_id == 0 && a.guard_count == 2);
    write(&mut a, &mut io, 0, AirChr::Control, "c601");
    write(&mut a, &mut io, 0, AirChr::Control, "cd01");
    write(&mut a, &mut io, 0, AirChr::Control, "cc01");
    write(&mut a, &mut io, 0, AirChr::Records, "ee01");
    assert_eq!(a.guard_count, 6);
    assert!(a.guard_last.contains("EE 01"));
    let js = a.status_json(&io);
    assert!(js.contains("\"guardCount\":6"));
    let want = format!(
        "\"addr\":\"{:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X}\"",
        a.st.addr[5], a.st.addr[4], a.st.addr[3], a.st.addr[2], a.st.addr[1], a.st.addr[0]
    );
    assert!(js.contains(&want));
}

#[test]
fn test_sensor_info() {
    let (mut a, mut io) = bonded();
    write(&mut a, &mut io, 0, AirChr::Control, "c201");
    svc(&mut a, &mut io, 10);
    assert_eq!(io.sent.len(), 6);
    for (i, &sz) in AIR_INFO_CHUNKS.iter().enumerate() {
        assert_eq!(io.sent[i].2.len(), 2 + usize::from(sz));
    }
    let mut got = Vec::new();
    for (i, sent) in io.sent[..5].iter().enumerate() {
        assert_eq!(sent.2[0], 0xc2);
        assert_eq!(sent.2[1], if i == 0 { 1 } else { 2 });
        got.extend_from_slice(&sent.2[2..]);
    }
    assert_eq!(&io.sent[5].2[..2], &[0xc2, 0x03]);
    let mut want = [0u8; AIR_INFO_LEN];
    air_info_blob(&a.st, false, &mut want);
    assert_eq!(got.as_slice(), want.as_slice());
    assert_eq!(
        air_crc16(&got[..AIR_INFO_LEN - 2]),
        u16::from_be_bytes([got[724], got[725]])
    );

    io.clear();
    a.on_mtu(&mut io, 0, 100);
    a.set_switches(&mut io, false, true, false);
    write(&mut a, &mut io, 0, AirChr::Control, "c201");
    svc(&mut a, &mut io, 20);
    got.clear();
    for sent in &io.sent[..io.sent.len() - 1] {
        assert!(sent.2.len() <= 97);
        got.extend_from_slice(&sent.2[2..]);
    }
    assert_eq!(got.len(), AIR_INFO_LEN);
    assert_eq!(io.sent.len(), 11);
    assert_ne!(
        air_crc16(&got[..AIR_INFO_LEN - 2]),
        u16::from_be_bytes([got[724], got[725]])
    );
}

#[test]
fn test_records() {
    let (mut a, mut io) = bonded();
    add_readings(&mut a, &mut io, 1, 3, 100);
    add_readings(&mut a, &mut io, 4, 4, 160);
    assert_eq!(a.st.n_rec, 4);

    io.clear();
    write(&mut a, &mut io, 0, AirChr::Records, "c40102000000");
    assert_eq!(io.sent.len(), 1);
    assert_eq!(io.sent[0].2.len(), 4);
    assert_eq!(io.sent[0].2[0], 0xc4);
    assert_eq!(le16(&io.sent[0].2[2..4]), 2);
    write(&mut a, &mut io, 0, AirChr::Records, "c501");
    drain(&mut a, &mut io);
    assert_eq!(io.records_sent(), vec![3, 4]);

    let r = &io.sent.last().unwrap().2;
    assert_eq!(r.len(), AIR_RECORD_LEN);
    assert_eq!(&r[..3], &[0xc5, 0x01, 0]);
    assert_eq!(le32(&r[12..16]), 4);
    assert_eq!(le32(&r[16..20]), 3 * AIR_INTERVAL as u32);
    assert_eq!(le16(&r[22..24]), 3350);
    let first = i32::from(le16(&r[24..26]));
    let last = i32::from(le16(&r[24 + 58..26 + 58]));
    assert!((first - i32::from(air_adc_of(4, 1020))).abs() <= 4);
    assert!((last - i32::from(air_adc_of(4, 1600))).abs() <= 4);
    for i in 1..30 {
        assert!(le16(&r[24 + 2 * i..26 + 2 * i]) + 8 >= le16(&r[22 + 2 * i..24 + 2 * i]));
    }

    io.clear();
    write(&mut a, &mut io, 0, AirChr::Records, "c40100000000");
    assert_eq!(le16(&io.sent[0].2[2..4]), 4);
    write(&mut a, &mut io, 0, AirChr::Records, "c501");
    drain(&mut a, &mut io);
    assert_eq!(io.records_sent(), vec![1, 2, 3, 4]);

    a.on_disconnect(&mut io, 0);
    link_up(&mut a, &mut io, 0, &PHONE);
    a.on_encrypted(&mut io, 0, &PHONE, true, false);
    io.clear();
    write(&mut a, &mut io, 0, AirChr::Records, "c501");
    drain(&mut a, &mut io);
    assert_eq!(io.sent.len(), 0);
}

/// No value: the records made while the switch is on carry an error, the ones before and after don't,
/// whenever they are read.
#[test]
fn test_no_value() {
    let (mut a, mut io) = bonded();
    add_readings(&mut a, &mut io, 1, 3, 110);
    assert!(!a.no_value());
    a.set_no_value(&mut io, true);
    assert!(a.no_value());
    assert!(a.status_json(&io).contains("\"noValue\":true"));
    add_readings(&mut a, &mut io, 4, 5, 110);
    a.set_no_value(&mut io, false);
    assert!(!a.no_value());
    add_readings(&mut a, &mut io, 6, 7, 110);
    for _ in 0..2 {
        io.clear();
        write(&mut a, &mut io, 0, AirChr::Records, "c40100000000");
        write(&mut a, &mut io, 0, AirChr::Records, "c501");
        drain(&mut a, &mut io);
        let errors: Vec<(u32, bool)> = io
            .sent
            .iter()
            .filter(|(_, ch, p)| *ch == AirChr::Records && p.first() == Some(&0xc5))
            .map(|(_, _, p)| (le32(&p[12..16]), p[2] != 0))
            .collect();
        let want: Vec<(u32, bool)> = (1..=7).map(|s| (s, s == 4 || s == 5)).collect();
        assert_eq!(errors, want);
    }
}

#[test]
fn test_store_and_gaps() {
    let (mut a, mut io) = bonded();
    add_readings(&mut a, &mut io, 1, 200, 110);
    assert_eq!(a.st.n_rec, AIR_STORE as u16);
    assert_eq!(a.st.rec[0].seq, 57);
    assert_eq!(a.st.rec[AIR_STORE - 1].seq, 200);

    io.clear();
    write(&mut a, &mut io, 0, AirChr::Records, "c40100000000");
    assert_eq!(le16(&io.sent[0].2[2..4]), AIR_STORE as u16);
    write(&mut a, &mut io, 0, AirChr::Records, "c501");
    drain(&mut a, &mut io);
    let seqs = io.records_sent();
    assert_eq!(seqs.len(), AIR_STORE);
    assert_eq!(seqs[0], 57);
    assert_eq!(seqs[AIR_STORE - 1], 200);

    a.set_switches(&mut io, true, false, false);
    add_readings(&mut a, &mut io, 201, 203, 110);
    a.set_switches(&mut io, false, false, false);
    add_readings(&mut a, &mut io, 204, 205, 110);
    io.clear();
    write(&mut a, &mut io, 0, AirChr::Records, "c401c8000000");
    assert_eq!(le16(&io.sent[0].2[2..4]), 2);
    write(&mut a, &mut io, 0, AirChr::Records, "c501");
    drain(&mut a, &mut io);
    assert_eq!(io.records_sent(), vec![204, 205]);

    add_readings(&mut a, &mut io, 218, 218, 140);
    assert_eq!(a.st.rec[a.st.n_rec as usize - 1].seq, 218);
    assert_eq!(a.st.rec[a.st.n_rec as usize - 13].seq, 206);
    assert_eq!(a.st.rec[a.st.n_rec as usize - 1].glucose, 140);
    assert_eq!(a.st.rec[a.st.n_rec as usize - 2].glucose, 110);

    let t205 = a.st.rec[..a.st.n_rec as usize]
        .iter()
        .find(|r| r.seq == 205)
        .unwrap()
        .t;
    assert_eq!(t205, 204 * AIR_INTERVAL as u32);
}

#[test]
fn test_ended_and_reset() {
    let (mut a, mut io) = bonded();
    add_readings(&mut a, &mut io, 1, 2, 120);
    a.set_switches(&mut io, false, false, true);
    write(&mut a, &mut io, 0, AirChr::Control, "c001");
    assert_eq!(io.sent.len(), 1);
    assert_eq!(io.sent[0].2.as_slice(), &[0xcc, 0x02]);
    io.clear();
    write(&mut a, &mut io, 0, AirChr::Records, "c40100000000");
    assert_eq!(le16(&io.sent[0].2[2..4]), 0);
    add_readings(&mut a, &mut io, 3, 3, 120);
    assert_eq!(a.st.n_rec, 2);

    let (mut a, mut io) = bonded();
    io.now = a.st.activated + AIR_SESSION;
    write(&mut a, &mut io, 0, AirChr::Control, "c001");
    assert_eq!(io.sent[0].2[0], 0xcc);

    let (mut a, mut io) = bonded();
    a.reset(&mut io);
    io.flush_disconnects(&mut a);
    assert_eq!(io.sent.len(), 1);
    assert_eq!(io.sent[0].2.as_slice(), &[0xcd, 0x02]);
    assert!(!a.st.bonded && io.forgets == 1 && !a.conn[0].used);
    assert_eq!(pair(&mut a, &mut io, 0, &PHONE), AirBond::First);
    assert_eq!(a.st.changes_used, 0);
}

#[test]
fn test_hang_up() {
    let (mut a, mut io) = bonded();
    a.hang_up = true;
    add_readings(&mut a, &mut io, 1, 3, 120);
    io.clear();
    write(&mut a, &mut io, 0, AirChr::Records, "c40101000000");
    write(&mut a, &mut io, 0, AirChr::Records, "c501");
    svc(&mut a, &mut io, 1);
    assert_eq!(io.records_sent(), vec![2, 3]);
    assert!(a.conn[0].used);
    svc(&mut a, &mut io, usize::from(AIR_HANG_UP_TICKS - 1));
    assert!(a.conn[0].used);
    svc(&mut a, &mut io, 1);
    assert!(!a.conn[0].used);

    let (mut a, mut io) = bonded();
    a.hang_up = true;
    add_readings(&mut a, &mut io, 1, 2, 120);
    write(&mut a, &mut io, 0, AirChr::Records, "c40100000000");
    write(&mut a, &mut io, 0, AirChr::Records, "c501");
    svc(&mut a, &mut io, 2);
    write(&mut a, &mut io, 0, AirChr::Control, "c001");
    svc(&mut a, &mut io, usize::from(AIR_HANG_UP_TICKS - 1));
    assert!(a.conn[0].used);
    svc(&mut a, &mut io, 1);
    assert!(!a.conn[0].used);

    let (mut a, mut io) = bonded();
    a.hang_up = true;
    write(&mut a, &mut io, 0, AirChr::Records, "c40100000000");
    svc(&mut a, &mut io, usize::from(AIR_HANG_UP_TICKS));
    assert!(!a.conn[0].used);

    let (mut a, mut io) = bonded();
    a.hang_up = true;
    write(&mut a, &mut io, 0, AirChr::Control, "c201");
    svc(&mut a, &mut io, 50);
    assert!(a.conn[0].used);

    let (mut a, mut io) = bonded();
    a.hang_up = false;
    write(&mut a, &mut io, 0, AirChr::Records, "c40100000000");
    svc(&mut a, &mut io, 20);
    assert!(a.conn[0].used);
    a.set_hang_up(&mut io, true);
    a.set_behaviour(&mut io, 15, AIR_ACCEPT_START | AIR_ACCEPT_TIME, true, 0);
    svc(&mut a, &mut io, 20);
    assert!(a.conn[0].used);

    a.set_behaviour(&mut io, 15, AIR_ACCEPT_START | AIR_ACCEPT_TIME, false, 0);
    let js = a.status_json(&io);
    assert!(js.contains("\"hangUp\":true") && js.contains("\"advertising\":"));
}

#[test]
fn test_push_held() {
    let (mut a, mut io) = bonded();
    add_readings(&mut a, &mut io, 1, 1, 120);
    write(&mut a, &mut io, 0, AirChr::Records, "c40101000000");
    write(&mut a, &mut io, 0, AirChr::Records, "c501");
    drain(&mut a, &mut io);
    io.clear();
    add_readings(&mut a, &mut io, 2, 2, 120);
    drain(&mut a, &mut io);
    assert_eq!(io.sent.len(), 0);

    a.set_behaviour(&mut io, 15, AIR_ACCEPT_START | AIR_ACCEPT_TIME, true, 0);
    add_readings(&mut a, &mut io, 3, 3, 120);
    drain(&mut a, &mut io);
    assert_eq!(io.records_sent(), vec![2, 3]);
    io.clear();
    add_readings(&mut a, &mut io, 4, 4, 120);
    drain(&mut a, &mut io);
    assert_eq!(io.records_sent(), vec![4]);
}

#[cfg(feature = "air-replay")]
fn make_recording() -> Vec<u8> {
    const RP_COUNT: u32 = 200;
    const RP_START: u32 = 1_700_000_000;
    let info_len = 434usize;
    let mut buf = vec![0u8; AIR_REPLAY_HEADER + info_len + RP_COUNT as usize * AIR_REPLAY_RECORD];
    buf[..8].copy_from_slice(AIR_REPLAY_MAGIC);
    buf[8..12].copy_from_slice(&RP_COUNT.to_le_bytes());
    buf[12..16].copy_from_slice(&RP_START.to_le_bytes());
    buf[16..20].copy_from_slice(&1.5f32.to_bits().to_le_bytes());
    buf[20..24].copy_from_slice(&0.1f32.to_bits().to_le_bytes());
    buf[24..26].copy_from_slice(&(info_len as u16).to_le_bytes());
    for i in 0..info_len {
        buf[AIR_REPLAY_HEADER + i] = i.wrapping_mul(3) as u8;
    }
    for k in 1..=RP_COUNT {
        let off = AIR_REPLAY_HEADER + info_len + (k - 1) as usize * AIR_REPLAY_RECORD;
        buf[off..off + 4].copy_from_slice(&k.to_le_bytes());
        buf[off + 4..off + 8].copy_from_slice(&(RP_START + 300 * k).to_le_bytes());
        buf[off + 8..off + 10].copy_from_slice(&(2700 + k as u16).to_le_bytes());
        for i in 0..30 {
            let v = (k * 10 + i as u32) as u16;
            buf[off + 10 + 2 * i..off + 12 + 2 * i].copy_from_slice(&v.to_le_bytes());
        }
    }
    buf
}

#[cfg(feature = "air-replay")]
#[test]
fn test_replay_loader() {
    let mut rp_file = make_recording();
    let r = AirReplay::open(&rp_file).unwrap();
    assert_eq!(r.count, 200);
    assert_eq!(r.start, 1_700_000_000);
    assert_eq!(r.info_len, 434);
    assert_eq!(r.vref, 1.5);
    assert_eq!(r.eapp, 0.1);
    assert_eq!(r.info[1], 3);
    let rec = r.record(1).unwrap();
    assert_eq!(rec.seq, 1);
    assert_eq!(rec.t, 1_700_000_300);
    assert_eq!(rec.temp_c100, 2701);
    assert_eq!(r.record(200).unwrap().adc[29], 200 * 10 + 29);
    assert!(r.record(0).is_none() && r.record(201).is_none());

    assert!(AirReplay::open(&rp_file[..rp_file.len() - 1]).is_none());
    assert!(AirReplay::open(&rp_file[..10]).is_none());
    assert!(AirReplay::open(&[]).is_none());
    rp_file[0] = b'X';
    assert!(AirReplay::open(&rp_file).is_none());
    rp_file[0] = b'A';
    rp_file[24..26].copy_from_slice(&800u16.to_le_bytes());
    assert!(AirReplay::open(&rp_file).is_none());

    let rp_file = make_recording();
    let r = AirReplay::open(&rp_file).unwrap();
    assert!(r.expected.is_none());
    assert!(r.expected(1).is_none());

    let mut v2 = rp_file.clone();
    v2[..8].copy_from_slice(AIR_REPLAY_MAGIC2);
    for k in 1..=200u32 {
        let kind = if k == 2 {
            AIR_EXP_ABOVE
        } else {
            AIR_EXP_NUMBER
        };
        let val = (100 + k) as u16;
        let cal = if k == 1 {
            AIR_CAL_WARM_UP
        } else {
            AIR_CAL_ALLOWED
        };
        v2.push(kind);
        v2.extend_from_slice(&val.to_le_bytes());
        v2.push((-2i8) as u8);
        v2.push(cal);
        v2.push(0);
    }
    let rs = AirReplay::open(&v2).unwrap();
    assert!(rs.expected.is_some());
    assert_eq!(rs.count, 200);
    assert_eq!(rs.record(200).unwrap().adc[29], 200 * 10 + 29);
    let e1 = rs.expected(1).unwrap();
    assert_eq!(
        (e1.kind, e1.value, e1.trend, e1.cal),
        (AIR_EXP_NUMBER, 101, -2, AIR_CAL_WARM_UP)
    );
    let e2 = rs.expected(2).unwrap();
    assert_eq!((e2.kind, e2.cal), (AIR_EXP_ABOVE, AIR_CAL_ALLOWED));
    assert!(rs.expected(0).is_none() && rs.expected(201).is_none());

    let (mut a, mut io) = fresh();
    assert!(a.shown_now().is_none());
    a.set_replay_data(&mut io, Some(&rs));
    assert!(a.start_replay(&mut io, 2));
    assert_eq!(a.shown_now().as_deref(), Some("no record yet"));
    a.add_reading(&mut io, 2, 120);
    assert_eq!(a.shown_now().as_deref(), Some("101 mg/dL"));
    a.add_reading(&mut io, 3, 120);
    assert_eq!(a.shown_now().as_deref(), Some("above range"));
    assert!(AirReplay::open(&v2[..v2.len() - 1]).is_none());
    assert!(AirReplay::open(&v2[..rp_file.len()]).is_none());
    assert_eq!(air_cal_name(AIR_CAL_NOT_STEADY), "not now: not steady");
}

#[cfg(feature = "air-replay")]
#[test]
fn test_replay() {
    let rp_file = make_recording();
    let r = AirReplay::open(&rp_file).unwrap();
    let (mut a, mut io) = bonded();
    assert!(!a.start_replay(&mut io, 10));
    a.set_replay_data(&mut io, Some(&r));
    let now = io.now;
    assert!(a.start_replay(&mut io, 10));
    assert!(a.replaying());
    assert_eq!(a.st.activated, now - 10 * AIR_INTERVAL);
    assert!(a.st.clock_synced);

    a.add_reading(&mut io, 1, 120);
    assert_eq!(a.st.n_rec, 0);
    a.add_reading(&mut io, 11, 120);
    assert_eq!(a.st.n_rec, 10);
    assert_eq!(a.st.rec[0].seq, 1);
    assert_eq!(a.st.rec[9].seq, 10);
    assert_eq!(a.shown_now().as_deref(), Some("not in the recording"));
    assert_eq!(a.st.rec[0].t, (a.st.activated + 300) as u32);
    assert_eq!(a.st.rec[9].t, (a.st.activated + 3000) as u32);

    io.clear();
    write(&mut a, &mut io, 0, AirChr::Control, "c201");
    drain(&mut a, &mut io);
    let mut core = Vec::new();
    for sent in &io.sent[..3] {
        core.extend_from_slice(&sent.2[2..]);
    }
    assert_eq!(core.as_slice(), r.info);
    let mut blob = [0u8; AIR_INFO_LEN];
    air_replay_info_blob(&r, false, &mut blob);
    assert_eq!(
        air_crc16(&blob[..AIR_INFO_LEN - 2]),
        u16::from_be_bytes([blob[724], blob[725]])
    );

    io.clear();
    write(&mut a, &mut io, 0, AirChr::Control, "c00200000000");
    assert_eq!(f32::from_bits(le32(&io.sent[0].2[2..6])), 0.1);
    assert_eq!(f32::from_bits(le32(&io.sent[0].2[6..10])), 1.5);
    assert_eq!(le32(&io.sent[0].2[10..14]), 10 * AIR_INTERVAL as u32);

    io.clear();
    write(&mut a, &mut io, 0, AirChr::Records, "c40100000000");
    assert_eq!(le16(&io.sent[0].2[2..4]), 10);
    write(&mut a, &mut io, 0, AirChr::Records, "c501");
    drain(&mut a, &mut io);
    let seqs = io.records_sent();
    assert_eq!(seqs.len(), 10);
    assert_eq!(seqs[0], 1);
    let f = &io.sent[1].2;
    assert_eq!(le32(&f[12..16]), 1);
    assert_eq!(le32(&f[16..20]), (a.st.activated + 300) as u32);
    assert_eq!(le16(&f[22..24]), 2701);
    assert_eq!(le16(&f[24..26]), 10);
    assert_eq!(le16(&f[24 + 58..26 + 58]), 39);

    add_readings(&mut a, &mut io, 12, 205, 120);
    assert_eq!(a.st.rec[a.st.n_rec as usize - 1].seq, 200);

    a.new_sensor(&mut io, None, 0);
    assert!(!a.replaying());
}

struct GlueIo<'a, 'b> {
    air: &'b mut Air<'a>,
    air_io: &'b mut FakeAirIo,
    adv: i32,
}

impl CgmIo for GlueIo<'_, '_> {
    fn send(&mut self, _chr: CgmChr, _data: &[u8]) {}
    fn disconnect(&mut self) {}
    fn advertise(&mut self, on: bool, _name: &str, _addr: &[u8; 6]) {
        if on {
            self.adv += 1;
        }
    }
    fn now(&self) -> i64 {
        self.air_io.now
    }
    fn random(&mut self, out: &mut [u8]) {
        self.air_io.random(out);
    }
    fn on_reading(&mut self, r: &CgmReading) {
        self.air.add_reading(self.air_io, r.seq, r.glucose);
    }
}

#[test]
fn test_with_cgm() {
    let (mut a, mut aio) = fresh();
    {
        let mut gio = GlueIo {
            air: &mut a,
            air_io: &mut aio,
            adv: 0,
        };
        let mut st = cgm_state_fresh(CgmKind::Air, Some("2345"), gio.now(), &mut gio);
        st.glucose = 150;
        let mut c = Cgm::new(st, &mut gio);
        assert_eq!(cgm_name(&c.st), "CSAir 2345");
        for _ in 0..(3 * AIR_INTERVAL) {
            gio.air_io.now += 1;
            c.tick(&mut gio);
        }
        assert_eq!(gio.adv, 0);
        assert_eq!(cgm_current_state(&c.st, gio.now()), CGM_STATE_OK);
    }
    assert_eq!(a.st.n_rec, 4);
    assert_eq!(a.st.rec[0].seq, 1);
    assert_eq!(a.st.rec[0].glucose, 150);
}
