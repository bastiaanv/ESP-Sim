//! Shared JSON control protocol for ESP-Sim's HTTP API and optional
//! JSON-Lines USB Serial/JTAG bridge.
//!
//! SPDX-License-Identifier: GPL-3.0-or-later

#![no_std]

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;
use espsim_core::capabilities::{CgmKind, Chip, PumpKind};
pub use espsim_core::settings::{SettingKind, SettingSpec};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Maximum length of a single JSON-Lines message (excluding line terminator).
pub const MAX_LINE_BYTES: usize = 4096;

/// Protocol version announced by `hello`.
pub const PROTOCOL_VERSION: u32 = 1;

/// Compiled-in device capabilities served at `GET /capabilities` and inside
/// the USB `hello` handshake.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapabilitiesReport {
    pub chip: Chip,
    pub pumps: Vec<PumpKind>,
    pub cgms: Vec<CgmKind>,
    pub virtual_person: bool,
    pub display: bool,
    pub usb_control: bool,
    pub air_replay: bool,
    pub firmware_version: String,
}

/// Host -> board JSON-Lines request.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UsbRequest {
    pub id: u64,
    pub cmd: String,
    #[serde(default)]
    pub params: Value,
}

/// Board -> host JSON-Lines reply (echoes `id`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum UsbReply {
    Ok { id: u64, ok: bool, data: Value },
    Err { id: u64, ok: bool, error: String },
}

impl UsbReply {
    pub fn ok(id: u64, data: Value) -> Self {
        Self::Ok { id, ok: true, data }
    }

    pub fn err(id: u64, error: impl Into<String>) -> Self {
        Self::Err {
            id,
            ok: false,
            error: error.into(),
        }
    }
}

/// Unsolicited board -> host event (no `id`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "ev", rename_all = "snake_case")]
pub enum UsbEvent {
    Log { line: String },
    Conn { dev: String, state: String },
}

/// Payload returned in response to `{"id": N, "cmd": "hello"}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HelloResponse {
    pub protocol_version: u32,
    pub capabilities: CapabilitiesReport,
    pub commands: Vec<String>,
}

/// Flattened runtime setting descriptor paired with its current value.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SettingEntry {
    pub key: &'static str,
    pub label: &'static str,
    pub group: &'static str,
    #[serde(flatten)]
    pub kind: SettingKind,
    pub requires_reboot: bool,
    pub description: &'static str,
    pub value: Value,
}

impl SettingEntry {
    pub fn from_spec(spec: &SettingSpec, value: Value) -> Self {
        Self {
            key: spec.key,
            label: spec.label,
            group: spec.group,
            kind: spec.kind,
            requires_reboot: spec.requires_reboot,
            description: spec.description,
            value,
        }
    }
}

/// Response payload for `GET /device/settings` and `POST /device/settings`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DeviceSettingsReport {
    pub device: &'static str,
    pub settings: Vec<SettingEntry>,
    #[serde(skip_serializing_if = "core::ops::Not::not")]
    pub restarting: bool,
}

/// Parse either `{"key":"...","value":...}` or `{"values":{"k":v,...}}`.
pub fn parse_settings_patch(body: &str) -> Result<Vec<(String, Value)>, &'static str> {
    let val: Value = serde_json::from_str(body).map_err(|_| "bad json")?;
    let obj = val
        .as_object()
        .ok_or("want {\"key\":..., \"value\":...} or {\"values\":{...}}")?;
    if let Some(values) = obj.get("values") {
        let map = values.as_object().ok_or("values must be an object")?;
        if map.is_empty() {
            return Err("values must not be empty");
        }
        return Ok(map.iter().map(|(k, v)| (k.clone(), v.clone())).collect());
    }
    if let Some(key_val) = obj.get("key") {
        let key = key_val
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or("key must be a non-empty string")?;
        let value = obj.get("value").ok_or("missing value")?;
        return Ok(alloc::vec![(String::from(key), value.clone())]);
    }
    Err("want {\"key\":..., \"value\":...} or {\"values\":{...}}")
}

/// Unified internal command route shared by HTTP endpoints and USB serial.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandRoute {
    Hello,
    Capabilities,
    PodStatus,
    PodCommand,
    YpsoStatus,
    YpsoCommand,
    PatchStatus,
    PatchCommand,
    PatchLog,
    TandemStatus,
    TandemCommand,
    DanaStatus,
    DanaCommand,
    CgmStatus,
    CgmCommand,
    SettingsStatus,
    SettingsWifi,
    SettingsForget,
    SettingsReboot,
    SettingsPump,
    DeviceSettingsGet,
    DeviceSettingsSet,
    BoardIdentify,
    TzGet,
    TzSet,
    LogRead,
    Unknown,
}

impl CommandRoute {
    /// Map a USB JSON-Lines command name to a unified route.
    pub fn from_usb_cmd(cmd: &str) -> Self {
        match cmd {
            "hello" => Self::Hello,
            "capabilities" => Self::Capabilities,
            "status" | "pod.status" => Self::PodStatus,
            "pod.command" => Self::PodCommand,
            "ypso.status" => Self::YpsoStatus,
            "ypso.command" => Self::YpsoCommand,
            "patch.status" => Self::PatchStatus,
            "patch.command" => Self::PatchCommand,
            "patch.log" => Self::PatchLog,
            "tandem.status" => Self::TandemStatus,
            "tandem.command" => Self::TandemCommand,
            "dana.status" => Self::DanaStatus,
            "dana.command" => Self::DanaCommand,
            "cgm.status" | "g7.status" => Self::CgmStatus,
            "cgm.command" | "g7.command" => Self::CgmCommand,
            "settings.status" => Self::SettingsStatus,
            "wifi.set" | "settings.wifi" => Self::SettingsWifi,
            "forget" | "settings.forget" => Self::SettingsForget,
            "reboot" | "settings.reboot" => Self::SettingsReboot,
            "settings.pump" => Self::SettingsPump,
            "device.settings.get" => Self::DeviceSettingsGet,
            "device.settings.set" => Self::DeviceSettingsSet,
            "board.identify" => Self::BoardIdentify,
            "tz.get" => Self::TzGet,
            "tz.set" => Self::TzSet,
            "log" => Self::LogRead,
            _ => Self::Unknown,
        }
    }

    /// Map an HTTP `(method, path)` pair (query string stripped) to a unified route.
    pub fn from_http(method: &str, path: &str) -> Self {
        let path = path.split('?').next().unwrap_or(path);
        match (method, path) {
            ("GET", "/capabilities") => Self::Capabilities,
            ("GET", "/status") => Self::PodStatus,
            ("POST", "/command") => Self::PodCommand,
            ("GET", "/ypso") => Self::YpsoStatus,
            ("POST", "/ypso") => Self::YpsoCommand,
            ("GET", "/patch") => Self::PatchStatus,
            ("POST", "/patch") => Self::PatchCommand,
            ("GET", "/patch/log") => Self::PatchLog,
            ("GET", "/tandem") => Self::TandemStatus,
            ("POST", "/tandem") => Self::TandemCommand,
            ("GET", "/dana") => Self::DanaStatus,
            ("POST", "/dana") => Self::DanaCommand,
            ("GET", "/cgm/status") | ("GET", "/g7/status") => Self::CgmStatus,
            ("POST", "/cgm/command") | ("POST", "/g7/command") => Self::CgmCommand,
            ("GET", "/settings/status") => Self::SettingsStatus,
            ("POST", "/settings/wifi") | ("POST", "/wifi") => Self::SettingsWifi,
            ("POST", "/settings/forget") => Self::SettingsForget,
            ("POST", "/settings/reboot") => Self::SettingsReboot,
            ("POST", "/settings/pump") => Self::SettingsPump,
            ("GET", "/device/settings") => Self::DeviceSettingsGet,
            ("POST", "/device/settings") => Self::DeviceSettingsSet,
            ("POST", "/identify") => Self::BoardIdentify,
            ("GET", "/tz") => Self::TzGet,
            ("POST", "/tz") => Self::TzSet,
            ("GET", "/log") => Self::LogRead,
            _ => Self::Unknown,
        }
    }

    /// Return the list of supported USB command names.
    pub fn all_usb_commands() -> &'static [&'static str] {
        &[
            "hello",
            "capabilities",
            "status",
            "pod.status",
            "pod.command",
            "ypso.status",
            "ypso.command",
            "patch.status",
            "patch.command",
            "patch.log",
            "tandem.status",
            "tandem.command",
            "dana.status",
            "dana.command",
            "cgm.status",
            "cgm.command",
            "settings.status",
            "settings.wifi",
            "settings.forget",
            "settings.reboot",
            "settings.pump",
            "device.settings.get",
            "device.settings.set",
            "board.identify",
            "wifi.set",
            "tz.get",
            "tz.set",
            "log",
            "reboot",
            "forget",
        ]
    }
}

/// Errors produced by [`LineAccumulator`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameError {
    /// Line exceeded [`MAX_LINE_BYTES`]; bytes were discarded until the next newline.
    LineTooLong,
    /// Completed line was not valid UTF-8.
    InvalidUtf8,
}

/// Streaming byte-by-byte JSON-Lines accumulator bounded to [`MAX_LINE_BYTES`].
#[derive(Debug)]
pub struct LineAccumulator {
    buf: Vec<u8>,
    overflowed: bool,
    json_mode: bool,
}

impl Default for LineAccumulator {
    fn default() -> Self {
        Self::new()
    }
}

impl LineAccumulator {
    pub fn new() -> Self {
        Self {
            buf: Vec::new(),
            overflowed: false,
            json_mode: false,
        }
    }

    /// True once a host has sent a valid `hello` request, indicating log lines
    /// should be wrapped as [`UsbEvent::Log`] JSON events.
    pub fn is_json_mode(&self) -> bool {
        self.json_mode
    }

    pub fn enable_json_mode(&mut self) {
        self.json_mode = true;
    }

    /// Feed a chunk of incoming bytes and return every complete line (or error).
    pub fn push(&mut self, bytes: &[u8]) -> Vec<Result<String, FrameError>> {
        let mut out = Vec::new();
        for &b in bytes {
            if b == b'\n' {
                if self.overflowed {
                    self.overflowed = false;
                    self.buf.clear();
                    out.push(Err(FrameError::LineTooLong));
                    continue;
                }
                if self.buf.last() == Some(&b'\r') {
                    self.buf.pop();
                }
                if self.buf.is_empty() {
                    continue;
                }
                let raw = core::mem::take(&mut self.buf);
                match String::from_utf8(raw) {
                    Ok(line) => out.push(Ok(line)),
                    Err(_) => out.push(Err(FrameError::InvalidUtf8)),
                }
            } else if !self.overflowed {
                if self.buf.len() >= MAX_LINE_BYTES {
                    self.overflowed = true;
                    self.buf.clear();
                } else {
                    self.buf.push(b);
                }
            }
        }
        out
    }
}

/// Parse a JSON-Lines request string into a [`UsbRequest`].
pub fn parse_request(line: &str) -> Result<UsbRequest, serde_json::Error> {
    serde_json::from_str(line)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn request_and_reply_round_trip() {
        let req = parse_request(r#"{"id":7,"cmd":"pod.status"}"#).unwrap();
        assert_eq!(req.id, 7);
        assert_eq!(req.cmd, "pod.status");
        assert_eq!(
            CommandRoute::from_usb_cmd(&req.cmd),
            CommandRoute::PodStatus
        );

        let reply = UsbReply::ok(7, serde_json::json!({"paired": false}));
        let s = serde_json::to_string(&reply).unwrap();
        assert!(s.contains(r#""id":7"#));
        assert!(s.contains(r#""ok":true"#));
        assert!(s.contains(r#""paired":false"#));

        let err = UsbReply::err(8, "unsupported");
        let es = serde_json::to_string(&err).unwrap();
        assert!(es.contains(r#""id":8"#));
        assert!(es.contains(r#""ok":false"#));
        assert!(es.contains(r#""error":"unsupported""#));
    }

    #[test]
    fn events_and_hello() {
        let ev = UsbEvent::Log {
            line: String::from("boot ok"),
        };
        let s = serde_json::to_string(&ev).unwrap();
        assert_eq!(s, r#"{"ev":"log","line":"boot ok"}"#);

        let caps = CapabilitiesReport {
            chip: Chip::Esp32C3,
            pumps: vec![PumpKind::Dash, PumpKind::Omnipod5],
            cgms: vec![CgmKind::Dexcom],
            virtual_person: true,
            display: true,
            usb_control: true,
            air_replay: false,
            firmware_version: String::from("0.1.0"),
        };
        let hello = HelloResponse {
            protocol_version: PROTOCOL_VERSION,
            capabilities: caps,
            commands: CommandRoute::all_usb_commands()
                .iter()
                .map(|c| String::from(*c))
                .collect(),
        };
        let json = serde_json::to_string(&hello).unwrap();
        let decoded: HelloResponse = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, hello);
    }

    #[test]
    fn line_accumulator_handles_chunks_crlf_and_overflow() {
        let mut acc = LineAccumulator::new();
        assert!(!acc.is_json_mode());
        assert!(acc.push(b"{\"id\":1,").is_empty());
        let lines = acc.push(b"\"cmd\":\"hello\"}\r\n\n");
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].as_deref().unwrap(), r#"{"id":1,"cmd":"hello"}"#);

        // Overflow line followed by valid line.
        let big = vec![b'a'; MAX_LINE_BYTES + 10];
        assert!(acc.push(&big).is_empty());
        let res = acc.push(b"\n{\"id\":2,\"cmd\":\"log\"}\n");
        assert_eq!(res.len(), 2);
        assert_eq!(res[0], Err(FrameError::LineTooLong));
        assert_eq!(res[1].as_deref().unwrap(), r#"{"id":2,"cmd":"log"}"#);

        // Invalid UTF-8.
        let bad = acc.push(&[0xFF, 0xFE, b'\n']);
        assert_eq!(bad, vec![Err(FrameError::InvalidUtf8)]);

        acc.enable_json_mode();
        assert!(acc.is_json_mode());
    }

    #[test]
    fn http_and_usb_routes_align() {
        assert_eq!(
            CommandRoute::from_http("GET", "/capabilities"),
            CommandRoute::from_usb_cmd("capabilities")
        );
        assert_eq!(
            CommandRoute::from_http("GET", "/patch/log?before=10"),
            CommandRoute::from_usb_cmd("patch.log")
        );
        assert_eq!(
            CommandRoute::from_http("POST", "/cgm/command"),
            CommandRoute::from_usb_cmd("cgm.command")
        );
        assert_eq!(
            CommandRoute::from_http("POST", "/g7/command"),
            CommandRoute::from_usb_cmd("g7.command")
        );
        assert_eq!(
            CommandRoute::from_http("POST", "/wifi"),
            CommandRoute::from_usb_cmd("wifi.set")
        );
        assert_eq!(
            CommandRoute::from_http("GET", "/dana"),
            CommandRoute::from_usb_cmd("dana.status")
        );
        assert_eq!(
            CommandRoute::from_http("GET", "/dana"),
            CommandRoute::DanaStatus
        );
        assert_eq!(
            CommandRoute::from_http("POST", "/dana"),
            CommandRoute::from_usb_cmd("dana.command")
        );
        assert_eq!(
            CommandRoute::from_http("POST", "/dana"),
            CommandRoute::DanaCommand
        );
        assert_eq!(
            CommandRoute::from_http("GET", "/device/settings"),
            CommandRoute::from_usb_cmd("device.settings.get")
        );
        assert_eq!(
            CommandRoute::from_http("GET", "/device/settings"),
            CommandRoute::DeviceSettingsGet
        );
        assert_eq!(
            CommandRoute::from_http("POST", "/device/settings"),
            CommandRoute::from_usb_cmd("device.settings.set")
        );
        assert_eq!(
            CommandRoute::from_http("POST", "/device/settings"),
            CommandRoute::DeviceSettingsSet
        );
        assert_eq!(
            CommandRoute::from_http("POST", "/identify"),
            CommandRoute::from_usb_cmd("board.identify")
        );
        assert_eq!(
            CommandRoute::from_http("POST", "/identify"),
            CommandRoute::BoardIdentify
        );
        assert_eq!(
            CommandRoute::from_http("GET", "/nope"),
            CommandRoute::Unknown
        );
    }

    #[test]
    fn device_settings_report_serializes_flat_schema() {
        let specs = [
            SettingSpec {
                key: "suspended",
                label: "Suspended",
                group: "State",
                kind: SettingKind::Bool,
                requires_reboot: false,
                description: "Pause delivery.",
            },
            SettingSpec {
                key: "battery",
                label: "Battery",
                group: "State",
                kind: SettingKind::Int {
                    min: 0,
                    max: 100,
                    step: 1,
                    unit: "%",
                },
                requires_reboot: false,
                description: "Battery percent.",
            },
            SettingSpec {
                key: "reservoir",
                label: "Reservoir",
                group: "State",
                kind: SettingKind::Float {
                    min: 0.0,
                    max: 300.0,
                    step: 0.1,
                    unit: "U",
                },
                requires_reboot: false,
                description: "Reservoir units.",
            },
            SettingSpec {
                key: "serial",
                label: "Serial",
                group: "Identity",
                kind: SettingKind::Text {
                    max_len: 10,
                    placeholder: "SIM00000AA",
                },
                requires_reboot: true,
                description: "Advertised name.",
            },
            SettingSpec {
                key: "basal_profile",
                label: "Profile",
                group: "Basal",
                kind: SettingKind::Enum {
                    options: &["A", "B", "C", "D"],
                },
                requires_reboot: false,
                description: "Active profile.",
            },
        ];
        let entries = vec![
            SettingEntry::from_spec(&specs[0], serde_json::json!(false)),
            SettingEntry::from_spec(&specs[1], serde_json::json!(85)),
            SettingEntry::from_spec(&specs[2], serde_json::json!(120.5)),
            SettingEntry::from_spec(&specs[3], serde_json::json!("SIM00000AA")),
            SettingEntry::from_spec(&specs[4], serde_json::json!("A")),
        ];
        let report = DeviceSettingsReport {
            device: "dana",
            settings: entries.clone(),
            restarting: false,
        };
        let v: Value = serde_json::to_value(&report).unwrap();
        assert_eq!(v["device"], "dana");
        assert!(v.get("restarting").is_none());
        assert_eq!(v["settings"][0]["type"], "bool");
        assert_eq!(v["settings"][0]["value"], false);
        assert_eq!(v["settings"][1]["type"], "int");
        assert_eq!(v["settings"][1]["min"], 0);
        assert_eq!(v["settings"][1]["max"], 100);
        assert_eq!(v["settings"][1]["unit"], "%");
        assert_eq!(v["settings"][2]["type"], "float");
        assert_eq!(v["settings"][2]["step"], 0.1);
        assert_eq!(v["settings"][3]["type"], "text");
        assert_eq!(v["settings"][3]["max_len"], 10);
        assert_eq!(v["settings"][3]["requires_reboot"], true);
        assert_eq!(v["settings"][4]["type"], "enum");
        assert_eq!(
            v["settings"][4]["options"],
            serde_json::json!(["A", "B", "C", "D"])
        );

        let restarting_report = DeviceSettingsReport {
            device: "dana",
            settings: entries,
            restarting: true,
        };
        let vr: Value = serde_json::to_value(&restarting_report).unwrap();
        assert_eq!(vr["restarting"], true);
    }

    #[test]
    fn parse_settings_patch_single_batch_and_errors() {
        let single = parse_settings_patch(r#"{"key":"battery","value":75}"#).unwrap();
        assert_eq!(
            single,
            vec![(String::from("battery"), serde_json::json!(75))]
        );

        let mut batch =
            parse_settings_patch(r#"{"values":{"battery":75,"suspended":true}}"#).unwrap();
        batch.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(
            batch,
            vec![
                (String::from("battery"), serde_json::json!(75)),
                (String::from("suspended"), serde_json::json!(true)),
            ]
        );

        assert!(parse_settings_patch("not json").is_err());
        assert!(parse_settings_patch(r#"[]"#).is_err());
        assert!(parse_settings_patch(r#"{"values":[]}"#).is_err());
        assert!(parse_settings_patch(r#"{"values":{}}"#).is_err());
        assert!(parse_settings_patch(r#"{"key":"","value":1}"#).is_err());
        assert!(parse_settings_patch(r#"{"key":"battery"}"#).is_err());
        assert!(parse_settings_patch(r#"{"foo":"bar"}"#).is_err());
    }
}
