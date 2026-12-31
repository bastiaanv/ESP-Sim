//! Versioned state blob: an explicit version byte, a CRC over the payload,
//! then the postcard-encoded state. A blob of another version, another size,
//! or corrupt content decodes to nothing and the caller makes a fresh sensor.
//!
//! TEST EQUIPMENT ONLY: simulator code for bench testing against EversenseKit,
//! never for therapy. "Eversense" is Senseonics' trademark; this is an
//! independent tool.
//!
//! SPDX-License-Identifier: GPL-3.0-or-later

use alloc::vec::Vec;

use super::codec;
use super::E3State;

// Version 3: clock_offset widened to i64; older blobs are discarded, not reinterpreted.
pub const E3_STATE_VERSION: u8 = 3;
// [version][crc16 LE over the payload][payload]
const HEADER: usize = 3;

pub fn encode_state(st: &E3State) -> Vec<u8> {
    // E3State carries plain data only; the encode cannot fail.
    let payload = postcard::to_allocvec(st).unwrap_or_default();
    let mut blob = Vec::with_capacity(HEADER + payload.len());
    blob.push(E3_STATE_VERSION);
    blob.extend_from_slice(&codec::crc16(&payload).to_le_bytes());
    blob.extend_from_slice(&payload);
    blob
}

pub fn decode_state(blob: &[u8]) -> Option<E3State> {
    if blob.len() < HEADER {
        return None;
    }
    if blob[0] != E3_STATE_VERSION {
        return None;
    }
    let crc = u16::from_le_bytes([blob[1], blob[2]]);
    if codec::crc16(&blob[HEADER..]) != crc {
        return None;
    }
    postcard::from_bytes(&blob[HEADER..]).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::eversense::{E3Record, E3State};
    use alloc::vec;

    fn sample() -> E3State {
        let mut st = E3State::default();
        st.serial[..7].copy_from_slice(b"9123456");
        st.sensor_id = [7u8; 10];
        st.addr = [1, 2, 3, 4, 5, 0xC0];
        st.activated = 1_767_225_600;
        st.inserted = 1_767_225_600;
        st.clock_offset = -1800;
        st.tz_offset = -330;
        st.battery = 65;
        st.signal = 45;
        st.app_version = [1, 2, 3, 4];
        st.disconnect_secs = 600;
        st.vibrate = false;
        st.calibrations = 3;
        st.last_cal_t = 1_767_225_000;
        st.last_cal = 125;
        st.records = vec![
            E3Record {
                rec: 1,
                t: 1_767_225_600,
                glucose: 120,
                trend: 4,
            },
            E3Record {
                rec: 2,
                t: 1_767_225_900,
                glucose: 118,
                trend: 4,
            },
        ];
        st.last_rec = 2;
        st.next_reading = 2;
        st.glucose = 150;
        st.trend = -3;
        st
    }

    #[test]
    fn round_trip_is_identical() {
        let st = sample();
        let blob = encode_state(&st);
        assert_eq!(decode_state(&blob), Some(st));
    }

    #[test]
    fn another_version_is_discarded() {
        let mut blob = encode_state(&sample());
        blob[0] = E3_STATE_VERSION ^ 0xff;
        assert_eq!(decode_state(&blob), None);
    }

    #[test]
    fn a_short_or_extended_blob_is_discarded() {
        let blob = encode_state(&sample());
        assert_eq!(decode_state(&[]), None);
        assert_eq!(decode_state(&blob[..2]), None);
        let mut long = blob.clone();
        long.push(0xA5);
        assert_eq!(decode_state(&long), None);
        let mut long = blob.clone();
        long.truncate(blob.len() - 1);
        assert_eq!(decode_state(&long), None);
    }

    #[test]
    fn every_single_byte_flip_is_discarded() {
        let blob = encode_state(&sample());
        for i in 0..blob.len() {
            let mut bad = blob.clone();
            bad[i] ^= 0x01;
            assert_eq!(decode_state(&bad), None, "flip at byte {i} decoded");
        }
    }
}
