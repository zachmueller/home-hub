//! Device availability.
//!
//! Spec: *Availability*.

use std::fmt;
use std::str::FromStr;

/// The payload of `telemetry/<device_id>/availability`, and of the router's
/// copy for Home Assistant on `ha/<device_id>/availability`.
///
/// A device sets [`Availability::Offline`] as its MQTT Last Will and publishes
/// [`Availability::Online`] (retained) after connecting. The payload is the
/// bare word, not JSON.
///
/// Spec: *Availability*.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Availability {
    /// The device is connected.
    Online,
    /// The device dropped off, or disconnected on purpose.
    Offline,
}

impl Availability {
    /// What a device registers as its Last Will.
    pub const LAST_WILL: Self = Self::Offline;

    /// The payload text: `online` or `offline`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Online => "online",
            Self::Offline => "offline",
        }
    }

    /// Reads a payload. Only the exact bytes `online` and `offline` are
    /// accepted.
    pub fn from_payload(bytes: &[u8]) -> Result<Self, AvailabilityError> {
        match bytes {
            b"online" => Ok(Self::Online),
            b"offline" => Ok(Self::Offline),
            _ => Err(AvailabilityError),
        }
    }
}

impl fmt::Display for Availability {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Availability {
    type Err = AvailabilityError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::from_payload(s.as_bytes())
    }
}

/// An availability payload that is neither `online` nor `offline`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AvailabilityError;

impl fmt::Display for AvailabilityError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "availability is neither `online` nor `offline`")
    }
}

impl std::error::Error for AvailabilityError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_two_values_round_trip() {
        for (value, text) in [
            (Availability::Online, "online"),
            (Availability::Offline, "offline"),
        ] {
            assert_eq!(value.as_str(), text);
            assert_eq!(value.to_string(), text);
            assert_eq!(Availability::from_payload(text.as_bytes()), Ok(value));
            assert_eq!(text.parse::<Availability>(), Ok(value));
        }
    }

    #[test]
    fn the_last_will_is_offline() {
        assert_eq!(Availability::LAST_WILL, Availability::Offline);
    }

    #[test]
    fn rejects_anything_else() {
        for bad in [
            &b""[..],
            b"Online",
            b"ONLINE",
            b"online\n",
            b" online",
            b"\"online\"",
            b"1",
            b"true",
            b"\xff",
        ] {
            assert_eq!(
                Availability::from_payload(bad),
                Err(AvailabilityError),
                "{bad:?}"
            );
        }
    }
}
