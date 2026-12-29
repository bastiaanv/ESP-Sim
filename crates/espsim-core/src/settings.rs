//! Declarative, `#![no_std]` schema for runtime-configurable device settings.
//!
//! Each device driver exposes a static slice of [`SettingSpec`] entries so HTTP
//! clients, USB serial tooling, and the Web UI can discover and edit settings
//! without driver-specific hardcoding.
//!
//! SPDX-License-Identifier: GPL-3.0-or-later

/// Value type and validation bounds for a single device setting.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[cfg_attr(feature = "serde", serde(tag = "type", rename_all = "snake_case"))]
pub enum SettingKind {
    Bool,
    Int {
        min: i64,
        max: i64,
        step: i64,
        unit: &'static str,
    },
    Float {
        min: f64,
        max: f64,
        step: f64,
        unit: &'static str,
    },
    Text {
        max_len: usize,
        placeholder: &'static str,
    },
    Enum {
        options: &'static [&'static str],
    },
}

/// Static descriptor for one runtime-changeable device setting.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct SettingSpec {
    pub key: &'static str,
    pub label: &'static str,
    pub group: &'static str,
    pub kind: SettingKind,
    pub requires_reboot: bool,
    pub description: &'static str,
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEST_SPECS: &[SettingSpec] = &[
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
            description: "Battery level.",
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
            key: "profile",
            label: "Profile",
            group: "Basal",
            kind: SettingKind::Enum {
                options: &["A", "B", "C", "D"],
            },
            requires_reboot: false,
            description: "Active profile.",
        },
    ];

    #[test]
    fn specs_cover_all_setting_kinds() {
        assert_eq!(TEST_SPECS.len(), 5);
        assert!(matches!(TEST_SPECS[0].kind, SettingKind::Bool));
        assert!(matches!(
            TEST_SPECS[1].kind,
            SettingKind::Int {
                min: 0,
                max: 100,
                step: 1,
                unit: "%"
            }
        ));
        assert!(matches!(
            TEST_SPECS[2].kind,
            SettingKind::Float {
                min: 0.0,
                max: 300.0,
                step: 0.1,
                unit: "U"
            }
        ));
        assert!(matches!(
            TEST_SPECS[3].kind,
            SettingKind::Text {
                max_len: 10,
                placeholder: "SIM00000AA"
            }
        ));
        assert!(TEST_SPECS[3].requires_reboot);
        assert!(matches!(
            TEST_SPECS[4].kind,
            SettingKind::Enum {
                options: &["A", "B", "C", "D"]
            }
        ));
    }
}
