//! The pump as one blob, so that a restart of the board is not a new pump.
//!
//! SPDX-License-Identifier: GPL-3.0-or-later

use alloc::vec::Vec;

use crate::pump::{Bolus, DanaPump, Extended, TempBasal, PROFILES};

const MAGIC: [u8; 4] = *b"DAN1";

struct Reader<'a>(&'a [u8]);

impl Reader<'_> {
    fn take<const N: usize>(&mut self) -> Option<[u8; N]> {
        let (head, rest) = self.0.split_first_chunk::<N>()?;
        self.0 = rest;
        Some(*head)
    }
    fn u8(&mut self) -> Option<u8> {
        self.take::<1>().map(|b| b[0])
    }
    fn u16(&mut self) -> Option<u16> {
        self.take().map(u16::from_le_bytes)
    }
    fn u32(&mut self) -> Option<u32> {
        self.take().map(u32::from_le_bytes)
    }
    fn u64(&mut self) -> Option<u64> {
        self.take().map(u64::from_le_bytes)
    }
    fn i64(&mut self) -> Option<i64> {
        self.take().map(i64::from_le_bytes)
    }
}

impl DanaPump {
    /// `history` limits the records of each history that are kept, newest
    /// first, to fit the storage.
    pub fn save(&self, history: usize) -> Vec<u8> {
        let mut o = Vec::new();
        macro_rules! w {
            ($($v:expr),*) => {{ $( o.extend_from_slice(&$v.to_le_bytes()); )* }};
        }
        o.extend_from_slice(&MAGIC);
        o.extend_from_slice(&self.name);
        o.extend_from_slice(&self.key);
        let s = &self.settings;
        w!(
            s.max_basal_cu_h,
            s.max_bolus_cu,
            s.max_daily_cu,
            s.profile,
            s.timezone
        );
        s.profiles.iter().flatten().for_each(|r| w!(r));
        o.extend_from_slice(&s.user_options);
        w!(self.reservoir_cu, self.battery);
        o.push(u8::from(self.suspended));
        o.push(u8::from(self.primed));
        // 0 is no alarm; no alarm code is 0.
        o.push(self.alarm.unwrap_or(0));
        let t = self.temp.unwrap_or(TempBasal {
            percent: 0,
            start_ms: 0,
            end_ms: 0,
        });
        o.push(u8::from(self.temp.is_some()));
        w!(t.percent, t.start_ms, t.end_ms);
        let e = self.extended.unwrap_or(Extended {
            amount_cu: 0,
            delivered_cu: 0,
            half_hours: 0,
            start_ms: 0,
            dual: false,
        });
        o.push(u8::from(self.extended.is_some()));
        w!(
            e.amount_cu,
            e.delivered_cu,
            e.half_hours,
            e.start_ms,
            u8::from(e.dual)
        );
        let b = self.bolus.unwrap_or(Bolus {
            amount_cu: 0,
            delivered_cu: 0,
            start_ms: 0,
            step_ms: 0,
            next_ms: 0,
            dual: false,
        });
        o.push(u8::from(self.bolus.is_some()));
        w!(
            b.amount_cu,
            b.delivered_cu,
            b.start_ms,
            b.step_ms,
            b.next_ms,
            u8::from(b.dual)
        );
        w!(self.last_bolus.0, self.last_bolus.1);
        w!(self.doses.len() as u16);
        self.doses.iter().for_each(|d| w!(d.0, d.1));
        w!(self.clock_offset_ms, self.last_ms, self.day);
        w!(self.daily_basal_cu, self.daily_bolus_cu, self.basal_owed);
        w!(self.hour_basal_cu, self.next_event);
        let records = self.records.len().min(history);
        w!(records as u16);
        for r in self.records.iter().skip(self.records.len() - records) {
            o.extend_from_slice(r);
        }
        let events = self.events.len().min(history);
        w!(events as u16);
        for e in self.events.iter().skip(self.events.len() - events) {
            o.extend_from_slice(e);
        }
        o
    }

    /// `None` for anything that is not a whole saved pump.
    pub fn load(blob: &[u8]) -> Option<Self> {
        let mut r = Reader(blob);
        if r.take::<4>()? != MAGIC {
            return None;
        }
        let mut p = DanaPump::new(r.take()?, r.take()?, 0);
        let s = &mut p.settings;
        s.max_basal_cu_h = r.u16()?;
        s.max_bolus_cu = r.u16()?;
        s.max_daily_cu = r.u16()?;
        s.profile = r.u8()? % PROFILES as u8;
        s.timezone = r.u8()? as i8;
        for rate in s.profiles.iter_mut().flatten() {
            *rate = r.u16()?;
        }
        s.user_options = r.take()?;
        p.reservoir_cu = r.u32()?;
        p.battery = r.u8()?;
        p.suspended = r.u8()? != 0;
        p.primed = r.u8()? != 0;
        p.alarm = Some(r.u8()?).filter(|&a| a != 0);
        let on = r.u8()? != 0;
        let t = TempBasal {
            percent: r.u16()?,
            start_ms: r.i64()?,
            end_ms: r.i64()?,
        };
        p.temp = on.then_some(t);
        let on = r.u8()? != 0;
        let e = Extended {
            amount_cu: r.u16()?,
            delivered_cu: r.u16()?,
            half_hours: r.u8()?,
            start_ms: r.i64()?,
            dual: r.u8()? != 0,
        };
        p.extended = on.then_some(e);
        let on = r.u8()? != 0;
        let b = Bolus {
            amount_cu: r.u16()?,
            delivered_cu: r.u16()?,
            start_ms: r.i64()?,
            step_ms: r.u32()?,
            next_ms: r.i64()?,
            dual: r.u8()? != 0,
        };
        p.bolus = on.then_some(b);
        p.last_bolus = (r.i64()?, r.u16()?);
        for _ in 0..r.u16()? {
            p.doses.push_back((r.i64()?, r.u16()?));
        }
        p.clock_offset_ms = r.i64()?;
        p.last_ms = r.i64()?;
        p.day = r.i64()?;
        p.daily_basal_cu = r.u32()?;
        p.daily_bolus_cu = r.u32()?;
        p.basal_owed = r.u64()?;
        p.hour_basal_cu = r.u16()?;
        p.next_event = r.u16()?;
        for _ in 0..r.u16()? {
            p.records.push_back(r.take()?);
        }
        for _ in 0..r.u16()? {
            p.events.push_back(r.take()?);
        }
        Some(p)
    }
}
