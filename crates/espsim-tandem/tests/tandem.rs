//! Complete port of `test/host/test_tandem.c` plus generated `faketandem`
//! message codec vectors and golden session transcripts.
//!
//! SPDX-License-Identifier: GPL-3.0-or-later

// Generated, so not formatted; in their own folder so that Cargo does not take
// them for tests of their own.
#[rustfmt::skip]
#[path = "generated/golden_msgs.rs"]
mod golden_msgs;
#[rustfmt::skip]
#[path = "generated/golden_tandem.rs"]
mod golden_tandem;

use espsim_crypto::{
    hmac_sha256, EcJpake, EcJpakeRole, JPAKE_CLIENT_R2_LEN, JPAKE_R1_LEN, JPAKE_SERVER_R2_LEN,
};
use espsim_tandem::msgs::*;
use espsim_tandem::*;

const JPAKE_HALF: usize = 165;
const TEST_KEY: [u8; 32] = [
    1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 0, 0,
];

fn counting_random(state: &mut u32, out: &mut [u8]) {
    for b in out.iter_mut() {
        *state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        *b = (*state >> 24) as u8;
    }
}

struct Sent {
    chr: TdChr,
    data: Vec<u8>,
}

struct BoardIo {
    now_ms: i64,
    seed: u32,
    sent: Vec<Sent>,
    drops: usize,
    drop_pending: bool,
    saves: usize,
    saved: Option<TandemState>,
}

impl BoardIo {
    fn new() -> Self {
        Self {
            now_ms: 1_773_480_413_000,
            seed: 99,
            sent: Vec::new(),
            drops: 0,
            drop_pending: false,
            saves: 0,
            saved: None,
        }
    }

    fn flush_drop(&mut self, pump: &mut TandemPump) {
        if self.drop_pending {
            self.drop_pending = false;
            pump.on_disconnect();
        }
    }
}

impl TandemIo for BoardIo {
    fn now_ms(&self) -> i64 {
        self.now_ms
    }

    fn utc_offset_s(&self) -> i32 {
        0
    }

    fn random(&mut self, out: &mut [u8]) {
        counting_random(&mut self.seed, out);
    }

    fn notify(&mut self, chr: TdChr, data: &[u8]) {
        self.sent.push(Sent {
            chr,
            data: data.to_vec(),
        });
    }

    fn disconnect(&mut self) {
        self.drops += 1;
        self.drop_pending = true;
    }

    fn save(&mut self, state: &TandemState) {
        self.saves += 1;
        self.saved = Some(state.clone());
    }
}

struct Harness {
    io: BoardIo,
    pump: TandemPump,
    phone_tx: u8,
    heard_at: usize,
}

#[derive(Default)]
struct Heard {
    chr: Option<TdChr>,
    event: u32,
    opcode: u8,
    tx_id: u8,
    cargo: Vec<u8>,
}

impl Harness {
    fn start(st: Option<TandemState>) -> Self {
        let mut io = BoardIo::new();
        let pump = TandemPump::new(st.unwrap_or_default(), &mut io);
        Self {
            io,
            pump,
            phone_tx: 0,
            heard_at: 0,
        }
    }

    fn connect(&mut self, mtu: u16) {
        assert!(self.pump.on_connect(mtu));
        for c in 0..TdChr::COUNT as u8 {
            self.pump.on_subscribe(TdChr::from_u8(c).unwrap(), true);
        }
    }

    fn pair_with_test_key(&mut self) {
        self.connect(23);
        self.pump.set_authenticated(&TEST_KEY);
    }

    fn exchange(&mut self, chr: TdChr, request: TdMsg, cargo: &[u8]) -> Vec<u8> {
        self.phone_tx = self.phone_tx.wrapping_add(1);
        let mut body = [0u8; TD_BODY_MAX];
        let len = td_body_build(
            request.info().opcode,
            self.phone_tx,
            cargo,
            None,
            0,
            &mut body,
        );
        self.io.sent.clear();
        let mut frag = [0u8; TD_FRAGMENT_MAX];
        for i in 0..td_fragment_count(len, TD_CHUNK_DEFAULT) {
            let flen = td_fragment(&body[..len], self.phone_tx, TD_CHUNK_DEFAULT, i, &mut frag);
            self.pump.on_write(&mut self.io, chr, &frag[..flen]);
            self.io.flush_drop(&mut self.pump);
        }
        let mut r = TdReassembly::new();
        for s in &self.io.sent {
            if let Reassembly::Complete(msg) = r.add(&s.data) {
                let want = request.info().pair.expect("request has pair").info();
                assert_eq!(msg.opcode, want.opcode);
                assert_eq!(msg.tx_id, self.phone_tx);
                assert_eq!(s.chr, want.chr);
                return msg.payload().to_vec();
            }
        }
        Vec::new()
    }

    fn phone_request(&mut self, request: TdMsg, cargo: &[u8]) -> u8 {
        let info = request.info();
        self.phone_tx = self.phone_tx.wrapping_add(1);
        let key = if (info.flags & TD_MSG_SIGNED) != 0 {
            Some(TEST_KEY.as_slice())
        } else {
            None
        };
        let mut body = [0u8; TD_BODY_MAX];
        let len = td_body_build(info.opcode, self.phone_tx, cargo, key, 0, &mut body);
        self.io.sent.clear();
        self.heard_at = 0;
        let mut frag = [0u8; TD_FRAGMENT_MAX];
        for i in 0..td_fragment_count(len, TD_CHUNK_DEFAULT) {
            let flen = td_fragment(&body[..len], self.phone_tx, TD_CHUNK_DEFAULT, i, &mut frag);
            self.pump.on_write(&mut self.io, info.chr, &frag[..flen]);
            self.io.flush_drop(&mut self.pump);
        }
        self.phone_tx
    }

    fn heard(&mut self) -> Option<Heard> {
        let mut r = TdReassembly::new();
        while self.heard_at < self.io.sent.len() {
            let s = &self.io.sent[self.heard_at];
            self.heard_at += 1;
            if s.chr == TdChr::QualifyingEvents {
                return Some(Heard {
                    chr: Some(s.chr),
                    event: u32::from_le_bytes(s.data[..4].try_into().unwrap()),
                    ..Heard::default()
                });
            }
            if let Reassembly::Complete(msg) = r.add(&s.data) {
                let id = td_msg_find(s.chr, msg.opcode, false);
                let is_signed = id.is_some_and(|m| (m.info().flags & TD_MSG_SIGNED) != 0);
                let payload = msg.payload();
                let len = payload.len() - if is_signed { TD_TRAILER } else { 0 };
                return Some(Heard {
                    chr: Some(s.chr),
                    event: 0,
                    opcode: msg.opcode,
                    tx_id: msg.tx_id,
                    cargo: payload[..len].to_vec(),
                });
            }
        }
        None
    }

    fn heard_event(&mut self, bits: u32) -> bool {
        matches!(
            self.heard(),
            Some(h) if h.chr == Some(TdChr::QualifyingEvents) && h.event == bits
        )
    }

    fn heard_message(&mut self, id: TdMsg, tx_id: u8, cargo: &[u8]) -> bool {
        let info = id.info();
        matches!(
            self.heard(),
            Some(h)
                if h.chr == Some(info.chr)
                    && h.opcode == info.opcode
                    && h.tx_id == tx_id
                    && h.cargo == cargo
        )
    }

    fn heard_nothing(&self) -> bool {
        self.heard_at == self.io.sent.len()
    }

    fn answered(&mut self, request: TdMsg, cargo: &[u8], want: &[u8]) -> bool {
        let tx = self.phone_request(request, cargo);
        let pair = request.info().pair.unwrap();
        self.heard_message(pair, tx, want) && self.heard_nothing()
    }

    fn seconds_pass(&mut self, n: usize) {
        self.io.sent.clear();
        self.heard_at = 0;
        for _ in 0..n {
            self.io.now_ms += 1000;
            self.pump.tick(&mut self.io);
            self.io.flush_drop(&mut self.pump);
        }
    }

    fn confirm_key(&mut self, secret: &[u8; 32]) -> Option<[u8; 32]> {
        let reply = self.exchange(
            TdChr::Authorization,
            TdMsg::Jpake3SessionKeyRequest,
            &[0, 0],
        );
        if reply.len() != 18 {
            return None;
        }
        let nonce: [u8; 8] = reply[2..10].try_into().unwrap();
        let key = td_session_key(&nonce, secret);
        let mut rq = [0u8; 50];
        rq[2..10].copy_from_slice(b"phonenon");
        let dig = hmac_sha256(&key, &rq[2..10]);
        rq[18..50].copy_from_slice(&dig);
        let reply4 = self.exchange(
            TdChr::Authorization,
            TdMsg::Jpake4KeyConfirmationRequest,
            &rq,
        );
        if reply4.len() != 50 {
            return None;
        }
        let want_dig = hmac_sha256(&key, &reply4[2..10]);
        assert_eq!(&want_dig, &reply4[18..50]);
        Some(key)
    }

    fn phone_pair(&mut self, code: &str) -> Option<([u8; 32], [u8; 32])> {
        let mut seed = 4242u32;
        let mut rng = |out: &mut [u8]| counting_random(&mut seed, out);
        let mut me = EcJpake::new(EcJpakeRole::Client, code.as_bytes()).ok()?;
        let mut mine = [0u8; JPAKE_R1_LEN];
        me.write_round1(&mut rng, &mut mine).ok()?;

        let mut rq = [0u8; 2 + JPAKE_HALF];
        rq[2..].copy_from_slice(&mine[..JPAKE_HALF]);
        let r1a = self.exchange(TdChr::Authorization, TdMsg::Jpake1aRequest, &rq);
        if r1a.len() != 2 + JPAKE_HALF {
            return None;
        }
        let mut theirs = [0u8; JPAKE_R1_LEN];
        theirs[..JPAKE_HALF].copy_from_slice(&r1a[2..]);

        rq[2..].copy_from_slice(&mine[JPAKE_HALF..]);
        let r1b = self.exchange(TdChr::Authorization, TdMsg::Jpake1bRequest, &rq);
        if r1b.len() != 2 + JPAKE_HALF {
            return None;
        }
        theirs[JPAKE_HALF..].copy_from_slice(&r1b[2..]);
        me.read_round1(&theirs).ok()?;

        let mut r2_rq = [0u8; 2 + JPAKE_CLIENT_R2_LEN];
        let r2_len = me.write_round2(&mut rng, &mut r2_rq[2..]).ok()?;
        assert_eq!(r2_len, JPAKE_CLIENT_R2_LEN);
        let r2 = self.exchange(TdChr::Authorization, TdMsg::Jpake2Request, &r2_rq);
        if r2.len() != 2 + JPAKE_SERVER_R2_LEN {
            return None;
        }
        me.read_round2(&r2[2..]).ok()?;
        let secret = me.derive_secret().ok()?;
        let key = self.confirm_key(&secret)?;
        Some((secret, key))
    }
}

#[test]
fn messages_against_faketandem() {
    let n = golden_msgs::check_all_msg_vectors();
    assert!(n > 200);
}

#[test]
fn message_table() {
    assert_eq!(TdMsg::ApiVersionRequest.info().name, "ApiVersionRequest");
    assert_eq!(
        TdMsg::ApiVersionRequest.info().pair,
        Some(TdMsg::ApiVersionResponse)
    );
    assert_eq!(
        TdMsg::ApiVersionResponse.info().pair,
        Some(TdMsg::ApiVersionRequest)
    );
    assert_eq!(
        td_msg_find(
            TdChr::CurrentStatus,
            TdMsg::ApiVersionRequest.info().opcode,
            true
        ),
        Some(TdMsg::ApiVersionRequest)
    );
    assert_eq!(
        td_msg_find(TdChr::CurrentStatus, ApiVersionResponse::OPCODE, false),
        Some(TdMsg::ApiVersionResponse)
    );
    assert_eq!(
        td_msg_find(TdChr::Control, InitiateBolusRequest::OPCODE, true),
        Some(TdMsg::InitiateBolusRequest)
    );
    assert!((TdMsg::InitiateBolusRequest.info().flags & TD_MSG_SIGNED) != 0);
    assert!((TdMsg::InitiateBolusRequest.info().flags & TD_MSG_MODIFIES_INSULIN) != 0);
    assert_eq!(td_msg_find(TdChr::Control, 0x01, true), None);

    for (i, info) in TD_MSG_TABLE.iter().enumerate() {
        if (info.flags & TD_MSG_REQUEST) != 0 && info.chr != TdChr::ControlStream {
            assert_eq!(
                td_msg_find(info.chr, info.opcode, true),
                TdMsg::from_usize(i),
                "lookup mismatch for {}",
                info.name
            );
        }
    }
}

#[test]
fn frames_against_faketandem() {
    for g in golden_tandem::GOLDEN_TD_FRAMES {
        let mut body = [0u8; TD_BODY_MAX];
        let key = if g.is_signed { Some(g.key) } else { None };
        let n = td_body_build(g.opcode, g.tx_id, g.cargo, key, g.since_reset, &mut body);
        assert!(n > 0, "{}", g.name);
        assert_eq!(td_fragment_count(n, g.chunk), g.n_frames, "{}", g.name);

        let mut r = TdReassembly::new();
        let mut off = 0usize;
        let mut completed = None;
        for i in 0..g.n_frames {
            let mut frag = [0u8; TD_FRAGMENT_MAX];
            let flen = td_fragment(&body[..n], g.tx_id, g.chunk, i, &mut frag);
            let want_len = usize::from(g.frames[off]);
            let want = &g.frames[off + 1..off + 1 + want_len];
            assert_eq!(&frag[..flen], want, "{} frag {i}", g.name);
            off += 1 + want_len;
            match r.add(want) {
                Reassembly::Incomplete => assert!(i + 1 < g.n_frames),
                Reassembly::Complete(msg) => {
                    assert_eq!(i + 1, g.n_frames);
                    completed = Some((
                        msg.opcode,
                        msg.tx_id,
                        msg.body.to_vec(),
                        msg.payload_offset,
                        msg.payload_len,
                    ));
                }
                Reassembly::Invalid => panic!("invalid fragment in {}", g.name),
            }
        }
        assert_eq!(off, g.frames.len());
        let mut tmp = [0u8; TD_FRAGMENT_MAX];
        assert_eq!(
            td_fragment(&body[..n], g.tx_id, g.chunk, g.n_frames, &mut tmp),
            0
        );

        let (opcode, tx_id, body_vec, poff, plen) = completed.unwrap();
        assert_eq!(opcode, g.opcode);
        assert_eq!(tx_id, g.tx_id);
        let msg = TdMessage {
            opcode,
            tx_id,
            body: &body_vec,
            payload_offset: poff,
            payload_len: plen,
        };
        if g.is_signed {
            assert_eq!(td_signature_ok(&msg, g.key), Some(g.since_reset));
            assert_eq!(&msg.payload()[..msg.payload_len - TD_TRAILER], g.cargo);
            assert_eq!(td_signature_ok(&msg, &[1, 2, 3, 4]), None);
        } else {
            assert_eq!(msg.payload(), g.cargo);
        }
    }
}

#[test]
fn reassembly_refuses_damage() {
    let mut body = [0u8; TD_BODY_MAX];
    let mut frag = [0u8; TD_FRAGMENT_MAX];
    let mut cargo = [0u8; 30];
    cargo[..3].copy_from_slice(&[1, 2, 3]);
    let n = td_body_build(0x29, 7, &cargo, None, 0, &mut body);
    let mut r = TdReassembly::new();

    // Flipped byte invalidates CRC
    let flen = td_fragment(&body[..n], 7, TD_CHUNK_DEFAULT, 0, &mut frag);
    frag[5] ^= 0x40;
    assert!(matches!(r.add(&frag[..flen]), Reassembly::Incomplete));
    let flen = td_fragment(&body[..n], 7, TD_CHUNK_DEFAULT, 1, &mut frag);
    assert!(matches!(r.add(&frag[..flen]), Reassembly::Invalid));

    // Abandoned message restarts cleanly on new tx_id
    let flen = td_fragment(&body[..n], 7, TD_CHUNK_DEFAULT, 0, &mut frag);
    assert!(matches!(r.add(&frag[..flen]), Reassembly::Incomplete));
    let n2 = td_body_build(0x20, 8, &[], None, 0, &mut body);
    let flen = td_fragment(&body[..n2], 8, TD_CHUNK_DEFAULT, 0, &mut frag);
    match r.add(&frag[..flen]) {
        Reassembly::Complete(msg) => {
            assert_eq!(msg.opcode, 0x20);
            assert_eq!(msg.tx_id, 8);
            assert_eq!(msg.payload_len, 0);
        }
        _ => panic!("expected clean complete"),
    }

    assert!(matches!(r.add(&frag[..1]), Reassembly::Invalid));
    assert!(matches!(
        r.add(&[0, 9, 0x20, 9, 5, 0, 0]),
        Reassembly::Invalid
    ));

    assert_eq!(td_chunk_for_mtu(23), 18);
    assert_eq!(td_chunk_for_mtu(20), 18);
    assert_eq!(td_chunk_for_mtu(185), 180);
    assert_eq!(td_chunk_for_mtu(247), 242);

    let big = [0u8; 240];
    assert_eq!(td_body_build(1, 1, &big, Some(&[1]), 0, &mut body), 0);
}

#[test]
fn sessions_against_faketandem() {
    for se in golden_tandem::GOLDEN_TD_SESSIONS {
        let mut h = Harness::start(None);
        let mut started = false;
        let mut taken = 0usize;
        for (i, st) in se.steps.iter().enumerate() {
            let expects = st.kind == 'N' || st.kind == 'X';
            if !expects {
                assert_eq!(
                    taken,
                    h.io.sent.len(),
                    "session {} before step {i}: pump sent more than faketandem",
                    se.name
                );
                assert_eq!(
                    h.io.drops, 0,
                    "session {} before step {i}: unexpected drop",
                    se.name
                );
                h.io.sent.clear();
                taken = 0;
                h.io.drops = 0;
            }
            match st.kind {
                'T' => {
                    h.io.now_ms = st.at_ms;
                    if !started {
                        h.pump = TandemPump::new(TandemState::default_state(), &mut h.io);
                        started = true;
                    }
                }
                'R' => h.pump.set_reservoir(st.at_ms as f64 / 1000.0),
                'B' => h.pump.set_battery(i32::from(st.number)),
                'E' => {
                    h.pump.raise(
                        &mut h.io,
                        TdNote::from_u8(st.chr).unwrap(),
                        st.number as u8,
                        st.at_ms as u32,
                    );
                }
                'Y' => h.pump.set_basal_cycle(&mut h.io, st.number != 0),
                'K' => h.pump.tick(&mut h.io),
                'V' => {
                    for _ in 0..st.at_ms {
                        h.io.now_ms += 1000;
                        h.pump.tick(&mut h.io);
                    }
                }
                'C' => assert!(h.pump.on_connect(st.number)),
                'S' => h
                    .pump
                    .on_subscribe(TdChr::from_u8(st.chr).unwrap(), st.number != 0),
                'W' => {
                    h.pump
                        .on_write(&mut h.io, TdChr::from_u8(st.chr).unwrap(), st.data);
                }
                'D' => h.pump.on_disconnect(),
                'A' => h.pump.set_authenticated(st.data),
                'N' => {
                    assert!(
                        taken < h.io.sent.len(),
                        "session {} step {i}: pump sent nothing",
                        se.name
                    );
                    let got = &h.io.sent[taken];
                    assert_eq!(
                        got.chr,
                        TdChr::from_u8(st.chr).unwrap(),
                        "session {} step {i}: wrong chr",
                        se.name
                    );
                    assert_eq!(
                        got.data.as_slice(),
                        st.data,
                        "session {} step {i}: wrong data",
                        se.name
                    );
                    taken += 1;
                }
                'X' => {
                    assert_eq!(h.io.drops, 1, "session {} step {i}: expected drop", se.name);
                    h.io.drops = 0;
                    h.io.flush_drop(&mut h.pump);
                }
                other => panic!("unknown step kind {other}"),
            }
            h.io.flush_drop(&mut h.pump);
        }
        assert_eq!(taken, h.io.sent.len(), "session {}: leftover sent", se.name);
    }
}

#[test]
fn pairing_and_reconnect() {
    let mut h = Harness::start(None);
    h.connect(23);
    assert!(!h.pump.authenticated);
    let (secret, key) = h.phone_pair("123456").expect("pair succeeds");
    assert!(h.pump.authenticated);
    assert_eq!(h.pump.auth_key_len, 32);
    assert_eq!(&h.pump.auth_key[..32], &key);
    assert!(h.pump.st.paired);
    assert_eq!(h.pump.st.long_term_key, secret);
    h.pump.tick(&mut h.io);
    assert_eq!(h.io.saves, 1);
    assert!(h.io.saved.as_ref().unwrap().paired);

    // Quick reconnect
    h.pump.on_disconnect();
    assert!(!h.pump.authenticated && h.pump.st.paired);
    h.connect(23);
    let key2 = h.confirm_key(&secret).expect("reconnect succeeds");
    assert!(h.pump.authenticated);
    assert_ne!(key2, key);
    h.pump.on_disconnect();

    // Restart from saved state
    let kept = h.io.saved.clone().unwrap();
    let mut h = Harness::start(Some(kept));
    h.connect(23);
    assert!(h.confirm_key(&secret).is_some() && h.pump.authenticated);
    h.pump.on_disconnect();

    // Wrong long-term secret drops the phone
    h.connect(23);
    assert!(h.confirm_key(&[7u8; 32]).is_none());
    assert_eq!(h.io.drops, 1);
    assert!(!h.pump.connected && !h.pump.authenticated);

    // Forget pairing forces full pairing
    h.io.drops = 0;
    h.pump.forget_pairing(&mut h.io);
    h.connect(23);
    assert!(h.confirm_key(&secret).is_none());
    assert_eq!(h.io.drops, 1);
    h.connect(23);
    assert!(h.phone_pair("123456").is_some());
}

#[test]
fn pairing_refuses_wrong_code_and_out_of_turn() {
    let mut h = Harness::start(None);
    h.connect(23);
    assert!(h.phone_pair("000000").is_none());
    assert_eq!(h.io.drops, 1);
    assert!(!h.pump.authenticated && !h.pump.st.paired);

    assert!(!h.pump.set_pairing_code(&mut h.io, "12345"));
    assert!(!h.pump.set_pairing_code(&mut h.io, "12345x"));
    assert!(h.pump.set_pairing_code(&mut h.io, "000000"));
    h.connect(23);
    assert!(h.phone_pair("000000").is_some());
    assert!(h.pump.authenticated);

    // Out-of-turn round 2 drops the phone
    h.pump.on_disconnect();
    h.connect(23);
    h.io.drops = 0;
    let rq = [0u8; 2 + JPAKE_HALF];
    assert!(h
        .exchange(TdChr::Authorization, TdMsg::Jpake2Request, &rq)
        .is_empty());
    assert_eq!(h.io.drops, 1);
}

#[test]
fn link_and_fresh_state() {
    let mut h = Harness::start(None);
    h.pump
        .set_pairing_state(&mut h.io, TdPairingState::NotDiscoverable);
    assert!(!h.pump.on_connect(23));
    h.pump
        .set_pairing_state(&mut h.io, TdPairingState::Discoverable);
    assert!(h.pump.on_connect(23));
    assert!(!h.pump.on_connect(23));
    h.pump
        .set_pairing_state(&mut h.io, TdPairingState::NotDiscoverable);
    h.io.flush_drop(&mut h.pump);
    assert_eq!(h.io.drops, 1);
    assert!(!h.pump.connected);

    h.pump
        .set_pairing_state(&mut h.io, TdPairingState::PairStep1);
    assert!(h.pump.on_connect(23));
    assert!(h
        .exchange(TdChr::CurrentStatus, TdMsg::ApiVersionRequest, &[])
        .is_empty());
    h.pump.on_subscribe(TdChr::CurrentStatus, true);
    let reply = h.exchange(TdChr::CurrentStatus, TdMsg::ApiVersionRequest, &[]);
    let v = ApiVersionResponse::parse(&reply).unwrap();
    assert_eq!((v.major_version, v.minor_version), (3, 5));

    h.io.now_ms += 5000;
    let reply = h.exchange(TdChr::CurrentStatus, TdMsg::TimeSinceResetRequest, &[]);
    let t = TimeSinceResetResponse::parse(&reply).unwrap();
    assert_eq!(t.pump_time_since_reset, 5);
    assert_eq!(t.current_time, (h.io.now_ms / 1000 - 1_199_145_600) as u32);

    assert_eq!(
        td_manufacturer_data(TdPairingState::PairStep1),
        [0x00, 0x01, 0x11]
    );
    assert_eq!(td_manufacturer_data(TdPairingState::Discoverable)[2], 0x10);

    let mut name = [0u8; 24];
    let n = h.pump.st.advertised_name(&mut name);
    assert_eq!(&name[..n], b"Tandem Mobi 344");

    let a = TandemState::fresh(&mut h.io);
    let b = TandemState::fresh(&mut h.io);
    assert!(a.is_valid() && b.is_valid());
    assert_ne!(a.serial_str(), b.serial_str());
    assert_ne!(a.pairing_code_str(), b.pairing_code_str());
    assert_eq!(a.serial_str().len(), 8);
    assert_eq!(a.pairing_code_str().len(), 6);
    let mut bad = a;
    bad.magic = 0;
    assert!(!bad.is_valid());
}

#[test]
fn state_persistence_and_clock_jump() {
    assert!(core::mem::size_of::<TandemState>() <= 4096);
    let mut st = TandemState::default_state();
    assert!(st.is_valid());
    assert_eq!(st.reservoir, 200.0);
    assert_eq!(st.battery, 85);
    assert_eq!(st.profile_rate, 850);
    assert_eq!(st.n_profiles, 1);
    st.n_profiles = (TD_IDP_PROFILES_MAX + 1) as u8;
    assert!(!st.is_valid());

    let mut h = Harness::start(None);
    h.pair_with_test_key();
    h.seconds_pass(3);
    assert_eq!(h.io.saves, 0);
    let tx = h.phone_request(TdMsg::BolusPermissionRequest, &[]);
    assert!(h.heard_message(TdMsg::BolusPermissionResponse, tx, &[0, 1, 0, 0, 0, 0]));
    assert_eq!(h.io.saves, 0);
    h.seconds_pass(1);
    assert_eq!(h.io.saves, 1);
    assert_eq!(h.io.saved.as_ref().unwrap().next_bolus_id, 1);
    h.seconds_pass(295);
    assert_eq!(h.io.saves, 1);
    h.seconds_pass(5);
    assert_eq!(h.io.saves, 2);
    let res = h.io.saved.as_ref().unwrap().reservoir;
    assert!(res < 200.0 && res > 199.9);

    let saved = h.io.saved.clone().unwrap();
    let mut h = Harness::start(Some(saved.clone()));
    h.pair_with_test_key();
    let tx = h.phone_request(TdMsg::BolusPermissionRequest, &[]);
    assert!(h.heard_message(TdMsg::BolusPermissionResponse, tx, &[0, 2, 0, 0, 0, 0]));
    assert_eq!(h.pump.st.reservoir, saved.reservoir);

    // 400-day clock jump delivers nothing
    h.io.now_ms += 400 * 86400 * 1000;
    h.pump.tick(&mut h.io);
    assert_eq!(h.pump.st.reservoir, saved.reservoir);
    assert_eq!(h.pump.st.battery, 85);
    h.seconds_pass(2);
    assert!(h.pump.st.reservoir < saved.reservoir && h.pump.st.reservoir > saved.reservoir - 0.01);
}

#[test]
fn history_ring_default_and_platform() {
    let mut h = Harness::start(None);
    h.pair_with_test_key();
    for _ in 0..60 {
        h.phone_request(TdMsg::SuspendPumpingRequest, &[]);
        h.phone_request(TdMsg::ResumePumpingRequest, &[]);
    }
    assert!(h.answered(
        TdMsg::HistoryLogStatusRequest,
        &[],
        &[96, 0, 0, 0, 25, 0, 0, 0, 120, 0, 0, 0]
    ));

    let tx = h.phone_request(TdMsg::HistoryLogRequest, &[120, 0, 0, 0, 255]);
    assert!(h.heard_message(TdMsg::HistoryLogResponse, tx, &[0, 1]));
    for seq in (25u32..=120).rev() {
        let got = h.heard().unwrap();
        assert_eq!(got.chr, Some(TdChr::HistoryLog));
        assert_eq!(got.opcode, TdMsg::HistoryLogStreamResponse.info().opcode);
        assert_eq!(got.tx_id, tx);
        assert_eq!(got.cargo.len(), 2 + TD_HISTORY_RECORD);
        assert_eq!(got.cargo[0], 1);
        assert_eq!(got.cargo[1], 1);
        assert_eq!(
            u16::from_le_bytes([got.cargo[2], got.cargo[3]]),
            if seq % 2 == 1 { 11 } else { 12 }
        );
        assert_eq!(
            u32::from_le_bytes(got.cargo[8..12].try_into().unwrap()),
            seq
        );
    }
    assert!(h.heard_nothing());

    assert!(h.answered(TdMsg::HistoryLogRequest, &[24, 0, 0, 0, 24], &[0, 2]));
    let tx = h.phone_request(TdMsg::HistoryLogRequest, &[26, 0, 0, 0, 10]);
    assert!(h.heard_message(TdMsg::HistoryLogResponse, tx, &[0, 3]));
    assert_eq!(
        u32::from_le_bytes(h.heard().unwrap().cargo[8..12].try_into().unwrap()),
        26
    );
    assert_eq!(
        u32::from_le_bytes(h.heard().unwrap().cargo[8..12].try_into().unwrap()),
        25
    );
    assert!(h.heard_nothing());

    h.seconds_pass(1);
    let saved = h.io.saved.clone().unwrap();
    let mut h = Harness::start(Some(saved));
    h.pair_with_test_key();
    assert!(h.answered(
        TdMsg::HistoryLogStatusRequest,
        &[],
        &[96, 0, 0, 0, 25, 0, 0, 0, 120, 0, 0, 0]
    ));
    h.phone_request(TdMsg::SuspendPumpingRequest, &[]);
    assert!(h.answered(
        TdMsg::HistoryLogStatusRequest,
        &[],
        &[96, 0, 0, 0, 26, 0, 0, 0, 121, 0, 0, 0]
    ));

    // Platform ring larger than TD_HISTORY_SAVED
    let mut h = Harness::start(None);
    h.pump.set_history_ring(TD_HISTORY_SAVED - 1);
    assert!(h.pump.history_ring.is_none());
    h.pump.set_history_ring(300);
    h.pair_with_test_key();
    for _ in 0..200 {
        h.phone_request(TdMsg::SuspendPumpingRequest, &[]);
        h.phone_request(TdMsg::ResumePumpingRequest, &[]);
    }
    assert_eq!(h.pump.history_kept_count(), 300);
    assert!(h.answered(
        TdMsg::HistoryLogStatusRequest,
        &[],
        &[0x2c, 1, 0, 0, 101, 0, 0, 0, 0x90, 1, 0, 0]
    ));
    let tx = h.phone_request(TdMsg::HistoryLogRequest, &[103, 0, 0, 0, 5]);
    assert!(h.heard_message(TdMsg::HistoryLogResponse, tx, &[0, 1]));
    for seq in (101u32..=103).rev() {
        let got = h.heard().unwrap();
        assert_eq!(got.chr, Some(TdChr::HistoryLog));
        assert_eq!(
            u32::from_le_bytes(got.cargo[8..12].try_into().unwrap()),
            seq
        );
        assert_eq!(
            u16::from_le_bytes([got.cargo[2], got.cargo[3]]),
            if seq % 2 == 1 { 11 } else { 12 }
        );
    }
    assert!(h.heard_nothing());

    h.seconds_pass(1);
    let saved = h.io.saved.clone().unwrap();
    let mut h = Harness::start(Some(saved));
    h.pump.set_history_ring(300);
    h.pair_with_test_key();
    assert_eq!(h.pump.history_kept_count(), TD_HISTORY_SAVED as u32);
    assert!(h.answered(
        TdMsg::HistoryLogStatusRequest,
        &[],
        &[96, 0, 0, 0, 0x31, 1, 0, 0, 0x90, 1, 0, 0]
    ));
    let tx = h.phone_request(TdMsg::HistoryLogRequest, &[0x31, 1, 0, 0, 2]);
    assert!(h.heard_message(TdMsg::HistoryLogResponse, tx, &[0, 1]));
    let got = h.heard().unwrap();
    assert_eq!(
        u32::from_le_bytes(got.cargo[8..12].try_into().unwrap()),
        305
    );
    assert_eq!(u16::from_le_bytes([got.cargo[2], got.cargo[3]]), 11);
    assert!(h.heard_nothing());
    for _ in 0..5 {
        h.phone_request(TdMsg::SuspendPumpingRequest, &[]);
        h.phone_request(TdMsg::ResumePumpingRequest, &[]);
    }
    assert_eq!(h.pump.history_kept_count(), TD_HISTORY_SAVED as u32 + 10);
    assert!(h.answered(
        TdMsg::HistoryLogStatusRequest,
        &[],
        &[106, 0, 0, 0, 0x31, 1, 0, 0, 0x9a, 1, 0, 0]
    ));
}

#[test]
fn cartridge_change_flow() {
    let mut h = Harness::start(None);
    h.pair_with_test_key();

    assert!(!h.pump.cartridge_ready(&mut h.io));
    assert!(!h.pump.cartridge_insert(250.0));
    h.phone_request(TdMsg::SuspendPumpingRequest, &[]);
    let tx = h.phone_request(TdMsg::EnterChangeCartridgeModeRequest, &[]);
    assert!(h.heard_message(TdMsg::EnterChangeCartridgeModeResponse, tx, &[0]));
    assert!(h.heard_message(TdMsg::EnterChangeCartridgeModeStateStreamResponse, tx, &[0]));
    assert!(h.heard_nothing());
    assert!(h.answered(TdMsg::LoadStatusRequest, &[], &[1, 0, 0]));
    assert!(!h.pump.cartridge_insert(250.0));
    h.seconds_pass(4);
    assert!(h.heard_nothing());
    h.seconds_pass(1);
    assert!(h.heard_message(TdMsg::EnterChangeCartridgeModeStateStreamResponse, tx, &[2]));
    assert!(h.heard_nothing());
    h.seconds_pass(10);
    assert!(h.heard_nothing());

    assert!(!h.pump.cartridge_insert(301.0));
    assert!(!h.pump.cartridge_insert(0.0));
    assert!(h.pump.cartridge_insert(250.0));
    let tx = h.phone_request(TdMsg::ExitChangeCartridgeModeRequest, &[]);
    assert!(h.heard_message(TdMsg::ExitChangeCartridgeModeResponse, tx, &[0]));
    assert!(h.heard_message(TdMsg::DetectingCartridgeStateStreamResponse, tx, &[0, 0]));
    assert!(h.heard_nothing());
    for pct in (20u8..=80).step_by(20) {
        h.seconds_pass(1);
        assert!(h.heard_message(TdMsg::DetectingCartridgeStateStreamResponse, tx, &[pct, 0]));
        assert!(h.heard_nothing());
        assert_eq!(h.pump.st.reservoir, 200.0);
    }
    h.seconds_pass(1);
    assert!(h.heard_event(262_144));
    assert!(h.heard_message(TdMsg::DetectingCartridgeStateStreamResponse, tx, &[100, 0]));
    assert!(h.heard_nothing());
    assert_eq!(h.pump.st.reservoir, 250.0);
    h.seconds_pass(5);
    assert!(h.heard_nothing());
    assert!(h.answered(TdMsg::LoadStatusRequest, &[], &[1, 1, 0]));
    assert!(h.answered(TdMsg::EnterChangeCartridgeModeRequest, &[], &[1]));

    assert!(!h.pump.fill_tubing_button(&mut h.io, true));
    let fill_tx = h.phone_request(TdMsg::EnterFillTubingModeRequest, &[]);
    assert!(h.heard_message(TdMsg::EnterFillTubingModeResponse, fill_tx, &[0]));
    assert!(h.heard_nothing());
    assert!(h.answered(TdMsg::LoadStatusRequest, &[], &[1, 2, 2]));
    h.io.sent.clear();
    h.heard_at = 0;
    assert!(h.pump.fill_tubing_button(&mut h.io, true));
    assert!(h.heard_message(TdMsg::FillTubingStateStreamResponse, fill_tx, &[1]));
    assert!(h.heard_nothing());
    assert!(h.answered(TdMsg::LoadStatusRequest, &[], &[1, 2, 1]));
    h.seconds_pass(4);
    assert!(h.heard_nothing());
    assert!(h.pump.fill_tubing_button(&mut h.io, false));
    assert!(h.heard_message(TdMsg::FillTubingStateStreamResponse, fill_tx, &[0]));
    assert!(h.heard_nothing());
    assert_eq!(h.pump.st.reservoir, 248.0);
    let tx = h.phone_request(TdMsg::ExitFillTubingModeRequest, &[]);
    assert!(h.heard_event(262_144));
    assert!(h.heard_message(TdMsg::ExitFillTubingModeResponse, tx, &[0]));
    assert!(h.heard_message(TdMsg::ExitFillTubingModeStateStreamResponse, tx, &[1]));
    assert!(h.heard_nothing());
    assert!(h.answered(TdMsg::LoadStatusRequest, &[], &[0, 0, 0]));

    let tx = h.phone_request(TdMsg::FillCannulaRequest, &[0x2c, 0x01]);
    assert!(h.heard_message(TdMsg::FillCannulaResponse, tx, &[0]));
    assert!(h.heard_message(TdMsg::FillCannulaStateStreamResponse, tx, &[0]));
    assert!(h.heard_nothing());
    assert!(h.answered(TdMsg::LoadStatusRequest, &[], &[1, 3, 0]));
    assert!(h.answered(TdMsg::FillCannulaRequest, &[0x2c, 0x01], &[1]));
    h.seconds_pass(5);
    assert!(h.heard_nothing());
    h.seconds_pass(1);
    assert!(h.heard_event(262_144));
    assert!(h.heard_message(TdMsg::FillCannulaStateStreamResponse, tx, &[2]));
    assert!(h.heard_nothing());
    assert_eq!(h.pump.st.reservoir, 247.7);
    assert!(h.answered(TdMsg::LoadStatusRequest, &[], &[0, 0, 0]));

    // History records: 61 (cannula), 63 (tubing), 33 (cartridge)
    let tx = h.phone_request(TdMsg::HistoryLogRequest, &[4, 0, 0, 0, 3]);
    assert!(h.heard_message(TdMsg::HistoryLogResponse, tx, &[0, 1]));
    let got = h.heard().unwrap();
    assert_eq!(u16::from_le_bytes([got.cargo[2], got.cargo[3]]), 61);
    assert_eq!(u32::from_le_bytes(got.cargo[8..12].try_into().unwrap()), 4);
    assert_eq!(u32::from_le_bytes(got.cargo[16..20].try_into().unwrap()), 3);
    assert_eq!(
        f32::from_bits(u32::from_le_bytes(got.cargo[12..16].try_into().unwrap())),
        0.3f32
    );
    let got = h.heard().unwrap();
    assert_eq!(u16::from_le_bytes([got.cargo[2], got.cargo[3]]), 63);
    assert_eq!(u32::from_le_bytes(got.cargo[8..12].try_into().unwrap()), 3);
    assert_eq!(u32::from_le_bytes(got.cargo[16..20].try_into().unwrap()), 3);
    assert_eq!(
        f32::from_bits(u32::from_le_bytes(got.cargo[12..16].try_into().unwrap())),
        2.0f32
    );
    let got = h.heard().unwrap();
    assert_eq!(u16::from_le_bytes([got.cargo[2], got.cargo[3]]), 33);
    assert_eq!(u32::from_le_bytes(got.cargo[8..12].try_into().unwrap()), 2);
    assert_eq!(
        u32::from_le_bytes(got.cargo[12..16].try_into().unwrap()),
        250
    );
    assert_eq!(
        f32::from_bits(u32::from_le_bytes(got.cargo[16..20].try_into().unwrap())),
        250.0f32
    );
    assert!(h.heard_nothing());

    // 60-second fill tubing auto-release (30 U max)
    let fill_tx = h.phone_request(TdMsg::EnterFillTubingModeRequest, &[]);
    assert!(h.pump.fill_tubing_button(&mut h.io, true));
    h.seconds_pass(59);
    assert!(h.heard_nothing());
    h.seconds_pass(1);
    assert!(h.heard_message(TdMsg::FillTubingStateStreamResponse, fill_tx, &[0]));
    assert!(h.heard_nothing());
    h.seconds_pass(30);
    assert!(h.heard_nothing());
    assert_eq!(h.pump.st.reservoir, 217.7);

    assert!(h.answered(TdMsg::EnterChangeCartridgeModeRequest, &[], &[1]));
    h.phone_request(TdMsg::ExitFillTubingModeRequest, &[]);
    let tx = h.phone_request(TdMsg::EnterChangeCartridgeModeRequest, &[]);
    h.io.sent.clear();
    h.heard_at = 0;
    assert!(h.pump.cartridge_ready(&mut h.io));
    assert!(h.heard_message(TdMsg::EnterChangeCartridgeModeStateStreamResponse, tx, &[2]));
    assert!(h.heard_nothing());
    h.seconds_pass(6);
    assert!(h.heard_nothing());
    h.phone_request(TdMsg::ExitChangeCartridgeModeRequest, &[]);
    h.seconds_pass(5);
    assert_eq!(h.pump.st.reservoir, 217.7);

    // Unpaired phone still finishes steps silently
    h.phone_request(TdMsg::EnterFillTubingModeRequest, &[]);
    h.phone_request(TdMsg::ExitFillTubingModeRequest, &[]);
    h.phone_request(TdMsg::FillCannulaRequest, &[0x64, 0x00]);
    h.pump.on_disconnect();
    h.seconds_pass(3);
    assert!(h.heard_nothing());
    assert!(h.pump.st.reservoir < 217.7 && !h.pump.cartridge.cannula_filling);
}

#[test]
fn panel_status_json() {
    let mut h = Harness::start(None);
    let mut buf = [0u8; 1024];
    let n = h.pump.status_json(&h.io, &mut buf);
    let s = core::str::from_utf8(&buf[..n]).unwrap();
    assert!(s.starts_with('{') && s.ends_with('}'));
    assert!(s.contains("\"name\":\"Tandem Mobi 344\""));
    assert!(s.contains("\"pairingCode\":\"123456\""));
    assert!(s.contains("\"reservoir\":200.00"));
    assert!(s.contains("\"battery\":85"));
    assert!(s.contains("\"suspended\":false"));
    assert!(s.contains("\"alerts\":[]"));

    h.pump.set_reservoir(12.5);
    for bit in 0..(TD_ALERTS_MAX as u8 + 2) {
        h.pump.raise(&mut h.io, TdNote::Alert, 40 + bit, 0);
    }
    let n = h.pump.status_json(&h.io, &mut buf);
    assert!(n > 0 && n < buf.len() - 64);
    let s = core::str::from_utf8(&buf[..n]).unwrap();
    assert!(s.ends_with("]}"));
    assert!(s.contains("\"reservoir\":12.50"));
    assert!(s.contains("{\"category\":2,\"bit\":40}"));

    let mut tiny = [0u8; 40];
    assert_eq!(h.pump.status_json(&h.io, &mut tiny), 0);
}

#[test]
fn boxed_constructors_match_default_and_new() {
    let d_stack = TandemState::default();
    let d_heap = TandemState::default_boxed();
    let bytes_of = |s: &TandemState| unsafe {
        core::slice::from_raw_parts(
            s as *const TandemState as *const u8,
            core::mem::size_of::<TandemState>(),
        )
    };
    assert_eq!(bytes_of(&d_heap), bytes_of(&d_stack));

    let mut io1 = BoardIo::new();
    let mut io2 = BoardIo::new();
    let p_stack = TandemPump::new(d_stack, &mut io1);
    let p_heap = TandemPump::new_boxed(&d_heap, &mut io2);
    assert_eq!(p_heap.att_mtu, p_stack.att_mtu);
    assert_eq!(p_heap.att_mtu, 23);
    assert_eq!(p_heap.started_ms, p_stack.started_ms);
    assert_eq!(p_heap.saved_ms, p_stack.saved_ms);
    assert_eq!(p_heap.last_tick_ms, p_stack.last_tick_ms);
    assert_eq!(p_heap.jpake_step, p_stack.jpake_step);
    assert!(p_heap.jpake.is_none());
    assert!(p_heap.history_ring.is_none());
    assert_eq!(p_heap.cycle.daily_day, p_stack.cycle.daily_day);
    assert_eq!(p_heap.cycle.daily_day, -1);
    assert_eq!(p_heap.cycle.pcm, p_stack.cycle.pcm);
    assert_eq!(p_heap.cycle.pcm, 1);
    assert_eq!(p_heap.cycle.segment, p_stack.cycle.segment);
    assert_eq!(p_heap.cycle.segment, -1);

    let mut b1 = [0u8; 1024];
    let mut b2 = [0u8; 1024];
    let n1 = p_stack.status_json(&io1, &mut b1);
    let n2 = p_heap.status_json(&io2, &mut b2);
    assert_eq!(&b2[..n2], &b1[..n1]);

    let fresh = TandemState::fresh_boxed(&mut io1);
    assert!(fresh.is_valid());
    assert_eq!(fresh.serial_str().len(), 8);
    assert_eq!(fresh.pairing_code_str().len(), 6);
}
