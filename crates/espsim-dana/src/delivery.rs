//! What happens as time passes: basal, temp basal, bolus and extended bolus.
//!
//! SPDX-License-Identifier: GPL-3.0-or-later

use crate::alarm;
use crate::pump::{event, record, Bolus, DanaPump, Extended, TempBasal, Total};

/// Delivery goes in steps of 0.05 U.
const STEP_CU: u16 = 5;
/// cu/h * % * ms in one hundredth of a unit.
const OWED_PER_CU: u64 = 3_600_000 * 100;
/// The longest gap that is filled in, such as after a power cut.
const CATCH_UP_MS: i64 = 24 * 3_600_000;

impl DanaPump {
    /// Bring the pump up to `now_ms`. Call a few times a second.
    pub fn tick(&mut self, now_ms: i64) {
        // A clock that jumped (first network time) is not delivery.
        if now_ms < self.last_ms || now_ms - self.last_ms > CATCH_UP_MS {
            self.last_ms = now_ms;
            self.day = self.local_ms(self.pump_ms(now_ms)).div_euclid(86_400_000);
        }
        while self.last_ms < now_ms {
            let from = self.pump_ms(self.last_ms);
            let local = self.local_ms(from);
            let day = local.div_euclid(86_400_000);
            if day != self.day {
                self.day = day;
                self.daily_basal_cu = 0;
                self.daily_bolus_cu = 0;
            }
            if let Some(t) = self.temp {
                if self.last_ms >= t.end_ms {
                    self.end_temp(t.end_ms);
                }
            }
            let to_hour = 3_600_000 - local.rem_euclid(3_600_000);
            let mut slice = (now_ms - self.last_ms).min(to_hour).min(60_000);
            if let Some(t) = self.temp {
                slice = slice.min(t.end_ms - self.last_ms);
            }
            self.basal(from, slice);
            self.last_ms += slice;
            if slice == to_hour {
                let start = (from + slice - 3_600_000).div_euclid(1000);
                let value = self.hour_basal_cu;
                self.push_record(record::BASAL_HOUR, start, b'A', value);
                self.hour_basal_cu = 0;
            }
        }
        if let Some(t) = self.temp {
            if now_ms >= t.end_ms {
                self.end_temp(t.end_ms);
            }
        }
        self.run_extended();
        self.run_bolus();
    }

    fn basal(&mut self, pump_ms: i64, ms: i64) {
        if self.stopped() || ms <= 0 {
            return;
        }
        let percent = self.temp.map_or(100, |t| t.percent);
        self.basal_owed += u64::from(self.scheduled_rate(pump_ms)) * u64::from(percent) * ms as u64;
        let whole = (self.basal_owed / OWED_PER_CU) as u16;
        self.basal_owed %= OWED_PER_CU;
        let given = self.give(whole, Total::Basal);
        self.hour_basal_cu = self.hour_basal_cu.saturating_add(given);
        if given > 0 {
            self.check_limits();
        }
    }

    /// Take insulin from the reservoir, as far as it and the daily maximum
    /// allow. Running into either raises its alarm.
    fn give(&mut self, want_cu: u16, total: Total) -> u16 {
        let left = u32::from(self.settings.max_daily_cu).saturating_sub(self.daily_total_cu());
        let given = u32::from(want_cu).min(self.reservoir_cu).min(left);
        if given == 0 {
            return 0;
        }
        self.reservoir_cu -= given;
        match total {
            Total::Basal => self.daily_basal_cu += given,
            Total::Bolus => {
                self.daily_bolus_cu += given;
                self.add_dose(given as u16);
            }
        }
        given as u16
    }

    /// After a delivery: stop at the daily maximum or an empty reservoir.
    fn check_limits(&mut self) {
        if self.alarm.is_some() {
            return;
        }
        if self.daily_max_reached() {
            self.raise_alarm(alarm::DAILY_MAX);
        } else if self.reservoir_cu == 0 {
            self.raise_alarm(alarm::EMPTY_RESERVOIR);
        }
    }

    fn run_bolus(&mut self) {
        let Some(mut b) = self.bolus else { return };
        let before = b.delivered_cu;
        while b.delivered_cu < b.amount_cu && self.last_ms >= b.next_ms {
            let want = STEP_CU.min(b.amount_cu - b.delivered_cu);
            let given = self.give(want, Total::Bolus);
            b.delivered_cu += given;
            b.next_ms += i64::from(b.step_ms);
            if given < want {
                break;
            }
        }
        if b.delivered_cu == before {
            self.check_limits();
            return;
        }
        self.bolus = Some(b);
        self.notify(0x02, &b.delivered_cu.to_le_bytes());
        if b.delivered_cu >= b.amount_cu {
            self.end_bolus();
            self.notify(0x01, &b.delivered_cu.to_le_bytes());
        }
        self.check_limits();
    }

    /// Record a bolus, complete or not.
    pub(crate) fn end_bolus(&mut self) {
        let Some(Bolus {
            delivered_cu,
            start_ms,
            dual,
            ..
        }) = self.bolus.take()
        else {
            return;
        };
        if delivered_cu == 0 {
            return;
        }
        let at = self.secs();
        self.last_bolus = (at, delivered_cu);
        let (code, ev) = if dual {
            (0xA0, event::DUAL_BOLUS)
        } else {
            (0x80, event::BOLUS)
        };
        // The "second" of a bolus record is the minutes it ran.
        let minutes = ((self.last_ms - start_ms).max(0) / 60_000) as u16;
        let stamp = at - at.rem_euclid(60) + i64::from(minutes % 60);
        self.push_record(record::BOLUS, stamp, code, delivered_cu);
        self.push_event(ev, at, delivered_cu, minutes);
    }

    fn run_extended(&mut self) {
        let Some(mut e) = self.extended else { return };
        let duration = i64::from(e.half_hours) * 1_800_000;
        let run = (self.last_ms - e.start_ms).clamp(0, duration);
        let due = (i64::from(e.amount_cu) * run / duration.max(1)) as u16;
        let due = if run == duration {
            e.amount_cu
        } else {
            due - due % STEP_CU
        };
        let want = due.saturating_sub(e.delivered_cu);
        e.delivered_cu += self.give(want, Total::Bolus);
        self.extended = Some(e);
        if run == duration {
            self.end_extended();
        }
        self.check_limits();
    }

    /// Stop the extended bolus and record what it delivered. It is in the event
    /// history from its start, and in the review history only from here.
    pub(crate) fn end_extended(&mut self) {
        let Some(Extended {
            delivered_cu,
            start_ms,
            dual,
            ..
        }) = self.extended.take()
        else {
            return;
        };
        let minutes = ((self.last_ms - start_ms).max(0) / 60_000) as u16;
        let at = self.secs();
        let (kind, ev) = if dual {
            (0x90, event::DUAL_EXTENDED_STOP)
        } else {
            (0xC0, event::EXTENDED_STOP)
        };
        // Low half of the code is the hours run, the "second" the minutes.
        let stamp = at - at.rem_euclid(60) + i64::from(minutes % 60);
        self.push_record(
            record::BOLUS,
            stamp,
            kind | (minutes / 60).min(15) as u8,
            delivered_cu,
        );
        self.push_event(ev, at, delivered_cu, minutes);
    }

    pub(crate) fn end_boluses(&mut self) {
        self.end_bolus();
        self.end_extended();
    }

    pub(crate) fn start_temp(&mut self, percent: u16, minutes: u16) {
        self.cancel_temp();
        self.temp = Some(TempBasal {
            percent,
            start_ms: self.last_ms,
            end_ms: self.last_ms + i64::from(minutes) * 60_000,
        });
        let at = self.secs();
        self.push_record(record::TEMP_BASAL, at, b'O', percent);
        self.push_event(event::TEMP_START, at, percent, minutes);
    }

    pub(crate) fn cancel_temp(&mut self) {
        if self.temp.is_some() {
            self.end_temp(self.last_ms);
        }
    }

    fn end_temp(&mut self, at_ms: i64) {
        self.temp = None;
        let at = self.pump_ms(at_ms).div_euclid(1000);
        let value = self.reservoir_cu.min(u32::from(u16::MAX)) as u16;
        self.push_record(record::TEMP_BASAL, at, b'F', value);
        self.push_event(event::TEMP_STOP, at, 0, 0);
    }
}
