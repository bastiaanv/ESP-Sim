//! Sooil Dana-i simulator adapter (`pump-dana`).
//!
//! SPDX-License-Identifier: GPL-3.0-or-later

#[cfg(feature = "pump-dana")]
mod inner {
    use std::sync::{Mutex, OnceLock};
    use std::thread;
    use std::time::Duration;

    use espsim_core::screen::SimStatus;
    use espsim_dana::DanaPump;

    use crate::json_util;
    use crate::store;

    const STATE_KEY: &str = "r_dana_v1";
    /// Records of each history that survive a restart.
    const HISTORY_SAVE: usize = 128;
    /// A change is saved after this long at the soonest, and the running
    /// totals at least this often.
    const FLUSH_MS: i64 = 10_000;
    const TICK_SAVE_MS: i64 = 60_000;
    const TICK: Duration = Duration::from_millis(100);

    pub enum DanaEv {
        Connected,
        Disconnected,
        Write(Vec<u8>),
    }

    /// What a user would mind losing to a power cut.
    type Worth = (u32, bool, bool, Option<u8>, bool, bool, u16, u8);

    struct Inner {
        pump: DanaPump,
        saved: Worth,
        saved_at_ms: i64,
        dirty: bool,
    }

    static DANA: OnceLock<Mutex<Box<Inner>>> = OnceLock::new();
    static FLUSH_MU: Mutex<()> = Mutex::new(());

    fn worth(p: &DanaPump) -> Worth {
        let s = p.status();
        (
            s.reservoir_cu / 100,
            s.suspended,
            s.primed,
            s.alarm,
            s.temp.is_some(),
            s.extended.is_some(),
            p.settings.max_bolus_cu,
            p.settings.profile,
        )
    }

    /// A new pump: its advertised name and its six-digit pairing key.
    fn new_identity() -> ([u8; 10], [u8; 6]) {
        let mut name = *b"SIM00000AA";
        let serial = format!("{:05}", json_util::random_u32() % 100_000);
        name[3..8].copy_from_slice(serial.as_bytes());
        for letter in &mut name[8..] {
            *letter = b'A' + (json_util::random_u32() % 26) as u8;
        }
        // From 100000, so that the passkey a phone asks for has six digits.
        let number = 100_000 + json_util::random_u32() % 900_000;
        let mut key = [0u8; 6];
        key.copy_from_slice(format!("{number:06}").as_bytes());
        (name, key)
    }

    fn fresh(name: [u8; 10], key: [u8; 6]) -> DanaPump {
        let mut pump = DanaPump::new(name, key, json_util::now_ms());
        pump.settings.timezone = (json_util::utc_offset_s() / 3600) as i8;
        pump
    }

    fn text(b: &[u8]) -> &str {
        std::str::from_utf8(b).unwrap_or("")
    }

    fn flush_state(force: bool) {
        let _fg = FLUSH_MU.lock().unwrap();
        let Some(m) = DANA.get() else {
            return;
        };
        let blob = {
            let mut st = m.lock().unwrap();
            let now = json_util::now_ms();
            let age = now - st.saved_at_ms;
            let changed = st.dirty || worth(&st.pump) != st.saved;
            if !(force || (changed && age >= FLUSH_MS) || !(0..TICK_SAVE_MS).contains(&age)) {
                return;
            }
            st.saved = worth(&st.pump);
            st.saved_at_ms = now;
            st.dirty = false;
            st.pump.save(HISTORY_SAVE)
        };
        if store::set_blob(STATE_KEY, &blob) {
            return;
        }
        for keep in [32usize, 0] {
            let smaller = m.lock().unwrap().pump.save(keep);
            if store::set_blob(STATE_KEY, &smaller) {
                log::warn!("dana: saved with {keep} history records (full snapshot did not fit)");
                return;
            }
        }
        log::warn!("dana: could not save the pump");
    }

    pub fn flush() {
        flush_state(true);
    }

    /// Load or make the pump and start it. Returns its name and its pairing
    /// passkey, for Bluetooth.
    #[inline(never)]
    pub fn start() -> (String, u32) {
        let restored = store::get_blob(STATE_KEY).and_then(|b| DanaPump::load(&b));
        let new = restored.is_none();
        let pump = restored.unwrap_or_else(|| {
            let (name, key) = new_identity();
            fresh(name, key)
        });
        let name = text(pump.name()).to_string();
        let passkey = text(pump.key()).parse().unwrap_or(0);
        log::warn!("dana: simulating Dana-i {name}, pairing code {passkey:06}");
        let saved = worth(&pump);
        let _ = DANA.set(Mutex::new(Box::new(Inner {
            pump,
            saved,
            saved_at_ms: json_util::now_ms(),
            dirty: new,
        })));
        if new {
            flush_state(true);
        }
        (name, passkey)
    }

    pub fn spawn_task() {
        let _ = thread::Builder::new()
            .name("dana".into())
            .stack_size(8192)
            .spawn(|| loop {
                let ev = crate::ble::dana_next_event(TICK);
                let Some(m) = DANA.get() else {
                    continue;
                };
                let out = {
                    let mut st = m.lock().unwrap();
                    let now = json_util::now_ms();
                    match ev {
                        Some(DanaEv::Connected) => {
                            log::info!("dana: phone connected");
                            st.pump.connect();
                        }
                        Some(DanaEv::Disconnected) => {
                            log::info!("dana: phone disconnected");
                            st.pump.disconnect();
                            st.dirty = true;
                        }
                        Some(DanaEv::Write(data)) => st.pump.receive(&data, now),
                        None => {}
                    }
                    st.pump.tick(now);
                    std::iter::from_fn(|| st.pump.pop_notification()).collect::<Vec<_>>()
                };
                // Sent without the lock: a history is many notifications.
                for chunk in out {
                    crate::ble::dana_notify(&chunk);
                }
                flush_state(false);
            });
    }

    pub fn status_json() -> Option<String> {
        let m = DANA.get()?;
        let st = m.lock().unwrap();
        let s = st.pump.status();
        let set = &st.pump.settings;
        let units = |cu: u32| f64::from(cu) / 100.0;
        let now = json_util::now_ms();
        Some(
            serde_json::json!({
                "name": text(st.pump.name()),
                "pairingCode": text(st.pump.key()),
                "reservoir": units(s.reservoir_cu),
                "battery": s.battery,
                "basal": units(s.basal_cu_h.into()),
                "tempPercent": s.temp.map(|t| t.percent),
                "tempMinutesLeft": s.temp.map(|t| (t.end_ms - now).max(0) / 60_000),
                "extended": s.extended.map(|e| units(e.amount_cu.into())),
                "extendedGiven": s.extended.map(|e| units(e.delivered_cu.into())),
                "bolus": s.bolus.map(|b| units(b.0.into())),
                "bolusGiven": s.bolus.map(|b| units(b.1.into())),
                "dailyTotal": units(s.daily_cu),
                "maxDaily": units(set.max_daily_cu.into()),
                "maxBolus": units(set.max_bolus_cu.into()),
                "maxBasal": units(set.max_basal_cu_h.into()),
                "suspended": s.suspended,
                "primed": s.primed,
                "profile": set.profile,
                "dailyMaxReached": s.daily_max_reached,
                "alarm": s.alarm,
                "connected": crate::ble::dana_connected(),
            })
            .to_string(),
        )
    }

    /// Insulin in units from a command, as hundredths.
    fn amount(
        v: &serde_json::Value,
        key: &str,
        max: f64,
        err: &'static str,
    ) -> Result<u16, &'static str> {
        let u = json_util::j_f64(v, key).ok_or(err)?;
        if !(0.0..=max).contains(&u) {
            return Err(err);
        }
        Ok((u * 100.0).round() as u16)
    }

    /// The things done on a real pump's own buttons, and by the pump itself.
    pub fn command(body: &str) -> Result<String, &'static str> {
        let m = DANA.get().ok_or("the board is not a Dana-i")?;
        let v = json_util::parse_json_obj(body).ok_or("bad json")?;
        let cmd = json_util::j_str(&v, "command").ok_or("want {\"command\": ...}")?;
        let mut do_restart = false;
        let mut do_disconnect = false;
        let mut do_forget_bonds = false;
        {
            let mut st = m.lock().unwrap();
            st.pump.tick(json_util::now_ms());
            match cmd {
                "danaSuspend" => match json_util::j_bool(&v, "on") {
                    Some(true) => st.pump.suspend(),
                    Some(false) => st.pump.resume(),
                    None => return Err("on is true or false"),
                },
                "danaRefill" => {
                    let cu = amount(&v, "units", 300.0, "units is 0 to 300")?;
                    st.pump.refill(cu);
                }
                "danaPrime" => {
                    let cu = amount(&v, "units", 20.0, "units is 0 to 20")?;
                    match json_util::j_bool(&v, "cannula") {
                        Some(true) => st.pump.prime_cannula(cu),
                        _ => st.pump.prime_tube(cu),
                    }
                }
                "danaSetReservoir" => {
                    let cu = amount(&v, "units", 300.0, "units is 0 to 300")?;
                    st.pump.set_reservoir(cu.into());
                }
                "danaSetBattery" => {
                    let p = json_util::j_i64(&v, "percent")
                        .filter(|p| (0..=100).contains(p))
                        .ok_or("percent is 0 to 100")?;
                    st.pump.set_battery(p as u8);
                }
                "danaAlarm" => {
                    let code = json_util::j_i64(&v, "code")
                        .filter(|c| (1..=255).contains(c))
                        .ok_or("code is 1 to 255")?;
                    st.pump.raise_alarm(code as u8);
                }
                "danaClearAlarm" => st.pump.clear_alarm(),
                "danaSetLimits" => {
                    let bolus = amount(&v, "maxBolus", 80.0, "maxBolus is 0 to 80")?;
                    let daily = amount(&v, "maxDaily", 300.0, "maxDaily is 0 to 300")?;
                    let basal = amount(&v, "maxBasal", 30.0, "maxBasal is 0 to 30")?;
                    let s = &mut st.pump.settings;
                    s.max_bolus_cu = bolus;
                    s.max_daily_cu = daily;
                    s.max_basal_cu_h = basal;
                }
                // A new name and pairing code, or the same pump as new.
                "danaNewPump" | "danaReset" => {
                    let (name, key) = if cmd == "danaReset" {
                        (*st.pump.name(), *st.pump.key())
                    } else {
                        new_identity()
                    };
                    st.pump = fresh(name, key);
                    // Bluetooth takes the name and code when it starts.
                    if cmd == "danaNewPump" {
                        do_forget_bonds = true;
                        do_restart = true;
                    } else {
                        do_disconnect = true;
                    }
                }
                "danaForgetBonds" => {
                    do_disconnect = true;
                    do_forget_bonds = true;
                }
                _ => return Err("unknown Dana command"),
            }
            st.dirty = true;
        }
        flush_state(true);
        if do_forget_bonds {
            crate::ble::forget_half(false, "Dana-i");
        }
        if do_disconnect {
            crate::ble::dana_disconnect();
        }
        if do_restart {
            crate::http::restart_soon();
        }
        status_json().ok_or("failed to serialize Dana status")
    }

    pub fn display_status(s: &mut SimStatus) {
        let Some(m) = DANA.get() else {
            return;
        };
        let st = m.lock().unwrap();
        let p = st.pump.status();
        s.name.set("Dana-i");
        s.connected = crate::ble::dana_connected();
        if !s.connected {
            s.code.set(text(st.pump.key()));
            s.code_label.set("pin");
        }
        let state = if p.alarm.is_some() {
            "alarm".into()
        } else if p.suspended {
            "suspended".into()
        } else if !p.primed {
            "not primed".into()
        } else {
            let h = p.reservoir_cu;
            format!("{}.{:02}U left", h / 100, h % 100)
        };
        s.state.set(&state);
    }
}

#[cfg(feature = "pump-dana")]
pub use inner::*;

#[cfg(not(feature = "pump-dana"))]
mod stub {
    pub fn flush() {}

    pub fn status_json() -> Option<String> {
        None
    }

    pub fn command(_body: &str) -> Result<String, &'static str> {
        Err("this build has no Dana-i")
    }
}

#[cfg(not(feature = "pump-dana"))]
pub use stub::{command, flush, status_json};
