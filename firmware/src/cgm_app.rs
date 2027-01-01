//! Dexcom G6/G7 and CareSens Air CGM adapter (`cgm-dexcom` / `cgm-air`).
//!
//! SPDX-License-Identifier: GPL-3.0-or-later

#[cfg(any(feature = "cgm-dexcom", feature = "cgm-air"))]
mod inner {
    use std::sync::{Mutex, OnceLock};
    use std::thread;
    use std::time::Duration;

    #[cfg(feature = "cgm-air")]
    use espsim_cgm::{
        air_state_fresh, air_valid_serial, Air, AirBond, AirChr, AirIo, AirPeer, AirState,
        AIR_ACCEPT_START, AIR_ACCEPT_TIME, AIR_CONNS, AIR_KEY_LEN, AIR_STORE,
    };
    use espsim_cgm::{
        cgm_current_state, cgm_valid_g6_id, Cgm, CgmBattery, CgmChr, CgmInsulin, CgmIo, CgmKind,
        CgmPattern, CgmReading, CgmState, CGM_STATE_G6_SESSION_FAILURE, CGM_STATE_G7_EXPIRED,
        CGM_STATE_G7_FAILED, CGM_STATE_G7_SESSION_ENDED, CGM_STATE_G7_TEMPORARY_ISSUE,
        CGM_STATE_OK, CGM_STATE_STOPPED, CGM_STATE_VERSION, CGM_STATE_WARMUP,
    };
    use espsim_core::screen::SimStatus;

    use crate::json_util;
    use crate::store;

    const CGM_KEY: &str = "r_cgm_v1";
    #[cfg(feature = "cgm-air")]
    const AIR_KEY: &str = "r_air_v1";

    #[cfg(air_replay_embedded)]
    static AIR_REPLAY_BYTES: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/air-replay.bin"));

    struct CgmBundle {
        cgm: Box<Cgm>,
        #[cfg(feature = "cgm-air")]
        air: Box<Air<'static>>,
        ypso_pump: bool,
        pod_basal_milli: i64,
        pod_basal_last: i64,
    }

    static BUNDLE: OnceLock<Mutex<Box<CgmBundle>>> = OnceLock::new();

    fn save_cgm(st: &CgmState) {
        let bytes = unsafe {
            std::slice::from_raw_parts(
                st as *const CgmState as *const u8,
                std::mem::size_of::<CgmState>(),
            )
        };
        store::set_blob(CGM_KEY, bytes);
    }

    #[inline(never)]
    fn load_cgm() -> Option<CgmState> {
        let bytes = store::get_blob(CGM_KEY)?;
        if bytes.len() != std::mem::size_of::<CgmState>() {
            return None;
        }
        let mut st = CgmState::default();
        unsafe {
            std::ptr::copy_nonoverlapping(
                bytes.as_ptr(),
                &mut st as *mut CgmState as *mut u8,
                std::mem::size_of::<CgmState>(),
            );
        }
        (st.version == CGM_STATE_VERSION).then_some(st)
    }

    #[cfg(feature = "cgm-air")]
    fn save_air(st: &AirState) {
        let bytes = unsafe {
            std::slice::from_raw_parts(
                st as *const AirState as *const u8,
                std::mem::size_of::<AirState>(),
            )
        };
        store::set_blob(AIR_KEY, bytes);
    }

    #[cfg(feature = "cgm-air")]
    #[inline(never)]
    fn load_air() -> Option<AirState> {
        let bytes = store::get_blob(AIR_KEY)?;
        if bytes.len() != std::mem::size_of::<AirState>() {
            return None;
        }
        let mut st = AirState::default();
        unsafe {
            std::ptr::copy_nonoverlapping(
                bytes.as_ptr(),
                &mut st as *mut AirState as *mut u8,
                std::mem::size_of::<AirState>(),
            );
        }
        (st.version == espsim_cgm::AIR_STATE_VERSION).then_some(st)
    }

    #[cfg(feature = "cgm-air")]
    struct EspAirIo;

    #[cfg(feature = "cgm-air")]
    impl AirIo for EspAirIo {
        fn send(&mut self, slot: usize, chr: AirChr, data: &[u8]) {
            crate::ble::air_send(slot, chr, data);
        }

        fn disconnect(&mut self, slot: usize) {
            crate::ble::air_disconnect(slot);
        }

        fn advertise(&mut self, on: bool, name: &str, addr: &[u8; 6]) {
            crate::ble::air_advertise(on, name, addr);
        }

        fn forget_bond(&mut self, peer: &AirPeer) {
            crate::ble::air_forget(peer);
        }

        fn now(&self) -> i64 {
            json_util::now_s()
        }

        fn save(&mut self, st: &AirState) {
            save_air(st);
        }

        fn log(&mut self, msg: &str) {
            log::info!("cgm: {msg}");
        }

        fn adv_active(&self) -> Option<bool> {
            Some(crate::ble::air_adv_active())
        }

        fn random(&mut self, out: &mut [u8]) {
            json_util::random_bytes(out);
        }
    }

    struct EspCgmIo {
        ypso_pump: bool,
        basal_need: u16,
        pod_basal_milli: i64,
        pod_basal_last: i64,
        #[cfg(feature = "cgm-air")]
        pending_readings: Vec<(u32, u16)>,
    }

    impl CgmIo for EspCgmIo {
        fn send(&mut self, chr: CgmChr, data: &[u8]) {
            crate::ble::cgm_send(chr, data);
        }

        fn disconnect(&mut self) {
            crate::ble::cgm_disconnect();
        }

        fn advertise(&mut self, on: bool, name: &str, addr: &[u8; 6]) {
            crate::ble::cgm_advertise(on, name, addr);
        }

        fn now(&self) -> i64 {
            json_util::now_s()
        }

        fn utc_offset(&self) -> i32 {
            json_util::utc_offset_s()
        }

        fn save(&mut self, st: &CgmState) {
            save_cgm(st);
        }

        fn log(&mut self, msg: &str) {
            log::info!("cgm: {msg}");
        }

        fn random(&mut self, out: &mut [u8]) {
            json_util::random_bytes(out);
        }

        fn pump_insulin(&mut self) -> i64 {
            if self.ypso_pump {
                return i64::from(crate::ypso_app::delivered());
            }
            let Some((paired, basal_active, fault, reservoir, delivered)) =
                crate::pod_app::snapshot_for_cgm()
            else {
                return 0;
            };
            let now = json_util::now_s();
            if self.pod_basal_last != 0 && paired && basal_active && fault == 0 && reservoir > 0 {
                let dt = now - self.pod_basal_last;
                if dt > 0 && dt < 3600 {
                    let need = if self.basal_need != 0 {
                        i64::from(self.basal_need)
                    } else {
                        80
                    };
                    self.pod_basal_milli += dt * need * 1000 / 3600;
                }
            }
            self.pod_basal_last = now;
            i64::from(delivered) * 5 + self.pod_basal_milli / 1000
        }

        fn on_reading(&mut self, r: &CgmReading) {
            #[cfg(feature = "cgm-air")]
            self.pending_readings.push((r.seq, r.glucose));
            #[cfg(not(feature = "cgm-air"))]
            let _ = r;
        }
    }

    fn make_cgm_io(b: &CgmBundle) -> EspCgmIo {
        EspCgmIo {
            ypso_pump: b.ypso_pump,
            basal_need: b.cgm.st.basal_need,
            pod_basal_milli: b.pod_basal_milli,
            pod_basal_last: b.pod_basal_last,
            #[cfg(feature = "cgm-air")]
            pending_readings: Vec::new(),
        }
    }

    fn finish_cgm_io(b: &mut CgmBundle, io: EspCgmIo) {
        b.pod_basal_milli = io.pod_basal_milli;
        b.pod_basal_last = io.pod_basal_last;
        #[cfg(feature = "cgm-air")]
        if !io.pending_readings.is_empty() {
            let mut aio = EspAirIo;
            let fallback_g = b.cgm.st.glucose;
            for (seq, g) in io.pending_readings {
                b.air
                    .add_reading(&mut aio, seq, if g != 0 { g } else { fallback_g });
            }
        }
    }

    #[inline(never)]
    fn init_cgm(ypso_pump: bool) -> (Box<Cgm>, u8, bool) {
        let st = load_cgm().unwrap_or_else(|| CgmState {
            version: CGM_STATE_VERSION,
            kind: CgmKind::Off as u8,
            ..CgmState::default()
        });
        let kind = st.kind;
        let signal_loss = st.signal_loss;
        let mut cio = EspCgmIo {
            ypso_pump,
            basal_need: st.basal_need,
            pod_basal_milli: 0,
            pod_basal_last: 0,
            #[cfg(feature = "cgm-air")]
            pending_readings: Vec::new(),
        };
        (Box::new(Cgm::new(st, &mut cio)), kind, signal_loss)
    }

    #[cfg(feature = "cgm-air")]
    #[inline(never)]
    fn init_air(kind: u8, signal_loss: bool) -> Box<Air<'static>> {
        let mut aio = EspAirIo;
        let air_st =
            load_air().unwrap_or_else(|| air_state_fresh(None, 0, json_util::now_s(), &mut aio));
        let mut air = Box::new(Air::new(air_st, kind == CgmKind::Air as u8));
        #[cfg(air_replay_embedded)]
        {
            if let Some(replay) = espsim_cgm::AirReplay::open(AIR_REPLAY_BYTES) {
                let leaked: &'static espsim_cgm::AirReplay<'static> = Box::leak(Box::new(replay));
                log::info!("cgm: CareSens Air replay loaded ({} records)", leaked.count);
                air.set_replay_data(&mut aio, Some(leaked));
            } else {
                log::error!("cgm: embedded air-replay.bin invalid; staying synthetic");
            }
        }
        if let Some(key) = store::load_air_key() {
            air.set_key(Some(&key));
        }
        air.set_signal_loss(&mut aio, signal_loss);
        if kind == CgmKind::Air as u8 {
            log::warn!("cgm: CareSens Air PIN {:06}", air.st.pin);
        }
        air
    }

    #[inline(never)]
    pub fn start() {
        let ypso_pump = store::load_pump() == crate::config::PUMP_YPSO;
        let (cgm, _kind, signal_loss) = init_cgm(ypso_pump);

        #[cfg(feature = "cgm-air")]
        let air = init_air(_kind, signal_loss);
        #[cfg(not(feature = "cgm-air"))]
        let _ = signal_loss;

        let _ = BUNDLE.set(Mutex::new(Box::new(CgmBundle {
            cgm,
            #[cfg(feature = "cgm-air")]
            air,
            ypso_pump,
            pod_basal_milli: 0,
            pod_basal_last: 0,
        })));

        let _ = thread::Builder::new()
            .name("cgm".into())
            .stack_size(8192)
            .spawn(|| {
                let mut i = 0u32;
                loop {
                    if i.is_multiple_of(10) {
                        if let Some(m) = BUNDLE.get() {
                            let mut b = m.lock().unwrap();
                            let mut io = make_cgm_io(&b);
                            b.cgm.tick(&mut io);
                            finish_cgm_io(&mut b, io);
                            #[cfg(feature = "cgm-air")]
                            {
                                let mut aio = EspAirIo;
                                b.air.tick(&mut aio);
                            }
                        }
                        crate::ble::adv_watch(json_util::now_s());
                    }
                    if i % 600 == 300 {
                        crate::ble::diag_line();
                    }
                    #[cfg(feature = "cgm-air")]
                    if let Some(m) = BUNDLE.get() {
                        let mut b = m.lock().unwrap();
                        let mut aio = EspAirIo;
                        b.air.service(&mut aio);
                    }
                    i = i.wrapping_add(1);
                    thread::sleep(Duration::from_millis(100));
                }
            });
    }

    pub fn on_connect() {
        if let Some(m) = BUNDLE.get() {
            let mut b = m.lock().unwrap();
            let mut io = make_cgm_io(&b);
            b.cgm.on_connect(&mut io);
            finish_cgm_io(&mut b, io);
        }
    }

    pub fn on_disconnect() {
        if let Some(m) = BUNDLE.get() {
            let mut b = m.lock().unwrap();
            let mut io = make_cgm_io(&b);
            b.cgm.on_disconnect(&mut io);
            b.cgm.tick(&mut io);
            finish_cgm_io(&mut b, io);
        }
    }

    pub fn on_subscribe(chr: CgmChr, on: bool) {
        if let Some(m) = BUNDLE.get() {
            let mut b = m.lock().unwrap();
            let mut io = make_cgm_io(&b);
            b.cgm.on_subscribe(&mut io, chr, on);
            finish_cgm_io(&mut b, io);
        }
    }

    pub fn on_write(chr: CgmChr, data: &[u8]) {
        if let Some(m) = BUNDLE.get() {
            let mut b = m.lock().unwrap();
            let mut io = make_cgm_io(&b);
            b.cgm.on_write(&mut io, chr, data);
            finish_cgm_io(&mut b, io);
        }
    }

    pub fn on_read(chr: CgmChr, out: &mut [u8]) -> usize {
        let Some(m) = BUNDLE.get() else {
            return 0;
        };
        let mut b = m.lock().unwrap();
        let mut io = make_cgm_io(&b);
        let n = b.cgm.on_read(&mut io, chr, out);
        finish_cgm_io(&mut b, io);
        n
    }

    pub fn is_air() -> bool {
        #[cfg(feature = "cgm-air")]
        {
            BUNDLE
                .get()
                .is_some_and(|m| m.lock().unwrap().cgm.st.kind == CgmKind::Air as u8)
        }
        #[cfg(not(feature = "cgm-air"))]
        {
            false
        }
    }

    #[cfg(feature = "cgm-air")]
    pub fn air_on_connect(slot: usize, peer: &AirPeer) -> bool {
        let Some(m) = BUNDLE.get() else {
            return false;
        };
        let mut aio = EspAirIo;
        m.lock().unwrap().air.on_connect(&mut aio, slot, Some(peer))
    }

    #[cfg(feature = "cgm-air")]
    pub fn air_on_disconnect(slot: usize) {
        if let Some(m) = BUNDLE.get() {
            let mut aio = EspAirIo;
            m.lock().unwrap().air.on_disconnect(&mut aio, slot);
        }
    }

    #[cfg(feature = "cgm-air")]
    pub fn air_on_mtu(slot: usize, mtu: u16) {
        if let Some(m) = BUNDLE.get() {
            let mut aio = EspAirIo;
            m.lock().unwrap().air.on_mtu(&mut aio, slot, mtu);
        }
    }

    #[cfg(feature = "cgm-air")]
    pub fn air_on_subscribe(slot: usize, chr: AirChr, on: bool) {
        if let Some(m) = BUNDLE.get() {
            m.lock().unwrap().air.on_subscribe(slot, chr, on);
        }
    }

    #[cfg(feature = "cgm-air")]
    pub fn air_on_identity(slot: usize, id: &AirPeer) {
        if let Some(m) = BUNDLE.get() {
            let mut aio = EspAirIo;
            m.lock().unwrap().air.on_identity(&mut aio, slot, id);
        }
    }

    #[cfg(feature = "cgm-air")]
    pub fn air_pair_allowed(slot: usize) -> bool {
        let Some(m) = BUNDLE.get() else {
            return false;
        };
        let mut aio = EspAirIo;
        m.lock().unwrap().air.pair_allowed(&mut aio, slot)
    }

    #[cfg(feature = "cgm-air")]
    pub fn air_may_pair(slot: usize) -> Option<u32> {
        let m = BUNDLE.get()?;
        let mut b = m.lock().unwrap();
        let mut aio = EspAirIo;
        if b.air.may_pair(&mut aio, slot) {
            Some(b.air.st.pin)
        } else {
            None
        }
    }

    #[cfg(feature = "cgm-air")]
    pub fn air_on_encrypted(slot: usize, id: &AirPeer, authenticated: bool) -> bool {
        let Some(m) = BUNDLE.get() else {
            return false;
        };
        let mut aio = EspAirIo;
        let res = m
            .lock()
            .unwrap()
            .air
            .on_encrypted(&mut aio, slot, id, authenticated, false);
        (res as u8) < (AirBond::RefuseLimit as u8)
    }

    #[cfg(feature = "cgm-air")]
    pub fn air_on_write(slot: usize, chr: AirChr, data: &[u8]) -> i32 {
        let Some(m) = BUNDLE.get() else {
            return 0;
        };
        let mut aio = EspAirIo;
        m.lock().unwrap().air.on_write(&mut aio, slot, chr, data)
    }

    #[cfg(feature = "cgm-air")]
    pub fn air_on_read(slot: usize, chr: AirChr, out: &mut [u8]) -> usize {
        let Some(m) = BUNDLE.get() else {
            return 0;
        };
        m.lock().unwrap().air.on_read(slot, chr, out)
    }

    pub fn status_json() -> String {
        #[cfg(feature = "cgm-eversense")]
        if let Some(e3) = crate::eversense_app::status_json() {
            return format!("{{\"kind\":12,\"e3\":{e3}}}");
        }
        let Some(m) = BUNDLE.get() else {
            return "{\"kind\":0}".to_string();
        };
        let b = m.lock().unwrap();
        let io = make_cgm_io(&b);
        #[allow(unused_mut)]
        let mut s = b.cgm.status_json(&io);
        #[cfg(feature = "cgm-air")]
        if b.cgm.st.kind == CgmKind::Air as u8 && s.ends_with('}') {
            let aio = EspAirIo;
            s.pop();
            s.push_str(",\"air\":");
            s.push_str(&b.air.status_json(&aio));
            s.push('}');
        }
        s
    }

    #[cfg(feature = "cgm-air")]
    fn parse_air_key(s: &str) -> Option<[u8; AIR_KEY_LEN]> {
        if s.len() == AIR_KEY_LEN {
            return s.as_bytes().try_into().ok();
        }
        if s.len() != 2 * AIR_KEY_LEN {
            return None;
        }
        let mut out = [0u8; AIR_KEY_LEN];
        for (i, slot) in out.iter_mut().enumerate() {
            *slot = u8::from_str_radix(&s[2 * i..2 * i + 2], 16).ok()?;
        }
        Some(out)
    }

    pub fn command(body: &str) -> Result<String, &'static str> {
        let m = BUNDLE.get().ok_or("CGM is not running")?;
        let v = json_util::parse_json_obj(body).ok_or("bad json")?;
        let cmd = json_util::j_str(&v, "command").ok_or("want {\"command\": ...}")?;

        #[cfg(feature = "cgm-air")]
        if cmd.starts_with("air") {
            let mut b = m.lock().unwrap();
            let mut aio = EspAirIo;
            match cmd {
                "airPin" => {
                    let pin = json_util::j_i64(&v, "pin").ok_or("the PIN is 6 digits")?;
                    if !(1..=999_999).contains(&pin) {
                        return Err("the PIN is 6 digits");
                    }
                    b.air.set_pin(&mut aio, pin as u32);
                }
                "airRules" => {
                    let dc =
                        json_util::j_i64(&v, "deviceChanges").ok_or("deviceChanges is 0..20")?;
                    let mc = json_util::j_i64(&v, "maxConns").ok_or("maxConns is 1 or 2")?;
                    if !(0..=20).contains(&dc) || (mc != 1 && mc != 2) {
                        return Err("invalid airRules");
                    }
                    b.air.set_rules(
                        &mut aio,
                        dc as u8,
                        json_util::j_bool(&v, "refusePrevious").unwrap_or(true),
                        json_util::j_bool(&v, "sameRepairCounts").unwrap_or(false),
                        mc as u8,
                    );
                }
                "airBehaviour" => {
                    let sw = json_util::j_i64(&v, "sw").ok_or("sw is 13..15")?;
                    if !(13..=15).contains(&sw) {
                        return Err("sw is 13, 14 or 15");
                    }
                    let hr = json_util::j_i64(&v, "handshakeResult")
                        .unwrap_or(0)
                        .clamp(0, 3) as u8;
                    let accept = if json_util::j_bool(&v, "acceptStart").unwrap_or(true) {
                        AIR_ACCEPT_START
                    } else {
                        0
                    } | if json_util::j_bool(&v, "acceptTime").unwrap_or(true) {
                        AIR_ACCEPT_TIME
                    } else {
                        0
                    };
                    let push_held = json_util::j_bool(&v, "pushHeld").unwrap_or(false);
                    b.air
                        .set_behaviour(&mut aio, sw as u8, accept, push_held, hr);
                }
                "airSwitches" => {
                    b.air.set_switches(
                        &mut aio,
                        json_util::j_bool(&v, "gap").unwrap_or(false),
                        json_util::j_bool(&v, "crcError").unwrap_or(false),
                        json_util::j_bool(&v, "ended").unwrap_or(false),
                    );
                }
                "airKey" => {
                    let text = json_util::j_str(&v, "key").unwrap_or("");
                    if text.is_empty() {
                        store::save_air_key(None);
                        b.air.set_key(None);
                    } else {
                        let key = parse_air_key(text)
                            .ok_or("the key is 32 characters, or 64 hex digits")?;
                        store::save_air_key(Some(&key));
                        b.air.set_key(Some(&key));
                    }
                }
                "airHangUp" => {
                    b.air
                        .set_hang_up(&mut aio, json_util::j_bool(&v, "on").unwrap_or(true));
                }
                "airNoValue" => {
                    b.air
                        .set_no_value(&mut aio, json_util::j_bool(&v, "on").unwrap_or(false));
                }
                "airBurst" => {
                    b.air
                        .set_burst(&mut aio, json_util::j_bool(&v, "on").unwrap_or(true));
                }
                "airForgetBond" => {
                    b.air.forget_bond(
                        &mut aio,
                        json_util::j_bool(&v, "resetChanges").unwrap_or(false),
                    );
                }
                "airReset" => {
                    b.air.reset(&mut aio);
                }
                _ => return Err("unknown CGM command"),
            }
            drop(b);
            return Ok(status_json());
        }

        let mut swap_old_name: Option<&'static str> = None;
        {
            let mut b = m.lock().unwrap();
            let mut io = make_cgm_io(&b);
            match cmd {
                "cgmNew" => {
                    let kind_n = json_util::j_i64(&v, "kind").ok_or("missing kind")?;
                    #[allow(unused_mut)]
                    let mut old_name = match b.cgm.st.kind {
                        6 => "G6",
                        7 => "G7",
                        10 => "CareSens Air",
                        _ => "CGM (none)",
                    };
                    #[cfg(feature = "cgm-eversense")]
                    if crate::eversense_app::is_active() {
                        old_name = "Eversense E3";
                    }
                    #[cfg(feature = "cgm-eversense")]
                    if kind_n != 12 {
                        crate::eversense_app::stop();
                    }
                    let id = json_util::j_str(&v, "id").filter(|s| !s.is_empty());
                    match kind_n {
                        0 => {
                            #[cfg(feature = "cgm-air")]
                            b.air.set_on(&mut EspAirIo, false);
                            b.cgm.new_sensor(&mut io, CgmKind::Off, None);
                        }
                        6 | 7 if cfg!(feature = "cgm-dexcom") => {
                            if kind_n == 6 {
                                if let Some(s) = id {
                                    if !cgm_valid_g6_id(s) {
                                        return Err(
                                            "a G6 transmitter id is 6 capital letters and digits",
                                        );
                                    }
                                }
                            }
                            #[cfg(feature = "cgm-air")]
                            b.air.set_on(&mut EspAirIo, false);
                            let kind = if kind_n == 6 {
                                CgmKind::G6
                            } else {
                                CgmKind::G7
                            };
                            b.cgm.new_sensor(&mut io, kind, id);
                        }
                        #[cfg(feature = "cgm-air")]
                        10 => {
                            let serial = json_util::j_str(&v, "serial").filter(|s| !s.is_empty());
                            let pin = json_util::j_i64(&v, "pin").unwrap_or(0);
                            let ahead = json_util::j_i64(&v, "ahead").unwrap_or(0);
                            let want_replay = json_util::j_bool(&v, "replay").unwrap_or(false);
                            if want_replay && b.air.replay_data.is_none() {
                                return Err("this firmware has no recording to replay");
                            }
                            if !(0..AIR_STORE as i64).contains(&ahead) {
                                return Err("ahead is 0 to 143 records");
                            }
                            if let Some(s) = serial {
                                if !air_valid_serial(s) {
                                    return Err("a serial is 10 to 12 capital letters and digits");
                                }
                            }
                            if !(0..=999_999).contains(&pin) {
                                return Err("the PIN is 6 digits");
                            }
                            let mut aio = EspAirIo;
                            b.air.new_sensor(&mut aio, serial, pin as u32);
                            let sn_len = b
                                .air
                                .st
                                .serial
                                .iter()
                                .position(|&c| c == 0)
                                .unwrap_or(b.air.st.serial.len());
                            let sn_str = core::str::from_utf8(&b.air.st.serial[..sn_len])
                                .unwrap_or("")
                                .to_string();
                            let tail = &sn_str[sn_str.len().saturating_sub(4)..];
                            b.cgm.new_sensor(&mut io, CgmKind::Air, Some(tail));
                            if want_replay && b.air.start_replay(&mut aio, ahead as u16) {
                                b.cgm.st.activated = b.air.st.activated;
                                b.cgm.st.session_start = b.air.st.activated;
                                b.cgm.st.warmup_done = b.air.st.activated;
                                b.cgm.st.next_n = 0;
                                b.cgm.st.n_hist = 0;
                                save_cgm(&b.cgm.st);
                            } else if b.cgm.st.activated != b.air.st.activated {
                                b.cgm.st.activated = b.air.st.activated;
                                b.cgm.st.session_start = b.air.st.activated;
                                save_cgm(&b.cgm.st);
                            }
                            b.air.set_on(&mut aio, true);
                        }
                        #[cfg(feature = "cgm-eversense")]
                        12 => {
                            let serial = json_util::j_str(&v, "serial").filter(|s| !s.is_empty());
                            if let Some(s) = serial {
                                if !crate::eversense_app::valid_serial(s) {
                                    return Err("a serial is 4 to 7 digits");
                                }
                            }
                            #[cfg(feature = "cgm-air")]
                            b.air.set_on(&mut EspAirIo, false);
                            b.cgm.new_sensor(&mut io, CgmKind::Off, None);
                            crate::eversense_app::new_sensor(serial)?;
                        }
                        _ => return Err("CGM kind not compiled into this firmware"),
                    }
                    swap_old_name = Some(old_name);
                }
                "cgmGlucose" => {
                    let g = json_util::j_i64(&v, "glucose").ok_or("glucose is 40 to 400 mg/dL")?;
                    if !(40..=400).contains(&g) {
                        return Err("glucose is 40 to 400 mg/dL");
                    }
                    let t = json_util::j_i64(&v, "trend").unwrap_or(0);
                    if !(-50..=50).contains(&t) {
                        return Err("trend is -50 to 50");
                    }
                    b.cgm.set_glucose(&mut io, g as u16, t as i8);
                    #[cfg(feature = "cgm-eversense")]
                    if crate::eversense_app::is_active() {
                        crate::eversense_app::set_glucose(g as u16, t as i8);
                    }
                }
                "cgmState" => {
                    let s = json_util::j_i64(&v, "state").ok_or("state is 0 to 255")?;
                    if !(0..=255).contains(&s) {
                        return Err("state is 0 to 255");
                    }
                    b.cgm.set_state(&mut io, s as u8);
                }
                "cgmSignalLoss" => {
                    let on = json_util::j_bool(&v, "on").ok_or("want {\"on\": true|false}")?;
                    b.cgm.set_signal_loss(&mut io, on);
                    #[cfg(feature = "cgm-air")]
                    b.air.set_signal_loss(&mut EspAirIo, on);
                    #[cfg(feature = "cgm-eversense")]
                    crate::eversense_app::set_signal_loss(on);
                }
                "cgmPattern" => {
                    let pat = json_util::j_i64(&v, "pattern").ok_or("pattern is 0 or 1")?;
                    let src = json_util::j_i64(&v, "source").unwrap_or(0);
                    let isf = json_util::j_i64(&v, "isf").unwrap_or(0);
                    let icr = json_util::j_i64(&v, "icr").unwrap_or(0);
                    let basal = json_util::j_i64(&v, "basalNeed").unwrap_or(0);
                    if (pat != 0 && pat != 1)
                        || (src != 0 && src != 1)
                        || !(0..=400).contains(&isf)
                        || !(0..=100).contains(&icr)
                        || !(0..=500).contains(&basal)
                    {
                        return Err("invalid cgmPattern");
                    }
                    b.cgm.set_pattern(
                        &mut io,
                        if pat == 1 {
                            CgmPattern::Person
                        } else {
                            CgmPattern::Manual
                        },
                        if src == 1 {
                            CgmInsulin::Pump
                        } else {
                            CgmInsulin::SelfDosed
                        },
                        isf as u16,
                        icr as u16,
                        basal as u16,
                    );
                }
                "cgmEat" => {
                    let grams = json_util::j_i64(&v, "grams").ok_or("grams is 1 to 200")?;
                    if !(1..=200).contains(&grams) {
                        return Err("grams is 1 to 200");
                    }
                    b.cgm.eat(&mut io, grams as u16);
                }
                "cgmExercise" => {
                    let mins = json_util::j_i64(&v, "minutes").ok_or("minutes is 5 to 240")?;
                    if !(5..=240).contains(&mins) {
                        return Err("minutes is 5 to 240");
                    }
                    b.cgm.exercise(&mut io, mins as u16);
                }
                "cgmAnubis" => {
                    let on = json_util::j_bool(&v, "on").ok_or("want {\"on\": true|false}")?;
                    b.cgm.set_anubis(&mut io, on);
                }
                "cgmBattery" => {
                    let lvl = json_util::j_i64(&v, "level").ok_or("level is 0 to 2")?;
                    let bat = match lvl {
                        0 => CgmBattery::Normal,
                        1 => CgmBattery::Low,
                        2 => CgmBattery::VeryLow,
                        _ => return Err("level is 0 to 2"),
                    };
                    b.cgm.set_battery(&mut io, bat);
                }
                #[cfg(feature = "cgm-eversense")]
                "e3Battery" => {
                    let pct = json_util::j_i64(&v, "percent").ok_or("percent is 0 to 100")?;
                    if !(0..=100).contains(&pct) {
                        return Err("percent is 0 to 100");
                    }
                    crate::eversense_app::set_battery(pct as u8);
                }
                #[cfg(feature = "cgm-eversense")]
                "e3Signal" => {
                    let pct = json_util::j_i64(&v, "percent").ok_or("percent is 0 to 100")?;
                    if !(0..=100).contains(&pct) {
                        return Err("percent is 0 to 100");
                    }
                    crate::eversense_app::set_signal(pct as u8);
                }
                "cgmForceAdvertise" => b.cgm.force_advertise(&mut io),
                "cgmStopAdvertise" => b.cgm.stop_advertise(&mut io),
                "cgmForceReading" => {
                    b.cgm.force_reading(&mut io);
                    #[cfg(feature = "cgm-eversense")]
                    if crate::eversense_app::is_active() {
                        crate::eversense_app::force_reading();
                    }
                }
                "cgmSkipWarmup" => b.cgm.skip_warmup(&mut io),
                _ => return Err("unknown CGM command"),
            }
            finish_cgm_io(&mut b, io);
        }
        if let Some(old) = swap_old_name {
            crate::ble::forget_half(true, old);
        }
        Ok(status_json())
    }

    pub fn display_status(s: &mut SimStatus) -> bool {
        let Some(m) = BUNDLE.get() else {
            return false;
        };
        let b = m.lock().unwrap();
        let kind = b.cgm.st.kind;
        if kind == CgmKind::Off as u8 {
            return false;
        }
        let state = cgm_current_state(&b.cgm.st, json_util::now_s());
        #[allow(unused_mut)]
        let mut connected = b.cgm.connected;
        let glucose = b.cgm.latest().map(|r| r.glucose).unwrap_or(0);
        let signal_loss = b.cgm.st.signal_loss;

        #[cfg(feature = "cgm-air")]
        let (ended, pin) = if kind == CgmKind::Air as u8 {
            connected = (0..AIR_CONNS).any(|i| b.air.conn[i].used);
            (b.air.st.ended, b.air.st.pin)
        } else {
            (false, 0)
        };
        #[cfg(not(feature = "cgm-air"))]
        let (ended, pin) = (false, 0u32);

        s.name.set(if kind == CgmKind::G6 as u8 {
            "G6"
        } else if kind == CgmKind::G7 as u8 {
            "G7"
        } else {
            "Air"
        });
        s.connected = connected;
        if kind == CgmKind::Air as u8 {
            s.code.set(&format!("{:06}", pin % 1_000_000));
            s.code_label.set("pin");
        } else {
            let id_len = b
                .cgm
                .st
                .id
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(b.cgm.st.id.len());
            if let Ok(id_str) = core::str::from_utf8(&b.cgm.st.id[..id_len]) {
                s.code.set(id_str);
            }
            s.code_label.set("tx");
        }
        let text = if ended {
            "ended".into()
        } else if signal_loss {
            "signal loss".into()
        } else {
            match state {
                CGM_STATE_OK => {
                    if glucose != 0 {
                        format!("{glucose} mg/dL")
                    } else {
                        "no reading".into()
                    }
                }
                CGM_STATE_WARMUP => "warmup".into(),
                CGM_STATE_STOPPED => "stopped".into(),
                CGM_STATE_G6_SESSION_FAILURE => "sess failed".into(),
                CGM_STATE_G7_TEMPORARY_ISSUE => "temp issue".into(),
                CGM_STATE_G7_EXPIRED => "expired".into(),
                CGM_STATE_G7_FAILED => "failed".into(),
                CGM_STATE_G7_SESSION_ENDED => "ended".into(),
                x => format!("state {x}"),
            }
        };
        s.state.set(&text);
        true
    }
}

#[cfg(any(feature = "cgm-dexcom", feature = "cgm-air"))]
pub use inner::*;

#[cfg(not(any(feature = "cgm-dexcom", feature = "cgm-air")))]
pub fn start() {}
#[cfg(not(any(feature = "cgm-dexcom", feature = "cgm-air")))]
pub fn is_air() -> bool {
    false
}
#[cfg(not(any(feature = "cgm-dexcom", feature = "cgm-air")))]
pub fn status_json() -> String {
    "{\"kind\":0}".to_string()
}
#[cfg(not(any(feature = "cgm-dexcom", feature = "cgm-air")))]
pub fn command(_body: &str) -> Result<String, &'static str> {
    Err("no CGM compiled into this firmware")
}
#[cfg(not(any(feature = "cgm-dexcom", feature = "cgm-air")))]
pub fn display_status(_s: &mut espsim_core::screen::SimStatus) -> bool {
    false
}
