//! Portable `#![no_std]` simulated Dexcom G6 transmitter, Dexcom G7 sensor,
//! virtual person glucose model, and i-SENS CareSens Air CGM core.
//!
//! TEST EQUIPMENT ONLY: the glucose readings are made up. Never let an app
//! that controls a real pump or pod read them.
//!
//! SPDX-License-Identifier: GPL-3.0-or-later

#![no_std]

extern crate alloc;

#[cfg(feature = "air")]
pub mod air;
#[cfg(feature = "air")]
pub mod air_adc_table;
#[cfg(feature = "air-replay")]
pub mod air_replay;
pub mod cgm;
#[cfg(feature = "eversense")]
pub mod eversense;
#[cfg(feature = "person")]
pub mod person;

#[cfg(feature = "air")]
pub use air::*;
#[cfg(feature = "air-replay")]
pub use air_replay::*;
pub use cgm::*;
#[cfg(feature = "person")]
pub use person::{cgm_food_name, N_FOODS};
