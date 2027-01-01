//! Shared compile-time target and simulator capability definitions.
//!
//! Used by both `no_std` firmware crates and host tooling (`espsim-config`,
//! `espsim-protocol`).
//!
//! SPDX-License-Identifier: GPL-3.0-or-later

/// Supported ESP32 hardware targets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "kebab-case"))]
pub enum Chip {
    Esp32S3,
    Esp32C3,
}

impl Chip {
    pub const fn target_triple(self) -> &'static str {
        match self {
            Self::Esp32S3 => "xtensa-esp32s3-espidf",
            Self::Esp32C3 => "riscv32imc-esp-espidf",
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Esp32S3 => "esp32s3",
            Self::Esp32C3 => "esp32c3",
        }
    }

    /// OTA app slot capacity in KiB (`partitions.csv` / `partitions_4mb.csv`).
    pub const fn ota_slot_kb(self) -> usize {
        match self {
            Self::Esp32S3 => 3072,
            Self::Esp32C3 => 1984,
        }
    }

    /// Internal SRAM capacity in KiB.
    pub const fn internal_ram_kb(self) -> usize {
        match self {
            Self::Esp32S3 => 512,
            Self::Esp32C3 => 400,
        }
    }

    pub const fn has_psram(self) -> bool {
        match self {
            Self::Esp32S3 => true,
            Self::Esp32C3 => false,
        }
    }
}

/// Simulated insulin pump types that can be compiled into a firmware image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "kebab-case"))]
pub enum PumpKind {
    Dash,
    Omnipod5,
    Ypsopump,
    Medtrum,
    Tandem,
    Dana,
}

impl PumpKind {
    pub const fn feature_name(self) -> &'static str {
        match self {
            Self::Dash => "pump-dash",
            Self::Omnipod5 => "pump-o5",
            Self::Ypsopump => "pump-ypso",
            Self::Medtrum => "pump-medtrum",
            Self::Tandem => "pump-tandem",
            Self::Dana => "pump-dana",
        }
    }

    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Dash => "Omnipod DASH",
            Self::Omnipod5 => "Omnipod 5",
            Self::Ypsopump => "YpsoPump",
            Self::Medtrum => "Medtrum Nano",
            Self::Tandem => "Tandem Mobi",
            Self::Dana => "Sooil Dana-i",
        }
    }
}

/// Simulated CGM types that can be compiled into a firmware image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "kebab-case"))]
pub enum CgmKind {
    Dexcom,
    CaresensAir,
    E3,
}

impl CgmKind {
    pub const fn feature_name(self) -> &'static str {
        match self {
            Self::Dexcom => "cgm-dexcom",
            Self::CaresensAir => "cgm-air",
            Self::E3 => "cgm-eversense",
        }
    }

    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Dexcom => "Dexcom G6/G7",
            Self::CaresensAir => "CareSens Air",
            Self::E3 => "Eversense E3",
        }
    }
}

/// Bitmask-style summary of compiled-in features for `no_std` firmware.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Capabilities {
    pub chip: Chip,
    pub dash: bool,
    pub omnipod5: bool,
    pub ypsopump: bool,
    pub medtrum: bool,
    pub tandem: bool,
    pub dana: bool,
    pub dexcom: bool,
    pub virtual_person: bool,
    pub caresens_air: bool,
    pub eversense: bool,
    pub air_replay: bool,
    pub display: bool,
    pub usb_control: bool,
}
