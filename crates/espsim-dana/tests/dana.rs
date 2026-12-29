//! Sessions against the pump, as a phone would hold them. All values made up.

use espsim_dana::codec::{self, Cipher, Reassembler};
use espsim_dana::{alarm, time, DanaPump};

const NAME: [u8; 10] = *b"VJH00012FI";
const KEY: [u8; 6] = *b"666866";
/// 2030-03-10 10:00:00 UTC.
const T0: i64 = 1_899_367_200_000;
const MIN: i64 = 60_000;

/// The known-answer bytes of DanaKit's tests (`EncryptTests.swift`, MIT).
#[test]
fn danakit_vectors() {
    assert_eq!(
        codec::encode(0x01, 0x00, &NAME, &NAME, None),
        [
            165, 165, 12, 233, 243, 217, 162, 187, 191, 216, 195, 190, 218, 181, 198, 84, 137, 90,
            90
        ]
    );
    // BASAL_SET_TEMPORARY 200 % for 1 h.
    assert_eq!(
        codec::encode(0xA1, 0x60, &[200, 1], &NAME, None),
        [165, 165, 4, 73, 147, 71, 233, 137, 149, 90, 90]
    );
    // INITIAL_SCREEN_INFORMATION, second level.
    assert_eq!(
        codec::encode(0xA1, 0x02, &[], &NAME, Some(&Cipher::new(&KEY))),
        [126, 126, 235, 16, 154, 122, 245, 170, 170]
    );
}

struct Phone {
    pump: DanaPump,
    cipher: Cipher,
    rx: Reassembler,
    now: i64,
}

impl Phone {
    fn new() -> Self {
        let mut phone = Self {
            pump: DanaPump::new(NAME, KEY, T0),
            cipher: Cipher::new(&KEY),
            rx: Reassembler::default(),
            now: T0,
        };
        phone.connect();
        phone
    }

    fn connect(&mut self) {
        self.pump.connect();
        self.rx.clear();
        let check = codec::encode(0x01, 0x00, &NAME, &NAME, None);
        self.pump.receive(&check, self.now);
        let reply = self.messages(false);
        assert_eq!(reply.len(), 1);
        assert_eq!(&reply[0][..4], [0x02, 0x00, b'O', b'K']);
        assert_eq!((reply[0][5], reply[0][7]), (0x09, 19));
        assert_eq!(reply[0][8..14], KEY);
        let info = codec::encode(0x01, 0x01, &[0; 4], &NAME, None);
        self.pump.receive(&info, self.now);
        assert_eq!(self.messages(false), [vec![0x02, 0x01, 0x00]]);
    }

    fn messages(&mut self, encrypted: bool) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        while let Some(mut chunk) = self.pump.pop_notification() {
            assert!(chunk.len() <= codec::CHUNK);
            if encrypted {
                self.cipher.decrypt(&mut chunk);
            }
            self.rx.push(&chunk);
            out.extend(std::iter::from_fn(|| self.rx.next(&NAME)));
        }
        out
    }

    /// Send a command; the payloads of the responses with its opcode.
    fn send(&mut self, op: u8, payload: &[u8]) -> Vec<Vec<u8>> {
        let frame = codec::encode(0xA1, op, payload, &NAME, Some(&self.cipher));
        for chunk in frame.chunks(codec::CHUNK) {
            self.pump.receive(chunk, self.now);
        }
        self.messages(true)
            .into_iter()
            .filter(|m| m[0] == 0xB2 && m[1] == op)
            .map(|m| m[2..].to_vec())
            .collect()
    }

    fn ask(&mut self, op: u8, payload: &[u8]) -> Vec<u8> {
        let mut all = self.send(op, payload);
        assert_eq!(all.len(), 1, "0x{op:02x}");
        all.remove(0)
    }

    /// Let time pass; the pump's own messages as `(opcode, payload)`.
    fn wait(&mut self, ms: i64) -> Vec<(u8, Vec<u8>)> {
        let end = self.now + ms;
        let mut out = Vec::new();
        while self.now < end {
            self.now = (self.now + 500).min(end);
            self.pump.tick(self.now);
            out.extend(
                self.messages(true)
                    .into_iter()
                    .filter(|m| m[0] == 0xC3)
                    .map(|m| (m[1], m[2..].to_vec())),
            );
        }
        out
    }

    /// `(code, p1, p2)` of the events.
    fn events(&mut self) -> Vec<(u8, u16, u16)> {
        let mut all = self.send(0xC2, &[0, 1, 1, 0, 0, 0]);
        assert_eq!(all.pop(), Some(vec![0xFF]));
        all.iter()
            .map(|e| {
                assert_eq!(e.len(), 11);
                (
                    e[2],
                    u16::from_be_bytes([e[7], e[8]]),
                    u16::from_be_bytes([e[9], e[10]]),
                )
            })
            .collect()
    }

    /// `(type, code, value)` of the review history.
    fn records(&mut self) -> Vec<(u8, u8, u16)> {
        let mut all = self.send(0x1F, &[0, 1, 1, 0, 0, 0]);
        assert_eq!(all.pop(), Some(vec![0, 0, 0]));
        all.iter()
            .map(|r| (r[0], r[7], u16::from_be_bytes([r[8], r[9]])))
            .collect()
    }

    fn error_state(&mut self) -> u8 {
        self.ask(0x02, &[])[15]
    }

    fn bolus(&mut self, cu: u16) -> u8 {
        let [a, b] = cu.to_le_bytes();
        self.ask(0x4A, &[a, b, 0])[0]
    }
}

fn u16le(b: &[u8], i: usize) -> u16 {
    u16::from_le_bytes([b[i], b[i + 1]])
}

#[test]
fn status_has_the_sizes_danakit_reads() {
    let mut p = Phone::new();
    let s = p.ask(0x02, &[]);
    assert_eq!(s.len(), 17);
    assert_eq!((s[0], u16le(&s, 5), s[9], s[15]), (0, 30_000, 0, 0));
    assert_eq!(p.ask(0x67, &[]).len(), 51);
    assert_eq!(p.ask(0x72, &[]).len(), 20);
    assert_eq!(p.ask(0x20, &[]).len(), 16);
    assert_eq!(p.ask(0x40, &[]).len(), 11);
    assert_eq!(p.ask(0x41, &[]).len(), 9);
    let t = p.ask(0x78, &[]);
    assert_eq!(time::from_bytes(&t), Some(T0 / 1000));
}

#[test]
fn a_wrong_name_gets_nothing() {
    let mut p = Phone::new();
    p.pump.connect();
    let other = *b"AAA00000AA";
    p.pump
        .receive(&codec::encode(0x01, 0x00, &other, &other, None), T0);
    assert_eq!(p.pump.pop_notification(), None);
    // Commands before the handshake are not answered either.
    p.pump
        .receive(&codec::encode(0xA1, 0x02, &[], &NAME, None), T0);
    assert_eq!(p.pump.pop_notification(), None);
}

#[test]
fn bolus_runs_reports_and_is_recorded() {
    let mut p = Phone::new();
    assert_eq!(p.bolus(100), 0);
    assert_eq!(p.bolus(10), 0x04, "one at a time");
    let msgs = p.wait(12_000);
    let done = msgs.iter().find(|m| m.0 == 0x01).expect("complete");
    assert_eq!(u16le(&done.1, 0), 100);
    // A step of 0.05 U every 0.6 s.
    assert_eq!(msgs.iter().filter(|m| m.0 == 0x02).count(), 20);
    assert_eq!(p.records(), [(0x02, 0x80, 100)]);
    assert_eq!(p.events(), [(5, 100, 0)]);
}

#[test]
fn stop_records_what_was_given() {
    let mut p = Phone::new();
    p.bolus(100);
    p.wait(3_000);
    assert_eq!(p.ask(0x44, &[]), [0]);
    assert_eq!(p.events(), [(5, 25, 0)]);
}

#[test]
fn a_bolus_goes_on_without_the_phone() {
    let mut p = Phone::new();
    p.bolus(100);
    p.pump.disconnect();
    p.wait(MIN);
    p.connect();
    assert_eq!(p.events(), [(5, 100, 0)]);
}

#[test]
fn refill_stops_delivery_until_the_tube_is_primed() {
    let mut p = Phone::new();
    assert_eq!(p.ask(0x60, &[150, 1]), [0]);
    p.pump.refill(20_000);
    let s = p.ask(0x02, &[]);
    assert_eq!((s[0], s[15], u16le(&s, 7)), (0, 0x10, 50));
    assert_eq!(p.bolus(10), 0x10);
    assert_eq!(p.ask(0x60, &[150, 1]), [1]);
    p.wait(10 * MIN);
    assert_eq!(u16le(&p.ask(0x02, &[]), 5), 20_000, "no basal");

    p.pump.prime_tube(200);
    assert_eq!(p.bolus(10), 0x10, "half a prime");
    p.pump.prime_tube(400);
    assert_eq!(p.bolus(10), 0);
    // Temp basal start and its cancel by the refill, the refill, the primes.
    let codes: Vec<u8> = p.events().iter().map(|e| e.0).collect();
    assert_eq!(codes, [1, 2, 11, 12, 12]);
}

#[test]
fn maximum_bolus_and_daily_maximum() {
    let mut p = Phone::new();
    p.pump.settings.max_bolus_cu = 100;
    assert_eq!(p.bolus(110), 0x10);
    assert_eq!(p.error_state(), 0);

    p.pump.settings.max_daily_cu = 60;
    assert_eq!(p.bolus(100), 0, "accepted, though it passes the maximum");
    let msgs = p.wait(MIN);
    assert!(msgs.contains(&(0x03, vec![alarm::DAILY_MAX, 0])));
    assert_eq!(p.events(), [(5, 60, 0)]);
    assert!(p.records().contains(&(0x0A, b'D', 30_000 - 60)));
    let s = p.ask(0x02, &[]);
    assert_eq!((s[0], s[15]), (0, 0x02));
    assert_eq!(p.bolus(10), 0x02);
    assert_eq!(p.ask(0x60, &[150, 1]), [1]);
}

#[test]
fn an_alarm_on_the_screen_refuses_the_connection() {
    let mut p = Phone::new();
    p.pump.raise_alarm(alarm::OCCLUSION);
    assert!(p.wait(500).contains(&(0x03, vec![alarm::OCCLUSION, 0])));
    p.pump.connect();
    p.rx.clear();
    p.pump
        .receive(&codec::encode(0x01, 0x00, &NAME, &NAME, None), p.now);
    assert_eq!(p.messages(false), [b"\x02\x00PUMP".to_vec()]);
    p.pump.clear_alarm();
    p.connect();
    assert!(p.records().contains(&(0x0A, b'O', 30_000)));
}

#[test]
fn temp_basal_delivers_and_ends() {
    let mut p = Phone::new();
    // 0.50 U/h at 200 % for 15 minutes is 0.25 U.
    assert_eq!(p.ask(0xC1, &[200, 0, 150]), [0]);
    assert_eq!(p.ask(0x02, &[])[0], 0x10);
    p.wait(15 * MIN);
    let s = p.ask(0x02, &[]);
    assert_eq!((s[0], u16le(&s, 5)), (0, 30_000 - 25));
    assert_eq!(p.events(), [(1, 200, 15), (2, 0, 0)]);
    assert_eq!(p.ask(0xC1, &[250, 0, 160]), [1], "above 200 % only for 15");
    assert_eq!(p.ask(0x60, &[201, 1]), [1]);
}

#[test]
fn basal_is_recorded_each_hour() {
    let mut p = Phone::new();
    p.wait(2 * 60 * MIN);
    assert_eq!(p.records(), [(0x0B, b'A', 50), (0x0B, b'A', 50)]);
}

#[test]
fn extended_bolus() {
    let mut p = Phone::new();
    assert_eq!(p.ask(0x47, &[30, 0, 1]), [0]);
    let s = p.ask(0x02, &[]);
    // The rate, 0.60 U/h, which does not go down.
    assert_eq!((s[0], u16le(&s, 11)), (0x04, 60));
    assert_eq!(p.events(), [(3, 30, 30)]);
    assert_eq!(p.records(), [], "in the review history only when over");
    p.wait(5 * MIN);
    assert_eq!(u16le(&p.ask(0x41, &[]), 7), 5);
    assert_eq!(u16le(&p.ask(0x02, &[]), 11), 60);
    p.wait(25 * MIN);
    assert_eq!(p.events(), [(3, 30, 30), (4, 30, 30)]);
    assert!(p.records().contains(&(0x02, 0xC0, 30)));
}

#[test]
fn dual_bolus() {
    let mut p = Phone::new();
    assert_eq!(p.ask(0x48, &[10, 0, 20, 0, 1]), [0]);
    assert_eq!(p.ask(0x02, &[])[0], 0x0C);
    p.wait(31 * MIN);
    assert_eq!(p.events(), [(7, 20, 30), (6, 10, 0), (8, 20, 30)]);
    let records = p.records();
    assert!(records.contains(&(0x02, 0xA0, 10)));
    assert!(records.contains(&(0x02, 0x90, 20)));
}

#[test]
fn suspend_ends_an_extended_bolus_and_resume_does_not_restart_it() {
    let mut p = Phone::new();
    p.ask(0x47, &[30, 0, 1]);
    assert_eq!(p.ask(0x69, &[]), [0]);
    assert_eq!(p.error_state(), 0x01);
    assert_eq!(p.bolus(10), 0x01);
    assert_eq!(p.ask(0x6A, &[]), [0]);
    assert_eq!(p.ask(0x02, &[])[0], 0);
    let codes: Vec<u8> = p.events().iter().map(|e| e.0).collect();
    assert_eq!(codes, [3, 4, 9, 10]);
}

#[test]
fn settings_are_kept() {
    let mut p = Phone::new();
    let mut set = vec![1];
    set.extend((0..24u16).flat_map(|_| 60u16.to_le_bytes()));
    assert_eq!(p.ask(0x66, &set), [0]);
    assert_eq!(p.ask(0x64, &[1]), [0]);
    assert_eq!(u16le(&p.ask(0x02, &[]), 7), 60);
    assert_eq!(p.events(), [(13, 1, 24 * 60)]);
    // Set the clock and zone.
    let mut clock = time::to_bytes(T0 / 1000 + 90).to_vec();
    clock.push(2);
    assert_eq!(p.ask(0x79, &clock), [0]);
    let got = p.ask(0x78, &[]);
    assert_eq!((time::from_bytes(&got), got[6]), (Some(T0 / 1000 + 90), 2));

    let mut pump = DanaPump::load(&p.pump.save(64)).expect("loads");
    assert_eq!(pump.name(), &NAME);
    assert_eq!(pump.settings, p.pump.settings);
    assert_eq!(pump.save(64), p.pump.save(64));
    pump.tick(p.now);
    assert!(DanaPump::load(b"DAN1").is_none());
}

#[test]
fn clock_desync_shifts_reported_time_and_resyncs() {
    let mut p = Phone::new();
    let base_secs = T0 / 1000;

    p.pump.set_clock_offset_ms(-10 * MIN);
    assert_eq!(p.pump.clock_offset_ms(), -600_000);
    assert_eq!(p.pump.pump_time_secs(), base_secs - 600);
    assert_eq!(time::from_bytes(&p.ask(0x78, &[])), Some(base_secs - 600));
    assert_eq!(time::from_bytes(&p.ask(0x70, &[])), Some(base_secs - 600));
    assert!(
        !p.events().iter().any(|e| e.0 == 16),
        "desync must not record TIME_CHANGE"
    );

    p.pump.set_clock_offset_ms(15 * MIN);
    assert_eq!(time::from_bytes(&p.ask(0x78, &[])), Some(base_secs + 900));

    let restored = DanaPump::load(&p.pump.save(128)).expect("loads");
    assert_eq!(restored.clock_offset_ms(), 900_000);

    let mut sync = time::to_bytes(base_secs).to_vec();
    sync.push(0);
    assert_eq!(p.ask(0x79, &sync), [0]);
    assert_eq!(p.pump.clock_offset_ms(), 0);
    assert!(p.events().iter().any(|e| e.0 == 16));
}

#[test]
fn event_history_returns_the_newest_200() {
    let mut p = Phone::new();
    for _ in 0..105 {
        p.pump.suspend();
        p.pump.resume();
    }
    let all = p.send(0xC2, &[0, 1, 1, 0, 0, 0]);
    assert_eq!(all.len(), 201);
    let number = |e: &Vec<u8>| u16::from_be_bytes([e[0], e[1]]);
    assert_eq!((number(&all[0]), number(&all[199])), (10, 209));
}

#[test]
fn set_name_and_key_persist_across_save_load() {
    let mut p = Phone::new();
    let new_name = *b"SIM54321XY";
    let new_key = *b"654321";
    p.pump.set_name(new_name);
    p.pump.set_key(new_key);
    assert_eq!(p.pump.name(), &new_name);
    assert_eq!(p.pump.key(), &new_key);

    let restored = DanaPump::load(&p.pump.save(16)).expect("loads");
    assert_eq!(restored.name(), &new_name);
    assert_eq!(restored.key(), &new_key);
}

#[test]
fn dates() {
    for secs in [946_684_800, 1_899_367_200, 1_835_434_799, 2_524_607_999] {
        assert_eq!(time::from_bytes(&time::to_bytes(secs)), Some(secs));
    }
    assert_eq!(time::to_bytes(1_899_367_200), [30, 3, 10, 10, 0, 0]);
}
