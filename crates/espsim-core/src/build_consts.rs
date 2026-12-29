//! Declarative registry of compile-time `ESPSIM_*` firmware constants.
//!
//! Shared as a single source of truth between `espsim-core`, `firmware/build.rs`
//! (via `#[path = "../crates/espsim-core/src/build_consts.rs"]`), and
//! `tools/espsim-config` (CLI, TOML validation, codegen, and interactive TUI).
//!
//! Keep this file self-contained (`#![no_std]`, no `crate::...` imports) so
//! `firmware/build.rs` can include it directly without extra build deps.
//!
//! SPDX-License-Identifier: GPL-3.0-or-later

/// Device or subsystem that owns a compile-time constant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
pub enum ConstOwner {
    PumpDash,
    PumpO5,
    PumpYpso,
    PumpMedtrum,
    PumpTandem,
    PumpDana,
    CgmDexcom,
    CgmAir,
    Display,
    BoardWifi,
    BoardSystem,
}

impl ConstOwner {
    /// Device/feature owners rendered under "Build Constants" when enabled.
    pub const DEVICE_OWNERS: &'static [ConstOwner] = &[
        Self::PumpDash,
        Self::PumpO5,
        Self::PumpYpso,
        Self::PumpMedtrum,
        Self::PumpTandem,
        Self::PumpDana,
        Self::CgmDexcom,
        Self::CgmAir,
        Self::Display,
    ];

    /// Board-level owners always shown under "Board Configuration".
    pub const BOARD_OWNERS: &'static [ConstOwner] = &[Self::BoardWifi, Self::BoardSystem];

    pub const fn title(self) -> &'static str {
        match self {
            Self::PumpDash => "Omnipod DASH",
            Self::PumpO5 => "Omnipod 5",
            Self::PumpYpso => "YpsoPump",
            Self::PumpMedtrum => "Medtrum Nano",
            Self::PumpTandem => "Tandem Mobi",
            Self::PumpDana => "Sooil Dana-i",
            Self::CgmDexcom => "Dexcom G6/G7",
            Self::CgmAir => "CareSens Air",
            Self::Display => "SSD1306 72x40 OLED",
            Self::BoardWifi => "Wi-Fi Settings",
            Self::BoardSystem => "System Settings",
        }
    }

    pub const fn submenu_label(self) -> &'static str {
        match self {
            Self::PumpDash => "Configure Omnipod DASH",
            Self::PumpO5 => "Configure Omnipod 5",
            Self::PumpYpso => "Configure YpsoPump",
            Self::PumpMedtrum => "Configure Medtrum",
            Self::PumpTandem => "Configure Tandem",
            Self::PumpDana => "Configure Dana-i",
            Self::CgmDexcom => "Configure Dexcom",
            Self::CgmAir => "Configure CareSens Air",
            Self::Display => "Configure OLED Display",
            Self::BoardWifi => "Wi-Fi Settings",
            Self::BoardSystem => "System Settings",
        }
    }
}

/// Value type and constraints for a compile-time constant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[cfg_attr(feature = "serde", serde(tag = "type", rename_all = "snake_case"))]
pub enum ConstKind {
    Int {
        min: i64,
        max: i64,
        unit: &'static str,
    },
    Text {
        max_len: usize,
        allow_empty: bool,
        empty_label: &'static str,
        placeholder: &'static str,
    },
    Enum {
        options: &'static [&'static str],
    },
}

/// Static descriptor for one baked-in `ESPSIM_*` compile-time constant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct BuildConstSpec {
    pub env_var: &'static str,
    pub key: &'static str,
    pub owner: ConstOwner,
    pub label: &'static str,
    pub kind: ConstKind,
    pub default_s3: &'static str,
    pub default_c3: &'static str,
    pub description: &'static str,
}

impl BuildConstSpec {
    pub const fn default_for(&self, is_c3: bool) -> &'static str {
        if is_c3 {
            self.default_c3
        } else {
            self.default_s3
        }
    }
}

const MEDTRUM_MODELS: &[&str] = &["200U", "300U"];
const DANA_PROFILES: &[&str] = &["A", "B", "C", "D"];

/// All compile-time `ESPSIM_*` constants emitted by `firmware/build.rs` and
/// surfaced by `espsim-config`.
pub const ALL: &[BuildConstSpec] = &[
    BuildConstSpec {
        env_var: "ESPSIM_MEDTRUM_MODEL",
        key: "medtrum.model",
        owner: ConstOwner::PumpMedtrum,
        label: "Default Medtrum model",
        kind: ConstKind::Enum {
            options: MEDTRUM_MODELS,
        },
        default_s3: "200U",
        default_c3: "200U",
        description: "Default Medtrum Nano patch capacity used on first boot (200U or 300U).",
    },
    BuildConstSpec {
        env_var: "ESPSIM_TANDEM_HISTORY",
        key: "tandem.history",
        owner: ConstOwner::PumpTandem,
        label: "Tandem history records",
        kind: ConstKind::Int {
            min: 96,
            max: 4000,
            unit: "records",
        },
        default_s3: "1024",
        default_c3: "256",
        description: "Ring buffer capacity for Tandem history log records (96..=4000).",
    },
    BuildConstSpec {
        env_var: "ESPSIM_DANA_SERIAL",
        key: "dana.serial",
        owner: ConstOwner::PumpDana,
        label: "Default serial",
        kind: ConstKind::Text {
            max_len: 10,
            allow_empty: true,
            empty_label: "(random)",
            placeholder: "AAA00000AA",
        },
        default_s3: "",
        default_c3: "",
        description:
            "Default Dana-i advertised serial (AAA00000AA) on first boot, or empty for random.",
    },
    BuildConstSpec {
        env_var: "ESPSIM_DANA_PAIRING_CODE",
        key: "dana.pairing_code",
        owner: ConstOwner::PumpDana,
        label: "Default pairing code",
        kind: ConstKind::Text {
            max_len: 6,
            allow_empty: true,
            empty_label: "(random)",
            placeholder: "123456",
        },
        default_s3: "123456",
        default_c3: "123456",
        description: "Default 6-digit Dana-i Bluetooth passkey on first boot, or empty for random.",
    },
    BuildConstSpec {
        env_var: "ESPSIM_DANA_RESERVOIR_U",
        key: "dana.reservoir_u",
        owner: ConstOwner::PumpDana,
        label: "Default fill level",
        kind: ConstKind::Int {
            min: 0,
            max: 300,
            unit: "U",
        },
        default_s3: "300",
        default_c3: "300",
        description: "Initial Dana-i reservoir fill level in units (0..=300).",
    },
    BuildConstSpec {
        env_var: "ESPSIM_DANA_BASAL_PROFILE",
        key: "dana.basal_profile",
        owner: ConstOwner::PumpDana,
        label: "Default basal profile",
        kind: ConstKind::Enum {
            options: DANA_PROFILES,
        },
        default_s3: "A",
        default_c3: "A",
        description: "Initial active Dana-i basal profile slot (A, B, C, or D).",
    },
    BuildConstSpec {
        env_var: "ESPSIM_DANA_BASAL_RATES",
        key: "dana.basal_rates",
        owner: ConstOwner::PumpDana,
        label: "Default basal rate(s)",
        kind: ConstKind::Text {
            max_len: 160,
            allow_empty: false,
            empty_label: "",
            placeholder: "0.50 or 24 comma-separated U/h",
        },
        default_s3: "0.50",
        default_c3: "0.50",
        description: "Initial Dana-i basal schedule (1 flat rate or 24 comma-separated U/h).",
    },
    BuildConstSpec {
        env_var: "ESPSIM_DISPLAY_SDA",
        key: "display.sda",
        owner: ConstOwner::Display,
        label: "OLED SDA GPIO",
        kind: ConstKind::Int {
            min: 0,
            max: 48,
            unit: "GPIO",
        },
        default_s3: "5",
        default_c3: "5",
        description: "I2C SDA pin number for the optional SSD1306 72x40 OLED display.",
    },
    BuildConstSpec {
        env_var: "ESPSIM_DISPLAY_SCL",
        key: "display.scl",
        owner: ConstOwner::Display,
        label: "OLED SCL GPIO",
        kind: ConstKind::Int {
            min: 0,
            max: 48,
            unit: "GPIO",
        },
        default_s3: "6",
        default_c3: "6",
        description: "I2C SCL pin number for the optional SSD1306 72x40 OLED display.",
    },
    BuildConstSpec {
        env_var: "ESPSIM_AP_SSID_PREFIX",
        key: "wifi.ap_ssid_prefix",
        owner: ConstOwner::BoardWifi,
        label: "AP SSID prefix",
        kind: ConstKind::Text {
            max_len: 27,
            allow_empty: false,
            empty_label: "",
            placeholder: "ESP-Sim-Pod",
        },
        default_s3: "ESP-Sim-Pod",
        default_c3: "ESP-Sim-Pod",
        description: "SoftAP SSID prefix (suffixed with -XXXX); 1..=27 characters.",
    },
    BuildConstSpec {
        env_var: "ESPSIM_AP_PASSWORD",
        key: "wifi.ap_password",
        owner: ConstOwner::BoardWifi,
        label: "AP password",
        kind: ConstKind::Text {
            max_len: 16,
            allow_empty: false,
            empty_label: "",
            placeholder: "esp-sim-pod",
        },
        default_s3: "esp-sim-pod",
        default_c3: "esp-sim-pod",
        description: "WPA2 password for the fallback SoftAP (8..=16 characters).",
    },
    BuildConstSpec {
        env_var: "ESPSIM_WIFI_JOIN_TIMEOUT",
        key: "wifi.join_timeout_s",
        owner: ConstOwner::BoardWifi,
        label: "Wi-Fi join timeout",
        kind: ConstKind::Int {
            min: 15,
            max: 600,
            unit: "s",
        },
        default_s3: "60",
        default_c3: "60",
        description: "Seconds to wait for saved Wi-Fi before falling back to SoftAP (15..=600).",
    },
    BuildConstSpec {
        env_var: "ESPSIM_LOG_KB",
        key: "system.log_kb",
        owner: ConstOwner::BoardSystem,
        label: "Log ring size",
        kind: ConstKind::Int {
            min: 4,
            max: 64,
            unit: "KB",
        },
        default_s3: "32",
        default_c3: "16",
        description: "Circular RAM log buffer size exposed at GET /log (4..=64 KB).",
    },
    BuildConstSpec {
        env_var: "ESPSIM_TZ",
        key: "system.tz",
        owner: ConstOwner::BoardSystem,
        label: "POSIX TZ",
        kind: ConstKind::Text {
            max_len: 63,
            allow_empty: false,
            empty_label: "",
            placeholder: "UTC0",
        },
        default_s3: "UTC0",
        default_c3: "UTC0",
        description: "Default POSIX timezone string compiled into the firmware (e.g. UTC0).",
    },
    BuildConstSpec {
        env_var: "ESPSIM_LED_TYPE",
        key: "led.type",
        owner: ConstOwner::BoardSystem,
        label: "Identify LED type",
        kind: ConstKind::Enum {
            options: &["auto", "ws2812", "gpio", "gpio_inv", "none"],
        },
        default_s3: "auto",
        default_c3: "auto",
        description: "Board LED driver for identify blinks (auto: XIAO GPIO 21 + DevKitC WS2812 GPIO 48 & 38 on S3, GPIO 8 on C3).",
    },
    BuildConstSpec {
        env_var: "ESPSIM_LED_GPIO",
        key: "led.gpio",
        owner: ConstOwner::BoardSystem,
        label: "Identify LED GPIO",
        kind: ConstKind::Int {
            min: -1,
            max: 48,
            unit: "GPIO",
        },
        default_s3: "-1",
        default_c3: "-1",
        description: "GPIO pin override for identify LED (-1 uses auto defaults).",
    },
];

/// Look up a compile-time constant by dotted key (`"dana.serial"`) or env var
/// (`"ESPSIM_DANA_SERIAL"`), case-insensitively.
pub fn find(key_or_env: &str) -> Option<&'static BuildConstSpec> {
    ALL.iter().find(|s| {
        s.key.eq_ignore_ascii_case(key_or_env) || s.env_var.eq_ignore_ascii_case(key_or_env)
    })
}

/// Iterate all compile-time constants belonging to `owner`.
pub fn for_owner(owner: ConstOwner) -> impl Iterator<Item = &'static BuildConstSpec> {
    ALL.iter().filter(move |s| s.owner == owner)
}

/// Return true if `owner` has at least one compile-time constant in [`ALL`].
pub fn owner_has_constants(owner: ConstOwner) -> bool {
    ALL.iter().any(|s| s.owner == owner)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_has_unique_keys_and_env_vars() {
        assert_eq!(ALL.len(), 16);
        for (i, a) in ALL.iter().enumerate() {
            assert!(!a.env_var.is_empty());
            assert!(!a.key.is_empty());
            assert!(a.env_var.starts_with("ESPSIM_"));
            for b in &ALL[i + 1..] {
                assert_ne!(a.env_var, b.env_var, "duplicate env_var {}", a.env_var);
                assert_ne!(a.key, b.key, "duplicate key {}", a.key);
            }
        }
    }

    #[test]
    fn defaults_match_constraints() {
        for spec in ALL {
            for is_c3 in [false, true] {
                let d = spec.default_for(is_c3);
                match spec.kind {
                    ConstKind::Int { min, max, .. } => {
                        let v: i64 = d.parse().expect("int default parses");
                        assert!(
                            (min..=max).contains(&v),
                            "{} default {v} out of {min}..={max}",
                            spec.env_var
                        );
                    }
                    ConstKind::Text {
                        max_len,
                        allow_empty,
                        ..
                    } => {
                        assert!(d.len() <= max_len, "{} default too long", spec.env_var);
                        if !allow_empty {
                            assert!(!d.is_empty(), "{} default must be non-empty", spec.env_var);
                        }
                    }
                    ConstKind::Enum { options } => {
                        assert!(
                            options.contains(&d),
                            "{} default '{d}' not in options",
                            spec.env_var
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn find_and_for_owner_work() {
        let s = find("dana.serial").expect("by key");
        assert_eq!(s.env_var, "ESPSIM_DANA_SERIAL");
        assert_eq!(find("ESPSIM_DANA_SERIAL"), Some(s));
        assert_eq!(find("espsim_dana_serial"), Some(s));
        assert!(find("does.not.exist").is_none());

        assert_eq!(for_owner(ConstOwner::PumpDana).count(), 5);
        assert_eq!(for_owner(ConstOwner::BoardWifi).count(), 3);
        assert_eq!(for_owner(ConstOwner::BoardSystem).count(), 4);
        assert_eq!(for_owner(ConstOwner::Display).count(), 2);
        assert!(owner_has_constants(ConstOwner::PumpMedtrum));
        assert!(owner_has_constants(ConstOwner::PumpTandem));
        assert!(!owner_has_constants(ConstOwner::PumpDash));
    }
}
