//! The home hub's MQTT topic and payload contract, as code.
//!
//! Every device's firmware and the router use this crate, so they can't
//! disagree about a topic name or a payload field. The written spec
//! (`docs/spec.md` in this repo) is still the contract: this crate implements
//! it and doesn't extend it. Each public item's docs name the spec section it
//! implements, as `Spec: *Section*`.
//!
//! | Spec section | Here |
//! |---|---|
//! | Topic layout | [`Topic`], [`topic::filter`], [`CommandPath`] |
//! | Payload format | [`Payload`], [`decode`], [`validate`], [`Rejection`] |
//! | Delivery | [`PayloadError`] (what the router dead-letters) |
//! | Naming | [`DeviceId`], [`SensorId`] |
//! | Timestamps | [`Timestamp`] |
//! | Availability | [`Availability`] |
//! | Versioning | [`SPEC_VERSION`] |
//! | Commands (router note) | [`Command`], [`OtaCommand`], [`Sha256Hex`], [`check_ota_url`] |
//!
//! The crate does no I/O and has no async, and its only dependencies are
//! `serde`, `serde_json` and `time`. That keeps a later `no_std` port cheap.
//!
//! # Building a payload (device side)
//!
//! ```
//! use telemetry_spec::{DeviceId, Payload, SensorId, Timestamp, Topic};
//!
//! let device = DeviceId::new("sigen_inverter")?;
//! let mut payload = Payload::new(Timestamp::from_unix_millis(1_797_644_400_000)?);
//! payload.readings.insert(SensorId::new("pv_power_w")?, 3412.0);
//!
//! assert_eq!(
//!     Topic::TelemetryState(device).to_string(),
//!     "telemetry/sigen_inverter/state"
//! );
//! assert_eq!(
//!     payload.to_json()?,
//!     r#"{"v":1,"ts":"2026-12-19T01:40:00.000Z","readings":{"pv_power_w":3412.0}}"#
//! );
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # Reading one (router side)
//!
//! ```
//! use telemetry_spec::{decode, RejectionReason};
//!
//! let decoded = decode(
//!     br#"{"v":1,"ts":"2026-12-19T01:40:00.000Z","readings":{"pv_power_w":3412.0,"Bad Id":1}}"#,
//! )?;
//! // The good value is kept, and the bad one is reported.
//! assert_eq!(decoded.payload.readings.get("pv_power_w"), Some(&3412.0));
//! assert_eq!(decoded.rejections[0].reason, RejectionReason::BadSensorId);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

#![deny(missing_docs)]

pub mod availability;
pub mod command;
pub mod id;
pub mod payload;
pub mod timestamp;
pub mod topic;

pub use availability::{Availability, AvailabilityError};
pub use command::{
    Command, CommandError, OtaCommand, OtaUrlError, Sha256Error, Sha256Hex, check_ota_url,
};
pub use id::{DeviceId, HaComponent, IdError, RESERVED_LOGINS, SensorId};
pub use payload::{
    Decoded, EncodeError, Payload, PayloadError, PayloadMap, Rejection, RejectionReason, decode,
    validate,
};
pub use timestamp::{Timestamp, TimestampError};
pub use topic::{CommandPath, CommandPathError, Topic, TopicError};

/// The payload format version this crate writes, and the only one it reads.
///
/// Additive changes (new sensors, new optional fields) don't change it. A
/// breaking change increases it, and the router then reads both the new and
/// the previous version during the migration. There is no previous version
/// yet.
///
/// Spec: *Versioning*.
pub const SPEC_VERSION: u32 = 1;
