//! A fake Sigenergy inverter, for testing the firmware without the real
//! one (ground rule 1: nothing here ever talks to it).
//!
//! It's a Modbus TCP server that answers the block plan's reads, and
//! nothing else, the way the device does:
//!
//! - **FC3 and FC4 only.** Every other function code gets exception 1.
//! - **Only the planned spans.** A read that doesn't match one of
//!   `sigen-core`'s blocks exactly (unit, function, address and count) gets
//!   exception 2, as the device answers a span that doesn't start and end
//!   on its register boundaries.
//! - **The register blocks** come from the archive, replayed in real time
//!   or faster ([`Replay`]), or from a fixed image like the old repo's
//!   offline fake ([`Source::Fixed`]).
//! - **The identity block** carries fake strings by default, so a real
//!   serial number doesn't end up in test output.
//! - **Faults** can be switched on while it runs ([`Control`]): stall,
//!   delay, all-ones and dropping the connections.
//!
//! It listens on `127.0.0.1` unless told otherwise.

pub mod server;
pub mod source;

pub use server::{Config, Control, Faults, Server};
pub use source::{Answer, Replay, Source};

/// The default port: unprivileged, and next to the dev stack's.
pub const DEFAULT_PORT: u16 = 15020;

/// The default identity: the fixture's fake strings.
pub fn fake_identity() -> sigen_archive::Identity {
    let get = |key| {
        sigen_archive::fixture::FAKE_IDENTITY
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, v)| (*v).to_owned())
    };
    sigen_archive::Identity {
        model: get("model"),
        serial: get("serial"),
        firmware: get("firmware"),
    }
}
