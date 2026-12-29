//! Tandem pump lifecycle, BLE link handling, framing dispatch, and pairing controls.
//!
//! SPDX-License-Identifier: GPL-3.0-or-later

use alloc::alloc::{alloc_zeroed, handle_alloc_error, Layout};
use alloc::boxed::Box;
use core::ptr;

use crate::frame::{
    td_body_build, td_chunk_for_mtu, td_fragment, td_fragment_count, td_signature_ok, Reassembly,
    TdMessage, TdReassembly, TD_BODY_MAX, TD_FRAGMENTS_MAX, TD_FRAGMENT_MAX, TD_TRAILER,
};
use crate::msgs::{
    td_msg_find, ApiVersionResponse, TdChr, TdMsg, TimeSinceResetResponse, TD_MSG_REQUEST,
    TD_MSG_SIGNED, TD_MSG_TABLE,
};
use crate::state::{
    td_chr_writable, TandemIo, TandemPump, TandemState, TdBasalCycle, TdCartridge, TdIobDose,
    TdJpakeStep, TdPairingState, TdRequest, TD_ERROR_INVALID_AUTHENTICATION, TD_IOB_BOLUSES_MAX,
    TD_IOB_DEVIATIONS_MAX, TD_KEY_MAX,
};

const PLACEHOLDER_KEY: &[u8] = b"IGNORE_HMAC_SIGNATURE_EXCEPTION";

/// Signed messages that `faketandem` neither signs with the session key nor verifies.
fn signed_by_no_one(msg: TdMsg) -> bool {
    matches!(
        msg,
        TdMsg::JoinFSL3Response
            | TdMsg::SetConfigurableFeatureResponse
            | TdMsg::SetRuntimeConfigResponse
            | TdMsg::JoinFSL3Request
            | TdMsg::SetConfigurableFeatureRequest
            | TdMsg::SetRuntimeConfigRequest
    )
}

fn request_fits(id: TdMsg, len: usize) -> bool {
    let info = id.info();
    if id == TdMsg::ApiVersionRequest {
        return len == 0;
    }
    let want = usize::from(info.size)
        + if (info.flags & TD_MSG_SIGNED) != 0 {
            TD_TRAILER
        } else {
            0
        };
    len == want
}

impl TandemPump {
    pub fn new(st: TandemState, io: &mut dyn TandemIo) -> Self {
        let now = io.now_ms();
        let mut p = Self {
            st,
            started_ms: now,
            connected: false,
            att_mtu: 23,
            subscribed: [false; TdChr::COUNT],
            rx: core::array::from_fn(|_| TdReassembly::new()),
            authenticated: false,
            auth_key: [0u8; TD_KEY_MAX],
            auth_key_len: 0,
            jpake_step: TdJpakeStep::Idle,
            jpake: None,
            jpake_quick: false,
            jpake_round2_failed: false,
            jpake_client1: [0u8; 330],
            jpake_server1: [0u8; 330],
            jpake_secret: [0u8; 32],
            jpake_nonce3: [0u8; 8],
            dirty: false,
            drifted: false,
            saved_ms: now,
            last_tick_ms: now,
            battery_drain: 0.0,
            low_reservoir_raised: false,
            low_battery_raised: false,
            history_streams: 0,
            iob_boluses: [TdIobDose::default(); TD_IOB_BOLUSES_MAX],
            iob_deviations: [TdIobDose::default(); TD_IOB_DEVIATIONS_MAX],
            n_iob_boluses: 0,
            n_iob_deviations: 0,
            cycle: TdBasalCycle::default(),
            cartridge: TdCartridge::default(),
            history_ring: None,
            history_capacity: 0,
            history_kept: 0,
        };
        p.delivery_init(io);
        p
    }

    /// Allocate and initialize a [`TandemPump`] directly on the heap so
    /// embedded callers do not stage `TandemPump` / `TandemState` on the stack.
    #[inline(never)]
    pub fn new_boxed(st: &TandemState, io: &mut dyn TandemIo) -> Box<Self> {
        let now = io.now_ms();
        let layout = Layout::new::<Self>();
        let raw = unsafe { alloc_zeroed(layout) as *mut Self };
        if raw.is_null() {
            handle_alloc_error(layout);
        }
        unsafe {
            ptr::copy_nonoverlapping(st as *const TandemState, ptr::addr_of_mut!((*raw).st), 1);
            ptr::write(ptr::addr_of_mut!((*raw).started_ms), now);
            ptr::write(ptr::addr_of_mut!((*raw).att_mtu), 23);
            ptr::write(ptr::addr_of_mut!((*raw).jpake_step), TdJpakeStep::Idle);
            ptr::write(ptr::addr_of_mut!((*raw).jpake), None);
            ptr::write(ptr::addr_of_mut!((*raw).saved_ms), now);
            ptr::write(ptr::addr_of_mut!((*raw).last_tick_ms), now);
            ptr::write(ptr::addr_of_mut!((*raw).cycle), TdBasalCycle::default());
            ptr::write(ptr::addr_of_mut!((*raw).cartridge), TdCartridge::default());
            ptr::write(ptr::addr_of_mut!((*raw).history_ring), None);
        }
        let mut p = unsafe { Box::from_raw(raw) };
        p.delivery_init(io);
        p
    }

    pub fn set_pairing_state(&mut self, io: &mut dyn TandemIo, state: TdPairingState) {
        if state as u8 == self.st.pairing_state {
            return;
        }
        self.st.pairing_state = state as u8;
        self.changed();
        if state == TdPairingState::NotDiscoverable && self.connected {
            self.drop_link(io, "the pump is no longer discoverable");
        }
    }

    pub fn set_pairing_code(&mut self, io: &mut dyn TandemIo, six_digits: &str) -> bool {
        let b = six_digits.as_bytes();
        if b.len() != 6 || !b.iter().all(|c| c.is_ascii_digit()) {
            return false;
        }
        if &self.st.pairing_code[..6] != b || self.st.pairing_code[6] != 0 {
            self.st.pairing_code.fill(0);
            self.st.pairing_code[..6].copy_from_slice(b);
            self.changed();
            if self.connected {
                self.drop_link(io, "the pairing code changed");
            }
        }
        true
    }

    pub fn forget_pairing(&mut self, io: &mut dyn TandemIo) {
        self.st.paired = false;
        self.st.long_term_key.fill(0);
        self.changed();
        if self.connected {
            self.drop_link(io, "the pairing was forgotten");
        }
    }

    pub fn set_authenticated(&mut self, key: &[u8]) {
        self.authenticated = true;
        let len = key.len().min(TD_KEY_MAX);
        self.auth_key_len = len;
        self.auth_key[..len].copy_from_slice(&key[..len]);
    }

    fn session_reset(&mut self) {
        self.authenticated = false;
        self.auth_key_len = 0;
        self.auth_key.fill(0);
        self.pairing_reset();
        for r in &mut self.rx {
            r.reset();
        }
    }

    pub fn on_connect(&mut self, att_mtu: u16) -> bool {
        if self.connected || self.st.pairing_state == TdPairingState::NotDiscoverable as u8 {
            return false;
        }
        self.connected = true;
        self.att_mtu = att_mtu.max(23);
        self.subscribed.fill(false);
        self.session_reset();
        true
    }

    pub fn on_mtu(&mut self, att_mtu: u16) {
        if self.connected {
            self.att_mtu = att_mtu.max(23);
        }
    }

    pub fn on_disconnect(&mut self) {
        if !self.connected {
            return;
        }
        self.connected = false;
        self.att_mtu = 23;
        self.subscribed.fill(false);
        self.session_reset();
    }

    pub fn on_subscribe(&mut self, chr: TdChr, on: bool) {
        if self.connected {
            self.subscribed[chr as usize] = on;
        }
    }

    pub fn drop_link(&mut self, io: &mut dyn TandemIo, why: &str) {
        self.log_fmt(io, format_args!("dropping the phone: {why}"));
        io.disconnect();
    }

    pub fn send(&mut self, io: &mut dyn TandemIo, msg: TdMsg, tx_id: u8, cargo: &[u8]) {
        let info = msg.info();
        let chr = info.chr;
        if !self.connected || !self.subscribed[chr as usize] {
            self.log_fmt(
                io,
                format_args!("{} not sent: the phone is not subscribed", info.name),
            );
            return;
        }
        let is_signed = (info.flags & TD_MSG_SIGNED) != 0;
        let (key, since_reset): (Option<&[u8]>, u32) = if !is_signed {
            (None, 0)
        } else if self.auth_key_len == 0 || signed_by_no_one(msg) {
            (Some(PLACEHOLDER_KEY), 0)
        } else {
            (
                Some(&self.auth_key[..self.auth_key_len]),
                self.time_since_reset(io),
            )
        };
        let mut body = [0u8; TD_BODY_MAX];
        let len = td_body_build(info.opcode, tx_id, cargo, key, since_reset, &mut body);
        if len == 0 {
            self.log_fmt(
                io,
                format_args!(
                    "{} not sent: {} bytes of cargo is too much",
                    info.name,
                    cargo.len()
                ),
            );
            return;
        }
        let chunk = td_chunk_for_mtu(self.att_mtu);
        let total = td_fragment_count(len, chunk);
        if total > TD_FRAGMENTS_MAX {
            self.log_fmt(
                io,
                format_args!("{} not sent: {total} fragments", info.name),
            );
            return;
        }
        let mut frag = [0u8; TD_FRAGMENT_MAX];
        for i in 0..total {
            let flen = td_fragment(&body[..len], tx_id, chunk, i, &mut frag);
            io.notify(chr, &frag[..flen]);
        }
    }

    pub fn reply(
        &mut self,
        io: &mut dyn TandemIo,
        rq: &TdRequest<'_>,
        response: TdMsg,
        cargo: &[u8],
    ) {
        self.send(io, response, rq.tx_id, cargo);
    }

    pub fn reply_status(
        &mut self,
        io: &mut dyn TandemIo,
        rq: &TdRequest<'_>,
        response: TdMsg,
        status: u8,
    ) {
        self.reply(io, rq, response, &[status]);
    }

    pub fn reply_error(&mut self, io: &mut dyn TandemIo, rq: &TdRequest<'_>, code: u8) {
        let cargo = [rq.id.info().opcode, code];
        self.reply(io, rq, TdMsg::ErrorResponse, &cargo);
    }

    fn answer_by_name(&mut self, io: &mut dyn TandemIo, rq: &TdRequest<'_>) {
        let name = rq.id.info().name;
        let stem = name.strip_suffix("Request").unwrap_or(name);
        for (i, other) in TD_MSG_TABLE.iter().enumerate() {
            if let Some(rest) = other.name.strip_prefix(stem) {
                if rest == "Response" {
                    if let Some(resp) = TdMsg::from_usize(i) {
                        self.reply(io, rq, resp, &[]);
                        return;
                    }
                }
            }
        }
        self.log_fmt(io, format_args!("{name}: not answered"));
    }

    fn dispatch(&mut self, io: &mut dyn TandemIo, chr: TdChr, msg: &TdMessage<'_>) {
        let Some(id) = (if msg.opcode != 0 {
            td_msg_find(chr, msg.opcode, true)
        } else {
            None
        }) else {
            self.log_fmt(
                io,
                format_args!(
                    "no request has opcode {} on characteristic {}",
                    msg.opcode, chr as u8
                ),
            );
            return;
        };
        let info = id.info();
        let payload = msg.payload();
        if !request_fits(id, payload.len()) {
            self.log_fmt(
                io,
                format_args!(
                    "{}: {} bytes of cargo is not its length",
                    info.name,
                    payload.len()
                ),
            );
            return;
        }
        let is_signed = (info.flags & TD_MSG_SIGNED) != 0;
        let cargo = if is_signed {
            &payload[..payload.len() - TD_TRAILER]
        } else {
            payload
        };
        let rq = TdRequest {
            chr,
            id,
            tx_id: msg.tx_id,
            cargo,
        };

        // Check signature for handlers that require a session FIRST (Wait: in C,
        // `needs_session` is checked before `td_signature_ok`!).
        let needs_session = self.handler_needs_session(id);
        if needs_session && !self.authenticated {
            self.log_fmt(
                io,
                format_args!("{}: not answered before pairing", info.name),
            );
            return;
        }
        if is_signed
            && !signed_by_no_one(id)
            && td_signature_ok(msg, &self.auth_key[..self.auth_key_len]).is_none()
        {
            self.log_fmt(
                io,
                format_args!(
                    "{}: refused, its signature is not the session key's",
                    info.name
                ),
            );
            self.reply_error(io, &rq, TD_ERROR_INVALID_AUTHENTICATION);
            return;
        }

        if self.dispatch_core(io, &rq) {
            return;
        }
        if self.dispatch_pairing(io, &rq) {
            return;
        }
        if self.dispatch_status(io, &rq).is_some() {
            return;
        }
        if self.dispatch_settings(io, &rq).is_some() {
            return;
        }
        if self.dispatch_control(io, &rq).is_some() {
            return;
        }
        if self.dispatch_history(io, &rq).is_some() {
            return;
        }
        if self.dispatch_cartridge(io, &rq).is_some() {
            return;
        }
        self.answer_by_name(io, &rq);
    }

    fn handler_needs_session(&self, id: TdMsg) -> bool {
        // Core, pairing, and 4 version info requests do NOT require a session.
        if matches!(
            id,
            TdMsg::ApiVersionRequest
                | TdMsg::TimeSinceResetRequest
                | TdMsg::CentralChallengeRequest
                | TdMsg::PumpChallengeRequest
                | TdMsg::Jpake1aRequest
                | TdMsg::Jpake1bRequest
                | TdMsg::Jpake2Request
                | TdMsg::Jpake3SessionKeyRequest
                | TdMsg::Jpake4KeyConfirmationRequest
                | TdMsg::PumpVersionRequest
                | TdMsg::PumpVersionBRequest
                | TdMsg::BleSoftwareInfoRequest
                | TdMsg::CommonSoftwareInfoRequest
        ) {
            return false;
        }
        // Only known handlers set needs_session = true; unknown requests fall through to answer_by_name.
        crate::handlers_status::is_status_handler(id)
            || crate::handlers_settings::is_settings_handler(id)
            || crate::handlers_control::is_control_handler(id)
            || matches!(
                id,
                TdMsg::HistoryLogStatusRequest
                    | TdMsg::HistoryLogRequest
                    | TdMsg::LoadStatusRequest
                    | TdMsg::EnterChangeCartridgeModeRequest
                    | TdMsg::ExitChangeCartridgeModeRequest
                    | TdMsg::EnterFillTubingModeRequest
                    | TdMsg::ExitFillTubingModeRequest
                    | TdMsg::FillCannulaRequest
            )
    }

    fn dispatch_core(&mut self, io: &mut dyn TandemIo, rq: &TdRequest<'_>) -> bool {
        match rq.id {
            TdMsg::ApiVersionRequest => {
                let m = ApiVersionResponse {
                    major_version: u16::from(self.st.api_major),
                    minor_version: u16::from(self.st.api_minor),
                };
                let mut cargo = [0u8; ApiVersionResponse::SIZE];
                let n = m.encode(&mut cargo);
                self.reply(io, rq, TdMsg::ApiVersionResponse, &cargo[..n]);
                true
            }
            TdMsg::TimeSinceResetRequest => {
                let m = TimeSinceResetResponse {
                    current_time: self.pump_time(io),
                    pump_time_since_reset: self.time_since_reset(io),
                };
                let mut cargo = [0u8; TimeSinceResetResponse::SIZE];
                let n = m.encode(&mut cargo);
                self.reply(io, rq, TdMsg::TimeSinceResetResponse, &cargo[..n]);
                true
            }
            _ => false,
        }
    }

    pub fn on_write(&mut self, io: &mut dyn TandemIo, chr: TdChr, data: &[u8]) {
        if !self.connected || !td_chr_writable(chr) {
            return;
        }
        if chr == TdChr::QualifyingEvents {
            return;
        }
        let mut rx = self.rx[chr as usize].clone();
        let done = match rx.add(data) {
            Reassembly::Complete(msg) => {
                let mut body_copy = [0u8; TD_BODY_MAX];
                let blen = msg.body.len();
                body_copy[..blen].copy_from_slice(msg.body);
                Some((
                    msg.opcode,
                    msg.tx_id,
                    msg.payload_offset,
                    msg.payload_len,
                    body_copy,
                    blen,
                ))
            }
            _ => None,
        };
        self.rx[chr as usize] = rx;
        if let Some((opcode, tx_id, payload_offset, payload_len, body_copy, blen)) = done {
            let msg_owned = TdMessage {
                opcode,
                tx_id,
                body: &body_copy[..blen],
                payload_offset,
                payload_len,
            };
            self.dispatch(io, chr, &msg_owned);
        }
    }
}

/// Ensures `TD_MSG_REQUEST` is re-exported cleanly in `lib.rs` (kept in scope check).
#[allow(dead_code)]
const _CHECK_REQ_FLAG: u8 = TD_MSG_REQUEST;
