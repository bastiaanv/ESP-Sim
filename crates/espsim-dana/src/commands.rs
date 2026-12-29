//! The handshake, the commands an app sends, and the messages the pump sends.
//!
//! SPDX-License-Identifier: GPL-3.0-or-later

use alloc::vec::Vec;

use crate::codec::{
    self, Cipher, TYPE_COMMAND, TYPE_ENCRYPTION_REQUEST, TYPE_ENCRYPTION_RESPONSE, TYPE_NOTIFY,
    TYPE_RESPONSE,
};
use crate::pump::{event, Bolus, DanaPump, Extended, PROFILES};
use crate::{time, HW_MODEL, PROTOCOL};

/// Most events `0xC2` returns.
const EVENTS_MAX: usize = 200;

/// Refusals of a bolus, as a Dana-i sends them in one byte.
mod refused {
    pub const SUSPENDED: u8 = 0x01;
    pub const DAILY_MAX: u8 = 0x02;
    pub const BUSY: u8 = 0x04;
    /// Also "above the maximum bolus"; the status tells which.
    pub const NOT_PRIMED_OR_MAX: u8 = 0x10;
    pub const COMMAND: u8 = 0x20;
    pub const SPEED: u8 = 0x40;
    pub const LIMIT: u8 = 0x80;
}

/// Seconds per unit of the three bolus speeds.
const SPEEDS: [u32; 3] = [12, 30, 60];

fn le(b: &[u8], i: usize) -> u16 {
    u16::from_le_bytes([b[i], b[i + 1]])
}

fn put(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&(v.min(u32::from(u16::MAX)) as u16).to_le_bytes());
}

impl DanaPump {
    /// Take one write of the phone, at `now_ms`.
    pub fn receive(&mut self, data: &[u8], now_ms: i64) {
        if !self.connected {
            return;
        }
        self.tick(now_ms);
        let mut data = data.to_vec();
        if let Some(c) = &self.cipher {
            c.decrypt(&mut data);
        }
        self.rx.push(&data);
        while let Some(content) = self.rx.next(&self.name) {
            let (kind, op, payload) = (content[0], content[1], &content[2..]);
            match kind {
                TYPE_ENCRYPTION_REQUEST => self.handshake(op, payload),
                TYPE_COMMAND if self.cipher.is_some() => self.command(op, payload),
                _ => {}
            }
        }
    }

    fn handshake(&mut self, op: u8, payload: &[u8]) {
        let reply: Vec<u8> = match op {
            0x00 if payload != self.name => return,
            // An alarm on the screen: no key, so no connection.
            0x00 if self.alarm.is_some() => b"PUMP".to_vec(),
            0x00 => {
                let mut r = Vec::from([b'O', b'K', 0, HW_MODEL, 0, PROTOCOL]);
                r.extend_from_slice(&self.key);
                r
            }
            0x01 => Vec::from([0]),
            _ => return,
        };
        let frame = codec::encode(TYPE_ENCRYPTION_RESPONSE, op, &reply, &self.name, None);
        self.send_frame(&frame);
        // From here on both sides use the second level.
        if op == 0x01 {
            self.cipher = Some(Cipher::new(&self.key));
        }
    }

    fn respond(&mut self, op: u8, payload: &[u8]) {
        let frame = codec::encode(TYPE_RESPONSE, op, payload, &self.name, self.cipher.as_ref());
        self.send_frame(&frame);
    }

    /// A message of the pump's own accord. Lost when no app is connected.
    pub(crate) fn notify(&mut self, op: u8, payload: &[u8]) {
        if self.cipher.is_some() {
            let frame = codec::encode(TYPE_NOTIFY, op, payload, &self.name, self.cipher.as_ref());
            self.send_frame(&frame);
        }
    }

    fn command(&mut self, op: u8, p: &[u8]) {
        // A stopped bolus is reported complete, after the answer.
        let stopping = self.bolus.filter(|_| op == 0x44).map(|b| b.delivered_cu);
        let out = match self.read(op, p) {
            Some(out) => out,
            None => match self.act(op, p) {
                Some(status) => Vec::from([status]),
                // History answers for itself.
                None => return,
            },
        };
        self.respond(op, &out);
        if let Some(delivered) = stopping {
            self.notify(0x01, &delivered.to_le_bytes());
        }
    }

    /// The commands that only read. `None` for any other.
    fn read(&mut self, op: u8, p: &[u8]) -> Option<Vec<u8>> {
        let mut o = Vec::new();
        let s = &self.settings;
        let max_bolus = u32::from(s.max_bolus_cu);
        match op {
            // Initial screen.
            0x02 => {
                o.push(self.status_flags());
                put(&mut o, self.daily_total_cu());
                put(&mut o, u32::from(s.max_daily_cu));
                put(&mut o, self.reservoir_cu);
                put(
                    &mut o,
                    u32::from(self.scheduled_rate(self.pump_ms(self.last_ms))),
                );
                o.push(self.temp.map_or(0, |t| t.percent.min(255) as u8));
                o.push(self.battery);
                // The rate of a running extended bolus, not what is left of it.
                put(
                    &mut o,
                    self.extended.map_or(0, |e| {
                        u32::from(e.amount_cu) * 2 / u32::from(e.half_hours.max(1))
                    }),
                );
                put(&mut o, self.iob_cu());
                o.push(self.error_state());
                o.push(u8::from(self.daily_max_reached()));
            }
            0x03 => o.push(self.status_flags()),
            0x05 => put(&mut o, 0),
            0x10 => o.resize(10, 0),
            0x20 => {
                o.extend_from_slice(&self.name);
                o.extend_from_slice(b"SIM");
                o.extend_from_slice(&[26, 1, 1]);
            }
            0x21 => o.extend_from_slice(&[HW_MODEL, PROTOCOL, 0]),
            0x22 => o.push(0),
            0x24 => {
                put(&mut o, 0);
                put(&mut o, self.daily_total_cu());
                o.push(u8::from(self.extended.is_some()));
                let (min, rate) = self.extended.map_or((0, 0), |e| {
                    let run = ((self.last_ms - e.start_ms) / 60_000) as u32;
                    (
                        (u32::from(e.half_hours) * 30).saturating_sub(run),
                        u32::from(e.amount_cu) * 2 / u32::from(e.half_hours.max(1)),
                    )
                });
                put(&mut o, min);
                put(&mut o, rate);
                let t = time::to_bytes(self.local_ms(self.last_bolus.0 * 1000) / 1000);
                o.extend_from_slice(&[t[3], t[4], 0, 0]);
                put(&mut o, u32::from(self.last_bolus.1));
            }
            0x26 => {
                put(&mut o, self.daily_total_cu());
                put(&mut o, self.daily_basal_cu);
                put(&mut o, self.daily_bolus_cu);
            }
            // Step bolus information.
            0x40 => {
                let t = time::to_bytes(self.local_ms(self.last_bolus.0 * 1000) / 1000);
                o.extend_from_slice(&[0, 0]);
                put(&mut o, 0);
                o.extend_from_slice(&[t[3], t[4]]);
                put(&mut o, u32::from(self.last_bolus.1));
                put(&mut o, max_bolus);
                o.push(5);
            }
            // Extended bolus state.
            0x41 => {
                let e = self.extended;
                o.extend_from_slice(&[
                    u8::from(self.suspended),
                    u8::from(e.is_some()),
                    e.map_or(0, |e| e.half_hours),
                ]);
                put(&mut o, e.map_or(0, |e| u32::from(e.amount_cu)));
                put(
                    &mut o,
                    e.map_or(0, |e| ((self.last_ms - e.start_ms) / 60_000) as u32),
                );
                put(&mut o, e.map_or(0, |e| u32::from(e.delivered_cu)));
            }
            // The fields before the maximum bolus are not understood: these are
            // what a real pump answered, whatever it was doing.
            0x42 => {
                o.push(u8::from(self.suspended));
                put(&mut o, 100);
                put(&mut o, max_bolus);
                o.push(5);
            }
            0x43 => {
                o.push(u8::from(self.suspended));
                put(&mut o, 50);
                put(&mut o, 50);
                put(&mut o, max_bolus);
                o.push(5);
            }
            0x46 => o.extend_from_slice(&[0, u8::from(self.extended.is_some())]),
            // Bolus options: extended bolus on, no missed-bolus windows.
            0x50 => {
                o.resize(19, 0);
                o[0] = 1;
            }
            // Temp basal state.
            0x61 => {
                let t = self.temp;
                o.extend_from_slice(&[u8::from(self.suspended), u8::from(t.is_some())]);
                o.push(t.map_or(0, |t| t.percent.min(255) as u8));
                // The hours, or the code of a 15 or 30 minute temp basal.
                o.push(t.map_or(0, |t| match (t.end_ms - t.start_ms) / 60_000 {
                    15 => 150,
                    30 => 160,
                    minutes => (minutes / 60) as u8,
                }));
                put(
                    &mut o,
                    t.map_or(0, |t| ((self.last_ms - t.start_ms) / 60_000) as u32),
                );
            }
            0x63 => o.push(s.profile),
            0x65 => {
                let i = usize::from(p.first().copied().unwrap_or(s.profile)) % PROFILES;
                s.profiles[i]
                    .iter()
                    .for_each(|&r| put(&mut o, u32::from(r)));
            }
            0x67 => {
                put(&mut o, u32::from(s.max_basal_cu_h));
                o.push(1);
                s.profiles[usize::from(s.profile) % PROFILES]
                    .iter()
                    .for_each(|&r| put(&mut o, u32::from(r)));
            }
            // Local time, and UTC with the time zone.
            0x70 => o.extend_from_slice(&time::to_bytes(
                self.local_ms(self.pump_ms(self.last_ms)) / 1000,
            )),
            0x72 => o.extend_from_slice(&s.user_options),
            0x78 => {
                o.extend_from_slice(&time::to_bytes(self.secs()));
                o.push(s.timezone as u8);
            }
            0x7A => o.push(s.timezone as u8),
            0x81 => o.extend_from_slice(b"SIM-1.0"),
            _ => return None,
        }
        Some(o)
    }

    fn status_flags(&self) -> u8 {
        let dual = self.extended.is_some_and(|e| e.dual);
        u8::from(self.suspended)
            | (u8::from(self.extended.is_some()) << 2)
            | (u8::from(dual) << 3)
            | (u8::from(self.temp.is_some()) << 4)
    }

    /// Everything else. The status byte to answer with (0 is OK), or `None`
    /// when the command has sent its answers itself.
    fn act(&mut self, op: u8, p: &[u8]) -> Option<u8> {
        const OK: Option<u8> = Some(0);
        const NO: Option<u8> = Some(1);
        match op {
            0x11..=0x1A | 0x1F => {
                self.send_records(op, p);
                None
            }
            0xC2 => {
                self.send_events(p);
                None
            }
            // History upload mode, keep connection, save history, clear the
            // time change flag, set event history.
            0x23 | 0x25 | 0xC3 | 0xE0 | 0xFF => OK,
            0x44 => {
                self.end_bolus();
                OK
            }
            0x47 if p.len() >= 3 => Some(self.start_extended(le(p, 0), p[2], false)),
            0x48 if p.len() >= 5 => Some(self.start_dual(le(p, 0), le(p, 2), p[4])),
            0x49 => {
                self.end_extended();
                OK
            }
            0x4A if p.len() >= 3 => Some(self.start_bolus(le(p, 0), p[2], false)),
            0x60 if p.len() >= 2 => {
                let (percent, hours) = (u16::from(p[0]), u16::from(p[1]));
                if self.stopped() || percent > 200 || !(1..=24).contains(&hours) {
                    return NO;
                }
                self.start_temp(percent, hours * 60);
                OK
            }
            0x62 => {
                self.cancel_temp();
                OK
            }
            // Temp basal of 15 (code 150) or 30 minutes (code 160). Above 200%
            // only for 15.
            0xC1 if p.len() >= 3 => {
                let percent = le(p, 0);
                let minutes = match p[2] {
                    150 if percent <= 500 => 15,
                    160 if percent <= 200 => 30,
                    _ => return NO,
                };
                if self.stopped() {
                    return NO;
                }
                self.start_temp(percent, minutes);
                OK
            }
            0x64 => match p.first() {
                Some(&n) if usize::from(n) < PROFILES => {
                    self.set_profile(n);
                    OK
                }
                _ => NO,
            },
            0x66 if p.len() >= 49 => Some(self.set_rates(usize::from(p[0]), &p[1..])),
            0x68 if p.len() >= 48 => Some(self.set_rates(usize::from(self.settings.profile), p)),
            0x69 => {
                self.suspend();
                OK
            }
            0x6A => {
                self.resume();
                OK
            }
            0x71 => match time::from_bytes(p) {
                Some(local) => {
                    let tz = self.settings.timezone;
                    self.set_clock(local - i64::from(tz) * 3600, tz);
                    OK
                }
                None => NO,
            },
            0x73 if p.len() >= 13 => {
                let o = &mut self.settings.user_options;
                o[..13].copy_from_slice(&p[..13]);
                if p.len() >= 15 {
                    o[18..20].copy_from_slice(&p[13..15]);
                }
                OK
            }
            0x79 if p.len() >= 7 => match time::from_bytes(p) {
                Some(utc) => {
                    self.set_clock(utc, p[6] as i8);
                    OK
                }
                None => NO,
            },
            0x7B if !p.is_empty() => {
                self.settings.timezone = p[0] as i8;
                OK
            }
            _ => NO,
        }
    }

    fn set_clock(&mut self, utc_secs: i64, timezone: i8) {
        let old = self.secs().clamp(0, i64::from(u32::MAX)) as u32;
        self.clock_offset_ms = utc_secs * 1000 - self.last_ms;
        self.settings.timezone = timezone;
        self.day = self.local_ms(utc_secs * 1000).div_euclid(86_400_000);
        let [a, b, c, d] = old.to_be_bytes();
        self.push_event(
            event::TIME_CHANGE,
            utc_secs,
            u16::from_be_bytes([a, b]),
            u16::from_be_bytes([c, d]),
        );
    }

    fn set_profile(&mut self, n: u8) {
        self.settings.profile = n;
        let day: u32 = self.settings.profiles[usize::from(n)]
            .iter()
            .map(|&r| u32::from(r))
            .sum();
        let at = self.secs();
        self.push_event(
            event::PROFILE_CHANGE,
            at,
            u16::from(n),
            day.min(u32::from(u16::MAX)) as u16,
        );
    }

    fn set_rates(&mut self, profile: usize, rates: &[u8]) -> u8 {
        let max = self.settings.max_basal_cu_h;
        if profile >= PROFILES || (0..24).any(|h| le(rates, h * 2) > max) {
            return 1;
        }
        for (h, rate) in self.settings.profiles[profile].iter_mut().enumerate() {
            *rate = le(rates, h * 2);
        }
        0
    }

    fn start_bolus(&mut self, amount_cu: u16, speed: u8, dual: bool) -> u8 {
        if self.suspended || self.alarm_halts() {
            return refused::SUSPENDED;
        }
        if self.daily_max_reached() {
            return refused::DAILY_MAX;
        }
        if !self.primed || amount_cu > self.settings.max_bolus_cu {
            return refused::NOT_PRIMED_OR_MAX;
        }
        if self.bolus.is_some() {
            return refused::BUSY;
        }
        if amount_cu == 0 {
            return refused::COMMAND;
        }
        let Some(&secs_per_unit) = SPEEDS.get(usize::from(speed)) else {
            return refused::SPEED;
        };
        if u32::from(amount_cu) > self.reservoir_cu {
            return refused::LIMIT;
        }
        // A bolus that passes the daily maximum is accepted, and stops there.
        let step_ms = secs_per_unit * 50;
        self.bolus = Some(Bolus {
            amount_cu,
            delivered_cu: 0,
            start_ms: self.last_ms,
            step_ms,
            next_ms: self.last_ms + i64::from(step_ms),
            dual,
        });
        0
    }

    fn start_extended(&mut self, amount_cu: u16, half_hours: u8, dual: bool) -> u8 {
        if self.stopped()
            || self.extended.is_some()
            || !(1..=16).contains(&half_hours)
            || amount_cu == 0
            || amount_cu > self.settings.max_bolus_cu
        {
            return 1;
        }
        self.extended = Some(Extended {
            amount_cu,
            delivered_cu: 0,
            half_hours,
            start_ms: self.last_ms,
            dual,
        });
        let at = self.secs();
        let code = if dual {
            event::DUAL_EXTENDED_START
        } else {
            event::EXTENDED_START
        };
        self.push_event(code, at, amount_cu, u16::from(half_hours) * 30);
        0
    }

    /// Both parts, or neither.
    fn start_dual(&mut self, now_cu: u16, later_cu: u16, half_hours: u8) -> u8 {
        let total = now_cu.saturating_add(later_cu);
        if total > self.settings.max_bolus_cu || now_cu == 0 || self.bolus.is_some() {
            return 1;
        }
        if self.start_extended(later_cu, half_hours, true) != 0 {
            return 1;
        }
        if self.start_bolus(now_cu, 0, true) != 0 {
            self.extended = None;
            self.events.pop_back();
            self.next_event = self.next_event.wrapping_sub(1);
            return 1;
        }
        0
    }

    /// The review history: one record a packet, then three zeros. The answers
    /// keep the command's opcode.
    fn send_records(&mut self, op: u8, p: &[u8]) {
        // 0x11..0x1A ask for one kind, in this order; 0x1F for all.
        const KINDS: [u8; 10] = [2, 3, 4, 5, 6, 7, 8, 9, 10, 11];
        let kind = KINDS.get(usize::from(op.wrapping_sub(0x11))).copied();
        let from = time::from_bytes(p).unwrap_or(0);
        let mut records: Vec<[u8; 10]> = self
            .records
            .iter()
            .filter(|r| op == 0x1F || Some(r[0]) == kind)
            .filter(|r| time::from_bytes(&r[1..7]).unwrap_or(0) >= from)
            .copied()
            .collect();
        // Grouped by type, the highest first, each group oldest first.
        records.sort_by_key(|r| core::cmp::Reverse(r[0]));
        for r in records {
            self.respond(op, &r);
        }
        self.respond(op, &[0, 0, 0]);
    }

    /// The event history: the newest 200 since the asked time, oldest first,
    /// then `FF`.
    fn send_events(&mut self, p: &[u8]) {
        let from = time::from_bytes(p).unwrap_or(0);
        let mut events: Vec<[u8; 11]> = self
            .events
            .iter()
            .rev()
            .filter(|e| i64::from(u32::from_be_bytes([e[3], e[4], e[5], e[6]])) >= from)
            .take(EVENTS_MAX)
            .copied()
            .collect();
        events.reverse();
        for e in events {
            self.respond(0xC2, &e);
        }
        self.respond(0xC2, &[0xFF]);
    }
}
