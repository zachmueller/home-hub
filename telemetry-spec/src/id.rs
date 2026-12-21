//! Validated identifiers.
//!
//! Spec: *Naming*, and *Mosquitto authentication and access* in the hub note
//! for the reserved logins.

use std::borrow::Borrow;
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

/// Broker logins that belong to services, so no device may use them as its ID.
///
/// Each device logs in to the broker with its `device_id` as the username, so
/// a device with one of these IDs would get that service's access.
///
/// `hub` is deliberately absent: the router publishes its own health readings
/// as device `hub`.
///
/// Spec: hub note, *Mosquitto authentication and access*.
pub const RESERVED_LOGINS: [&str; 3] = ["router", "homeassistant", "admin"];

/// Why a string isn't a valid identifier.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IdError {
    /// The string is empty.
    Empty,
    /// The first character isn't a lowercase ASCII letter.
    BadStart(char),
    /// A character outside `a-z`, `0-9` and `_`.
    BadChar {
        /// The character.
        ch: char,
        /// Its byte offset in the string.
        index: usize,
    },
    /// Two underscores in a row.
    DoubleUnderscore,
    /// The string ends with an underscore.
    TrailingUnderscore,
    /// A `device_id` that matches a service login (see [`RESERVED_LOGINS`]).
    Reserved(String),
}

impl fmt::Display for IdError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => write!(f, "is empty"),
            Self::BadStart(ch) => write!(f, "starts with {ch:?}, not a lowercase letter"),
            Self::BadChar { ch, index } => {
                write!(f, "has {ch:?} at offset {index}, outside a-z, 0-9 and _")
            }
            Self::DoubleUnderscore => write!(f, "has two underscores in a row"),
            Self::TrailingUnderscore => write!(f, "ends with an underscore"),
            Self::Reserved(name) => write!(f, "`{name}` is a reserved service login"),
        }
    }
}

impl std::error::Error for IdError {}

/// Checks the spec's "lowercase snake_case" rule.
///
/// The rule as implemented: one or more words of `a-z` and `0-9` joined by
/// single underscores, starting with a letter. So `pv_power_w`, `pv1_power_w`
/// and `modbus_latency_p50_ms` pass, and `PvPower`, `pv-power`, `_pv`, `pv_`,
/// `pv__w` and `1st_string_w` don't.
///
/// Spec: *Naming*.
fn check_snake_case(s: &str) -> Result<(), IdError> {
    let first = s.chars().next().ok_or(IdError::Empty)?;
    if !first.is_ascii_lowercase() {
        return Err(IdError::BadStart(first));
    }
    let mut previous = first;
    for (index, ch) in s.char_indices().skip(1) {
        if !(ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '_') {
            return Err(IdError::BadChar { ch, index });
        }
        if ch == '_' && previous == '_' {
            return Err(IdError::DoubleUnderscore);
        }
        previous = ch;
    }
    if previous == '_' {
        return Err(IdError::TrailingUnderscore);
    }
    Ok(())
}

/// Defines a `String` newtype that can only hold a string passing `$check`.
macro_rules! id_newtype {
    ($(#[$doc:meta])* $name:ident, $check:expr) => {
        $(#[$doc])*
        #[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        #[serde(try_from = "String", into = "String")]
        pub struct $name(String);

        impl $name {
            /// Validates `value` and wraps it.
            pub fn new(value: impl Into<String>) -> Result<Self, IdError> {
                let value = value.into();
                let check: fn(&str) -> Result<(), IdError> = $check;
                check(&value)?;
                Ok(Self(value))
            }

            /// The identifier as a string slice.
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl FromStr for $name {
            type Err = IdError;

            fn from_str(s: &str) -> Result<Self, Self::Err> {
                Self::new(s)
            }
        }

        impl TryFrom<String> for $name {
            type Error = IdError;

            fn try_from(value: String) -> Result<Self, Self::Error> {
                Self::new(value)
            }
        }

        impl TryFrom<&str> for $name {
            type Error = IdError;

            fn try_from(value: &str) -> Result<Self, Self::Error> {
                Self::new(value)
            }
        }

        impl From<$name> for String {
            fn from(value: $name) -> Self {
                value.0
            }
        }

        impl AsRef<str> for $name {
            fn as_ref(&self) -> &str {
                &self.0
            }
        }

        // Lets a map keyed by this type be looked up with a plain `&str`.
        impl Borrow<str> for $name {
            fn borrow(&self) -> &str {
                &self.0
            }
        }
    };
}

id_newtype!(
    /// A device's unique, stable ID, for example `sigen_inverter`.
    ///
    /// Lowercase snake_case, and never one of the [`RESERVED_LOGINS`]. It is
    /// also the device's broker username, and the `<device_id>` level of every
    /// topic.
    ///
    /// Spec: *Naming*.
    DeviceId,
    |s| {
        check_snake_case(s)?;
        if RESERVED_LOGINS.contains(&s) {
            return Err(IdError::Reserved(s.to_owned()));
        }
        Ok(())
    }
);

impl DeviceId {
    /// The ID the router publishes its own health readings under.
    ///
    /// Spec: *Database health metrics* in the router note.
    pub const HUB: &'static str = "hub";

    /// The `hub` device.
    pub fn hub() -> Self {
        Self(Self::HUB.to_owned())
    }
}

id_newtype!(
    /// A sensor's ID within its device, for example `pv_power_w`.
    ///
    /// Lowercase snake_case. The spec also asks for a unit suffix (`_w`, `_v`,
    /// `_pct`, `_c`, `_wh`) on measurements and none on booleans and enums.
    /// That part can't be checked here, because the ID alone doesn't say which
    /// kind of value it names, so it stays a convention.
    ///
    /// Spec: *Naming*.
    SensorId,
    check_snake_case
);

id_newtype!(
    /// A Home Assistant MQTT Discovery component, for example `sensor` or
    /// `binary_sensor`: the `<component>` level of a Discovery config topic.
    ///
    /// Spec: *Topic layout*.
    HaComponent,
    check_snake_case
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_snake_case() {
        for ok in [
            "a",
            "pv_power_w",
            "pv1_power_w",
            "sigen_inverter",
            "hp_living_room",
            "modbus_latency_p50_ms",
            "phase_1_voltage_v",
        ] {
            assert!(SensorId::new(ok).is_ok(), "{ok} should be valid");
            assert!(DeviceId::new(ok).is_ok(), "{ok} should be valid");
        }
    }

    #[test]
    fn rejects_empty() {
        assert_eq!(SensorId::new(""), Err(IdError::Empty));
    }

    #[test]
    fn rejects_a_bad_first_character() {
        assert_eq!(SensorId::new("1st_w"), Err(IdError::BadStart('1')));
        assert_eq!(SensorId::new("_pv"), Err(IdError::BadStart('_')));
        assert_eq!(SensorId::new("Pv"), Err(IdError::BadStart('P')));
    }

    #[test]
    fn rejects_characters_outside_the_set() {
        assert_eq!(
            SensorId::new("pvPower"),
            Err(IdError::BadChar { ch: 'P', index: 2 })
        );
        assert_eq!(
            SensorId::new("pv-power"),
            Err(IdError::BadChar { ch: '-', index: 2 })
        );
        assert_eq!(
            SensorId::new("pv power"),
            Err(IdError::BadChar { ch: ' ', index: 2 })
        );
        // Topic separators and wildcards must never get into an ID.
        for bad in ["a/b", "a+", "a#", "a\u{0}", "é", "aé"] {
            assert!(SensorId::new(bad).is_err(), "{bad:?} should be invalid");
            assert!(DeviceId::new(bad).is_err(), "{bad:?} should be invalid");
        }
    }

    #[test]
    fn rejects_stray_underscores() {
        assert_eq!(SensorId::new("pv__w"), Err(IdError::DoubleUnderscore));
        assert_eq!(SensorId::new("pv_"), Err(IdError::TrailingUnderscore));
    }

    #[test]
    fn device_id_rejects_the_service_logins() {
        for login in RESERVED_LOGINS {
            assert_eq!(
                DeviceId::new(login),
                Err(IdError::Reserved(login.to_owned()))
            );
        }
    }

    #[test]
    fn device_id_allows_hub() {
        assert_eq!(DeviceId::new("hub").unwrap(), DeviceId::hub());
    }

    #[test]
    fn service_logins_are_fine_as_sensor_ids() {
        // The reservation is about broker usernames, which only devices have.
        assert!(SensorId::new("router").is_ok());
    }

    #[test]
    fn serde_round_trips_as_a_plain_string() {
        let id = SensorId::new("pv_power_w").unwrap();
        let json = serde_json::to_string(&id).unwrap();
        assert_eq!(json, r#""pv_power_w""#);
        assert_eq!(serde_json::from_str::<SensorId>(&json).unwrap(), id);
    }

    #[test]
    fn serde_validates_on_the_way_in() {
        assert!(serde_json::from_str::<SensorId>(r#""Pv Power""#).is_err());
        assert!(serde_json::from_str::<DeviceId>(r#""admin""#).is_err());
    }

    #[test]
    fn a_map_keyed_by_id_can_be_looked_up_by_str() {
        let mut map = std::collections::BTreeMap::new();
        map.insert(SensorId::new("pv_power_w").unwrap(), 1.0);
        assert_eq!(map.get("pv_power_w"), Some(&1.0));
    }
}
