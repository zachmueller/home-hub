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
//! | Registers and sample rates (the tiers) | [`publish`] |
//! | Resilience (compact binary samples) | [`message`] |
//! | Resilience (the ring buffer) | [`buffer`] |
//! | Static, and Resilience (device health) | [`sensors`], [`health`] |
//! | Resilience (degraded mode, rediscovery, recycle, backoff) | [`link`], [`rediscover`] |
//! | (the traits for every clock, socket and storage call) | [`io`] |
//! | Firmware (OTA command), and Resilience (the main loop) | [`command`], [`engine`] |
//! | Firmware (when a new image marks itself valid) | [`validate`] |

#![deny(missing_docs)]

pub mod buffer;
pub mod command;
pub mod engine;
pub mod fields;
pub mod health;
pub mod io;
pub mod link;
pub mod mapping;
pub mod message;
pub mod modbus;
pub mod plan;
pub mod publish;
pub mod rediscover;
pub mod regmap;
pub mod sensors;
mod tables;
pub mod testing;
pub mod validate;

/// The inverter's `device_id` (spec: *Naming*).
pub const DEVICE_ID: &str = "sigen_inverter";
