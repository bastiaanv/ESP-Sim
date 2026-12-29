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
    use espsim_protocol::{
        parse_settings_patch, DeviceSettingsReport, SettingEntry, SettingKind, SettingSpec,
    };

    use crate::config::{
        ESPSIM_DANA_BASAL_PROFILE, ESPSIM_DANA_BASAL_RATES, ESPSIM_DANA_PAIRING_CODE,
        ESPSIM_DANA_RESERVOIR_U, ESPSIM_DANA_SERIAL,
    };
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
    type Worth = (u32, bool, bool, Option<u8>, bool, bool, u16, u8, i64);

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
            p.clock_offset_ms() / 1000,
        )
    }

    fn random_serial() -> [u8; 10] {
        let mut name = *b"SIM00000AA";
        let serial = format!("{:05}", json_util::random_u32() % 100_000);
        name[3..8].copy_from_slice(serial.as_bytes());
        for letter in &mut name[8..] {
            *letter = b'A' + (json_util::random_u32() % 26) as u8;
        }
        name
    }

    fn random_pairing_code() -> [u8; 6] {
        // From 100000, so that the passkey a phone asks for has six digits.
        let number = 100_000 + json_util::random_u32() % 900_000;
        let mut key = [0u8; 6];
        key.copy_from_slice(format!("{number:06}").as_bytes());
        key
    }

    const PROFILE_LABELS: &[&str] = &["A", "B", "C", "D"];

    pub const SETTINGS: &[SettingSpec] = &[
        SettingSpec {
            key: "serial",
            label: "Serial / BLE name",
            group: "Identity",
            kind: SettingKind::Text {
                max_len: 10,
                placeholder: "SIM00000AA",
            },
            requires_reboot: true,
            description: "Advertised BLE name (3 letters, 5 digits, 2 letters). Changing forgets Bluetooth bonds and restarts.",
        },
        SettingSpec {
            key: "pairing_code",
            label: "Pairing code",
            group: "Identity",
            kind: SettingKind::Text {
                max_len: 6,
                placeholder: "123456",
            },
            requires_reboot: true,
            description: "6-digit Bluetooth passkey. Changing forgets Bluetooth bonds and restarts.",
        },
        SettingSpec {
            key: "reservoir",
            label: "Reservoir",
            group: "State",
            kind: SettingKind::Float {
                min: 0.0,
                max: 300.0,
                step: 0.1,
                unit: "U",
            },
            requires_reboot: false,
            description: "Current reservoir level without clearing primed state.",
        },
        SettingSpec {
            key: "battery",
            label: "Battery",
            group: "State",
            kind: SettingKind::Int {
                min: 0,
                max: 100,
                step: 1,
                unit: "%",
            },
            requires_reboot: false,
            description: "Reported battery percentage.",
        },
        SettingSpec {
            key: "suspended",
            label: "Suspended",
            group: "State",
            kind: SettingKind::Bool,
            requires_reboot: false,
            description: "Pause or resume insulin delivery.",
        },
        SettingSpec {
            key: "clock_offset_min",
            label: "Clock offset",
            group: "State",
            kind: SettingKind::Int {
                min: -1440,
                max: 1440,
                step: 1,
                unit: "min",
            },
            requires_reboot: false,
            description: "Simulated pump clock offset relative to board time (negative = behind).",
        },
        SettingSpec {
            key: "max_bolus",
            label: "Max bolus",
            group: "Limits",
            kind: SettingKind::Float {
                min: 0.0,
                max: 80.0,
                step: 0.5,
                unit: "U",
            },
            requires_reboot: false,
            description: "Maximum single bolus limit.",
        },
        SettingSpec {
            key: "max_daily",
            label: "Max daily",
            group: "Limits",
            kind: SettingKind::Float {
                min: 0.0,
                max: 300.0,
                step: 1.0,
                unit: "U",
            },
            requires_reboot: false,
            description: "Maximum daily total insulin limit.",
        },
        SettingSpec {
            key: "max_basal",
            label: "Max basal",
            group: "Limits",
            kind: SettingKind::Float {
                min: 0.0,
                max: 30.0,
                step: 0.1,
                unit: "U/h",
            },
            requires_reboot: false,
            description: "Maximum hourly basal rate limit.",
        },
        SettingSpec {
            key: "basal_profile",
            label: "Active basal profile",
            group: "Basal",
            kind: SettingKind::Enum {
                options: PROFILE_LABELS,
            },
            requires_reboot: false,
            description: "Active basal schedule slot (A\u{2013}D).",
        },
        SettingSpec {
            key: "basal_rates",
            label: "Basal rates",
            group: "Basal",
            kind: SettingKind::Text {
                max_len: 160,
                placeholder: "0.50 or 24 comma-separated U/h",
            },
            requires_reboot: false,
            description: "Hourly basal rates for the active profile (1 flat rate or 24 comma-separated U/h).",
        },
    ];

    fn parse_serial(s: &str) -> Result<[u8; 10], &'static str> {
        let trimmed = s.trim();
        let bytes = trimmed.as_bytes();
        if bytes.len() != 10
            || !bytes[0..3].iter().all(|b| b.is_ascii_alphabetic())
            || !bytes[3..8].iter().all(|b| b.is_ascii_digit())
            || !bytes[8..10].iter().all(|b| b.is_ascii_alphabetic())
        {
            return Err("serial must be 3 letters, 5 digits, 2 letters (e.g. SIM00000AA)");
        }
        let mut out = [0u8; 10];
        for (dst, &src) in out.iter_mut().zip(bytes) {
            *dst = src.to_ascii_uppercase();
        }
        Ok(out)
    }

    fn parse_pairing_code(s: &str) -> Result<[u8; 6], &'static str> {
        let trimmed = s.trim();
        let bytes = trimmed.as_bytes();
        if bytes.len() != 6 || !bytes.iter().all(|b| b.is_ascii_digit()) {
            return Err("pairing_code must be 6 digits");
        }
        let mut out = [0u8; 6];
        out.copy_from_slice(bytes);
        Ok(out)
    }

    fn configured_serial() -> Option<[u8; 10]> {
        parse_serial(ESPSIM_DANA_SERIAL).ok()
    }

    fn configured_pairing_code() -> Option<[u8; 6]> {
        parse_pairing_code(ESPSIM_DANA_PAIRING_CODE).ok()
    }

    /// First-boot identity from build-time defaults, falling back to random.
    fn default_identity() -> ([u8; 10], [u8; 6]) {
        (
            configured_serial().unwrap_or_else(random_serial),
            configured_pairing_code().unwrap_or_else(random_pairing_code),
        )
    }

    /// New pump identity: always a new serial name so phones treat it as distinct.
    fn new_identity() -> ([u8; 10], [u8; 6]) {
        (
            random_serial(),
            configured_pairing_code().unwrap_or_else(random_pairing_code),
        )
    }

    fn parse_basal_rates_strict(spec: &str) -> Result<[u16; 24], &'static str> {
        let mut vals = Vec::new();
        for tok in spec.split(',') {
            let t = tok.trim();
            if t.is_empty() {
                return Err("basal_rates contains an empty entry");
            }
            let v = t
                .parse::<f64>()
                .map_err(|_| "basal_rates entries must be numbers")?;
            if !v.is_finite() || !(0.0..=30.0).contains(&v) {
                return Err("basal_rates entries must be 0 to 30 U/h");
            }
            vals.push((v * 100.0).round() as u16);
        }
        if vals.len() == 1 {
            Ok([vals[0]; 24])
        } else if vals.len() == 24 {
            let mut out = [0u16; 24];
            out.copy_from_slice(&vals);
            Ok(out)
        } else {
            Err("basal_rates must be 1 flat rate or 24 comma-separated U/h values")
        }
    }

    fn parse_basal_rates(spec: &str) -> [u16; 24] {
        parse_basal_rates_strict(spec).unwrap_or([50; 24])
    }

    fn format_basal_rates(rates: &[u16; 24]) -> String {
        if rates.iter().all(|&r| r == rates[0]) {
            format!("{:.2}", f64::from(rates[0]) / 100.0)
        } else {
            rates
                .iter()
                .map(|&r| format!("{:.2}", f64::from(r) / 100.0))
                .collect::<Vec<_>>()
                .join(",")
        }
    }

    fn fresh(name: [u8; 10], key: [u8; 6]) -> DanaPump {
        let mut pump = DanaPump::new(name, key, json_util::now_ms());
        pump.settings.timezone = (json_util::utc_offset_s() / 3600) as i8;
        pump.set_reservoir(u32::from(ESPSIM_DANA_RESERVOIR_U.min(300)) * 100);
        pump.settings.profile = ESPSIM_DANA_BASAL_PROFILE.min(3);
        let rates = parse_basal_rates(ESPSIM_DANA_BASAL_RATES);
        pump.settings.profiles = [rates; 4];
        if let Some(&max_rate) = rates.iter().max() {
            pump.settings.max_basal_cu_h = pump.settings.max_basal_cu_h.max(max_rate);
        }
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
            let (name, key) = default_identity();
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
                "clockOffsetSec": st.pump.clock_offset_ms() / 1000,
                "pumpTime": st.pump.pump_time_secs(),
                "timezone": set.timezone,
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
                "danaSetClockOffset" => {
                    let offset_ms = if let Some(min) = json_util::j_i64(&v, "minutes") {
                        if !(-1440..=1440).contains(&min) {
                            return Err("minutes is -1440 to 1440");
                        }
                        min * 60_000
                    } else if let Some(sec) = json_util::j_i64(&v, "seconds") {
                        if !(-86_400..=86_400).contains(&sec) {
                            return Err("seconds is -86400 to 86400");
                        }
                        sec * 1_000
                    } else {
                        return Err(
                            "minutes (-1440 to 1440) or seconds (-86400 to 86400) required",
                        );
                    };
                    st.pump.set_clock_offset_ms(offset_ms);
                }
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

    fn setting_value(p: &DanaPump, key: &str) -> serde_json::Value {
        let s = p.status();
        let set = &p.settings;
        let units = |cu: u32| f64::from(cu) / 100.0;
        match key {
            "serial" => serde_json::json!(text(p.name())),
            "pairing_code" => serde_json::json!(text(p.key())),
            "reservoir" => serde_json::json!(units(s.reservoir_cu)),
            "battery" => serde_json::json!(s.battery),
            "suspended" => serde_json::json!(s.suspended),
            "clock_offset_min" => serde_json::json!(p.clock_offset_ms() / 60_000),
            "max_bolus" => serde_json::json!(units(set.max_bolus_cu.into())),
            "max_daily" => serde_json::json!(units(set.max_daily_cu.into())),
            "max_basal" => serde_json::json!(units(set.max_basal_cu_h.into())),
            "basal_profile" => {
                let idx = usize::from(set.profile).min(PROFILE_LABELS.len() - 1);
                serde_json::json!(PROFILE_LABELS[idx])
            }
            "basal_rates" => {
                let idx = usize::from(set.profile).min(set.profiles.len() - 1);
                serde_json::json!(format_basal_rates(&set.profiles[idx]))
            }
            _ => serde_json::Value::Null,
        }
    }

    fn build_settings_report(p: &DanaPump, restarting: bool) -> DeviceSettingsReport {
        let settings = SETTINGS
            .iter()
            .map(|spec| SettingEntry::from_spec(spec, setting_value(p, spec.key)))
            .collect();
        DeviceSettingsReport {
            device: "dana",
            settings,
            restarting,
        }
    }

    pub fn settings_json() -> Option<String> {
        let m = DANA.get()?;
        let st = m.lock().unwrap();
        let report = build_settings_report(&st.pump, false);
        serde_json::to_string(&report).ok()
    }

    enum PendingSetting {
        Serial([u8; 10]),
        PairingCode([u8; 6]),
        Reservoir(u32),
        Battery(u8),
        Suspended(bool),
        ClockOffsetMin(i64),
        MaxBolus(u16),
        MaxDaily(u16),
        MaxBasal(u16),
        BasalProfile(u8),
        BasalRates([u16; 24]),
    }

    impl PendingSetting {
        fn order(&self) -> u8 {
            match self {
                Self::BasalProfile(_) => 0,
                Self::MaxBasal(_) => 1,
                Self::BasalRates(_) => 2,
                _ => 3,
            }
        }
    }

    fn parse_float_cu(
        val: &serde_json::Value,
        max: f64,
        err: &'static str,
    ) -> Result<u16, &'static str> {
        let u = val.as_f64().ok_or(err)?;
        if !u.is_finite() || !(0.0..=max).contains(&u) {
            return Err(err);
        }
        Ok((u * 100.0).round() as u16)
    }

    pub fn set_settings(body: &str) -> Result<String, &'static str> {
        let m = DANA.get().ok_or("the board is not a Dana-i")?;
        let patch = parse_settings_patch(body)?;
        let mut pending = Vec::with_capacity(patch.len());
        for (key, val) in patch {
            let item = match key.as_str() {
                "serial" => {
                    let s = val.as_str().ok_or("serial must be a string")?;
                    PendingSetting::Serial(parse_serial(s)?)
                }
                "pairing_code" => {
                    let s = val.as_str().ok_or("pairing_code must be a string")?;
                    PendingSetting::PairingCode(parse_pairing_code(s)?)
                }
                "reservoir" => {
                    let cu = parse_float_cu(&val, 300.0, "reservoir is 0 to 300 U")?;
                    PendingSetting::Reservoir(cu.into())
                }
                "battery" => {
                    let p = val
                        .as_i64()
                        .filter(|p| (0..=100).contains(p))
                        .ok_or("battery is 0 to 100")?;
                    PendingSetting::Battery(p as u8)
                }
                "suspended" => {
                    let on = val.as_bool().ok_or("suspended must be true or false")?;
                    PendingSetting::Suspended(on)
                }
                "clock_offset_min" => {
                    let min = val
                        .as_i64()
                        .filter(|m| (-1440..=1440).contains(m))
                        .ok_or("clock_offset_min is -1440 to 1440")?;
                    PendingSetting::ClockOffsetMin(min)
                }
                "max_bolus" => {
                    let cu = parse_float_cu(&val, 80.0, "max_bolus is 0 to 80 U")?;
                    PendingSetting::MaxBolus(cu)
                }
                "max_daily" => {
                    let cu = parse_float_cu(&val, 300.0, "max_daily is 0 to 300 U")?;
                    PendingSetting::MaxDaily(cu)
                }
                "max_basal" => {
                    let cu = parse_float_cu(&val, 30.0, "max_basal is 0 to 30 U/h")?;
                    PendingSetting::MaxBasal(cu)
                }
                "basal_profile" => {
                    let s = val.as_str().ok_or("basal_profile must be A, B, C, or D")?;
                    let idx = PROFILE_LABELS
                        .iter()
                        .position(|&opt| opt.eq_ignore_ascii_case(s.trim()))
                        .ok_or("basal_profile must be A, B, C, or D")?;
                    PendingSetting::BasalProfile(idx as u8)
                }
                "basal_rates" => {
                    let s = val.as_str().ok_or("basal_rates must be a string")?;
                    PendingSetting::BasalRates(parse_basal_rates_strict(s)?)
                }
                _ => return Err("unknown Dana setting"),
            };
            pending.push(item);
        }

        // Apply basal_profile before max_basal before basal_rates so the active
        // profile slot and max_basal floor interact predictably in batch patches.
        pending.sort_by_key(PendingSetting::order);

        let mut needs_reboot = false;
        let report = {
            let mut st = m.lock().unwrap();
            st.pump.tick(json_util::now_ms());
            for item in pending {
                match item {
                    PendingSetting::Serial(name) => {
                        if *st.pump.name() != name {
                            st.pump.set_name(name);
                            needs_reboot = true;
                        }
                    }
                    PendingSetting::PairingCode(key) => {
                        if *st.pump.key() != key {
                            st.pump.set_key(key);
                            needs_reboot = true;
                        }
                    }
                    PendingSetting::Reservoir(cu) => st.pump.set_reservoir(cu),
                    PendingSetting::Battery(p) => st.pump.set_battery(p),
                    PendingSetting::Suspended(on) => {
                        if on != st.pump.status().suspended {
                            if on {
                                st.pump.suspend();
                            } else {
                                st.pump.resume();
                            }
                        }
                    }
                    PendingSetting::ClockOffsetMin(min) => {
                        st.pump.set_clock_offset_ms(min * 60_000);
                    }
                    PendingSetting::MaxBolus(cu) => st.pump.settings.max_bolus_cu = cu,
                    PendingSetting::MaxDaily(cu) => st.pump.settings.max_daily_cu = cu,
                    PendingSetting::MaxBasal(cu) => st.pump.settings.max_basal_cu_h = cu,
                    PendingSetting::BasalProfile(idx) => st.pump.settings.profile = idx,
                    PendingSetting::BasalRates(rates) => {
                        let idx = usize::from(st.pump.settings.profile)
                            .min(st.pump.settings.profiles.len() - 1);
                        st.pump.settings.profiles[idx] = rates;
                        if let Some(&max_rate) = rates.iter().max() {
                            st.pump.settings.max_basal_cu_h =
                                st.pump.settings.max_basal_cu_h.max(max_rate);
                        }
                    }
                }
            }
            st.dirty = true;
            build_settings_report(&st.pump, needs_reboot)
        };
        flush_state(true);
        if needs_reboot {
            crate::ble::forget_half(false, "Dana-i");
            crate::http::restart_soon();
        }
        serde_json::to_string(&report).map_err(|_| "failed to serialize Dana settings")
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

    pub fn settings_json() -> Option<String> {
        None
    }

    pub fn set_settings(_body: &str) -> Result<String, &'static str> {
        Err("this build has no Dana-i")
    }
}

#[cfg(not(feature = "pump-dana"))]
pub use stub::{command, flush, set_settings, settings_json, status_json};
