//! The traits every clock, socket and storage call goes through.
//!
//! The ESP32 app (WP7) implements them with ESP-IDF, `tools/sigen-sim`
//! (WP6) with the host's sockets and clock, and the tests with the fakes in
//! [`crate::testing`].

use std::fmt;

use telemetry_spec::OtaCommand;

pub use crate::modbus::{Endpoint, Transport};

/// Time.
pub trait Clock {
    /// Milliseconds since boot. Never goes backwards.
    fn monotonic_ms(&self) -> u64;

    /// Unix time in milliseconds, or `None` until the first SNTP sync. The
    /// firmware polls nothing until this returns a time (note: *Firmware*,
    /// "Timestamps").
    fn wall_ms(&self) -> Option<i64>;
}

/// Finds Modbus servers on the local network, for rediscovery.
pub trait Scanner {
    /// Every host on the device's own /24 that accepts a TCP connection on
    /// `port`. It may block for as long as the sweep takes, so the firmware
    /// must give its watchdog enough time for it.
    fn scan(&mut self, port: u16) -> Vec<Endpoint>;
}

/// Persistent settings (NVS). The configured host and the sample rate are
/// read once at boot into [`crate::engine::Config`]. This is what's read
/// and written while running.
pub trait Store {
    /// The inverter's serial number, saved after the first successful
    /// identity read. `None` if none has been saved.
    fn saved_serial(&self) -> Option<String>;

    /// Saves the serial number.
    fn save_serial(&mut self, serial: &str) -> Result<(), String>;
}

/// The MQTT client.
pub trait Mqtt {
    /// Publishes at QoS 1.
    ///
    /// Must fail, rather than queue, when the client isn't connected: the
    /// ring buffer holds telemetry during an outage, and the client's own
    /// outbox should stay small so the two don't both hold the same data
    /// (note: *Resilience*).
    fn publish(&mut self, topic: &str, payload: &[u8], retain: bool) -> Result<(), PublishError>;
}

/// A publish that didn't happen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PublishError(pub String);

impl fmt::Display for PublishError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "publish failed: {}", self.0)
    }
}

impl std::error::Error for PublishError {}

/// The board itself.
pub trait System {
    /// Free heap, in bytes.
    fn free_heap_bytes(&self) -> u64;

    /// Why the board last reset, as ESP-IDF names it.
    fn reset_reason(&self) -> String;

    /// The running image's OTA state.
    fn ota_state(&self) -> OtaState;

    /// Starts an OTA update from a command that has passed every check.
    /// WP7 implements it: download, check the SHA-256, write the inactive
    /// slot and reboot.
    fn start_ota(&mut self, command: &OtaCommand) -> Result<(), String>;
}

/// The running image's OTA state, published as `ota_state`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OtaState {
    /// Marked valid.
    Ok,
    /// A new image, not yet marked valid. The bootloader reverts it on the
    /// next reset unless it is.
    PendingVerify,
    /// The bootloader reverted a new image that wasn't marked valid.
    RolledBack,
}

impl OtaState {
    /// Its published form.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::PendingVerify => "pending_verify",
            Self::RolledBack => "rolled_back",
        }
    }
}
