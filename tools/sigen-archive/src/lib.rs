//! Reads the old Sigenergy logger's raw register archive.
//!
//! The old logger (`log.py` in `sigen-modbus-logger`) wrote every block it
//! read, as raw bytes, to hourly files, with a daily manifest describing the
//! block plan. This crate reads those files back into records of raw blocks
//! with their timestamps, and leaves the decoding to `sigen-core`: a
//! record's blocks are indexed like [`sigen_core::plan::BLOCKS`], so
//! [`sigen_core::fields::Field::value`] and the
//! [`sigen_core::publish::Publisher`] work on them unchanged. There is no
//! second decoder here.
//!
//! The format, as `log.py` writes it and `decode.py` reads it:
//!
//! - `sigen-YYYYMMDD-<plan>.manifest.json`, one per day (the Pi's local
//!   date): the block plan, the record layout and the device's identity.
//! - `sigen-YYYYMMDDTHHMMSS-<plan>.bin.gz`, one per hour: records, each a
//!   big-endian header (`f64` host time in seconds, `u16` bitmask of the
//!   blocks present, `u16` tick latency in ms) followed by the raw bytes of
//!   each present block in block order. A record torn by a kill ends the
//!   file.
//!
//! The plan fingerprint in every name and manifest must be
//! [`PLAN_HASH`], the plan `sigen-core` was built for. Anything else is
//! refused, as `decode.py` refuses a file whose plan differs from its
//! manifest's: a different plan changes where every field sits.

pub mod archive;
pub mod fixture;
pub mod manifest;
pub mod record;

pub use archive::{Archive, DataFile, parse_utc};
pub use manifest::{Identity, Manifest};
pub use record::{Record, Records};

use sigen_core::plan::{SampleRate, UnitIds, plan_spec};

/// The archive format `log.py` writes.
pub const FORMAT: &str = "sigen-raw-1";

/// The block plan fingerprint of the archive: the old logger's plan at
/// 0.5Hz with the default unit IDs.
pub const PLAN_HASH: &str = "08c047b8";

/// The fingerprint of `sigen-core`'s block plan at `rate`, computed the way
/// `log.py`'s `plan_hash` does.
pub fn plan_hash(rate: SampleRate) -> String {
    let spec = plan_spec(UnitIds::default(), rate);
    sha1_smol::Sha1::from(spec).digest().to_string()[..8].to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sigen_core_reproduces_the_archives_plan_hash() {
        assert_eq!(plan_hash(SampleRate::HalfHz), PLAN_HASH);
    }
}
