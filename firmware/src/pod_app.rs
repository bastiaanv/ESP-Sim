//! Omnipod DASH / Omnipod 5 simulator adapter (`pump-dash` / `pump-o5`).
//!
//! SPDX-License-Identifier: GPL-3.0-or-later

#[cfg(feature = "pump-dash")]
mod inner {
    use std::sync::{Mutex, OnceLock};
    use std::thread;

    use espsim_core::screen::SimStatus;
    use espsim_dashpod::{
        dash_pod_panel_command, dash_pod_run, dash_pod_set_active_time, dash_pod_set_alerts,
        dash_pod_set_fault, dash_pod_set_reservoir, dash_pod_set_type, dash_pod_status_json,
        dash_state_fresh, dash_state_valid, DashAdv, DashCrash, DashEv, DashIo, DashPanelIo,
        DashPodType, DashShared, DashState, DashStateLock, DASH_PROGRESS_ACTIVATION_TIME_EXCEEDED,
        DASH_PROGRESS_FAULT, DASH_PROGRESS_INACTIVE, DASH_PROGRESS_INSERTING_CANNULA,
        DASH_PROGRESS_PAIRING_COMPLETED, DASH_PROGRESS_PRIMING_COMPLETED,
    };
    use espsim_protocol::{
        parse_settings_patch, DeviceSettingsReport, SettingEntry, SettingKind, SettingSpec,
    };

    use crate::json_util;
    use crate::store;

    struct PodLock(Mutex<Box<DashShared>>);

    impl DashStateLock for PodLock {
        fn with_state<R>(&self, f: impl FnOnce(&mut DashShared) -> R) -> R {
            let mut g = self.0.lock().unwrap();
            f(&mut g)
        }
    }

    static POD: OnceLock<PodLock> = OnceLock::new();

    const STATE_KEY: &str = "r_pod_v1";

    fn save_state_to_nvs(st: &DashState) {
        let mut buf = Vec::with_capacity(192);
        buf.extend_from_slice(&st.magic.to_le_bytes());
        buf.extend_from_slice(&st.version.to_le_bytes());
        buf.push(st.pod_type);
        buf.push(u8::from(st.o5_has_pdm_id));
        buf.extend_from_slice(&st.o5_pdm_id);
        buf.extend_from_slice(&st.o5_key);
        buf.push(u8::from(st.paired));
        buf.extend_from_slice(&st.ltk);
        buf.extend_from_slice(&st.eap_aka_seq.to_le_bytes());
        buf.push(u8::from(st.has_id));
        buf.extend_from_slice(&st.id);
        buf.push(st.msg_seq);
        buf.push(st.cmd_seq);
        buf.extend_from_slice(&st.nonce_seq.to_le_bytes());
        buf.push(st.last_prog_seq);
        buf.push(u8::from(st.has_session));
        buf.extend_from_slice(&st.nonce_prefix);
        buf.extend_from_slice(&st.ck);
        buf.push(st.progress as u8);
        buf.extend_from_slice(&st.activation_ms.to_le_bytes());
        buf.extend_from_slice(&st.reservoir.to_le_bytes());
        buf.push(st.alerts);
        buf.push(st.fault);
        buf.extend_from_slice(&st.fault_time.to_le_bytes());
        buf.extend_from_slice(&st.delivered.to_le_bytes());
        for t in &st.trigger_times {
            buf.extend_from_slice(&t.to_le_bytes());
        }
        buf.extend_from_slice(&st.bolus_end_ms.to_le_bytes());
        buf.extend_from_slice(&st.temp_basal_end_ms.to_le_bytes());
        buf.push(u8::from(st.extended_bolus_active));
        buf.push(u8::from(st.basal_active));
        buf.extend_from_slice(&st.saved_ms.to_le_bytes());
        store::set_blob(STATE_KEY, &buf);
    }

    fn load_state_from_nvs() -> Option<DashState> {
        let b = store::get_blob(STATE_KEY)?;
        let mut i = 0usize;
        let rd_u8 = |b: &[u8], i: &mut usize| -> Option<u8> {
            let v = *b.get(*i)?;
            *i += 1;
            Some(v)
        };
        let rd_u16 = |b: &[u8], i: &mut usize| -> Option<u16> {
            let s = b.get(*i..*i + 2)?;
            *i += 2;
            Some(u16::from_le_bytes([s[0], s[1]]))
        };
        let rd_u32 = |b: &[u8], i: &mut usize| -> Option<u32> {
            let s = b.get(*i..*i + 4)?;
            *i += 4;
            Some(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
        };
        let rd_u64 = |b: &[u8], i: &mut usize| -> Option<u64> {
            let s = b.get(*i..*i + 8)?;
            *i += 8;
            Some(u64::from_le_bytes([
                s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7],
            ]))
        };
        let rd_arr = |b: &[u8], i: &mut usize, dst: &mut [u8]| -> Option<()> {
            let s = b.get(*i..*i + dst.len())?;
            dst.copy_from_slice(s);
            *i += dst.len();
            Some(())
        };

        let mut st = DashState::default();
        st.magic = rd_u32(&b, &mut i)?;
        st.version = rd_u32(&b, &mut i)?;
        st.pod_type = rd_u8(&b, &mut i)?;
        st.o5_has_pdm_id = rd_u8(&b, &mut i)? != 0;
        rd_arr(&b, &mut i, &mut st.o5_pdm_id)?;
        rd_arr(&b, &mut i, &mut st.o5_key)?;
        st.paired = rd_u8(&b, &mut i)? != 0;
        rd_arr(&b, &mut i, &mut st.ltk)?;
        st.eap_aka_seq = rd_u64(&b, &mut i)?;
        st.has_id = rd_u8(&b, &mut i)? != 0;
        rd_arr(&b, &mut i, &mut st.id)?;
        st.msg_seq = rd_u8(&b, &mut i)?;
        st.cmd_seq = rd_u8(&b, &mut i)?;
        st.nonce_seq = rd_u64(&b, &mut i)?;
        st.last_prog_seq = rd_u8(&b, &mut i)?;
        st.has_session = rd_u8(&b, &mut i)? != 0;
        rd_arr(&b, &mut i, &mut st.nonce_prefix)?;
        rd_arr(&b, &mut i, &mut st.ck)?;
        st.progress = rd_u8(&b, &mut i)? as i8;
        st.activation_ms = rd_u64(&b, &mut i)? as i64;
        st.reservoir = rd_u16(&b, &mut i)?;
        st.alerts = rd_u8(&b, &mut i)?;
        st.fault = rd_u8(&b, &mut i)?;
        st.fault_time = rd_u16(&b, &mut i)?;
        st.delivered = rd_u16(&b, &mut i)?;
        for t in &mut st.trigger_times {
            *t = rd_u16(&b, &mut i)?;
        }
        st.bolus_end_ms = rd_u64(&b, &mut i)? as i64;
        st.temp_basal_end_ms = rd_u64(&b, &mut i)? as i64;
        st.extended_bolus_active = rd_u8(&b, &mut i)? != 0;
        st.basal_active = rd_u8(&b, &mut i)? != 0;
        st.saved_ms = rd_u64(&b, &mut i)? as i64;
        dash_state_valid(&st).then_some(st)
    }

    struct EspDashIo;

    impl DashPanelIo for EspDashIo {
        fn now_ms(&self) -> i64 {
            json_util::now_ms()
        }

        fn save(&mut self, st: &DashState) {
            save_state_to_nvs(st);
        }

        fn advertise(&mut self, adv: &DashAdv) {
            crate::ble::pod_advertise(adv);
        }

        fn disconnect(&mut self) {
            crate::ble::pod_disconnect();
        }

        fn random(&mut self, out: &mut [u8]) {
            json_util::random_bytes(out);
        }

        fn log(&mut self, level: char, msg: &str) {
            match level {
                'E' => log::error!("pod: {msg}"),
                'W' => log::warn!("pod: {msg}"),
                _ => log::info!("pod: {msg}"),
            }
        }

        fn utc_offset_secs(&self) -> i32 {
            json_util::utc_offset_s()
        }
    }

    impl DashIo for EspDashIo {
        fn next_event(&mut self, timeout_ms: u32) -> Option<DashEv> {
            crate::ble::pod_next_event(timeout_ms)
        }

        fn notify_cmd(&mut self, data: &[u8]) {
            crate::ble::pod_notify_cmd(data);
        }

        fn notify_data(&mut self, data: &[u8]) {
            crate::ble::pod_notify_data(data);
        }

        fn crash(&mut self) {
            log::warn!("pod: rebooting, as the control panel asked");
            crate::http::restart_soon();
        }
    }

    #[inline(never)]
    pub fn saved_timestamp_s() -> Option<i64> {
        load_state_from_nvs().map(|s| s.saved_ms / 1000)
    }

    #[inline(never)]
    pub fn start() {
        let restored = load_state_from_nvs();
        let mut rng = |buf: &mut [u8]| json_util::random_bytes(buf);
        let shared = Box::new(DashShared::new(
            restored.as_ref(),
            json_util::now_ms(),
            &mut rng,
        ));
        if restored.is_some() {
            log::info!(
                "pod: restored {} pod (paired={}, progress={}, reservoir={:.2} U)",
                if shared.st.pod_type == DashPodType::O5 as u8 {
                    "Omnipod 5"
                } else {
                    "DASH"
                },
                shared.st.paired,
                shared.st.progress,
                f64::from(shared.st.reservoir) * 0.05
            );
        } else {
            log::info!("pod: new DASH pod (unpaired, 150 U)");
            save_state_to_nvs(&shared.st);
        }
        let _ = POD.set(PodLock(Mutex::new(shared)));
    }

    pub fn spawn_task() {
        if POD.get().is_none() {
            return;
        }
        let _ = thread::Builder::new()
            .name("pod".into())
            .stack_size(12288)
            .spawn(|| {
                if let Some(pod) = POD.get() {
                    let mut io = EspDashIo;
                    dash_pod_run(pod, &mut io);
                }
            });
    }

    pub fn active() -> bool {
        POD.get().is_some()
    }

    pub fn status_json() -> Option<String> {
        let pod = POD.get()?;
        let io = EspDashIo;
        Some(dash_pod_status_json(pod, &io))
    }

    const CRASH_OPTIONS: &[&str] = &["none", "before", "after"];

    pub const SETTINGS: &[SettingSpec] = &[
        SettingSpec {
            key: "reservoir",
            label: "Reservoir",
            group: "State",
            kind: SettingKind::Float {
                min: 0.0,
                max: 200.0,
                step: 0.05,
                unit: "U",
            },
            requires_reboot: false,
            description: "Current pod reservoir level in units.",
        },
        SettingSpec {
            key: "active_minutes",
            label: "Active time",
            group: "State",
            kind: SettingKind::Int {
                min: 0,
                max: 6000,
                step: 1,
                unit: "min",
            },
            requires_reboot: false,
            description: "Elapsed pod active duration in minutes.",
        },
        SettingSpec {
            key: "alerts",
            label: "Alert bitmask",
            group: "Diagnostics",
            kind: SettingKind::Int {
                min: 0,
                max: 255,
                step: 1,
                unit: "",
            },
            requires_reboot: false,
            description: "Active pod alert bitmask (0–255).",
        },
        SettingSpec {
            key: "fault",
            label: "Fault code",
            group: "Diagnostics",
            kind: SettingKind::Int {
                min: 0,
                max: 255,
                step: 1,
                unit: "",
            },
            requires_reboot: false,
            description: "Pod fault code (0 clears).",
        },
        SettingSpec {
            key: "crash_next",
            label: "Crash next command",
            group: "Diagnostics",
            kind: SettingKind::Enum {
                options: CRASH_OPTIONS,
            },
            requires_reboot: false,
            description: "Reboot the board before or after the next mutating command.",
        },
    ];

    fn build_settings_report(pod: &PodLock, io: &EspDashIo) -> DeviceSettingsReport {
        let now = io.now_ms();
        let (reservoir_u, active_min, alerts, fault, crash_next) = pod.with_state(|sh| {
            let res = (f64::from(sh.st.reservoir) * 5.0).round() / 100.0;
            let mins = ((now - sh.st.activation_ms) / 60_000).max(0);
            let crash = match sh.crash_next {
                DashCrash::Before => "before",
                DashCrash::After => "after",
                DashCrash::None => "none",
            };
            (res, mins, sh.st.alerts, sh.st.fault, crash)
        });
        let settings = SETTINGS
            .iter()
            .map(|spec| {
                let val = match spec.key {
                    "reservoir" => serde_json::json!(reservoir_u),
                    "active_minutes" => serde_json::json!(active_min),
                    "alerts" => serde_json::json!(alerts),
                    "fault" => serde_json::json!(fault),
                    "crash_next" => serde_json::json!(crash_next),
                    _ => serde_json::Value::Null,
                };
                SettingEntry::from_spec(spec, val)
            })
            .collect();
        DeviceSettingsReport {
            device: "pod",
            settings,
            restarting: false,
        }
    }

    pub fn settings_json() -> Option<String> {
        let pod = POD.get()?;
        let io = EspDashIo;
        serde_json::to_string(&build_settings_report(pod, &io)).ok()
    }

    enum PendingSetting {
        Reservoir(f64),
        ActiveMinutes(i32),
        Alerts(u8),
        Fault(u8),
        CrashNext(DashCrash),
    }

    pub fn set_settings(body: &str) -> Result<String, &'static str> {
        let pod = POD.get().ok_or("the board is not a pod")?;
        let patch = parse_settings_patch(body)?;
        let mut pending = Vec::with_capacity(patch.len());
        for (key, val) in patch {
            let item = match key.as_str() {
                "reservoir" => {
                    let u = val.as_f64().ok_or("reservoir is 0 to 200 U")?;
                    if !u.is_finite() || !(0.0..=200.0).contains(&u) {
                        return Err("reservoir is 0 to 200 U");
                    }
                    PendingSetting::Reservoir(u)
                }
                "active_minutes" => {
                    let m = val
                        .as_i64()
                        .filter(|m| (0..=6000).contains(m))
                        .ok_or("active_minutes is 0 to 6000")?;
                    PendingSetting::ActiveMinutes(m as i32)
                }
                "alerts" => {
                    let a = val
                        .as_i64()
                        .filter(|a| (0..=255).contains(a))
                        .ok_or("alerts is 0 to 255")?;
                    PendingSetting::Alerts(a as u8)
                }
                "fault" => {
                    let f = val
                        .as_i64()
                        .filter(|f| (0..=255).contains(f))
                        .ok_or("fault is 0 to 255")?;
                    PendingSetting::Fault(f as u8)
                }
                "crash_next" => {
                    let s = val
                        .as_str()
                        .ok_or("crash_next must be none, before, or after")?;
                    let mode = match s.trim() {
                        "none" => DashCrash::None,
                        "before" => DashCrash::Before,
                        "after" => DashCrash::After,
                        _ => return Err("crash_next must be none, before, or after"),
                    };
                    PendingSetting::CrashNext(mode)
                }
                _ => return Err("unknown pod setting"),
            };
            pending.push(item);
        }

        let mut io = EspDashIo;
        for item in pending {
            match item {
                PendingSetting::Reservoir(u) => dash_pod_set_reservoir(pod, &mut io, u),
                PendingSetting::ActiveMinutes(m) => dash_pod_set_active_time(pod, &mut io, m),
                PendingSetting::Alerts(a) => dash_pod_set_alerts(pod, &mut io, a),
                PendingSetting::Fault(f) => dash_pod_set_fault(pod, &mut io, f),
                PendingSetting::CrashNext(c) => pod.with_state(|sh| sh.crash_next = c),
            }
        }
        serde_json::to_string(&build_settings_report(pod, &io))
            .map_err(|_| "failed to serialize pod settings")
    }

    pub fn command(body: &str) -> Result<String, &'static str> {
        let pod = POD.get().ok_or("the board is not a pod")?;
        let mut io = EspDashIo;
        if let Err(err) = dash_pod_panel_command(pod, &mut io, body) {
            return Err(err);
        }
        Ok(dash_pod_status_json(pod, &io))
    }

    pub fn select_type(pod_type: DashPodType, always_new: bool) {
        if let Some(pod) = POD.get() {
            let need = pod.with_state(|sh| always_new || sh.st.pod_type != pod_type as u8);
            if need {
                let mut io = EspDashIo;
                dash_pod_set_type(pod, &mut io, pod_type);
            }
            return;
        }
        let loaded = load_state_from_nvs();
        if always_new || loaded.as_ref().is_none_or(|s| s.pod_type != pod_type as u8) {
            let mut rng = |buf: &mut [u8]| json_util::random_bytes(buf);
            let st = dash_state_fresh(json_util::now_ms(), pod_type, &mut rng);
            save_state_to_nvs(&st);
            log::info!(
                "pod: new {} pod for next boot",
                if pod_type == DashPodType::O5 {
                    "Omnipod 5"
                } else {
                    "DASH"
                }
            );
        }
    }

    /// Snapshot `(paired, basal_active, fault, reservoir, delivered)` for CGM virtual person.
    pub fn snapshot_for_cgm() -> Option<(bool, bool, u8, u16, u16)> {
        let pod = POD.get()?;
        Some(pod.with_state(|sh| {
            (
                sh.st.paired,
                sh.st.basal_active,
                sh.st.fault,
                sh.st.reservoir,
                sh.st.delivered,
            )
        }))
    }

    pub fn display_status(s: &mut SimStatus) {
        let Some(pod) = POD.get() else {
            return;
        };
        let (ptype, fault, paired, progress, reservoir) = pod.with_state(|sh| {
            (
                sh.st.pod_type,
                sh.st.fault,
                sh.st.paired,
                sh.st.progress,
                sh.st.reservoir,
            )
        });
        s.name.set(if ptype == DashPodType::O5 as u8 {
            "O5"
        } else {
            "DASH"
        });
        s.connected = crate::ble::pod_connected();
        let text = if progress == DASH_PROGRESS_FAULT {
            format!("fault 0x{fault:02X}")
        } else if progress == DASH_PROGRESS_ACTIVATION_TIME_EXCEEDED {
            "expired".into()
        } else if progress == DASH_PROGRESS_INACTIVE {
            "deactivated".into()
        } else if !paired {
            "unpaired".into()
        } else if progress < DASH_PROGRESS_PAIRING_COMPLETED {
            "pairing".into()
        } else if progress == DASH_PROGRESS_PAIRING_COMPLETED {
            "paired".into()
        } else if progress <= DASH_PROGRESS_PRIMING_COMPLETED {
            "priming".into()
        } else if progress <= DASH_PROGRESS_INSERTING_CANNULA {
            "inserting".into()
        } else {
            let h = u32::from(reservoir) * 5;
            format!("{}.{:02}U left", h / 100, h % 100)
        };
        s.state.set(&text);
    }
}

#[cfg(feature = "pump-dash")]
pub use inner::*;

#[cfg(not(feature = "pump-dash"))]
pub fn start() {}
#[cfg(not(feature = "pump-dash"))]
pub fn spawn_task() {}
#[cfg(not(feature = "pump-dash"))]
pub fn active() -> bool {
    false
}
#[cfg(not(feature = "pump-dash"))]
pub fn status_json() -> Option<String> {
    None
}
#[cfg(not(feature = "pump-dash"))]
pub fn saved_timestamp_s() -> Option<i64> {
    None
}
#[cfg(not(feature = "pump-dash"))]
pub fn snapshot_for_cgm() -> Option<(bool, bool, u8, u16, u16)> {
    None
}
#[cfg(not(feature = "pump-dash"))]
pub fn settings_json() -> Option<String> {
    None
}
#[cfg(not(feature = "pump-dash"))]
pub fn set_settings(_body: &str) -> Result<String, &'static str> {
    Err("Omnipod pod is not compiled into this firmware")
}
