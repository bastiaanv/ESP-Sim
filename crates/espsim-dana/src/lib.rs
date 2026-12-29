//! A simulated Sooil Dana-i (hardware model `0x09`, protocol 19).
//!
//! TEST EQUIPMENT ONLY: it delivers no insulin and everything it reports is
//! made up.
//!
//! The crate has no I/O: the caller hands it the bytes a phone wrote, the time,
//! and the actions of whoever holds the "pump", and takes away the
//! notifications to send. Time is UTC in milliseconds since 1970.
//!
//! The protocol follows DanaKit.
//!
//! SPDX-License-Identifier: GPL-3.0-or-later

#![no_std]

extern crate alloc;

pub mod codec;
mod commands;
mod delivery;
mod pump;
mod save;
mod table;
pub mod time;

pub use pump::{DanaPump, Extended, Settings, Status, TempBasal};

/// Hardware model the pump check reports.
pub const HW_MODEL: u8 = 0x09;
/// Protocol version the pump check reports.
pub const PROTOCOL: u8 = 19;
/// GATT service and characteristics, as 16-bit UUIDs.
pub const SERVICE_UUID16: u16 = 0xFFF0;
pub const NOTIFY_UUID16: u16 = 0xFFF1;
pub const WRITE_UUID16: u16 = 0xFFF2;

/// Alarm codes of the live `0xC3 0x03` message.
pub mod alarm {
    pub const BATTERY_EMPTY: u8 = 0x01;
    pub const PUMP_ERROR: u8 = 0x02;
    pub const OCCLUSION: u8 = 0x03;
    pub const LOW_BATTERY: u8 = 0x04;
    pub const SHUTDOWN: u8 = 0x05;
    pub const BASAL_COMPARE: u8 = 0x06;
    pub const LOW_RESERVOIR: u8 = 0x08;
    pub const EMPTY_RESERVOIR: u8 = 0x09;
    pub const CHECK_SHAFT: u8 = 0x0A;
    pub const BASAL_MAX: u8 = 0x0B;
    pub const DAILY_MAX: u8 = 0x0C;
}
