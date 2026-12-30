//! CRC-16 and packed UTC date/time primitives for the Eversense E3 wire format.
//!
//! TEST EQUIPMENT ONLY: simulator code for bench testing against EversenseKit,
//! never for therapy. "Eversense" is Senseonics' trademark; this is an
//! independent tool.
//!
//! SPDX-License-Identifier: GPL-3.0-or-later

use espsim_crypto::crc16_ccitt_false;

pub const ERR_INVALID_COMMAND: u8 = 3;
pub const ERR_INVALID_CRC: u8 = 4;
pub const ERR_INVALID_LENGTH: u8 = 5;
pub const KEEPALIVE_ID: u8 = 0x50;

pub fn crc16(data: &[u8]) -> u16 {
    crc16_ccitt_false(data)
}

pub fn append_crc(buf: &mut [u8], n: usize) -> usize {
    let crc = crc16(&buf[..n]);
    buf[n] = crc as u8;
    buf[n + 1] = (crc >> 8) as u8;
    n + 2
}

pub fn keepalive(out: &mut [u8]) -> usize {
    out[0] = KEEPALIVE_ID;
    append_crc(out, 1)
}

pub fn days_from_civil(y: i64, m: u8, d: u8) -> i64 {
    let y = y - i64::from(m <= 2);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = if m > 2 {
        i64::from(m) - 3
    } else {
        i64::from(m) + 9
    };
    let doy = (153 * mp + 2) / 5 + i64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

pub fn civil_from_days(z: i64) -> (i64, u8, u8) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    (y + i64::from(m <= 2), m as u8, d as u8)
}

pub fn encode_date(year: u16, month: u8, day: u8) -> [u8; 2] {
    let b0 = day | (month & 7) << 5;
    let b1 = (((year - 2000) << 1) | u16::from(month >= 8)) as u8;
    [b0, b1]
}

pub fn encode_time(hour: u8, minute: u8, second: u8) -> [u8; 2] {
    let b0 = (second / 2) | ((minute & 7) << 5);
    let b1 = hour << 3 | minute >> 3;
    [b0, b1]
}

pub fn decode_date(b: &[u8; 2]) -> Option<(u16, u8, u8)> {
    let day = b[0] & 0x1F;
    let month = (b[0] >> 5) + if b[1] & 1 != 0 { 8 } else { 0 };
    let year = (b[1] >> 1) as u16 + 2000;
    if !(1..=12).contains(&month) || day == 0 {
        return None;
    }
    Some((year, month, day))
}

pub fn decode_time(b: &[u8; 2]) -> Option<(u8, u8, u8)> {
    let second = (b[0] & 0x1F) * 2;
    let minute = ((b[0] >> 5) & 7) | ((b[1] & 7) << 3);
    let hour = b[1] >> 3;
    Some((hour, minute, second))
}

pub fn put_datetime(out: &mut [u8; 4], unix: i64) {
    let days = unix.div_euclid(86400);
    let sec = unix.rem_euclid(86400);
    let (y, m, d) = civil_from_days(days);
    out[..2].copy_from_slice(&encode_date(y as u16, m, d));
    out[2..].copy_from_slice(&encode_time(
        (sec / 3600) as u8,
        (sec / 60 % 60) as u8,
        (sec % 60) as u8,
    ));
}

pub fn get_datetime(b: &[u8; 4]) -> Option<i64> {
    let (y, m, d) = decode_date(&[b[0], b[1]])?;
    let (h, mi, s) = decode_time(&[b[2], b[3]])?;
    Some(
        days_from_civil(y as i64, m, d) * 86400
            + i64::from(h) * 3600
            + i64::from(mi) * 60
            + i64::from(s),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc16_check_vector() {
        assert_eq!(crc16(b"123456789"), 0x29B1);
    }

    #[test]
    fn append_crc_is_little_endian() {
        let mut buf = [0u8; 8];
        buf[..3].copy_from_slice(&[0x01, 0x02, 0x03]);
        let n = append_crc(&mut buf, 3);
        assert_eq!(n, 5);
        let crc = crc16(&[0x01, 0x02, 0x03]);
        assert_eq!(buf[3], (crc & 0xff) as u8);
        assert_eq!(buf[4], (crc >> 8) as u8);
    }

    #[test]
    fn keepalive_covers_only_the_id() {
        let mut out = [0u8; 8];
        let n = keepalive(&mut out);
        assert_eq!(n, 3);
        assert_eq!(out[0], KEEPALIVE_ID);
        let crc = crc16(&[KEEPALIVE_ID]);
        assert_eq!(out[1], (crc & 0xff) as u8);
        assert_eq!(out[2], (crc >> 8) as u8);
    }

    #[test]
    fn encode_decode_date_time() {
        assert_eq!(encode_date(2026, 8, 15), [0x0f, 0x35]);
        assert_eq!(encode_time(13, 47, 22), [0xeb, 0x6d]);
        assert_eq!(decode_date(&[0x0f, 0x35]), Some((2026, 8, 15)));
        assert_eq!(decode_time(&[0xeb, 0x6d]), Some((13, 47, 22)));
    }

    #[test]
    fn known_datetime_vector() {
        let mut dt = [0u8; 4];
        put_datetime(&mut dt, 1786801642);
        assert_eq!(dt, [0x0f, 0x35, 0xeb, 0x6d]);
        assert_eq!(get_datetime(&dt), Some(1786801642));
    }

    #[test]
    fn datetime_round_trip_drops_odd_seconds() {
        let start = 946_684_800i64;
        let end = start + 40 * 365 * 86400;
        let mut t = start;
        while t < end {
            let mut dt = [0u8; 4];
            put_datetime(&mut dt, t);
            assert_eq!(get_datetime(&dt), Some(t - t % 2));
            t += 86400 * 37 + 3601 * 5 + 2;
        }
    }

    #[test]
    fn odd_second_is_dropped() {
        let mut dt = [0u8; 4];
        put_datetime(&mut dt, 1786801643);
        assert_eq!(get_datetime(&dt), Some(1786801642));
    }

    #[test]
    fn decode_date_rejects_invalid() {
        assert_eq!(decode_date(&[15, 52]), None); // month 0
        assert_eq!(decode_date(&[175, 53]), None); // month 13
        assert_eq!(decode_date(&[0, 53]), None); // day 0
        assert_eq!(decode_date(&[0x0f, 0x35]), Some((2026, 8, 15)));
    }

    #[test]
    fn civil_days_round_trip() {
        for &days in &[-1i64, 0, 1, 20680, 738_534] {
            let (y, m, d) = civil_from_days(days);
            assert_eq!(days_from_civil(y, m, d), days);
        }
    }
}
