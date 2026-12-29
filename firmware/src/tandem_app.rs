//! Tandem Mobi simulator adapter (`pump-tandem`).
//!
//! SPDX-License-Identifier: GPL-3.0-or-later

#[cfg(feature = "pump-tandem")]
mod inner {
    use std::sync::{Mutex, OnceLock};
    use std::thread;
    use std::time::{Duration, Instant};

    use espsim_core::screen::SimStatus;
    use espsim_protocol::{
        parse_settings_patch, DeviceSettingsReport, SettingEntry, SettingKind, SettingSpec,
    };
    use espsim_tandem::{
        TandemIo, TandemPump, TandemState, TdChr, TdNote, TdPairingState, TD_HISTORY_SAVED,
    };

    use crate::config::ESPSIM_TANDEM_HISTORY;
    use crate::json_util;
    use crate::store;

    static TANDEM: OnceLock<Mutex<Box<TandemPump>>> = OnceLock::new();

    const STATE_KEY: &str = "r_tandem_v1";

    pub enum TandemEv {
        Connected { mtu: u16 },
        Disconnected,
        Mtu { mtu: u16 },
        Subscribe { chr: TdChr, on: bool },
        Write { chr: TdChr, data: Vec<u8> },
    }

    struct EspTandemIo;

    impl TandemIo for EspTandemIo {
        fn now_ms(&self) -> i64 {
            json_util::now_ms()
        }

        fn utc_offset_s(&self) -> i32 {
            json_util::utc_offset_s()
        }

        fn random(&mut self, out: &mut [u8]) {
            json_util::random_bytes(out);
        }

        fn notify(&mut self, chr: TdChr, data: &[u8]) {
            crate::ble::tandem_notify(chr, data);
        }

        fn disconnect(&mut self) {
            crate::ble::tandem_disconnect();
        }

        fn save(&mut self, state: &TandemState) {
            save_state(state);
        }

        fn log(&mut self, msg: &str) {
            log::info!("tandem: {msg}");
        }
    }

    fn save_state(st: &TandemState) {
        let bytes = unsafe {
            std::slice::from_raw_parts(
                st as *const TandemState as *const u8,
                std::mem::size_of::<TandemState>(),
            )
        };
        store::set_blob(STATE_KEY, bytes);
    }

    #[inline(never)]
    fn load_state() -> Option<Box<TandemState>> {
        let bytes = store::get_blob(STATE_KEY)?;
        if bytes.len() != std::mem::size_of::<TandemState>() {
            return None;
        }
        let mut st = TandemState::default_boxed();
        unsafe {
            std::ptr::copy_nonoverlapping(
                bytes.as_ptr(),
                &mut *st as *mut TandemState as *mut u8,
                std::mem::size_of::<TandemState>(),
            );
        }
        st.is_valid().then_some(st)
    }

    #[inline(never)]
    fn build_pump(st: &TandemState, io: &mut EspTandemIo) -> Box<TandemPump> {
        let mut p = TandemPump::new_boxed(st, io);
        if ESPSIM_TANDEM_HISTORY >= TD_HISTORY_SAVED {
            p.set_history_ring(ESPSIM_TANDEM_HISTORY);
        }
        p
    }

    #[inline(never)]
    pub fn start() -> String {
        let mut io = EspTandemIo;
        let st = load_state().unwrap_or_else(|| {
            let s = TandemState::fresh_boxed(&mut io);
            save_state(&s);
            log::info!("tandem: new Tandem pump");
            s
        });
        let pump = build_pump(&st, &mut io);
        let mut name_buf = [0u8; 24];
        let n = pump.st.advertised_name(&mut name_buf);
        let name = core::str::from_utf8(&name_buf[..n])
            .unwrap_or("Tandem Mobi")
            .to_string();
        log::warn!(
            "tandem: simulating {name}, serial {}, pairing code {}{}",
            pump.st.serial_str(),
            pump.st.pairing_code_str(),
            if pump.st.paired { " (paired)" } else { "" }
        );
        let _ = TANDEM.set(Mutex::new(pump));
        name
    }

    pub fn advertise_and_spawn() {
        advertise();
        let _ = thread::Builder::new()
            .name("tandem".into())
            .stack_size(12288)
            .spawn(|| {
                let mut last_tick = Instant::now();
                loop {
                    let wait = Duration::from_secs(1).saturating_sub(last_tick.elapsed());
                    if let Some(ev) = crate::ble::tandem_next_event(wait) {
                        if let Some(m) = TANDEM.get() {
                            let mut p = m.lock().unwrap();
                            let mut io = EspTandemIo;
                            match ev {
                                TandemEv::Connected { mtu } => {
                                    if !p.on_connect(mtu) {
                                        log::warn!("tandem: not accepting connections; dropping");
                                        crate::ble::tandem_disconnect();
                                    }
                                }
                                TandemEv::Disconnected => p.on_disconnect(),
                                TandemEv::Mtu { mtu } => p.on_mtu(mtu),
                                TandemEv::Subscribe { chr, on } => p.on_subscribe(chr, on),
                                TandemEv::Write { chr, data } => p.on_write(&mut io, chr, &data),
                            }
                        }
                    }
                    if last_tick.elapsed() >= Duration::from_secs(1) {
                        last_tick = Instant::now();
                        if let Some(m) = TANDEM.get() {
                            let mut io = EspTandemIo;
                            m.lock().unwrap().tick(&mut io);
                        }
                    }
                }
            });
    }

    fn advertise() {
        if let Some(m) = TANDEM.get() {
            let p = m.lock().unwrap();
            let mut name_buf = [0u8; 24];
            let n = p.st.advertised_name(&mut name_buf);
            let name = core::str::from_utf8(&name_buf[..n]).unwrap_or("Tandem Mobi");
            let state =
                TdPairingState::from_u8(p.st.pairing_state).unwrap_or(TdPairingState::PairStep1);
            crate::ble::tandem_advertise(state, name);
        }
    }

    pub fn active() -> bool {
        TANDEM.get().is_some()
    }

    pub fn status_json() -> Option<String> {
        let m = TANDEM.get()?;
        let io = EspTandemIo;
        let mut buf = [0u8; 1024];
        let n = m.lock().unwrap().status_json(&io, &mut buf);
        (n > 0)
            .then(|| core::str::from_utf8(&buf[..n]).ok().map(String::from))
            .flatten()
    }

    const PAIRING_STATES: &[&str] = &[
        "not_discoverable",
        "discoverable",
        "pair_step_1",
        "pair_step_2",
    ];

    pub const SETTINGS: &[SettingSpec] = &[
        SettingSpec {
            key: "pairing_code",
            label: "Pairing code",
            group: "Pairing",
            kind: SettingKind::Text {
                max_len: 6,
                placeholder: "123456",
            },
            requires_reboot: false,
            description: "6-digit Tandem pairing code.",
        },
        SettingSpec {
            key: "pairing_state",
            label: "Pairing state",
            group: "Pairing",
            kind: SettingKind::Enum {
                options: PAIRING_STATES,
            },
            requires_reboot: false,
            description: "BLE advertising and pairing discovery state.",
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
            description: "Current cartridge insulin level.",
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
            key: "basal_cycle",
            label: "Basal cycle",
            group: "State",
            kind: SettingKind::Bool,
            requires_reboot: false,
            description: "Enable automatic 5-minute basal delivery cycle.",
        },
    ];

    fn build_settings_report(p: &TandemPump) -> DeviceSettingsReport {
        let code = p.st.pairing_code_str().to_string();
        let state_idx = usize::from(p.st.pairing_state).min(PAIRING_STATES.len() - 1);
        let reservoir = (p.st.reservoir * 100.0).round() / 100.0;
        let settings = SETTINGS
            .iter()
            .map(|spec| {
                let val = match spec.key {
                    "pairing_code" => serde_json::json!(code),
                    "pairing_state" => serde_json::json!(PAIRING_STATES[state_idx]),
                    "reservoir" => serde_json::json!(reservoir),
                    "battery" => serde_json::json!(p.st.battery),
                    "basal_cycle" => serde_json::json!(p.st.basal_cycle),
                    _ => serde_json::Value::Null,
                };
                SettingEntry::from_spec(spec, val)
            })
            .collect();
        DeviceSettingsReport {
            device: "tandem",
            settings,
            restarting: false,
        }
    }

    pub fn settings_json() -> Option<String> {
        let m = TANDEM.get()?;
        let p = m.lock().unwrap();
        serde_json::to_string(&build_settings_report(&p)).ok()
    }

    enum PendingSetting {
        PairingCode(String),
        PairingState(TdPairingState),
        Reservoir(f64),
        Battery(i32),
        BasalCycle(bool),
    }

    pub fn set_settings(body: &str) -> Result<String, &'static str> {
        let m = TANDEM.get().ok_or("the board is not a Tandem pump")?;
        let patch = parse_settings_patch(body)?;
        let mut pending = Vec::with_capacity(patch.len());
        for (key, val) in patch {
            let item = match key.as_str() {
                "pairing_code" => {
                    let s = val.as_str().ok_or("pairing_code must be 6 digits")?;
                    let trimmed = s.trim();
                    if trimmed.len() != 6 || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
                        return Err("pairing_code must be 6 digits");
                    }
                    PendingSetting::PairingCode(trimmed.to_string())
                }
                "pairing_state" => {
                    let s = val
                        .as_str()
                        .ok_or("pairing_state must be a valid state name")?;
                    let idx = PAIRING_STATES
                        .iter()
                        .position(|&opt| opt.eq_ignore_ascii_case(s.trim()))
                        .ok_or(
                            "pairing_state must be not_discoverable, discoverable, pair_step_1, or pair_step_2",
                        )?;
                    let st = TdPairingState::from_u8(idx as u8).ok_or("invalid pairing_state")?;
                    PendingSetting::PairingState(st)
                }
                "reservoir" => {
                    let u = val.as_f64().ok_or("reservoir is 0 to 300 U")?;
                    if !u.is_finite() || !(0.0..=300.0).contains(&u) {
                        return Err("reservoir is 0 to 300 U");
                    }
                    PendingSetting::Reservoir(u)
                }
                "battery" => {
                    let pct = val
                        .as_i64()
                        .filter(|p| (0..=100).contains(p))
                        .ok_or("battery is 0 to 100")?;
                    PendingSetting::Battery(pct as i32)
                }
                "basal_cycle" => {
                    let on = val.as_bool().ok_or("basal_cycle must be true or false")?;
                    PendingSetting::BasalCycle(on)
                }
                _ => return Err("unknown Tandem setting"),
            };
            pending.push(item);
        }

        let mut io = EspTandemIo;
        let mut readvertise = false;
        let report = {
            let mut p = m.lock().unwrap();
            for item in pending {
                match item {
                    PendingSetting::PairingCode(code) => {
                        if !p.set_pairing_code(&mut io, &code) {
                            return Err("pairing_code must be 6 digits");
                        }
                    }
                    PendingSetting::PairingState(st) => {
                        if p.st.pairing_state != st as u8 {
                            p.set_pairing_state(&mut io, st);
                            readvertise = true;
                        }
                    }
                    PendingSetting::Reservoir(u) => p.set_reservoir(u),
                    PendingSetting::Battery(pct) => p.set_battery(pct),
                    PendingSetting::BasalCycle(on) => p.set_basal_cycle(&mut io, on),
                }
            }
            build_settings_report(&p)
        };
        if readvertise {
            advertise();
        }
        serde_json::to_string(&report).map_err(|_| "failed to serialize Tandem settings")
    }

    pub fn command(body: &str) -> Result<String, &'static str> {
        let m = TANDEM.get().ok_or("the board is not a Tandem pump")?;
        let v = json_util::parse_json_obj(body).ok_or("bad json")?;
        let cmd = json_util::j_str(&v, "command").ok_or("want {\"command\": ...}")?;
        let mut io = EspTandemIo;
        let mut readvertise = false;

        match cmd {
            "tandemPairingCode" => {
                let code = json_util::j_str(&v, "code").ok_or("code is six digits")?;
                if !m.lock().unwrap().set_pairing_code(&mut io, code) {
                    return Err("code is six digits");
                }
            }
            "tandemPairingState" => {
                let st = json_util::j_i64(&v, "state")
                    .and_then(|x| u8::try_from(x).ok())
                    .and_then(TdPairingState::from_u8)
                    .ok_or("state is 0 (not discoverable), 1 (discoverable), 2 or 3 (pairing)")?;
                m.lock().unwrap().set_pairing_state(&mut io, st);
                readvertise = true;
            }
            "tandemForget" => {
                m.lock().unwrap().forget_pairing(&mut io);
            }
            "tandemNew" => {
                {
                    let mut p = m.lock().unwrap();
                    if p.connected {
                        crate::ble::tandem_disconnect();
                        p.on_disconnect();
                    }
                    let st = TandemState::fresh_boxed(&mut io);
                    *p = build_pump(&st, &mut io);
                    save_state(&p.st);
                }
                readvertise = true;
                log::info!("tandem: new Tandem pump");
            }
            "tandemReservoir" => {
                let u = json_util::j_f64(&v, "units").ok_or("units is 0 to 300")?;
                if !(0.0..=300.0).contains(&u) {
                    return Err("units is 0 to 300");
                }
                m.lock().unwrap().set_reservoir(u);
            }
            "tandemBattery" => {
                let pct = json_util::j_i64(&v, "percent").ok_or("percent is 0 to 100")?;
                if !(0..=100).contains(&pct) {
                    return Err("percent is 0 to 100");
                }
                m.lock().unwrap().set_battery(pct as i32);
            }
            "tandemBasalCycle" => {
                let on = json_util::j_bool(&v, "on").ok_or("on is true or false")?;
                m.lock().unwrap().set_basal_cycle(&mut io, on);
            }
            "tandemRaise" => {
                let cat = json_util::j_i64(&v, "category")
                    .and_then(|x| u8::try_from(x).ok())
                    .and_then(TdNote::from_u8)
                    .filter(|&n| n != TdNote::None)
                    .ok_or("category is 1..5")?;
                let bit = json_util::j_i64(&v, "bit").ok_or("bit is 0 to 63")?;
                if !(0..=63).contains(&bit) {
                    return Err("bit is 0 to 63");
                }
                let fault = json_util::j_i64(&v, "fault").unwrap_or(0) as u32;
                if !m.lock().unwrap().raise(&mut io, cat, bit as u8, fault) {
                    return Err("already showing or alert slots full");
                }
            }
            "tandemCartridgeInsert" => {
                let u = json_util::j_f64(&v, "units").ok_or("missing units")?;
                if !m.lock().unwrap().cartridge_insert(u) {
                    return Err("the pump is not waiting for a cartridge");
                }
            }
            "tandemFillButton" => {
                let down = json_util::j_bool(&v, "down").ok_or("down is true or false")?;
                if !m.lock().unwrap().fill_tubing_button(&mut io, down) {
                    return Err("the pump is not filling its tubing");
                }
            }
            _ => return Err("unknown Tandem command"),
        }
        if readvertise {
            advertise();
        }
        status_json().ok_or("failed to serialize Tandem status")
    }

    pub fn display_status(s: &mut SimStatus) {
        let Some(m) = TANDEM.get() else {
            return;
        };
        let (connected, auth, suspended, reservoir, showing_code, code, alarm) = {
            let p = m.lock().unwrap();
            let mut alarm = false;
            for i in 0..usize::from(p.st.n_alerts) {
                let cat = p.st.alerts[i].category;
                if cat == TdNote::Alarm as u8 || cat == TdNote::Malfunction as u8 {
                    alarm = true;
                }
            }
            (
                p.connected,
                p.authenticated,
                p.st.suspended,
                p.st.reservoir,
                p.st.pairing_state >= TdPairingState::PairStep1 as u8,
                p.st.pairing_code_str().to_string(),
                alarm,
            )
        };
        s.name.set("Mobi");
        s.connected = connected;
        if showing_code {
            s.code.set(&code);
            s.code_label.set("pin");
        }
        let text = if connected && !auth {
            "pairing".into()
        } else if alarm {
            "alarm".into()
        } else if suspended {
            "suspended".into()
        } else {
            format!("{reservoir:.2}U left")
        };
        s.state.set(&text);
    }
}

#[cfg(feature = "pump-tandem")]
pub use inner::*;

#[cfg(not(feature = "pump-tandem"))]
pub fn active() -> bool {
    false
}
#[cfg(not(feature = "pump-tandem"))]
pub fn status_json() -> Option<String> {
    None
}
#[cfg(not(feature = "pump-tandem"))]
pub fn command(_body: &str) -> Result<String, &'static str> {
    Err("Tandem is not compiled into this firmware")
}
#[cfg(not(feature = "pump-tandem"))]
pub fn settings_json() -> Option<String> {
    None
}
#[cfg(not(feature = "pump-tandem"))]
pub fn set_settings(_body: &str) -> Result<String, &'static str> {
    Err("Tandem is not compiled into this firmware")
}
