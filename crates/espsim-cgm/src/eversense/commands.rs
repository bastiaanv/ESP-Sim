//! E3 request processing: framing rules, command dispatch, and the answer queue.
//!
//! TEST EQUIPMENT ONLY: simulator code for bench testing against EversenseKit,
//! never for therapy. "Eversense" is Senseonics' trademark; this is an
//! independent tool.
//!
//! SPDX-License-Identifier: GPL-3.0-or-later

use alloc::format;

use super::codec::{self, ERR_INVALID_COMMAND, ERR_INVALID_CRC, ERR_INVALID_LENGTH};
use super::registers;
use super::{E3Io, E3State, Eversense, E3_SERIAL_LEN, TX_MAX};

const MTU_MAX: u16 = 517;
const ERROR_TYPE: u8 = 0x80;

const CMD_PING: u8 = 0x01;
const CMD_SET_DATETIME: u8 = 0x07;
const CMD_CURRENT_GLUCOSE: u8 = 0x08;
const CMD_GLUCOSE_RANGE: u8 = 0x0E;
const CMD_ALERTS_STATUS: u8 = 0x10;
const CMD_BG_RANGE: u8 = 0x17;
const CMD_GET_DATETIME: u8 = 0x19;
const CMD_READ_1: u8 = 0x2A;
const CMD_WRITE_1: u8 = 0x2B;
const CMD_READ_2: u8 = 0x2C;
const CMD_WRITE_2: u8 = 0x2D;
const CMD_READ_4: u8 = 0x2E;
const CMD_WRITE_4: u8 = 0x2F;
const CMD_CALIBRATE: u8 = 0x3C;
const CMD_SAVE_BONDING: u8 = 0x69;
const CMD_GLUCOSE_LOG: u8 = 0x70;
const CMD_ENTER_DIAG: u8 = 0x76;
const CMD_EXIT_DIAG: u8 = 0x77;

impl<Io: E3Io> Eversense<Io> {
    /// Feed one request write; exactly one answer is queued for the next
    /// service().
    pub fn on_write(&mut self, req: &[u8]) {
        // A write on a dead link, or an empty one, is ignored rather than answered.
        if req.is_empty() || !self.connected {
            return;
        }
        if self.tx_len != 0 {
            self.io
                .log("a request before the last answer went out: that answer is dropped");
        }
        let n = self.answer(req);
        // One E3 answer is a single message; drop it when it does not fit the MTU.
        if n + 3 > usize::from(self.mtu_of()) {
            self.io.log(&format!(
                "a {}-byte message does not fit the link: dropped",
                n
            ));
            self.tx_len = 0;
        } else {
            self.tx_len = n;
        }
    }

    /// Hand the queued answer — or a due keep-alive push — to the radio.
    pub fn service(&mut self) {
        // Nothing goes out on a dead link or to an unsubscribed phone.
        if !self.connected || !self.subscribed {
            return;
        }
        if self.tx_len != 0 {
            self.io.send(&self.tx[..self.tx_len]);
            self.tx_len = 0;
            return;
        }
        if self.keepalive_due && self.may_push() {
            self.keepalive_due = false;
            self.last_keepalive = self.now_tx();
            let mut pkt = [0u8; TX_MAX];
            let n = codec::keepalive(&mut pkt);
            self.io.send(&pkt[..n]);
        }
    }

    fn mtu_of(&self) -> u16 {
        self.mtu.clamp(23, MTU_MAX)
    }

    fn answer(&mut self, req: &[u8]) -> usize {
        self.tx = [0u8; TX_MAX];
        let cmd = req.first().copied().unwrap_or(0);
        if req.len() < 3 {
            return error(&mut self.tx, cmd, ERR_INVALID_LENGTH);
        }
        let body = req.len() - 2;
        if codec::crc16(&req[..body]) != u16::from_le_bytes([req[body], req[body + 1]]) {
            self.io.log(&format!("E3 command 0x{cmd:02x}: bad CRC"));
            return error(&mut self.tx, cmd, ERR_INVALID_CRC);
        }
        let a = &req[1..body];
        let an = a.len();
        self.tx[0] = cmd | 0x80;
        match cmd {
            CMD_PING => {
                self.tx[1..5].copy_from_slice(&serial_number(&self.st).to_le_bytes());
                codec::append_crc(&mut self.tx, 5)
            }
            CMD_SAVE_BONDING | CMD_ENTER_DIAG | CMD_EXIT_DIAG => codec::append_crc(&mut self.tx, 1),
            CMD_GET_DATETIME => {
                let mut dt = [0u8; 4];
                codec::put_datetime(&mut dt, self.now_tx());
                self.tx[1..5].copy_from_slice(&dt);
                let tz = self.st.tz_offset.unsigned_abs();
                self.tx[5..7].copy_from_slice(&codec::encode_time(
                    (tz / 60) as u8,
                    (tz % 60) as u8,
                    0,
                ));
                self.tx[7] = if self.st.tz_offset < 0 { 0xff } else { 0 };
                codec::append_crc(&mut self.tx, 8)
            }
            CMD_SET_DATETIME => {
                if an < 7 {
                    return error(&mut self.tx, cmd, ERR_INVALID_LENGTH);
                }
                let given = codec::get_datetime(&[a[0], a[1], a[2], a[3]]).unwrap_or(0);
                let (h, mi, _) = codec::decode_time(&[a[4], a[5]]).unwrap_or((0, 0, 0));
                let off = i16::from(h) * 60 + i16::from(mi);
                self.st.tz_offset = if a[6] != 0 { -off } else { off };
                self.st.clock_offset = (given - self.io.now()) as i32;
                self.io.log(&format!(
                    "transmitter clock set: {:+} s from the board's, zone {:+} min",
                    self.st.clock_offset, self.st.tz_offset
                ));
                self.save();
                codec::append_crc(&mut self.tx, 1)
            }
            CMD_CURRENT_GLUCOSE => {
                if let Some(r) = self.st.records.last() {
                    self.tx[1..4].copy_from_slice(&r.rec.to_le_bytes()[..3]);
                    let mut dt = [0u8; 4];
                    codec::put_datetime(&mut dt, r.t);
                    self.tx[4..8].copy_from_slice(&dt);
                    self.tx[9..11].copy_from_slice(&r.glucose.to_le_bytes());
                    self.tx[13] = r.trend;
                }
                codec::append_crc(&mut self.tx, 14)
            }
            CMD_GLUCOSE_RANGE => {
                let (first, last) = match (self.st.records.first(), self.st.records.last()) {
                    (Some(f), Some(l)) => (f.rec, l.rec),
                    _ => (0, 0),
                };
                self.tx[1..4].copy_from_slice(&first.to_le_bytes()[..3]);
                self.tx[4..7].copy_from_slice(&last.to_le_bytes()[..3]);
                codec::append_crc(&mut self.tx, 7)
            }
            CMD_BG_RANGE => codec::append_crc(&mut self.tx, 5),
            // The kit sends the record index twice; only the first counts.
            CMD_GLUCOSE_LOG => {
                let found = if an >= 3 {
                    self.st.record(get24(a))
                } else {
                    None
                };
                match found {
                    Some(r) => {
                        self.tx[1..4].copy_from_slice(&r.rec.to_le_bytes()[..3]);
                        let mut dt = [0u8; 4];
                        codec::put_datetime(&mut dt, r.t);
                        self.tx[4..8].copy_from_slice(&dt);
                        self.tx[8..10].copy_from_slice(&r.glucose.to_le_bytes());
                        codec::append_crc(&mut self.tx, 10)
                    }
                    None => error(&mut self.tx, cmd, ERR_INVALID_LENGTH),
                }
            }
            CMD_ALERTS_STATUS => codec::append_crc(&mut self.tx, 14),
            CMD_CALIBRATE => {
                if an < 10 {
                    return error(&mut self.tx, cmd, ERR_INVALID_LENGTH);
                }
                self.st.calibrations = self.st.calibrations.wrapping_add(1);
                self.st.last_cal_t =
                    codec::get_datetime(&[a[0], a[1], a[2], a[3]]).unwrap_or(0) as u32;
                self.st.last_cal = u16::from_le_bytes([a[8], a[9]]);
                self.io
                    .log(&format!("calibration: {} mg/dL", self.st.last_cal));
                self.save();
                codec::append_crc(&mut self.tx, 1)
            }
            CMD_READ_1 | CMD_READ_2 | CMD_READ_4 => {
                let want = match cmd {
                    CMD_READ_1 => 1,
                    CMD_READ_2 => 2,
                    _ => 4,
                };
                let addr = if an >= 3 { get24(a) } else { 0 };
                let mut v = [0u8; 4];
                let width =
                    u16::try_from(addr).map_or(0, |reg| registers::read(&self.st, reg, &mut v));
                if width != want {
                    self.io
                        .log(&format!("E3 read of register 0x{addr:04x}: unknown"));
                    return error(&mut self.tx, cmd, ERR_INVALID_COMMAND);
                }
                self.tx[1..4].copy_from_slice(&a[..3]);
                self.tx[4..4 + want].copy_from_slice(&v[..want]);
                codec::append_crc(&mut self.tx, 4 + want)
            }
            CMD_WRITE_1 | CMD_WRITE_2 | CMD_WRITE_4 => {
                let want = match cmd {
                    CMD_WRITE_1 => 1,
                    CMD_WRITE_2 => 2,
                    _ => 4,
                };
                let addr = if an >= 3 { get24(a) } else { 0 };
                let ok = an >= 3 + want
                    && u16::try_from(addr)
                        .is_ok_and(|reg| registers::write(&mut self.st, reg, &a[3..3 + want]));
                if !ok {
                    self.io
                        .log(&format!("E3 write of register 0x{addr:04x}: unknown"));
                    return error(&mut self.tx, cmd, ERR_INVALID_COMMAND);
                }
                self.save();
                self.tx[1..4].copy_from_slice(&a[..3]);
                codec::append_crc(&mut self.tx, 4)
            }
            _ => {
                self.io.log(&format!("E3 command 0x{cmd:02x}: unknown"));
                error(&mut self.tx, cmd, ERR_INVALID_COMMAND)
            }
        }
    }
}

fn error(out: &mut [u8], cmd: u8, code: u8) -> usize {
    out[0] = ERROR_TYPE;
    out[1] = cmd;
    out[2] = code;
    out[3] = 0;
    codec::append_crc(out, 4)
}

fn get24(p: &[u8]) -> u32 {
    u32::from(p[0]) | (u32::from(p[1]) << 8) | (u32::from(p[2]) << 16)
}

fn serial_number(st: &E3State) -> u32 {
    let mut n = 0u32;
    for &b in &st.serial[..E3_SERIAL_LEN] {
        if !b.is_ascii_digit() {
            break;
        }
        n = n * 10 + u32::from(b - b'0');
    }
    n
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::{String, ToString};
    use alloc::vec;
    use alloc::vec::Vec;

    struct TestIo {
        now: i64,
        sent: Vec<Vec<u8>>,
        logs: Vec<String>,
    }

    impl E3Io for TestIo {
        fn send(&mut self, data: &[u8]) {
            self.sent.push(Vec::from(data));
        }

        fn now(&self) -> i64 {
            self.now
        }

        fn log(&mut self, msg: &str) {
            self.logs.push(msg.to_string());
        }
    }

    fn sim(now: i64) -> Eversense<TestIo> {
        let mut ev = Eversense::new(
            TestIo {
                now,
                sent: Vec::new(),
                logs: Vec::new(),
            },
            42,
        );
        ev.connected = true;
        ev.subscribed = true;
        ev
    }

    fn req(cmd: u8, args: &[u8]) -> Vec<u8> {
        let mut v = vec![cmd];
        v.extend_from_slice(args);
        v.extend_from_slice(&codec::crc16(&v).to_le_bytes());
        v
    }

    fn sealed(type_byte: u8, body: &[u8]) -> Vec<u8> {
        let mut v = vec![type_byte];
        v.extend_from_slice(body);
        v.extend_from_slice(&codec::crc16(&v).to_le_bytes());
        v
    }

    fn serial_of(st: &E3State) -> u32 {
        core::str::from_utf8(&st.serial[..E3_SERIAL_LEN])
            .unwrap()
            .parse()
            .unwrap()
    }

    #[test]
    fn ping_answers_the_serial_as_u32_le() {
        let mut ev = sim(1000);
        let serial = serial_of(&ev.st);
        ev.on_write(&req(CMD_PING, &[]));
        ev.service();
        assert_eq!(ev.io.sent, vec![sealed(0x81, &serial.to_le_bytes())]);
        assert_eq!(ev.tx_len, 0);
    }

    #[test]
    fn short_request_is_error_five() {
        let mut ev = sim(1000);
        ev.on_write(&[]);
        ev.service();
        assert!(ev.io.sent.is_empty()); // an empty write is ignored
        for r in [vec![0x01], vec![0x01, 0x02]] {
            let cmd = r.first().copied().unwrap_or(0);
            ev.on_write(&r);
            ev.service();
            assert_eq!(
                ev.io.sent.last().unwrap(),
                &sealed(0x80, &[cmd, ERR_INVALID_LENGTH, 0])
            );
        }
    }

    #[test]
    fn bad_crc_is_error_four() {
        let mut ev = sim(1000);
        let mut r = req(CMD_PING, &[]);
        r[1] ^= 0xff;
        ev.on_write(&r);
        ev.service();
        assert_eq!(ev.io.sent[0], sealed(0x80, &[CMD_PING, ERR_INVALID_CRC, 0]));
        assert_eq!(ev.io.logs[0], "E3 command 0x01: bad CRC");
    }

    #[test]
    fn unknown_command_is_error_three() {
        let mut ev = sim(1000);
        ev.on_write(&req(0x55, &[]));
        ev.service();
        assert_eq!(ev.io.sent[0], sealed(0x80, &[0x55, ERR_INVALID_COMMAND, 0]));
        assert_eq!(ev.io.logs[0], "E3 command 0x55: unknown");
    }

    #[test]
    fn unknown_register_is_error_three() {
        let mut ev = sim(1000);
        ev.on_write(&req(CMD_READ_1, &[0x34, 0x12, 0x00]));
        ev.service();
        assert_eq!(
            ev.io.sent[0],
            sealed(0x80, &[CMD_READ_1, ERR_INVALID_COMMAND, 0])
        );
        assert_eq!(ev.io.logs[0], "E3 read of register 0x1234: unknown");
    }

    #[test]
    fn wrong_register_width_is_error_three() {
        let mut ev = sim(1000);
        // BLE disconnect is two bytes wide; READ_1 asks for one.
        ev.on_write(&req(CMD_READ_1, &[0xb2, 0x08, 0x00]));
        ev.service();
        // Battery is one byte wide; READ_2 asks for two.
        ev.on_write(&req(CMD_READ_2, &[0x06, 0x04, 0x00]));
        ev.service();
        assert_eq!(
            ev.io.sent[0],
            sealed(0x80, &[CMD_READ_1, ERR_INVALID_COMMAND, 0])
        );
        assert_eq!(
            ev.io.sent[1],
            sealed(0x80, &[CMD_READ_2, ERR_INVALID_COMMAND, 0])
        );
    }

    #[test]
    fn read_only_register_write_is_error_three() {
        let mut ev = sim(1000);
        ev.on_write(&req(CMD_WRITE_1, &[0x0a, 0x00, 0x00, 0x55]));
        ev.service();
        assert_eq!(
            ev.io.sent[0],
            sealed(0x80, &[CMD_WRITE_1, ERR_INVALID_COMMAND, 0])
        );
        assert_eq!(ev.io.logs[0], "E3 write of register 0x000a: unknown");
    }

    #[test]
    fn read_and_write_round_trip_over_the_wire() {
        let mut ev = sim(1000);
        ev.on_write(&req(CMD_WRITE_2, &[0xb2, 0x08, 0x00, 0x2c, 0x01]));
        ev.service();
        assert_eq!(ev.st.disconnect_secs, 300);
        assert_eq!(ev.io.sent[0], sealed(0xad, &[0xb2, 0x08, 0x00]));
        ev.on_write(&req(CMD_READ_2, &[0xb2, 0x08, 0x00]));
        ev.service();
        assert_eq!(ev.io.sent[1], sealed(0xac, &[0xb2, 0x08, 0x00, 0x2c, 0x01]));
    }

    #[test]
    fn set_and_get_datetime_with_a_negative_zone() {
        let now = 1_786_801_642i64;
        let mut ev = sim(now);
        let given = now + 3600;
        let mut dt = [0u8; 4];
        codec::put_datetime(&mut dt, given);
        let mut args = Vec::from(dt);
        args.extend_from_slice(&codec::encode_time(5, 30, 0));
        args.push(0xff);
        ev.on_write(&req(CMD_SET_DATETIME, &args));
        ev.service();
        assert_eq!(ev.st.clock_offset, 3600);
        assert_eq!(ev.st.tz_offset, -330);
        assert_eq!(ev.io.sent[0], sealed(0x87, &[]));
        assert_eq!(
            ev.io.logs[0],
            "transmitter clock set: +3600 s from the board's, zone -330 min"
        );
        ev.on_write(&req(CMD_GET_DATETIME, &[]));
        ev.service();
        let mut want = dt.to_vec();
        want.extend_from_slice(&codec::encode_time(5, 30, 0));
        want.push(0xff);
        assert_eq!(ev.io.sent[1], sealed(0x99, &want));
    }

    #[test]
    fn set_datetime_too_short_is_error_five() {
        let mut ev = sim(1000);
        let mut dt = [0u8; 4];
        codec::put_datetime(&mut dt, 1_786_801_642);
        let mut args = Vec::from(dt);
        args.extend_from_slice(&codec::encode_time(5, 30, 0));
        ev.on_write(&req(CMD_SET_DATETIME, &args));
        ev.service();
        assert_eq!(
            ev.io.sent[0],
            sealed(0x80, &[CMD_SET_DATETIME, ERR_INVALID_LENGTH, 0])
        );
        assert_eq!(ev.st.tz_offset, 0);
    }

    #[test]
    fn calibrate_needs_ten_bytes_and_updates_state() {
        let mut ev = sim(1000);
        ev.on_write(&req(CMD_CALIBRATE, &[0u8; 9]));
        ev.service();
        assert_eq!(
            ev.io.sent[0],
            sealed(0x80, &[CMD_CALIBRATE, ERR_INVALID_LENGTH, 0])
        );
        assert_eq!(ev.st.calibrations, 0);
        let t = 1_786_800_000i64;
        let mut dt = [0u8; 4];
        codec::put_datetime(&mut dt, t);
        let mut args = Vec::from(dt);
        args.extend_from_slice(&[0xaa, 0xbb, 0xcc, 0xdd]);
        args.extend_from_slice(&120u16.to_le_bytes());
        ev.on_write(&req(CMD_CALIBRATE, &args));
        ev.service();
        assert_eq!(ev.io.sent[1], sealed(0xbc, &[]));
        assert_eq!(ev.st.calibrations, 1);
        assert_eq!(ev.st.last_cal_t, t as u32);
        assert_eq!(ev.st.last_cal, 120);
        assert_eq!(ev.io.logs[0], "calibration: 120 mg/dL");
    }

    #[test]
    fn app_version_stores_the_written_bytes() {
        let mut ev = sim(1000);
        ev.on_write(&req(
            CMD_WRITE_4,
            &[0x4b, 0x0b, 0x00, 0x11, 0x22, 0x33, 0x44],
        ));
        ev.service();
        assert_eq!(ev.st.app_version, [0x11, 0x22, 0x33, 0x44]);
        assert_eq!(ev.io.sent[0], sealed(0xaf, &[0x4b, 0x0b, 0x00]));
    }

    #[test]
    fn a_new_request_drops_the_queued_answer() {
        let mut ev = sim(1000);
        ev.on_write(&req(CMD_SAVE_BONDING, &[]));
        assert_eq!(ev.tx_len, 3);
        ev.on_write(&req(CMD_PING, &[]));
        assert_eq!(
            ev.io.logs[0],
            "a request before the last answer went out: that answer is dropped"
        );
        ev.service();
        let serial = serial_of(&ev.st);
        assert_eq!(ev.io.sent, vec![sealed(0x81, &serial.to_le_bytes())]);
        assert_eq!(ev.tx_len, 0);
        // The queue is empty again, so the next request drops nothing.
        ev.on_write(&req(CMD_SAVE_BONDING, &[]));
        assert_eq!(ev.io.logs.len(), 1);
    }

    #[test]
    fn error_answers_carry_the_error_type_and_crc() {
        let mut ev = sim(1000);
        ev.on_write(&[0x01]);
        ev.service();
        let sent = &ev.io.sent[0];
        assert_eq!(sent.len(), 6);
        assert_eq!(sent[0], 0x80);
        assert_eq!(sent[1], 0x01);
        assert_eq!(sent[2], ERR_INVALID_LENGTH);
        assert_eq!(sent[3], 0);
        let crc = codec::crc16(&sent[..4]);
        assert_eq!(&sent[4..6], &crc.to_le_bytes()[..]);
    }
}
