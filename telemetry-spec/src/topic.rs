//! Topic builders and parsers, one variant per row of the spec's topic table.
//!
//! Spec: *Topic layout*.

use std::fmt;
use std::str::FromStr;

use crate::id::{DeviceId, HaComponent, IdError, SensorId};

/// Subscription filters, for the clients that subscribe to more than one
/// topic at a time.
///
/// Spec: *Topic layout*, and *Access rules* in the hub note.
pub mod filter {
    use crate::id::DeviceId;

    /// Everything devices publish. The router subscribes to this.
    pub const TELEMETRY_ALL: &str = "telemetry/#";

    /// Commands from Home Assistant for guarded devices. The router subscribes
    /// to this.
    pub const HA_SET_ALL: &str = "ha/+/set";

    /// Every command to every device. The router subscribes to this, to log
    /// them.
    pub const CMD_ALL: &str = "cmd/#";

    /// A device's own commands, `cmd/<device_id>/#`: the only thing a device
    /// subscribes to.
    pub fn device_commands(device_id: &DeviceId) -> String {
        format!("cmd/{device_id}/#")
    }

    /// Every Discovery config for one device,
    /// `homeassistant/+/<device_id>/+/config`. The router reads these at
    /// startup to find configs it published before and should now clear.
    pub fn discovery_configs(device_id: &DeviceId) -> String {
        format!("homeassistant/+/{device_id}/+/config")
    }
}

/// Why a string isn't a usable `cmd/<device_id>/…` remainder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CommandPathError {
    /// The path is empty.
    Empty,
    /// A level between two slashes is empty, as in `a//b` or a leading or
    /// trailing slash.
    EmptyLevel,
    /// The path has an MQTT wildcard (`+` or `#`) or a NUL, none of which can
    /// appear in a topic that is published to.
    BadChar(char),
}

impl fmt::Display for CommandPathError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => write!(f, "is empty"),
            Self::EmptyLevel => write!(f, "has an empty level"),
            Self::BadChar(ch) => write!(f, "has {ch:?}, which a published topic can't contain"),
        }
    }
}

impl std::error::Error for CommandPathError {}

/// The part of a command topic after `cmd/<device_id>/`, for example `ota`.
///
/// One or more non-empty levels. The spec leaves the names to each device, so
/// this only rules out what MQTT itself forbids in a published topic.
///
/// Spec: *Topic layout*, the `cmd/<device_id>/…` row.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CommandPath(String);

impl CommandPath {
    /// Validates `value` and wraps it.
    pub fn new(value: impl Into<String>) -> Result<Self, CommandPathError> {
        let value = value.into();
        if value.is_empty() {
            return Err(CommandPathError::Empty);
        }
        if let Some(ch) = value.chars().find(|ch| matches!(ch, '+' | '#' | '\0')) {
            return Err(CommandPathError::BadChar(ch));
        }
        if value.split('/').any(str::is_empty) {
            return Err(CommandPathError::EmptyLevel);
        }
        Ok(Self(value))
    }

    /// The path as a string slice.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for CommandPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for CommandPath {
    type Err = CommandPathError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::new(s)
    }
}

/// Why a topic string doesn't match the topic table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TopicError {
    /// The topic doesn't have the shape of any row in the table.
    Unrecognised,
    /// The shape matches a row, but this level isn't a valid ID.
    BadId {
        /// The level as it appeared in the topic.
        level: String,
        /// What's wrong with it.
        source: IdError,
    },
    /// A `cmd/<device_id>/…` topic whose remainder isn't a valid path.
    BadCommandPath(CommandPathError),
}

impl fmt::Display for TopicError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unrecognised => write!(f, "topic doesn't match the topic table"),
            Self::BadId { level, source } => write!(f, "topic level {level:?} {source}"),
            Self::BadCommandPath(source) => write!(f, "command path {source}"),
        }
    }
}

impl std::error::Error for TopicError {}

/// A topic from the spec's topic table.
///
/// `Display` (so also `to_string()`) builds the topic string, and `FromStr`
/// parses one. The two are inverses: every string that parses comes back out
/// unchanged.
///
/// Spec: *Topic layout*.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Topic {
    /// `telemetry/<device_id>/state`: batched readings from a device. Not
    /// retained.
    TelemetryState(DeviceId),

    /// `telemetry/<device_id>/availability`: `online` or `offline`, from the
    /// device and its Last Will. Retained.
    TelemetryAvailability(DeviceId),

    /// `ha/<device_id>/state`: the allowlisted, throttled subset the router
    /// republishes for Home Assistant. Retained.
    HaState(DeviceId),

    /// `ha/<device_id>/availability`: the router's copy of the device's
    /// availability, on a topic Home Assistant can read. Retained. Every
    /// Discovery config names it as its `availability_topic`.
    HaAvailability(DeviceId),

    /// `ha/<device_id>/set`: commands from Home Assistant for a guarded
    /// device, which the router validates, logs and forwards. Never retained.
    HaSet(DeviceId),

    /// `homeassistant/<component>/<device_id>/<object_id>/config`: an MQTT
    /// Discovery config, published by the router. Retained. An empty retained
    /// payload clears the entity.
    HaDiscovery {
        /// The Home Assistant component, such as `sensor`.
        component: HaComponent,
        /// The device the entity belongs to.
        device_id: DeviceId,
        /// The entity's ID within the device: its `sensor_id`.
        object_id: SensorId,
    },

    /// `cmd/<device_id>/…`: a command the device acts on. Published by the
    /// router for guarded devices and by Home Assistant for direct ones. Never
    /// retained, and devices drop any that arrive with the retain flag set.
    Command {
        /// The device the command is for.
        device_id: DeviceId,
        /// Everything after `cmd/<device_id>/`, such as `ota`.
        path: CommandPath,
    },
}

impl Topic {
    /// The device this topic belongs to.
    pub fn device_id(&self) -> &DeviceId {
        match self {
            Self::TelemetryState(id)
            | Self::TelemetryAvailability(id)
            | Self::HaState(id)
            | Self::HaAvailability(id)
            | Self::HaSet(id) => id,
            Self::HaDiscovery { device_id, .. } | Self::Command { device_id, .. } => device_id,
        }
    }

    /// Whether messages on this topic are published with the retain flag, per
    /// the table's *Retained* column.
    pub fn retained(&self) -> bool {
        match self {
            Self::TelemetryAvailability(_)
            | Self::HaState(_)
            | Self::HaAvailability(_)
            | Self::HaDiscovery { .. } => true,
            Self::TelemetryState(_) | Self::HaSet(_) | Self::Command { .. } => false,
        }
    }
}

impl fmt::Display for Topic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TelemetryState(id) => write!(f, "telemetry/{id}/state"),
            Self::TelemetryAvailability(id) => write!(f, "telemetry/{id}/availability"),
            Self::HaState(id) => write!(f, "ha/{id}/state"),
            Self::HaAvailability(id) => write!(f, "ha/{id}/availability"),
            Self::HaSet(id) => write!(f, "ha/{id}/set"),
            Self::HaDiscovery {
                component,
                device_id,
                object_id,
            } => write!(
                f,
                "homeassistant/{component}/{device_id}/{object_id}/config"
            ),
            Self::Command { device_id, path } => write!(f, "cmd/{device_id}/{path}"),
        }
    }
}

/// Parses one topic level as an ID, naming the level if it's bad.
fn id<T: FromStr<Err = IdError>>(level: &str) -> Result<T, TopicError> {
    level.parse().map_err(|source| TopicError::BadId {
        level: level.to_owned(),
        source,
    })
}

impl FromStr for Topic {
    type Err = TopicError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let levels: Vec<&str> = s.split('/').collect();
        match levels.as_slice() {
            ["telemetry", device, "state"] => Ok(Self::TelemetryState(id(device)?)),
            ["telemetry", device, "availability"] => Ok(Self::TelemetryAvailability(id(device)?)),
            ["ha", device, "state"] => Ok(Self::HaState(id(device)?)),
            ["ha", device, "availability"] => Ok(Self::HaAvailability(id(device)?)),
            ["ha", device, "set"] => Ok(Self::HaSet(id(device)?)),
            ["homeassistant", component, device, object, "config"] => Ok(Self::HaDiscovery {
                component: id(component)?,
                device_id: id(device)?,
                object_id: id(object)?,
            }),
            ["cmd", device, _, ..] => {
                let device_id = id(device)?;
                // Everything after `cmd/<device>/`. Both prefixes are ASCII,
                // so the byte offset is a character boundary.
                let rest = &s["cmd/".len() + device.len() + 1..];
                let path = CommandPath::new(rest).map_err(TopicError::BadCommandPath)?;
                Ok(Self::Command { device_id, path })
            }
            _ => Err(TopicError::Unrecognised),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device() -> DeviceId {
        DeviceId::new("sigen_inverter").unwrap()
    }

    /// Every row of the topic table: the topic, its string, and whether it's
    /// retained.
    fn table() -> Vec<(Topic, &'static str, bool)> {
        vec![
            (
                Topic::TelemetryState(device()),
                "telemetry/sigen_inverter/state",
                false,
            ),
            (
                Topic::TelemetryAvailability(device()),
                "telemetry/sigen_inverter/availability",
                true,
            ),
            (Topic::HaState(device()), "ha/sigen_inverter/state", true),
            (
                Topic::HaAvailability(device()),
                "ha/sigen_inverter/availability",
                true,
            ),
            (
                Topic::HaDiscovery {
                    component: HaComponent::new("sensor").unwrap(),
                    device_id: device(),
                    object_id: SensorId::new("pv_power_w").unwrap(),
                },
                "homeassistant/sensor/sigen_inverter/pv_power_w/config",
                true,
            ),
            (Topic::HaSet(device()), "ha/sigen_inverter/set", false),
            (
                Topic::Command {
                    device_id: device(),
                    path: CommandPath::new("ota").unwrap(),
                },
                "cmd/sigen_inverter/ota",
                false,
            ),
        ]
    }

    #[test]
    fn builds_every_row_of_the_table() {
        for (topic, text, _) in table() {
            assert_eq!(topic.to_string(), text);
        }
    }

    #[test]
    fn parses_every_row_of_the_table() {
        for (topic, text, _) in table() {
            assert_eq!(text.parse::<Topic>().unwrap(), topic);
        }
    }

    #[test]
    fn retain_flags_match_the_table() {
        for (topic, text, retained) in table() {
            assert_eq!(topic.retained(), retained, "{text}");
        }
    }

    #[test]
    fn device_id_is_available_for_every_row() {
        for (topic, _, _) in table() {
            assert_eq!(topic.device_id(), &device());
        }
    }

    #[test]
    fn the_hub_publishes_as_a_device() {
        assert_eq!(
            Topic::TelemetryState(DeviceId::hub()).to_string(),
            "telemetry/hub/state"
        );
    }

    #[test]
    fn command_paths_can_have_several_levels() {
        let topic: Topic = "cmd/hp_living_room/set/target_c".parse().unwrap();
        assert_eq!(
            topic,
            Topic::Command {
                device_id: DeviceId::new("hp_living_room").unwrap(),
                path: CommandPath::new("set/target_c").unwrap(),
            }
        );
        assert_eq!(topic.to_string(), "cmd/hp_living_room/set/target_c");
    }

    #[test]
    fn rejects_topics_outside_the_table() {
        for bad in [
            "",
            "telemetry",
            "telemetry/sigen_inverter",
            "telemetry/sigen_inverter/other",
            "telemetry/sigen_inverter/state/extra",
            "ha/sigen_inverter",
            "ha/sigen_inverter/other",
            "homeassistant/sensor/sigen_inverter/pv_power_w",
            "homeassistant/sensor/sigen_inverter/pv_power_w/state",
            "homeassistant/sensor/pv_power_w/config",
            "cmd",
            "cmd/sigen_inverter",
            "other/sigen_inverter/state",
            "/telemetry/sigen_inverter/state",
            "Telemetry/sigen_inverter/state",
        ] {
            assert_eq!(
                bad.parse::<Topic>(),
                Err(TopicError::Unrecognised),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn rejects_bad_ids_and_names_the_level() {
        let err = "telemetry/sigen-inverter/state"
            .parse::<Topic>()
            .unwrap_err();
        assert_eq!(
            err,
            TopicError::BadId {
                level: "sigen-inverter".to_owned(),
                source: IdError::BadChar { ch: '-', index: 5 },
            }
        );

        assert!(matches!(
            "telemetry//state".parse::<Topic>(),
            Err(TopicError::BadId {
                source: IdError::Empty,
                ..
            })
        ));
        assert!(matches!(
            "homeassistant/Sensor/sigen_inverter/pv_power_w/config".parse::<Topic>(),
            Err(TopicError::BadId { .. })
        ));
        assert!(matches!(
            "homeassistant/sensor/sigen_inverter/PV/config".parse::<Topic>(),
            Err(TopicError::BadId { .. })
        ));
    }

    #[test]
    fn rejects_the_service_logins_as_devices() {
        for text in [
            "telemetry/router/state",
            "telemetry/admin/availability",
            "ha/homeassistant/set",
            "cmd/admin/ota",
        ] {
            assert!(
                matches!(
                    text.parse::<Topic>(),
                    Err(TopicError::BadId {
                        source: IdError::Reserved(_),
                        ..
                    })
                ),
                "{text}"
            );
        }
    }

    #[test]
    fn rejects_wildcards_in_published_topics() {
        // A subscription filter is not a topic.
        for text in [filter::TELEMETRY_ALL, filter::HA_SET_ALL, filter::CMD_ALL] {
            assert!(text.parse::<Topic>().is_err(), "{text}");
        }
        assert_eq!(
            "cmd/sigen_inverter/#".parse::<Topic>(),
            Err(TopicError::BadCommandPath(CommandPathError::BadChar('#')))
        );
        assert_eq!(
            "cmd/sigen_inverter/+/x".parse::<Topic>(),
            Err(TopicError::BadCommandPath(CommandPathError::BadChar('+')))
        );
    }

    #[test]
    fn rejects_empty_command_levels() {
        assert_eq!(
            "cmd/sigen_inverter/".parse::<Topic>(),
            Err(TopicError::BadCommandPath(CommandPathError::Empty))
        );
        assert_eq!(
            "cmd/sigen_inverter/a//b".parse::<Topic>(),
            Err(TopicError::BadCommandPath(CommandPathError::EmptyLevel))
        );
        assert_eq!(
            "cmd/sigen_inverter/ota/".parse::<Topic>(),
            Err(TopicError::BadCommandPath(CommandPathError::EmptyLevel))
        );
        assert_eq!(CommandPath::new(""), Err(CommandPathError::Empty));
        assert_eq!(CommandPath::new("/ota"), Err(CommandPathError::EmptyLevel));
    }

    #[test]
    fn filters_match_the_spec() {
        assert_eq!(filter::TELEMETRY_ALL, "telemetry/#");
        assert_eq!(filter::HA_SET_ALL, "ha/+/set");
        assert_eq!(filter::CMD_ALL, "cmd/#");
        assert_eq!(filter::device_commands(&device()), "cmd/sigen_inverter/#");
        assert_eq!(
            filter::discovery_configs(&device()),
            "homeassistant/+/sigen_inverter/+/config"
        );
    }
}
