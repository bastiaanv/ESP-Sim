//! The CareSens Air simulator's ADC table (package SIM-AIR-ADC). For each glucose target
//! 40..=400 mg/dL: the steady raw value (all 30 samples alike, record after record) that the
//! phone's own Air calculation (`cgm-caresens-air` `OpenCalc`, the driver's profile) turns into
//! that target, on the simulator's made-up factory info (`air_info_blob`), start info (eapp 0.075,
//! vref 1.50) and temperature (33.50 C). Writes `components/cgmsim/include/air_adc_table.h`.
//!
//! TEST EQUIPMENT ONLY: synthetic raw values for a simulator; nothing from a real sensor, and no
//! model of a body. Not medical advice.
//!
//! (The library side of the tool, for its test.)
//! Usage: `air-adc-table [<out.h>]` (default: the header in the repository); `air-adc-table
//! --check` re-runs the table through the calculation and prints the largest miss.
use std::cell::RefCell;
use std::collections::HashMap;

use caresens_air::frame::StartInfo;
use caresens_air::info::{InfoAssembler, INFO_BODY, INFO_LEN};
use caresens_air::record::{RawRecord, ADC_PER_RECORD};
use cgm_api::Value;
use cgm_caresens_air::calc::Calculator;
use cgm_caresens_air::OpenCalc;
use kv_api::Kv;

/// The first and last target, mg/dL.
pub const LO: u16 = 40;
pub const HI: u16 = 400;
/// The session start the tool runs from (any fixed time; only differences matter).
const START_S: u32 = 1_800_000_000;
/// Records run before the one read: past the 30-minute warm-up and the calculation's settling.
pub const SETTLE: u32 = 72;

struct Mem(RefCell<HashMap<u32, Vec<u8>>>);
impl Kv for Mem {
    fn kv_read(&self, key: u32, buf: &mut [u8]) -> Option<usize> {
        let m = self.0.borrow();
        let v = m.get(&key)?;
        let n = v.len().min(buf.len());
        buf[..n].copy_from_slice(&v[..n]);
        Some(v.len())
    }
    fn kv_write(&self, key: u32, data: &[u8]) -> bool {
        self.0.borrow_mut().insert(key, data.to_vec());
        true
    }
    fn kv_delete(&self, key: u32) {
        self.0.borrow_mut().remove(&key);
    }
}

/// The simulator's sensor info, as `air.c` `air_info_blob` makes it (CRC big-endian last).
pub fn sim_info() -> [u8; INFO_LEN] {
    let mut o = [0u8; INFO_LEN];
    let f = |o: &mut [u8; INFO_LEN], at: usize, v: f32| o[at..at + 4].copy_from_slice(&v.to_le_bytes());
    o[0] = 3;
    // air.h AIR_ADC_BASE and AIR_ADC_PER_MGDL_X100 / 100: the sim's factory ycept and slope.
    f(&mut o, 1, 1987.0);
    f(&mut o, 5, 5.0);
    f(&mut o, 9, 1349.0 / 100.0);
    f(&mut o, 13, 0.99);
    f(&mut o, 17, 60.0);
    f(&mut o, 21, 1.0);
    o[25..35].copy_from_slice(b"SIMLOT0001");
    o[35..47].copy_from_slice(b"ZZSIM1785078");
    o[47..53].copy_from_slice(b"991231");
    o[53..55].copy_from_slice(&7200u16.to_le_bytes());
    o[55..57].copy_from_slice(&300u16.to_le_bytes());
    o[57..59].copy_from_slice(&1000u16.to_le_bytes());
    o[59] = 60;
    f(&mut o, 63, 500.0);
    f(&mut o, 67, 40.0);
    o[71] = 3;
    for (i, b) in o.iter_mut().enumerate().take(INFO_LEN - 2).skip(72) {
        *b = (i * 7) as u8;
    }
    let c = caresens_air::crc16::crc16(&o[..INFO_BODY]).to_be_bytes();
    o[INFO_BODY] = c[0];
    o[INFO_BODY + 1] = c[1];
    o
}

/// A fresh calculation on the simulator's info and start, as the phone's driver sets it up.
pub fn calc() -> OpenCalc {
    let info = sim_info();
    let mut asm = InfoAssembler::default();
    let mut at = 0;
    for (k, n) in [72usize, 157, 205, 205, 87].into_iter().enumerate() {
        asm.push(k == 0, &info[at..at + n]);
        at += n;
    }
    let core = asm.device_core().expect("the sim's info has the calculation's layout");
    let mut c = OpenCalc::new();
    c.device_info(&core);
    c.start_info(&StartInfo { eapp: 0.075, vref: 1.50, elapsed_s: 0 }, START_S);
    c
}

/// The sim's deterministic noise for sample `i` of record `seq` (`air.c` `air_adc`): -4..=4.
pub fn noise(seq: u32, i: u32) -> i32 {
    let mut x = seq.wrapping_mul(2_654_435_761) ^ (i + 1).wrapping_mul(40_503);
    x ^= x >> 13;
    x = x.wrapping_mul(0x5bd1_e995);
    x ^= x >> 15;
    (x % 9) as i32 - 4
}

/// Record `seq` with every sample at `adc` plus the sim's noise, as the sim sends it.
pub fn record(seq: u32, adc: [u16; ADC_PER_RECORD]) -> RawRecord {
    let mut a = adc;
    for (i, v) in a.iter_mut().enumerate() {
        *v = (i32::from(*v) + noise(seq, i as u32)).clamp(0, 65_535) as u16;
    }
    RawRecord { device_error: 0, r_count: 0, a_count: seq, misc: 0, seq, time_s: START_S + seq * 300, battery: 3000, temperature_c100: 3350, adc: a }
}

/// mg/dL (40..=500), or 0 below the range, 9999 above it, None for no number.
pub fn mgdl(v: Value) -> Option<u16> {
    match v {
        Value::Number(m) => Some(u16::from_le_bytes(m.ring_encode()) & 0x0FFF),
        Value::Below => Some(0),
        Value::Above => Some(9999),
        _ => None,
    }
}

/// The calculation's reading of record `n` after `n - 1` records of the same raw value.
pub fn steady(adc: u16, n: u32) -> Option<u16> {
    let kv = Mem(RefCell::new(HashMap::new()));
    let mut c = calc();
    let mut last = None;
    for seq in 1..=n {
        last = c.reading(&record(seq, [adc; ADC_PER_RECORD]), &kv).and_then(|o| mgdl(o.value));
    }
    last
}

/// The raw-value window searched.
pub const SEARCH_LO: u32 = 1_500;
pub const SEARCH_HI: u32 = 9_000;

/// The sequence bands: the calculation's reading of a steady raw value moves from about record 216
/// (its rescale, then its slow drift correction) to about record 1512, then holds. One table row per
/// band; the reading is taken at the band's middle record.
pub const BAND_FIRST: u32 = 216;
pub const BAND_STEP: u32 = 72;
pub const BANDS: u32 = 20;

/// Band `b`'s record to read at: before BAND_FIRST for band 0, the middle of each band after.
pub fn band_seq(b: u32) -> u32 {
    if b == 0 { BAND_FIRST - BAND_STEP / 2 } else { BAND_FIRST + (b - 1) * BAND_STEP + BAND_STEP / 2 }
}

/// The smallest raw value whose steady reading at record `n` reaches `target` (the reading rises
/// with the raw value; no number counts as under).
pub fn search(target: u16, n: u32) -> u16 {
    // The window the calculation reads as 40..400 mg/dL on these factory values (outside it the
    // reading is not monotonic: errors give no number at the extremes).
    let (mut lo, mut hi) = (SEARCH_LO, SEARCH_HI);
    while lo < hi {
        let mid = (lo + hi) / 2;
        if steady(mid as u16, n).is_some_and(|g| g >= target && g != 9999 || g == 9999) { hi = mid } else { lo = mid + 1 }
    }
    lo as u16
}

/// Every band's row, the bands in parallel.
pub fn table() -> Vec<Vec<u16>> {
    let hs: Vec<_> = (0..BANDS).map(|b| std::thread::spawn(move || (LO..=HI).map(|t| search(t, band_seq(b))).collect::<Vec<u16>>())).collect();
    hs.into_iter().map(|h| h.join().expect("a band")).collect()
}

/// The command line: `[<out.h>]`, `--check` or `--probe`.
pub fn run() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("--probe") {
        let c = calc();
        println!("has_info {} device_bytes {} refused {} warm_until {:?}", c.has_info(), c.device_bytes().is_some(), c.device_refused(), c.warm_until_s().map(|w| w.saturating_sub(START_S)));
        // How a fixed raw value reads at different session ages (drift).
        for adc in [2600u16, 2800, 3000, 4000, 8000, 12000, 16000] {
            // One run, the reading at each record (the state goes on, as on a sensor).
            let kv = Mem(RefCell::new(HashMap::new()));
            let mut c = calc();
            let mut row = Vec::new();
            for seq in 1..=4320u32 {
                let v = c.reading(&record(seq, [adc; ADC_PER_RECORD]), &kv).and_then(|o| mgdl(o.value));
                if seq % 144 == 0 || (420..=450).contains(&seq) && seq % 6 == 0 { row.push(format!("{seq}:{}", v.map_or("-".into(), |x| x.to_string()))); }
            }
            println!("adc {adc}: {}", row.join(" "));
        }
        return;
    }
    let t = table();
    if args.first().map(String::as_str) == Some("--check") {
        for (b, row) in t.iter().enumerate() {
            let n = band_seq(b as u32);
            let (mut worst, mut at, mut none) = (0i32, 0u16, 0u32);
            for (k, &a) in row.iter().enumerate() {
                let target = LO + k as u16;
                match steady(a, n) {
                    Some(g) if g != 9999 => { let d = (i32::from(g) - i32::from(target)).abs(); if d > worst { worst = d; at = target } }
                    _ => none += 1,
                }
            }
            println!("band {b:>2} (record {n:>4}): largest miss {worst} mg/dL at {at}; no number for {none} targets");
        }
        return;
    }
    let out = args.first().cloned().unwrap_or_else(|| "../../components/cgmsim/include/air_adc_table.h".into());
    let mut s = String::new();
    s.push_str("/* Generated by tools/air-adc-table (package SIM-AIR-ADC): do not edit by hand.\n");
    s.push_str(" * Per sequence band, the steady raw value per mg/dL, 40..400, that the phone's CareSens Air\n");
    s.push_str(" * calculation (cgm-caresens-air OpenCalc) turns into that target on this simulator's made-up\n");
    s.push_str(" * factory info, start info and temperature. The calculation's reading of a steady value moves\n");
    s.push_str(" * between records 216 and 1512 (its rescale and drift correction), so a row per 72 records.\n");
    s.push_str(" * TEST EQUIPMENT ONLY; not medical advice. */\n");
    s.push_str("#pragma once\n#include <stdint.h>\n\n");
    s.push_str(&format!("#define AIR_ADC_TABLE_LO {LO}\n#define AIR_ADC_TABLE_HI {HI}\n#define AIR_ADC_BAND_FIRST {BAND_FIRST}\n#define AIR_ADC_BAND_STEP {BAND_STEP}\n#define AIR_ADC_BANDS {BANDS}\n\n"));
    s.push_str("static const uint16_t air_adc_table[AIR_ADC_BANDS][AIR_ADC_TABLE_HI - AIR_ADC_TABLE_LO + 1] = {\n");
    for row in &t {
        s.push_str("    {\n");
        for chunk in row.chunks(12) {
            s.push_str("        ");
            s.push_str(&chunk.iter().map(|v| format!("{v},")).collect::<Vec<_>>().join(" "));
            s.push('\n');
        }
        s.push_str("    },\n");
    }
    s.push_str("};\n");
    std::fs::write(&out, s).expect("write the table");
    println!("wrote {out}: {} bands x {} targets", t.len(), t[0].len());
}
