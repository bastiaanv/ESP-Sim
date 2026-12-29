//! Medtrum Nano patch simulator adapter (`pump-medtrum`).
//!
//! SPDX-License-Identifier: GPL-3.0-or-later

#[cfg(feature = "pump-medtrum")]
mod inner {
    use std::sync::{Mutex, OnceLock};
    use std::thread;
    use std::time::Duration;

    use espsim_core::screen::SimStatus;
    use espsim_medtrum::{
        serial_advert_bytes, serial_generate, serial_model, serial_parse, serial_valid, Delivery,
        Frag, MedtrumPatch, MedtrumRec, PatchState, RecType, RequestAssembler, Status, FRAGS_MAX,
        LOG_CAP, READS_CAP, STATUS_MAX,
    };
    use espsim_protocol::{
        parse_settings_patch, DeviceSettingsReport, SettingEntry, SettingKind, SettingSpec,
    };

    use crate::config::ESPSIM_MEDTRUM_MODEL;
    use crate::json_util;
    use crate::store;

    const STATE_KEY: &str = "r_medtrum_v1";
    const LOG_KEY: &str = "r_medlog_v1";
    const MEDTRUM_STATE_MAGIC: u32 = 0x4d44_5452;
    const MEDTRUM_STATE_VERSION: u32 = 2;
    const MEDTRUM_LOG_MAGIC: u32 = 0x4d44_4c47;
    const MEDTRUM_LOG_SAVE: usize = 128;
    const FLUSH_MS: i64 = 10_000;
    const TICK_SAVE_MS: i64 = 60_000;

    pub enum MedtrumEv {
        Connected,
        Disconnected,
        Write(Vec<u8>),
    }

    #[derive(Clone)]
    struct MedtrumSaved {
        magic: u32,
        version: u32,
        sn: [u8; 4],
        device_type: u8,
        sw_version: [u8; 3],
        status: Status,
        delivery: Delivery,
    }

    struct Inner {
        patch: MedtrumPatch,
        req: RequestAssembler,
        saved_status: Status,
        saved_delivery: Delivery,
        saved_at_ms: i64,
        saved_log_newest: u16,
        saved_log_patch: u16,
        dirty: bool,
    }

    static MEDTRUM: OnceLock<Mutex<Box<Inner>>> = OnceLock::new();
    static FLUSH_MU: Mutex<()> = Mutex::new(());

    fn default_sn_and_units() -> ([u8; 4], u16) {
        if ESPSIM_MEDTRUM_MODEL == "300U" {
            ([0x52, 0xDF, 0x16, 0x14], 300)
        } else {
            ([0x4A, 0x12, 0xD8, 0x28], 200)
        }
    }

    fn attach_log(patch: &mut MedtrumPatch) {
        let cap = if cfg!(feature = "esp32s3") {
            LOG_CAP
        } else {
            256
        };
        patch.log.attach_capacity(cap);
    }

    fn assign_patch_id(patch: &mut MedtrumPatch) {
        let mut id = [0u8; 4];
        json_util::random_bytes(&mut id[..2]);
        patch.set_patch_id(id);
    }

    fn save_state_blob(st: &MedtrumSaved) {
        let mut out = Vec::with_capacity(512);
        out.extend_from_slice(&st.magic.to_le_bytes());
        out.extend_from_slice(&st.version.to_le_bytes());
        out.extend_from_slice(&st.sn);
        out.push(st.device_type);
        out.extend_from_slice(&st.sw_version);
        out.push(st.status.state);
        out.extend_from_slice(&st.status.reservoir.to_le_bytes());
        out.extend_from_slice(&st.status.battery.to_le_bytes());
        out.push(st.status.prime_progress);
        out.extend_from_slice(&st.delivery.patch_id);
        out.extend_from_slice(&st.delivery.patch_time.to_le_bytes());
        out.extend_from_slice(&st.delivery.patch_start.to_le_bytes());
        out.extend_from_slice(&st.delivery.timezone_minutes.to_le_bytes());
        out.extend_from_slice(&st.delivery.scheduled_rate.to_le_bytes());
        out.extend_from_slice(&st.delivery.temp_rate.to_le_bytes());
        out.extend_from_slice(&st.delivery.temp_end.to_le_bytes());
        out.extend_from_slice(&st.delivery.basal_sequence.to_le_bytes());
        out.extend_from_slice(&st.delivery.bolus_total.to_le_bytes());
        out.extend_from_slice(&st.delivery.bolus_start.to_le_bytes());
        out.push(u8::from(st.delivery.bolus_active));
        out.push(u8::from(st.delivery.was_halted));
        out.extend_from_slice(&st.delivery.storage_sequence.to_le_bytes());
        out.extend_from_slice(&st.delivery.max_hourly.to_le_bytes());
        out.extend_from_slice(&st.delivery.max_daily.to_le_bytes());
        out.push(st.delivery.alarm_setting);
        out.push(st.delivery.expiry_timer);
        out.extend_from_slice(&st.delivery.alarm_flags.to_le_bytes());
        out.push(u8::from(st.delivery.seg_open));
        out.push(st.delivery.seg_type);
        out.extend_from_slice(&st.delivery.seg_rate.to_le_bytes());
        out.extend_from_slice(&st.delivery.seg_start.to_le_bytes());
        out.extend_from_slice(&st.delivery.seg_delivered.to_le_bytes());
        out.push(st.delivery.basal_profile_len as u8);
        out.extend_from_slice(&st.delivery.basal_profile);
        store::set_blob(STATE_KEY, &out);
    }

    #[inline(never)]
    fn load_state_blob() -> Option<MedtrumSaved> {
        let b = store::get_blob(STATE_KEY)?;
        if b.len() < 16 {
            return None;
        }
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

        let magic = rd_u32(&b, &mut i)?;
        let version = rd_u32(&b, &mut i)?;
        if magic != MEDTRUM_STATE_MAGIC || version != MEDTRUM_STATE_VERSION {
            return None;
        }
        let mut sn = [0u8; 4];
        sn.copy_from_slice(b.get(i..i + 4)?);
        i += 4;
        let device_type = rd_u8(&b, &mut i)?;
        let mut sw_version = [0u8; 3];
        sw_version.copy_from_slice(b.get(i..i + 3)?);
        i += 3;
        let mut status = Status::default();
        status.state = rd_u8(&b, &mut i)?;
        status.reservoir = rd_u16(&b, &mut i)?;
        status.battery = rd_u32(&b, &mut i)?;
        status.prime_progress = rd_u8(&b, &mut i)?;

        let mut delivery = Delivery::default();
        delivery.patch_id.copy_from_slice(b.get(i..i + 4)?);
        i += 4;
        delivery.patch_time = rd_u32(&b, &mut i)?;
        delivery.patch_start = rd_u32(&b, &mut i)?;
        delivery.timezone_minutes = rd_u32(&b, &mut i)? as i32;
        delivery.scheduled_rate = rd_u16(&b, &mut i)?;
        delivery.temp_rate = rd_u16(&b, &mut i)?;
        delivery.temp_end = rd_u32(&b, &mut i)?;
        delivery.basal_sequence = rd_u16(&b, &mut i)?;
        delivery.bolus_total = rd_u16(&b, &mut i)?;
        delivery.bolus_start = rd_u32(&b, &mut i)?;
        delivery.bolus_active = rd_u8(&b, &mut i)? != 0;
        delivery.was_halted = rd_u8(&b, &mut i)? != 0;
        delivery.storage_sequence = rd_u16(&b, &mut i)?;
        delivery.max_hourly = rd_u16(&b, &mut i)?;
        delivery.max_daily = rd_u16(&b, &mut i)?;
        delivery.alarm_setting = rd_u8(&b, &mut i)?;
        delivery.expiry_timer = rd_u8(&b, &mut i)?;
        delivery.alarm_flags = rd_u16(&b, &mut i)?;
        delivery.seg_open = rd_u8(&b, &mut i)? != 0;
        delivery.seg_type = rd_u8(&b, &mut i)?;
        delivery.seg_rate = rd_u16(&b, &mut i)?;
        delivery.seg_start = rd_u32(&b, &mut i)?;
        delivery.seg_delivered = rd_u32(&b, &mut i)?;
        delivery.basal_profile_len =
            usize::from(rd_u8(&b, &mut i)?).min(delivery.basal_profile.len());
        if let Some(prof) = b.get(i..i + delivery.basal_profile.len()) {
            delivery.basal_profile.copy_from_slice(prof);
        }
        delivery.last_ms = i64::MIN;

        Some(MedtrumSaved {
            magic,
            version,
            sn,
            device_type,
            sw_version,
            status,
            delivery,
        })
    }

    fn save_log_tail(patch_id: u16, first_seq: u16, recs: &[MedtrumRec]) {
        let mut buf = Vec::with_capacity(12 + recs.len() * 16);
        buf.extend_from_slice(&MEDTRUM_LOG_MAGIC.to_le_bytes());
        buf.extend_from_slice(&patch_id.to_le_bytes());
        buf.extend_from_slice(&first_seq.to_le_bytes());
        buf.extend_from_slice(&(recs.len() as u16).to_le_bytes());
        for r in recs {
            buf.push(r.rec_type);
            buf.push(r.a);
            buf.push(r.b);
            buf.push(r.pad);
            buf.extend_from_slice(&r.t0.to_le_bytes());
            buf.extend_from_slice(&r.t1.to_le_bytes());
            buf.extend_from_slice(&r.v0.to_le_bytes());
            buf.extend_from_slice(&r.v1.to_le_bytes());
        }
        if !store::set_blob(LOG_KEY, &buf) {
            store::erase(LOG_KEY);
        }
    }

    fn load_log_tail() -> Option<(u16, u16, Vec<MedtrumRec>)> {
        let b = store::get_blob(LOG_KEY)?;
        if b.len() < 10 {
            return None;
        }
        let magic = u32::from_le_bytes(b[0..4].try_into().ok()?);
        if magic != MEDTRUM_LOG_MAGIC {
            return None;
        }
        let patch_id = u16::from_le_bytes([b[4], b[5]]);
        let first_seq = u16::from_le_bytes([b[6], b[7]]);
        let count = usize::from(u16::from_le_bytes([b[8], b[9]]));
        if count > MEDTRUM_LOG_SAVE || b.len() < 10 + count * 16 {
            return None;
        }
        let mut recs = Vec::with_capacity(count);
        for i in 0..count {
            let off = 10 + i * 16;
            recs.push(MedtrumRec {
                rec_type: b[off],
                a: b[off + 1],
                b: b[off + 2],
                pad: b[off + 3],
                t0: u32::from_le_bytes(b[off + 4..off + 8].try_into().ok()?),
                t1: u32::from_le_bytes(b[off + 8..off + 12].try_into().ok()?),
                v0: u16::from_le_bytes([b[off + 12], b[off + 13]]),
                v1: u16::from_le_bytes([b[off + 14], b[off + 15]]),
            });
        }
        Some((patch_id, first_seq, recs))
    }

    fn advertise_now(sn: [u8; 4]) {
        let adv = serial_advert_bytes(sn);
        crate::ble::medtrum_advertise(true, adv);
    }

    fn flush_state(force: bool) {
        let _fg = FLUSH_MU.lock().unwrap();
        let Some(m) = MEDTRUM.get() else {
            return;
        };
        let to_write = {
            let mut st = m.lock().unwrap();
            let now = json_util::now_ms();
            let drift = st.saved_status != st.patch.status
                || st.saved_delivery.patch_time != st.patch.delivery.patch_time
                || st.saved_delivery.basal_sequence != st.patch.delivery.basal_sequence
                || st.saved_delivery.bolus_active != st.patch.delivery.bolus_active;
            if (st.dirty && (force || now - st.saved_at_ms >= FLUSH_MS))
                || (drift && (force || now - st.saved_at_ms >= TICK_SAVE_MS))
            {
                let saved = MedtrumSaved {
                    magic: MEDTRUM_STATE_MAGIC,
                    version: MEDTRUM_STATE_VERSION,
                    sn: st.patch.sn,
                    device_type: st.patch.device_type,
                    sw_version: st.patch.sw_version,
                    status: st.patch.status.clone(),
                    delivery: st.patch.delivery.clone(),
                };
                let newest = st.patch.log_newest();
                let pid = u16::from_le_bytes([
                    st.patch.delivery.patch_id[0],
                    st.patch.delivery.patch_id[1],
                ]);
                let log_snap = if newest != st.saved_log_newest || pid != st.saved_log_patch {
                    st.saved_log_newest = newest;
                    st.saved_log_patch = pid;
                    if newest != 0 {
                        let oldest = st.patch.log_oldest();
                        let count =
                            usize::from(newest.saturating_sub(oldest) + 1).min(MEDTRUM_LOG_SAVE);
                        let first_seq = newest - (count as u16) + 1;
                        let mut recs = Vec::with_capacity(count);
                        for i in 0..count {
                            if let Some(r) = st.patch.log_get(first_seq + i as u16) {
                                recs.push(*r);
                            }
                        }
                        Some((pid, first_seq, recs))
                    } else {
                        Some((pid, 0, Vec::new()))
                    }
                } else {
                    None
                };
                st.saved_status = st.patch.status.clone();
                st.saved_delivery = st.patch.delivery.clone();
                st.saved_at_ms = now;
                st.dirty = false;
                Some((saved, log_snap))
            } else {
                None
            }
        };
        if let Some((saved, log_snap)) = to_write {
            save_state_blob(&saved);
            if let Some((pid, first_seq, recs)) = log_snap {
                save_log_tail(pid, first_seq, &recs);
            }
        }
    }

    pub fn flush() {
        flush_state(true);
    }

    #[inline(never)]
    pub fn start() {
        let (def_sn, def_units) = default_sn_and_units();
        let restored = load_state_blob();
        let sn = restored.as_ref().map(|s| s.sn).unwrap_or(def_sn);
        let mut patch = MedtrumPatch::new(sn);
        attach_log(&mut patch);
        patch.device_type = 80;
        patch.sw_version = [12, 1, 3];
        let mut dirty = false;

        if let Some(s) = restored {
            patch.device_type = s.device_type;
            patch.sw_version = s.sw_version;
            patch.status = s.status;
            patch.delivery = s.delivery;
            patch.delivery.last_ms = i64::MIN;
            let pid = u16::from_le_bytes([patch.delivery.patch_id[0], patch.delivery.patch_id[1]]);
            if let Some((lp, first, recs)) = load_log_tail() {
                if lp == pid && !recs.is_empty() {
                    patch.log.restore(pid, first, &recs);
                }
            }
        } else {
            patch.set_state(PatchState::FILLED);
            patch.set_reservoir(def_units * 20);
            patch.set_battery(5_901_296);
            dirty = true;
        }
        if patch.delivery.patch_id == [0; 4] {
            assign_patch_id(&mut patch);
            dirty = true;
        }
        let adv = serial_advert_bytes(patch.sn);
        log::warn!(
            "medtrum: simulating {} serial {:02X}{:02X}{:02X}{:02X} (adv {:02X}{:02X}{:02X}{:02X})",
            serial_model(patch.sn),
            patch.sn[0],
            patch.sn[1],
            patch.sn[2],
            patch.sn[3],
            adv[0],
            adv[1],
            adv[2],
            adv[3]
        );
        let init_sn = patch.sn;
        let saved_status = patch.status.clone();
        let saved_delivery = patch.delivery.clone();
        let saved_log_newest = patch.log_newest();
        let saved_log_patch =
            u16::from_le_bytes([patch.delivery.patch_id[0], patch.delivery.patch_id[1]]);
        let _ = MEDTRUM.set(Mutex::new(Box::new(Inner {
            patch,
            req: RequestAssembler::new(),
            saved_status,
            saved_delivery,
            saved_at_ms: json_util::now_ms(),
            saved_log_newest,
            saved_log_patch,
            dirty,
        })));
        advertise_now(init_sn);

        let _ = thread::Builder::new()
            .name("medtrum".into())
            .stack_size(12288)
            .spawn(|| {
                let mut frags = vec![Frag::default(); FRAGS_MAX];
                let mut status_buf = [0u8; STATUS_MAX];
                loop {
                    let ev = crate::ble::medtrum_next_event(Duration::from_secs(1));
                    let mut out_frags = 0usize;
                    let mut status_len = 0usize;
                    if let Some(m) = MEDTRUM.get() {
                        let mut st = m.lock().unwrap();
                        st.patch.tick(json_util::now_ms());
                        let mut send_status = false;
                        match ev {
                            None => send_status = true,
                            Some(MedtrumEv::Connected) => {
                                log::info!("medtrum: phone connected");
                            }
                            Some(MedtrumEv::Disconnected) => {
                                log::info!("medtrum: phone disconnected");
                                st.patch.authenticated = false;
                                st.dirty = true;
                                send_status = true;
                            }
                            Some(MedtrumEv::Write(data)) => {
                                let completed = st.req.feed(&data);
                                if completed {
                                    let cmd = st.req.command;
                                    let seq = st.req.sequence;
                                    let mut content = [0u8; 256];
                                    let clen = st.req.content_len.min(content.len());
                                    content[..clen].copy_from_slice(&st.req.content[..clen]);
                                    let was_status = st.patch.status.clone();
                                    let was_active = st.patch.delivery.bolus_active;
                                    if let Some(cnt) =
                                        st.patch.handle(cmd, seq, &content[..clen], &mut frags)
                                    {
                                        out_frags = cnt;
                                        send_status = true;
                                        if st.patch.status != was_status
                                            || st.patch.delivery.bolus_active != was_active
                                        {
                                            st.dirty = true;
                                        }
                                    } else {
                                        log::warn!("medtrum: unhandled command {cmd}");
                                    }
                                }
                            }
                        }
                        if send_status {
                            status_len = st.patch.notification(&mut status_buf);
                        }
                    }
                    for f in &frags[..out_frags] {
                        crate::ble::medtrum_notify(&f.data[..f.len]);
                    }
                    if status_len > 0 {
                        crate::ble::medtrum_notify_status(&status_buf[..status_len]);
                    }
                    flush_state(false);
                }
            });
    }

    pub fn active() -> bool {
        MEDTRUM.get().is_some()
    }

    pub fn status_json() -> Option<String> {
        let m = MEDTRUM.get()?;
        let st = m.lock().unwrap();
        let p = &st.patch;
        let id = u16::from_le_bytes([p.delivery.patch_id[0], p.delivery.patch_id[1]]);
        Some(format!(
            "{{\"serial\":\"{:02X}{:02X}{:02X}{:02X}\",\"model\":\"{}\",\"state\":{},\
             \"reservoir\":{:.2},\"battery\":{:.2},\"patchTime\":{},\"patchId\":\"{:04X}\",\
             \"prime\":{},\"connected\":{}}}",
            p.sn[0],
            p.sn[1],
            p.sn[2],
            p.sn[3],
            serial_model(p.sn),
            p.status.state,
            f64::from(p.status.reservoir) * 0.05,
            f64::from(p.status.battery >> 12) / 512.0,
            p.delivery.patch_time,
            id,
            p.status.prime_progress,
            crate::ble::medtrum_connected()
        ))
    }

    pub fn log_json(before: u16, max: usize) -> Option<String> {
        let m = MEDTRUM.get()?;
        let limit = if max == 0 || max > 200 { 200 } else { max };
        let (patch_id, newest, oldest, patch_time, reads_total, rows, reads) = {
            let st = m.lock().unwrap();
            let p = &st.patch;
            let newest = p.log_newest();
            let oldest = p.log_oldest();
            let pid = u16::from_le_bytes([p.delivery.patch_id[0], p.delivery.patch_id[1]]);
            let mut rows = Vec::new();
            let from = if before != 0 && before <= newest {
                before - 1
            } else {
                newest
            };
            let mut q = from;
            while newest != 0 && q >= oldest && q != 0 && rows.len() < limit {
                if let Some(r) = p.log_get(q) {
                    rows.push((q, *r));
                }
                q -= 1;
            }
            let mut reads = Vec::new();
            for i in 0..READS_CAP as u16 {
                if let Some(rd) = p.reads.get(i) {
                    reads.push(*rd);
                } else {
                    break;
                }
            }
            (
                pid,
                newest,
                oldest,
                p.delivery.patch_time,
                p.reads.total,
                rows,
                reads,
            )
        };

        let mut out = format!(
            "{{\"patchId\":\"{patch_id:04X}\",\"newest\":{newest},\"oldest\":{oldest},\
             \"patchTime\":{patch_time},\"readsTotal\":{reads_total},\"noRecordCode\":{},\"records\":[",
            espsim_medtrum::response::NO_RECORD
        );
        for (i, (seq, r)) in rows.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str(&format!("{{\"seq\":{seq},\"type\":{}", r.rec_type));
            match r.rec_type {
                RecType::BASAL => out.push_str(&format!(
                    ",\"basalType\":{},\"start\":{},\"end\":{},\"reason\":{},\"rate\":{:.2},\"delivered\":{:.2}}}",
                    r.a,
                    r.t0,
                    r.t1,
                    r.b,
                    f64::from(r.v0) * 0.05,
                    f64::from(r.v1) * 0.05
                )),
                RecType::BOLUS => out.push_str(&format!(
                    ",\"bolusType\":{},\"cause\":{},\"start\":{},\"requested\":{:.2},\"delivered\":{:.2}}}",
                    r.a,
                    r.b,
                    r.t0,
                    f64::from(r.v0) * 0.05,
                    f64::from(r.v1) * 0.05
                )),
                RecType::ALARM | RecType::AUTO3 => {
                    out.push_str(&format!(",\"at\":{},\"code\":{}}}", r.t1, r.v0));
                }
                RecType::TIME_SYNC => {
                    out.push_str(&format!(",\"before\":{},\"after\":{}}}", r.t0, r.t1));
                }
                _ => out.push('}'),
            }
        }
        out.push_str("],\"reads\":[");
        for (i, rd) in reads.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str(&format!(
                "{{\"at\":{},\"index\":{},\"patchId\":\"{:04X}\",\"code\":{},\"type\":{},\"unverified\":{}}}",
                rd.patch_time,
                rd.index,
                rd.patch_id,
                rd.response_code,
                rd.rec_type,
                rd.response_code == espsim_medtrum::response::NO_RECORD
            ));
        }
        out.push_str("]}");
        Some(out)
    }

    const MODEL_OPTIONS: &[&str] = &["200U", "300U"];

    pub const SETTINGS: &[SettingSpec] = &[
        SettingSpec {
            key: "serial",
            label: "Base serial",
            group: "Identity",
            kind: SettingKind::Text {
                max_len: 8,
                placeholder: "4A12D828",
            },
            requires_reboot: false,
            description: "8-hex-digit Medtrum serial (e.g. 4A12D828 for 200U or 52DF1614 for 300U). Re-advertises immediately.",
        },
        SettingSpec {
            key: "model",
            label: "Model capacity",
            group: "Identity",
            kind: SettingKind::Enum {
                options: MODEL_OPTIONS,
            },
            requires_reboot: false,
            description: "Switch between default 200U and 300U base serials.",
        },
        SettingSpec {
            key: "reservoir",
            label: "Reservoir",
            group: "State",
            kind: SettingKind::Float {
                min: 0.0,
                max: 300.0,
                step: 0.05,
                unit: "U",
            },
            requires_reboot: false,
            description: "Current patch reservoir level in units.",
        },
        SettingSpec {
            key: "state",
            label: "Patch state",
            group: "State",
            kind: SettingKind::Int {
                min: 0,
                max: 255,
                step: 1,
                unit: "",
            },
            requires_reboot: false,
            description: "Raw Medtrum patch state code (0\u{2013}255).",
        },
    ];

    fn build_settings_report(p: &MedtrumPatch) -> DeviceSettingsReport {
        let serial = format!(
            "{:02X}{:02X}{:02X}{:02X}",
            p.sn[0], p.sn[1], p.sn[2], p.sn[3]
        );
        let model = if serial_model(p.sn) == "MD8301" {
            "300U"
        } else {
            "200U"
        };
        let reservoir = (f64::from(p.status.reservoir) * 5.0).round() / 100.0;
        let settings = SETTINGS
            .iter()
            .map(|spec| {
                let val = match spec.key {
                    "serial" => serde_json::json!(serial),
                    "model" => serde_json::json!(model),
                    "reservoir" => serde_json::json!(reservoir),
                    "state" => serde_json::json!(p.status.state),
                    _ => serde_json::Value::Null,
                };
                SettingEntry::from_spec(spec, val)
            })
            .collect();
        DeviceSettingsReport {
            device: "medtrum",
            settings,
            restarting: false,
        }
    }

    pub fn settings_json() -> Option<String> {
        let m = MEDTRUM.get()?;
        let st = m.lock().unwrap();
        serde_json::to_string(&build_settings_report(&st.patch)).ok()
    }

    enum PendingSetting {
        Model([u8; 4]),
        Serial([u8; 4]),
        Reservoir(u16),
        State(u8),
    }

    impl PendingSetting {
        fn order(&self) -> u8 {
            match self {
                Self::Model(_) => 0,
                Self::Serial(_) => 1,
                _ => 2,
            }
        }
    }

    pub fn set_settings(body: &str) -> Result<String, &'static str> {
        let m = MEDTRUM.get().ok_or("the board is not a Medtrum base")?;
        let patch = parse_settings_patch(body)?;
        let mut pending = Vec::with_capacity(patch.len());
        for (key, val) in patch {
            let item = match key.as_str() {
                "serial" => {
                    let hex = val.as_str().ok_or("serial must be 8 hex digits")?;
                    let sn = serial_parse(hex.trim()).ok_or("serial must be 8 hex digits")?;
                    if !serial_valid(sn) {
                        return Err("serial does not validate: 4A12D828 (200U) or 52DF1614 (300U)");
                    }
                    PendingSetting::Serial(sn)
                }
                "model" => {
                    let s = val.as_str().ok_or("model must be 200U or 300U")?;
                    let sn = match s.trim().to_ascii_uppercase().as_str() {
                        "200U" | "200" => [0x4A, 0x12, 0xD8, 0x28],
                        "300U" | "300" => [0x52, 0xDF, 0x16, 0x14],
                        _ => return Err("model must be 200U or 300U"),
                    };
                    PendingSetting::Model(sn)
                }
                "reservoir" => {
                    let u = val.as_f64().ok_or("reservoir is 0 to 300 U")?;
                    if !u.is_finite() || !(0.0..=300.0).contains(&u) {
                        return Err("reservoir is 0 to 300 U");
                    }
                    PendingSetting::Reservoir((u / 0.05).round() as u16)
                }
                "state" => {
                    let s = val
                        .as_i64()
                        .filter(|s| (0..=255).contains(s))
                        .ok_or("state is 0 to 255")?;
                    PendingSetting::State(s as u8)
                }
                _ => return Err("unknown Medtrum setting"),
            };
            pending.push(item);
        }

        // Apply model before serial so an explicit serial wins in batch patches.
        pending.sort_by_key(PendingSetting::order);

        let mut readvertise: Option<[u8; 4]> = None;
        let report = {
            let mut st = m.lock().unwrap();
            for item in pending {
                match item {
                    PendingSetting::Model(sn) | PendingSetting::Serial(sn) => {
                        if st.patch.sn != sn {
                            st.patch.sn = sn;
                            st.patch.authenticated = false;
                            readvertise = Some(sn);
                        }
                    }
                    PendingSetting::Reservoir(ticks) => st.patch.set_reservoir(ticks),
                    PendingSetting::State(s) => st.patch.set_state(s),
                }
            }
            st.dirty = true;
            build_settings_report(&st.patch)
        };
        flush_state(true);
        if let Some(sn) = readvertise {
            advertise_now(sn);
        }
        serde_json::to_string(&report).map_err(|_| "failed to serialize Medtrum settings")
    }

    pub fn command(body: &str) -> Result<String, &'static str> {
        let m = MEDTRUM.get().ok_or("the board is not a Medtrum base")?;
        let v = json_util::parse_json_obj(body).ok_or("bad json")?;
        let cmd = json_util::j_str(&v, "command").ok_or("want {\"command\": ...}")?;
        if cmd == "medtrumCrash" {
            crate::http::restart_soon();
            return status_json().ok_or("medtrum not running");
        }
        match cmd {
            "medtrumSetSerial" => {
                let hex = json_util::j_str(&v, "sn").ok_or("sn is 8 hex digits")?;
                let sn = serial_parse(hex).ok_or("sn is 8 hex digits")?;
                if !serial_valid(sn) {
                    return Err("serial does not validate: 4A12D828 (200U) or 52DF1614 (300U)");
                }
                let mut st = m.lock().unwrap();
                st.patch.sn = sn;
                st.patch.authenticated = false;
                st.dirty = true;
                advertise_now(sn);
            }
            "medtrumNewSerial" => {
                let mut st = m.lock().unwrap();
                let sn = serial_generate(json_util::random_u32(), st.patch.sn)
                    .ok_or("cannot make a new serial from this one")?;
                st.patch.sn = sn;
                st.patch.authenticated = false;
                st.dirty = true;
                advertise_now(sn);
            }
            "medtrumSetModel" => {
                let units = json_util::j_i64(&v, "units").ok_or("units is 200 or 300")?;
                let sn = match units {
                    200 => [0x4A, 0x12, 0xD8, 0x28],
                    300 => [0x52, 0xDF, 0x16, 0x14],
                    _ => return Err("units is 200 or 300"),
                };
                let mut st = m.lock().unwrap();
                st.patch.sn = sn;
                st.patch.authenticated = false;
                st.dirty = true;
                advertise_now(sn);
            }
            "medtrumSetReservoir" => {
                let u = json_util::j_f64(&v, "units").ok_or("units is 0 to 300")?;
                if !(0.0..=300.0).contains(&u) {
                    return Err("units is 0 to 300");
                }
                let mut st = m.lock().unwrap();
                st.patch.set_reservoir((u / 0.05).round() as u16);
                st.dirty = true;
            }
            "medtrumSetState" => {
                let s = json_util::j_i64(&v, "state").ok_or("state is 0 to 255")?;
                if !(0..=255).contains(&s) {
                    return Err("state is 0 to 255");
                }
                let mut st = m.lock().unwrap();
                st.patch.set_state(s as u8);
                st.dirty = true;
            }
            "medtrumSetFault" => {
                let s = json_util::j_i64(&v, "state").ok_or("state is 0 to 255")?;
                if !(0..=255).contains(&s) {
                    return Err("state is 0 to 255");
                }
                let mut st = m.lock().unwrap();
                st.patch.set_fault(s as u8);
                st.dirty = true;
            }
            "medtrumReset" => {
                let (_, def_units) = default_sn_and_units();
                let mut st = m.lock().unwrap();
                let sn = st.patch.sn;
                st.patch = MedtrumPatch::new(sn);
                attach_log(&mut st.patch);
                st.patch.device_type = 80;
                st.patch.sw_version = [12, 1, 3];
                st.patch.set_state(PatchState::IDLE);
                st.patch.set_reservoir(def_units * 20);
                st.patch.set_battery(5_901_296);
                assign_patch_id(&mut st.patch);
                st.dirty = true;
            }
            _ => return Err("unknown Medtrum command"),
        }
        status_json().ok_or("failed to serialize Medtrum status")
    }

    pub fn display_status(s: &mut SimStatus) {
        let Some(m) = MEDTRUM.get() else {
            return;
        };
        let (state, reservoir) = {
            let st = m.lock().unwrap();
            (st.patch.status.state, st.patch.status.reservoir)
        };
        s.name.set("Medtrum");
        s.connected = crate::ble::medtrum_connected();
        let text = match state {
            PatchState::NONE | PatchState::IDLE => "no patch".into(),
            PatchState::FILLED => "filled".into(),
            PatchState::PRIMING => "priming".into(),
            PatchState::PRIMED => "primed".into(),
            PatchState::EJECTING | PatchState::EJECTED => "ejected".into(),
            PatchState::ACTIVE | PatchState::ACTIVE_ALT => {
                let h = u32::from(reservoir) * 5;
                format!("{}.{:02}U left", h / 100, h % 100)
            }
            PatchState::OCCLUSION => "occlusion".into(),
            PatchState::EXPIRED => "expired".into(),
            PatchState::RESERVOIR_EMPTY => "empty".into(),
            PatchState::PATCH_FAULT | PatchState::PATCH_FAULT2 | PatchState::BASE_FAULT => {
                "fault".into()
            }
            PatchState::BATTERY_OUT => "battery out".into(),
            PatchState::STOPPED => "stopped".into(),
            x if (PatchState::LOW_BG_SUSPENDED..=PatchState::PAUSED).contains(&x) => {
                "suspended".into()
            }
            x => format!("state {x}"),
        };
        s.state.set(&text);
    }
}

#[cfg(feature = "pump-medtrum")]
pub use inner::*;

#[cfg(not(feature = "pump-medtrum"))]
pub fn start() {}
#[cfg(not(feature = "pump-medtrum"))]
pub fn flush() {}
#[cfg(not(feature = "pump-medtrum"))]
pub fn active() -> bool {
    false
}
#[cfg(not(feature = "pump-medtrum"))]
pub fn status_json() -> Option<String> {
    None
}
#[cfg(not(feature = "pump-medtrum"))]
pub fn log_json(_before: u16, _max: usize) -> Option<String> {
    None
}
#[cfg(not(feature = "pump-medtrum"))]
pub fn command(_body: &str) -> Result<String, &'static str> {
    Err("Medtrum is not compiled into this firmware")
}
#[cfg(not(feature = "pump-medtrum"))]
pub fn settings_json() -> Option<String> {
    None
}
#[cfg(not(feature = "pump-medtrum"))]
pub fn set_settings(_body: &str) -> Result<String, &'static str> {
    Err("Medtrum is not compiled into this firmware")
}
