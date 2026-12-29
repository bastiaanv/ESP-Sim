//! Pure `no_std`, zero-dependency infrastructure modules for ESP-Sim.
//!
//! SPDX-License-Identifier: GPL-3.0-or-later

#![no_std]

pub mod adv_watch;
pub mod bond_half;
pub mod build_consts;
pub mod capabilities;
pub mod dns_answer;
pub mod portal;
pub mod screen;
pub mod settings;
pub mod wifi_fallback;
