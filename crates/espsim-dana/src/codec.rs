//! Framing and the two layers of BLE 5 obfuscation, seen from the pump's side.
//!
//! A frame is `A5 A5 | len | type op payload | crc16 | 5A 5A`. The content and
//! CRC are XORed with three bytes made from the pump's name. After the
//! handshake the markers become `AA AA` / `EE EE` and every byte goes through a
//! second cipher keyed with the six-digit pairing key.
//!
//! SPDX-License-Identifier: GPL-3.0-or-later

use alloc::vec::Vec;

use crate::table::LOOKUP;

pub const TYPE_ENCRYPTION_REQUEST: u8 = 0x01;
pub const TYPE_ENCRYPTION_RESPONSE: u8 = 0x02;
pub const TYPE_COMMAND: u8 = 0xA1;
pub const TYPE_RESPONSE: u8 = 0xB2;
pub const TYPE_NOTIFY: u8 = 0xC3;

/// The longest write or notification.
pub const CHUNK: usize = 20;

/// CRC-16 over `type, opcode, payload`. The handshake uses other shifts.
pub fn crc16(content: &[u8], handshake: bool) -> u16 {
    content.iter().fold(0u16, |crc, &b| {
        let mut r = crc.swap_bytes() ^ u16::from(b);
        r ^= (r & 0xFF) >> 4;
        r ^= r << 12;
        r ^= if handshake {
            ((r & 0xFF) << 3) | (((r & 0xFF) >> 2) << 5)
        } else {
            ((r & 0xFF) << 4) | (((r & 0xFF) >> 3) << 2)
        };
        r
    })
}

/// XOR the content and CRC of a frame with the pump name. It is its own inverse.
pub fn name_xor(frame: &mut [u8], name: &[u8; 10]) {
    let sum = |r: &[u8]| r.iter().fold(0u8, |a, &b| a.wrapping_add(b));
    let key = [sum(&name[0..3]), sum(&name[3..8]), sum(&name[8..10])];
    let end = frame.len().saturating_sub(2);
    for (i, b) in frame.iter_mut().take(end).skip(3).enumerate() {
        *b ^= key[i % 3];
    }
}

/// The second-level key, from the six ASCII digits of the pairing key.
#[derive(Debug, Clone, Copy)]
pub struct Cipher([u8; 3]);

impl Cipher {
    pub fn new(key: &[u8; 6]) -> Self {
        let pick = |i: usize| {
            let n = usize::from(key[i].wrapping_sub(b'0') % 10) * 10
                + usize::from(key[i + 1].wrapping_sub(b'0') % 10);
            LOOKUP[n]
        };
        Self([pick(0), pick(2), pick(4)])
    }

    pub fn encrypt(&self, data: &mut [u8]) {
        let [a, b, c] = self.0;
        for x in data {
            *x = x.wrapping_add(a).rotate_left(4).wrapping_sub(b) ^ c;
        }
    }

    pub fn decrypt(&self, data: &mut [u8]) {
        let [a, b, c] = self.0;
        for x in data {
            *x = (*x ^ c).wrapping_add(b).rotate_left(4).wrapping_sub(a);
        }
    }
}

/// Build a frame as it goes on the air. `cipher` is `None` during the handshake.
pub fn encode(
    kind: u8,
    op: u8,
    payload: &[u8],
    name: &[u8; 10],
    cipher: Option<&Cipher>,
) -> Vec<u8> {
    debug_assert!(payload.len() <= 253);
    let handshake = matches!(kind, TYPE_ENCRYPTION_REQUEST | TYPE_ENCRYPTION_RESPONSE);
    let mut f = Vec::with_capacity(payload.len() + 9);
    f.extend_from_slice(&[0xA5, 0xA5, (payload.len() + 2) as u8, kind, op]);
    f.extend_from_slice(payload);
    let crc = crc16(&f[3..], handshake);
    f.extend_from_slice(&crc.to_be_bytes());
    f.extend_from_slice(&[0x5A, 0x5A]);
    name_xor(&mut f, name);
    if let Some(c) = cipher {
        let n = f.len();
        f[0..2].fill(0xAA);
        f[n - 2..].fill(0xEE);
        c.encrypt(&mut f);
    }
    f
}

/// Collects writes into frames and hands out their content.
#[derive(Debug, Default)]
pub struct Reassembler {
    buf: Vec<u8>,
}

impl Reassembler {
    pub fn clear(&mut self) {
        self.buf.clear();
    }

    /// Add bytes that already went through [`Cipher::decrypt`].
    pub fn push(&mut self, data: &[u8]) {
        if self.buf.len() + data.len() > 1024 {
            self.buf.clear();
        }
        self.buf.extend_from_slice(data);
    }

    /// The next frame's `type, opcode, payload`. Frames that fail the CRC are
    /// dropped, as is anything before a start marker.
    pub fn next(&mut self, name: &[u8; 10]) -> Option<Vec<u8>> {
        loop {
            let start = self
                .buf
                .windows(2)
                .position(|w| w == [0xA5, 0xA5] || w == [0xAA, 0xAA]);
            let Some(start) = start else {
                // Keep a last byte that may be half a marker.
                let keep = usize::from(matches!(self.buf.last(), Some(0xA5 | 0xAA)));
                self.buf.drain(..self.buf.len() - keep);
                return None;
            };
            self.buf.drain(..start);
            let total = usize::from(*self.buf.get(2)?) + 7;
            if self.buf.len() < total {
                return None;
            }
            if total < 9 || !matches!(&self.buf[total - 2..total], [0x5A, 0x5A] | [0xEE, 0xEE]) {
                self.buf.drain(..1);
                continue;
            }
            let mut f: Vec<u8> = self.buf.drain(..total).collect();
            name_xor(&mut f, name);
            let content = &f[3..total - 4];
            let handshake = matches!(
                content[0],
                TYPE_ENCRYPTION_REQUEST | TYPE_ENCRYPTION_RESPONSE
            );
            if crc16(content, handshake).to_be_bytes() == f[total - 4..total - 2] {
                return Some(content.to_vec());
            }
        }
    }
}
