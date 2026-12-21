//! The Sigenergy inverter firmware's logic, with no I/O.
//!
//! Everything the ESP32 app (`firmware/sigen-esp32`) does that isn't
//! talking to hardware lives here, so it runs the same under `cargo test`
//! on a desktop as on the device. Every clock, socket and storage call goes
//! through a trait.
//!
//! The design note *Migrate Sigenergy logger to ESP32* is the spec. Each
//! module's docs name the section it implements, as `Note: *Section*`.
//!
//! | Note section | Here |
//! |---|---|
//! | Modbus block plan | [`plan`] |
//! | Firmware (decode table and quirks) | [`regmap`] |
//! | Registers and sample rates | [`fields`] |
//! | Firmware (read-only Modbus client) | [`modbus`] |
//! | Firmware (the import mapping) | [`mapping`] |

#![deny(missing_docs)]

pub mod fields;
pub mod mapping;
pub mod modbus;
pub mod plan;
pub mod regmap;
mod tables;

/// The inverter's `device_id` (spec: *Naming*).
pub const DEVICE_ID: &str = "sigen_inverter";
