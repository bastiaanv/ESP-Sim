//! Senseonics Eversense E3 transmitter adapter (`cgm-eversense`).
//!
//! TEST EQUIPMENT ONLY: the glucose readings are made up. Never let an app
//! that controls a real pump or pod read them. "Eversense" is Senseonics'
//! trademark; this is an independent tool.
//!
//! SPDX-License-Identifier: GPL-3.0-or-later

use std::sync::{Condvar, Mutex, OnceLock};
use std::thread;
use std::time::Duration;

use espsim_cgm::eversense::{
    encode_state, serial_str_len, E3Io, E3State, Eversense, E3_SERIAL_LEN,
};
#[cfg(feature = "display")]
use espsim_core::screen::SimStatus;

use crate::json_util;
use crate::store;

// The versioned state blob, and whether the E3 is the CGM the panel selected.
const E3_KEY: &str = "e3st";
const E3_ON_KEY: &str = "e3on";

const MTU_MIN: u16 = 23;
const MTU_MAX: u16 = 517;

/// The radio seam. The BLE layer hands over its send/advertise/disconnect
/// functions with `set_radio`; until then every call is a log-only no-op, so
/// this module runs (and stays testable) without a radio.
#[derive(Clone, Copy)]
pub struct RadioHooks {
    pub send: fn(&[u8]),
    pub advertise: fn(bool, &str, &[u8; 6]),
    pub disconnect: fn(),
}

enum RadioCall {
    Send(Vec<u8>),
    Advertise(bool, String, [u8; 6]),
    Disconnect,
}

static RADIO: Mutex<Option<RadioHooks>> = Mutex::new(None);
// Radio calls are queued here and dispatched after the device mutex is
// released, so no callback ever runs with `E3` held.
static OUTBOX: Mutex<Vec<RadioCall>> = Mutex::new(Vec::new());
static E3: Mutex<Option<Eversense<EspE3Io>>> = Mutex::new(None);
static THREADS: OnceLock<()> = OnceLock::new();
// Bumped whenever a device is installed; the two threads park on it while
// there is none, so a stopped E3 costs no lock traffic at all.
static INSTALLED: Mutex<u64> = Mutex::new(0);
static INSTALLED_CV: Condvar = Condvar::new();
// Writes the NimBLE callback has copied over but not yet run: framing the
// answer and saving the state belong on the service thread, not in the radio
// callback.
const WRITES_MAX: usize = 8;
static WRITES: Mutex<Vec<Vec<u8>>> = Mutex::new(Vec::new());
static WRITES_CV: Condvar = Condvar::new();

pub struct EspE3Io;

impl E3Io for EspE3Io {
    fn send(&mut self, data: &[u8]) {
        post(RadioCall::Send(data.to_vec()));
    }

    fn now(&self) -> i64 {
        json_util::now_s()
    }

    fn disconnect(&mut self) {
        post(RadioCall::Disconnect);
    }

    fn advertise(&mut self, on: bool, name: &str, addr: &[u8; 6]) {
        post(RadioCall::Advertise(on, name.to_string(), *addr));
    }

    fn log(&mut self, msg: &str) {
        log::info!("e3: {msg}");
    }

    fn save(&mut self, blob: &[u8]) {
        store::set_blob(E3_KEY, blob);
    }
}

pub fn set_radio(hooks: RadioHooks) {
    *RADIO.lock().unwrap() = Some(hooks);
    flush();
}

fn post(call: RadioCall) {
    OUTBOX.lock().unwrap().push(call);
}

fn flush() {
    let calls = std::mem::take(&mut *OUTBOX.lock().unwrap());
    if calls.is_empty() {
        return;
    }
    let hooks = *RADIO.lock().unwrap();
    for call in calls {
        match (call, hooks) {
            (RadioCall::Send(d), Some(h)) => (h.send)(&d),
            (RadioCall::Advertise(on, name, addr), Some(h)) => (h.advertise)(on, &name, &addr),
            (RadioCall::Disconnect, Some(h)) => (h.disconnect)(),
            (_, None) => {}
        }
    }
}

fn seed() -> u64 {
    let mut b = [0u8; 8];
    json_util::random_bytes(&mut b);
    u64::from_le_bytes(b)
}

fn serial_str(st: &E3State) -> &str {
    core::str::from_utf8(&st.serial[..serial_str_len(&st.serial)]).unwrap_or("")
}

// The transmitter name: "D" and the serial.
fn adv_name(st: &E3State) -> String {
    format!("D{}", serial_str(st))
}

pub fn valid_serial(s: &str) -> bool {
    (4..=E3_SERIAL_LEN).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit())
}

fn with_dev<R>(f: impl FnOnce(&mut Eversense<EspE3Io>) -> R) -> Option<R> {
    let out = {
        let mut g = E3.lock().unwrap();
        g.as_mut().map(f)
    };
    flush();
    out
}

fn save_state(st: &E3State) {
    store::set_blob(E3_KEY, &encode_state(st));
}

// Put a device in place, silencing whatever was there before it.
fn install(mut dev: Eversense<EspE3Io>) {
    {
        let mut g = E3.lock().unwrap();
        if let Some(old) = g.take() {
            if old.connected {
                post(RadioCall::Disconnect);
            }
            if old.advertising {
                post(RadioCall::Advertise(false, adv_name(&old.st), old.st.addr));
            }
        }
        dev.tick(); // the new name and address go on the air
        *g = Some(dev);
    }
    THREADS.get_or_init(spawn_threads);
    {
        let mut n = INSTALLED.lock().unwrap();
        *n += 1;
        INSTALLED_CV.notify_all();
    }
    flush();
}

// Block until a device is installed again. `seen` is the generation read
// before the caller found none, so a device that arrived in between is not
// missed and a device that never left is not waited for.
fn wait_installed(seen: u64) {
    let mut n = INSTALLED.lock().unwrap();
    while *n == seen {
        n = INSTALLED_CV.wait(n).unwrap();
    }
}

fn spawn_threads() {
    let _ = thread::Builder::new()
        .name("e3".into())
        .stack_size(8192)
        .spawn(|| loop {
            let seen = *INSTALLED.lock().unwrap();
            if !with_dev(|ev| {
                ev.tick();
                ev.poll();
            })
            .is_some()
            {
                wait_installed(seen);
                continue;
            }
            thread::sleep(Duration::from_secs(1));
        });
    let _ = thread::Builder::new()
        .name("e3svc".into())
        .stack_size(4096)
        .spawn(|| loop {
            let seen = *INSTALLED.lock().unwrap();
            // A queued write wakes the loop at once; otherwise it runs every
            // 100 ms to hand out keep-alives.
            let batch = {
                let mut q = WRITES.lock().unwrap();
                if q.is_empty() {
                    let (g, _) = WRITES_CV
                        .wait_timeout(q, Duration::from_millis(100))
                        .unwrap();
                    q = g;
                }
                std::mem::take(&mut *q)
            };
            let ran = with_dev(|ev| {
                for w in &batch {
                    ev.on_write(w);
                    ev.service();
                }
                ev.service();
            })
            .is_some();
            if !ran {
                wait_installed(seen);
            }
        });
}

/// Rebuild the device from NVS when the panel had selected the E3.
pub fn start() {
    if store::get_u8(E3_ON_KEY, 0) == 0 {
        return;
    }
    let dev = match store::get_blob(E3_KEY) {
        Some(blob) => Eversense::restore(EspE3Io, &blob, seed()),
        None => Eversense::new(EspE3Io, seed()),
    };
    let name = adv_name(&dev.st);
    log::info!("e3: transmitter {} ({name})", serial_str(&dev.st));
    install(dev);
}

pub fn is_active() -> bool {
    E3.lock().unwrap().is_some()
}

/// Take the E3 off the air; another CGM takes its place.
pub fn stop() {
    let old = E3.lock().unwrap().take();
    if let Some(old) = old {
        if old.connected {
            post(RadioCall::Disconnect);
        }
        if old.advertising {
            post(RadioCall::Advertise(false, adv_name(&old.st), old.st.addr));
        }
        flush();
    }
    store::set_u8(E3_ON_KEY, 0);
}

/// A fresh transmitter, with the serial the panel asked for when it gave one.
pub fn new_sensor(serial: Option<&str>) -> Result<(), &'static str> {
    if let Some(s) = serial {
        if !valid_serial(s) {
            return Err("a serial is 4 to 7 digits");
        }
    }
    let mut dev = Eversense::new(EspE3Io, seed());
    if let Some(s) = serial {
        dev.st.serial = [0u8; E3_SERIAL_LEN + 1];
        dev.st.serial[..s.len()].copy_from_slice(s.as_bytes());
    }
    save_state(&dev.st);
    store::set_u8(E3_ON_KEY, 1);
    log::warn!(
        "e3: new transmitter {} ({})",
        serial_str(&dev.st),
        adv_name(&dev.st)
    );
    install(dev);
    Ok(())
}

pub fn on_connect() {
    with_dev(|ev| ev.on_connect());
}

pub fn on_disconnect() {
    with_dev(|ev| ev.on_disconnect());
}

pub fn on_subscribe(on: bool) {
    with_dev(|ev| ev.on_subscribe(on));
}

/// Queue a request write from the NimBLE callback. The protocol, the answer
/// and the state save all happen on the `e3svc` thread.
pub fn push_write(data: Vec<u8>) {
    let queued = {
        let mut q = WRITES.lock().unwrap();
        if q.len() >= WRITES_MAX {
            false
        } else {
            q.push(data);
            true
        }
    };
    if queued {
        WRITES_CV.notify_one();
    } else {
        log::warn!("e3: {WRITES_MAX} writes already queued: a request was dropped");
    }
}

pub fn set_mtu(mtu: u16) {
    with_dev(|ev| ev.mtu = mtu.clamp(MTU_MIN, MTU_MAX));
}

/// The radio stack restarted: drop the link state the core still believes in.
pub fn reset_link() {
    with_dev(|ev| {
        ev.connected = false;
        ev.subscribed = false;
        ev.tx_len = 0;
        ev.mtu = MTU_MIN;
        // The radio has no advertising set any more, so claim none: the tick
        // below puts one up now instead of leaving it to the grace period.
        ev.advertising = false;
        ev.keepalive_due = false;
        ev.tick();
    });
}

pub fn set_battery(percent: u8) {
    with_dev(|ev| {
        ev.st.battery = percent.min(100);
        save_state(&ev.st);
    });
}

pub fn set_signal(percent: u8) {
    with_dev(|ev| {
        ev.st.signal = percent.min(100);
        save_state(&ev.st);
    });
}

pub fn set_signal_loss(on: bool) {
    with_dev(|ev| ev.set_signal_loss(on));
}

/// The panel's glucose: the E3 centres its readings on it.
pub fn set_glucose(glucose: u16, trend: i8) {
    with_dev(|ev| ev.set_glucose(glucose, trend));
}

/// One reading now, with a random glucose as the Dexcom path does it.
pub fn force_reading() {
    let mut b = [0u8; 2];
    json_util::random_bytes(&mut b);
    let g = 40 + (u16::from_le_bytes(b) % 361);
    log::info!("e3: forced reading {g} mg/dL");
    with_dev(|ev| ev.add_reading(g));
}

/// The status screen's CGM block while the E3 is the simulator in use. The
/// persisted CGM kind says "none" when the panel picked the E3, so the
/// display asks here when the Dexcom/Air block has nothing to show.
#[cfg(feature = "display")]
pub fn display_status(s: &mut SimStatus) -> bool {
    let g = E3.lock().unwrap();
    let Some(ev) = g.as_ref() else {
        return false;
    };
    s.name.set("E3");
    s.connected = ev.connected;
    s.code.set(serial_str(&ev.st));
    s.code_label.set("tx");
    let text = if ev.signal_loss {
        "signal loss".into()
    } else if let Some(r) = ev.st.records.last() {
        format!("{} mg/dL", r.glucose)
    } else {
        "--".into()
    };
    s.state.set(&text);
    true
}

pub fn status_json() -> Option<String> {
    let g = E3.lock().unwrap();
    let ev = g.as_ref()?;
    let st = &ev.st;
    let last = st.records.last();
    Some(format!(
        "{{\"serial\":\"{serial}\",\"name\":\"{name}\",\"connected\":{conn},\"notify\":{sub},\
         \"mtu\":{mtu},\"advertising\":{adv},\"battery\":{bat},\"signal\":{sig},\
         \"stored\":{stored},\"lastRecord\":{rec},\"lastRecordT\":{t},\"glucose\":{g},\
         \"clockOffset\":{off},\"activated\":{act},\"trend\":{trend}}}",
        serial = serial_str(st),
        name = adv_name(st),
        conn = ev.connected,
        sub = ev.subscribed,
        mtu = ev.mtu,
        adv = ev.advertising,
        bat = st.battery,
        sig = st.signal,
        stored = st.records.len(),
        rec = last.map_or(0, |r| r.rec),
        t = last.map_or(0, |r| r.t),
        g = last.map_or(0, |r| r.glucose),
        off = st.clock_offset,
        act = st.activated,
        trend = st.trend,
    ))
}
