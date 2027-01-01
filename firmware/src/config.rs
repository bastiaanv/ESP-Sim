//! Compile-time configuration and capability reporting for `espsim-firmware`.
//!
//! SPDX-License-Identifier: GPL-3.0-or-later

use espsim_core::capabilities::{CgmKind, Chip, PumpKind};
use espsim_protocol::CapabilitiesReport;

pub const ESPSIM_TZ: &str = env!("ESPSIM_TZ");
pub const ESPSIM_AP_SSID_PREFIX: &str = env!("ESPSIM_AP_SSID_PREFIX");
pub const ESPSIM_AP_PASSWORD: &str = env!("ESPSIM_AP_PASSWORD");
pub const ESPSIM_WIFI_JOIN_TIMEOUT_S: i64 = match const_parse_i64(env!("ESPSIM_WIFI_JOIN_TIMEOUT"))
{
    Some(v) => v,
    None => 60,
};
pub const ESPSIM_LOG_KB: usize = match const_parse_usize(env!("ESPSIM_LOG_KB")) {
    Some(v) => v,
    None => 16,
};
pub const ESPSIM_TANDEM_HISTORY: usize = match const_parse_usize(env!("ESPSIM_TANDEM_HISTORY")) {
    Some(v) => v,
    None => 256,
};
pub const ESPSIM_MEDTRUM_MODEL: &str = env!("ESPSIM_MEDTRUM_MODEL");
pub const ESPSIM_DANA_SERIAL: &str = env!("ESPSIM_DANA_SERIAL");
pub const ESPSIM_DANA_PAIRING_CODE: &str = env!("ESPSIM_DANA_PAIRING_CODE");
pub const ESPSIM_DANA_RESERVOIR_U: u16 = match const_parse_usize(env!("ESPSIM_DANA_RESERVOIR_U")) {
    Some(v) if v <= 300 => v as u16,
    Some(_) => 300,
    None => 300,
};
pub const ESPSIM_DANA_BASAL_PROFILE: u8 = match env!("ESPSIM_DANA_BASAL_PROFILE").as_bytes() {
    b"B" | b"b" | b"1" => 1,
    b"C" | b"c" | b"2" => 2,
    b"D" | b"d" | b"3" => 3,
    _ => 0,
};
pub const ESPSIM_DANA_BASAL_RATES: &str = env!("ESPSIM_DANA_BASAL_RATES");
pub const ESPSIM_DISPLAY_SDA: i32 = match const_parse_i64(env!("ESPSIM_DISPLAY_SDA")) {
    Some(v) => v as i32,
    None => 5,
};
pub const ESPSIM_DISPLAY_SCL: i32 = match const_parse_i64(env!("ESPSIM_DISPLAY_SCL")) {
    Some(v) => v as i32,
    None => 6,
};
pub const ESPSIM_BUILD_EPOCH: i64 = match const_parse_i64(env!("ESPSIM_BUILD_EPOCH")) {
    Some(v) => v,
    None => 1_767_225_600,
};
pub const ESPSIM_LED_TYPE: &str = env!("ESPSIM_LED_TYPE");
pub const ESPSIM_LED_GPIO: i32 = match const_parse_i64(env!("ESPSIM_LED_GPIO")) {
    Some(v) => v as i32,
    None => -1,
};

pub const PUMP_POD: u8 = 0;
pub const PUMP_YPSO: u8 = 1;
pub const PUMP_MEDTRUM: u8 = 2;
pub const PUMP_TANDEM: u8 = 3;
pub const PUMP_DANA: u8 = 4;
pub const PUMP_NONE: u8 = 255;

const fn const_parse_usize(s: &str) -> Option<usize> {
    let b = s.as_bytes();
    let mut i = 0;
    let mut acc = 0usize;
    if b.is_empty() {
        return None;
    }
    while i < b.len() {
        let c = b[i];
        if c < b'0' || c > b'9' {
            return None;
        }
        acc = acc * 10 + (c - b'0') as usize;
        i += 1;
    }
    Some(acc)
}

const fn const_parse_i64(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    if b.is_empty() {
        return None;
    }
    let (neg, mut i) = if b[0] == b'-' { (true, 1) } else { (false, 0) };
    if i >= b.len() {
        return None;
    }
    let mut acc = 0i64;
    while i < b.len() {
        let c = b[i];
        if c < b'0' || c > b'9' {
            return None;
        }
        acc = acc * 10 + (c - b'0') as i64;
        i += 1;
    }
    Some(if neg { -acc } else { acc })
}

pub const fn active_chip() -> Chip {
    if cfg!(feature = "esp32c3") {
        Chip::Esp32C3
    } else {
        Chip::Esp32S3
    }
}

pub const fn pump_compiled(pump: u8) -> bool {
    match pump {
        PUMP_POD => cfg!(feature = "pump-dash"),
        PUMP_YPSO => cfg!(feature = "pump-ypso"),
        PUMP_MEDTRUM => cfg!(feature = "pump-medtrum"),
        PUMP_TANDEM => cfg!(feature = "pump-tandem"),
        PUMP_DANA => cfg!(feature = "pump-dana"),
        PUMP_NONE => true,
        _ => false,
    }
}

/// First compiled-in pump, or `PUMP_NONE` if this is a CGM-only build.
pub const fn default_pump_id() -> u8 {
    if cfg!(feature = "pump-dash") {
        PUMP_POD
    } else if cfg!(feature = "pump-ypso") {
        PUMP_YPSO
    } else if cfg!(feature = "pump-medtrum") {
        PUMP_MEDTRUM
    } else if cfg!(feature = "pump-tandem") {
        PUMP_TANDEM
    } else if cfg!(feature = "pump-dana") {
        PUMP_DANA
    } else {
        PUMP_NONE
    }
}

pub fn build_capabilities() -> CapabilitiesReport {
    let mut pumps = Vec::new();
    if cfg!(feature = "pump-dash") {
        pumps.push(PumpKind::Dash);
    }
    if cfg!(feature = "pump-o5") {
        pumps.push(PumpKind::Omnipod5);
    }
    if cfg!(feature = "pump-ypso") {
        pumps.push(PumpKind::Ypsopump);
    }
    if cfg!(feature = "pump-medtrum") {
        pumps.push(PumpKind::Medtrum);
    }
    if cfg!(feature = "pump-tandem") {
        pumps.push(PumpKind::Tandem);
    }
    if cfg!(feature = "pump-dana") {
        pumps.push(PumpKind::Dana);
    }
    let mut cgms = Vec::new();
    if cfg!(feature = "cgm-dexcom") {
        cgms.push(CgmKind::Dexcom);
    }
    if cfg!(feature = "cgm-air") {
        cgms.push(CgmKind::CaresensAir);
    }
    if cfg!(feature = "cgm-eversense") {
        cgms.push(CgmKind::E3);
    }
    CapabilitiesReport {
        chip: active_chip(),
        pumps,
        cgms,
        virtual_person: cfg!(feature = "cgm-person"),
        display: cfg!(feature = "display"),
        usb_control: cfg!(feature = "usb-control"),
        air_replay: cfg!(air_replay_embedded),
        firmware_version: String::from(env!("CARGO_PKG_VERSION")),
    }
}

pub fn pump_name(pump: u8) -> &'static str {
    match pump {
        PUMP_YPSO => "YpsoPump",
        PUMP_MEDTRUM => "Medtrum patch",
        PUMP_TANDEM => "Tandem pump",
        PUMP_DANA => "Dana-i",
        PUMP_NONE => "No pump",
        _ => "Omnipod pod",
    }
}
