//! Conservative flash OTA slot and internal SRAM budget estimator.
//!
//! Estimates are derived from ESP-IDF v5.5.6 build measurements documented in
//! `README.md` and the proposal (S3 base ~1.2 MB, C3 full ~1.5-1.6 MB inside
//! the 1.94 MB OTA slot, C3 SRAM 400 KB with no PSRAM).
//!
//! SPDX-License-Identifier: GPL-3.0-or-later

use std::fs;

use espsim_core::capabilities::Chip;
use serde::Serialize;

use crate::config::SimConfig;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum BudgetStatus {
    Ok,
    Tight,
    Overflow,
}

#[derive(Debug, Clone, Serialize)]
pub struct BudgetItem {
    pub name: &'static str,
    pub flash_kb: usize,
    pub ram_kb: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct BudgetReport {
    pub chip: Chip,
    pub flash_used_kb: usize,
    pub flash_limit_kb: usize,
    pub flash_pct: usize,
    pub flash_status: BudgetStatus,
    pub ram_used_kb: usize,
    pub ram_limit_kb: usize,
    pub ram_pct: usize,
    pub ram_status: BudgetStatus,
    pub psram_offload_kb: usize,
    pub items: Vec<BudgetItem>,
    pub notes: Vec<String>,
}

fn classify(used: usize, limit: usize) -> BudgetStatus {
    if used > limit {
        BudgetStatus::Overflow
    } else if used * 100 > limit * 85 {
        BudgetStatus::Tight
    } else {
        BudgetStatus::Ok
    }
}

pub fn estimate(cfg: &SimConfig) -> BudgetReport {
    let mut items = Vec::new();
    let mut notes = Vec::new();
    let mut psram_offload_kb = 0usize;

    // Base ESP-IDF Wi-Fi + NimBLE + HTTP server + NVS + OTA + Rust std runtime.
    let (base_flash, base_ram) = match cfg.chip {
        Chip::Esp32S3 => (980, 290),
        Chip::Esp32C3 => (1080, 275),
    };
    items.push(BudgetItem {
        name: "Base (IDF + Wi-Fi + NimBLE + HTTP)",
        flash_kb: base_flash,
        ram_kb: base_ram,
    });

    if cfg.pumps.dash || cfg.pumps.omnipod5 {
        items.push(BudgetItem {
            name: "Omnipod DASH core",
            flash_kb: 95,
            ram_kb: 14,
        });
    }
    if cfg.pumps.omnipod5 {
        items.push(BudgetItem {
            name: "Omnipod 5 (P-256/certs/AID)",
            flash_kb: 65,
            ram_kb: 10,
        });
    }
    if cfg.pumps.ypsopump {
        items.push(BudgetItem {
            name: "YpsoPump (XChaCha20-Poly1305)",
            flash_kb: 80,
            ram_kb: 12,
        });
    }
    if cfg.pumps.medtrum {
        let log_ram = if cfg.chip.has_psram() {
            psram_offload_kb += 16;
            2
        } else {
            2
        };
        items.push(BudgetItem {
            name: "Medtrum Nano patch",
            flash_kb: 55,
            ram_kb: log_ram,
        });
    }
    if cfg.pumps.tandem {
        let history_kb = (usize::from(cfg.board.tandem_history) * 22).div_ceil(1024);
        items.push(BudgetItem {
            name: "Tandem Mobi (codec + EC-JPAKE)",
            flash_kb: 240,
            ram_kb: 12 + history_kb,
        });
    }
    if cfg.pumps.dana {
        // Measured ESP32-S3 release delta (+50,576 B app image, +48 B static
        // DRAM); RAM also counts the 8 KB task stack and DanaPump buffers
        // (up to 256 records, 256 events, and 256 IOB dose entries).
        items.push(BudgetItem {
            name: "Sooil Dana-i",
            flash_kb: 50,
            ram_kb: 18,
        });
    }
    if cfg.cgms.dexcom {
        items.push(BudgetItem {
            name: "Dexcom G6/G7",
            flash_kb: 60,
            ram_kb: 6,
        });
    }
    if cfg.cgms.virtual_person && cfg.cgms.any() {
        items.push(BudgetItem {
            name: "Virtual person model",
            flash_kb: 18,
            ram_kb: 2,
        });
    }
    if cfg.cgms.caresens_air {
        items.push(BudgetItem {
            name: "CareSens Air",
            flash_kb: 85,
            ram_kb: 10,
        });
        if let Some(ref path) = cfg.cgms.air_replay_path {
            let replay_kb = fs::metadata(path)
                .map(|m| (m.len() as usize).div_ceil(1024))
                .unwrap_or(16);
            items.push(BudgetItem {
                name: "Air replay recording",
                flash_kb: replay_kb,
                ram_kb: 1,
            });
        }
    }
    if cfg.cgms.eversense {
        // RAM: the 144-record glucose ring (~3.5 KB) plus state and the
        // postcard persistence buffer; flash is the codec/command/register
        // core with serde/postcard.
        items.push(BudgetItem {
            name: "Eversense E3",
            flash_kb: 40,
            ram_kb: 5,
        });
    }
    if cfg.features.display {
        items.push(BudgetItem {
            name: "SSD1306 72x40 OLED driver",
            flash_kb: 16,
            ram_kb: 2,
        });
    }
    if cfg.features.usb_control {
        items.push(BudgetItem {
            name: "USB JSON-Lines bridge",
            flash_kb: 28,
            ram_kb: 6,
        });
    }
    items.push(BudgetItem {
        name: "In-RAM log ring",
        flash_kb: 0,
        ram_kb: usize::from(cfg.board.log_kb),
    });

    let flash_used_kb: usize = items.iter().map(|i| i.flash_kb).sum();
    let ram_used_kb: usize = items.iter().map(|i| i.ram_kb).sum();
    let flash_limit_kb = cfg.chip.ota_slot_kb();
    let ram_limit_kb = cfg.chip.internal_ram_kb();
    let flash_pct = flash_used_kb * 100 / flash_limit_kb;
    let ram_pct = ram_used_kb * 100 / ram_limit_kb;
    let flash_status = classify(flash_used_kb, flash_limit_kb);
    let ram_status = classify(ram_used_kb, ram_limit_kb);

    if flash_status == BudgetStatus::Overflow {
        notes.push(format!(
            "Flash estimate ({flash_used_kb} KB) exceeds {} OTA slot ({flash_limit_kb} KB).",
            cfg.chip.as_str()
        ));
    } else if flash_status == BudgetStatus::Tight {
        notes.push(format!(
            "Flash usage is tight ({flash_pct}% of {} OTA slot). Disable unused pumps/CGMs.",
            cfg.chip.as_str()
        ));
    }
    if ram_status == BudgetStatus::Overflow {
        notes.push(format!(
            "Internal RAM estimate ({ram_used_kb} KB) exceeds {} SRAM ({ram_limit_kb} KB).",
            cfg.chip.as_str()
        ));
    } else if ram_status == BudgetStatus::Tight {
        notes.push(format!(
            "Internal RAM is tight ({ram_pct}%). Reduce log_kb or tandem_history on C3."
        ));
    }
    if cfg.chip == Chip::Esp32C3 {
        notes.push("Tip: ESP32-C3 has no PSRAM; Medtrum uses its 64-record inline ring.".into());
    }

    BudgetReport {
        chip: cfg.chip,
        flash_used_kb,
        flash_limit_kb,
        flash_pct,
        flash_status,
        ram_used_kb,
        ram_limit_kb,
        ram_pct,
        ram_status,
        psram_offload_kb,
        items,
        notes,
    }
}
