//! The router's config file: which devices exist, and which of their sensors
//! Home Assistant gets and how often.
//!
//! Spec: router note, *HA routing config* and *Commands*.
//!
//! ```toml
//! [[device]]
//! id = "sigen_inverter"
//! class = "guarded"
//!
//! [[route]]
//! device = "sigen_inverter"
//! sensors = ["pv_power_w", "grid_power_w"]
//! throttle = "10s"
//! mode = "mean"
//!
//! [route.discovery]
//! pv_power_w = { device_class = "power", unit = "W", state_class = "measurement" }
//! ```
//!
//! The file is only read at startup. Connection details aren't in it: they
//! come from the environment (see [`crate::settings`]).

use std::collections::BTreeMap;
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use telemetry_spec::{DeviceId, HaComponent, SensorId};

/// Whether Home Assistant's commands for a device go through the router.
///
/// Spec: router note, *Commands*.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeviceClass {
    /// Commands arrive on `ha/<id>/set`. The router validates, logs and
    /// forwards them, and is the only client allowed to write the device's
    /// `cmd/` topic.
    Guarded,
    /// Home Assistant writes the device's `cmd/` topic itself. The router
    /// only listens and logs.
    Direct,
}

impl DeviceClass {
    /// The value stored in the `commands.class` column.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Guarded => "guarded",
            Self::Direct => "direct",
        }
    }
}

/// How a sensor's values are thinned on their way to Home Assistant.
///
/// Spec: router note, *HA routing config*, the throttle modes table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Throttle {
    /// `throttle = "0s"`: every value is forwarded.
    PassThrough,
    /// `mode = "last"`: the latest value at the end of each window.
    Last(Duration),
    /// `mode = "mean"`: the average over each window. Nothing is published
    /// for a window with no samples.
    Mean(Duration),
    /// `mode = "change"`: immediately when the value changes, plus a
    /// heartbeat every `throttle`.
    Change(Duration),
}

/// What Home Assistant is told about a sensor in its Discovery config.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Discovery {
    /// The Home Assistant component: `sensor` unless set, or `binary_sensor`.
    pub component: HaComponent,
    /// The entity's name. Defaults to the `sensor_id` with spaces.
    pub name: String,
    /// Home Assistant's `device_class`, such as `power`.
    pub device_class: Option<String>,
    /// The unit, such as `W`.
    pub unit: Option<String>,
    /// Home Assistant's `state_class`, such as `measurement`.
    pub state_class: Option<String>,
    /// Labels for an enum's integer codes. Not empty means the sensor is an
    /// enum.
    pub value_labels: BTreeMap<i64, String>,
}

impl Discovery {
    /// Whether the sensor's values are codes, not quantities: a boolean or
    /// an enum. Averaging them is meaningless.
    pub fn is_discrete(&self) -> bool {
        self.component.as_str() == "binary_sensor" || !self.value_labels.is_empty()
    }
}

/// One allowlisted sensor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SensorRoute {
    /// How its values are thinned.
    pub throttle: Throttle,
    /// Its Discovery metadata.
    pub discovery: Discovery,
}

/// A device the router knows about.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Device {
    /// The device's ID.
    pub id: DeviceId,
    /// Its command class. `None` only for the built-in `hub` device, which
    /// takes no commands.
    pub class: Option<DeviceClass>,
    /// The name Home Assistant shows for the device.
    pub name: String,
    /// The sensors Home Assistant gets. Anything not listed is stored but
    /// not forwarded.
    pub sensors: BTreeMap<SensorId, SensorRoute>,
}

/// The validated config.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    /// Every device, including the built-in `hub`.
    pub devices: BTreeMap<DeviceId, Device>,
    /// A message whose `ts` is further ahead of its arrival than this is
    /// counted and logged as a clock fault. It is still stored.
    pub future_ts_threshold: Duration,
    /// A message whose `ts` is older than this on arrival is stored but not
    /// forwarded to Home Assistant. This keeps a replayed backlog from being
    /// shown as current values.
    pub ha_max_age: Duration,
}

/// The default for [`Config::future_ts_threshold`].
pub const DEFAULT_FUTURE_TS_THRESHOLD: Duration = Duration::from_secs(5 * 60);

/// The default for [`Config::ha_max_age`].
pub const DEFAULT_HA_MAX_AGE: Duration = Duration::from_secs(30);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawConfig {
    #[serde(default)]
    settings: RawSettings,
    #[serde(default, rename = "device")]
    devices: Vec<RawDevice>,
    #[serde(default, rename = "route")]
    routes: Vec<RawRoute>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawSettings {
    future_ts_threshold: Option<String>,
    ha_max_age: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawDevice {
    id: String,
    class: DeviceClass,
    name: Option<String>,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum RawMode {
    Last,
    Mean,
    Change,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawRoute {
    device: String,
    sensors: Vec<String>,
    throttle: String,
    mode: Option<RawMode>,
    #[serde(default)]
    discovery: BTreeMap<String, RawDiscovery>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawDiscovery {
    component: Option<String>,
    name: Option<String>,
    device_class: Option<String>,
    unit: Option<String>,
    state_class: Option<String>,
    #[serde(default)]
    value_labels: BTreeMap<String, String>,
}

impl Config {
    /// Reads and validates a config file.
    pub fn load(path: &std::path::Path) -> Result<Self> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("reading the config file {}", path.display()))?;
        Self::parse(&text).with_context(|| format!("in the config file {}", path.display()))
    }

    /// Parses and validates config text.
    pub fn parse(text: &str) -> Result<Self> {
        let raw: RawConfig = toml::from_str(text).context("the config isn't valid")?;

        let future_ts_threshold = match &raw.settings.future_ts_threshold {
            Some(text) => parse_duration(text).context("settings.future_ts_threshold")?,
            None => DEFAULT_FUTURE_TS_THRESHOLD,
        };
        let ha_max_age = match &raw.settings.ha_max_age {
            Some(text) => parse_duration(text).context("settings.ha_max_age")?,
            None => DEFAULT_HA_MAX_AGE,
        };
        ensure!(
            !ha_max_age.is_zero(),
            "settings.ha_max_age must be more than zero"
        );

        // The hub is built in: the router publishes its own health as it.
        let mut devices = BTreeMap::new();
        devices.insert(
            DeviceId::hub(),
            Device {
                id: DeviceId::hub(),
                class: None,
                name: "Home hub".to_owned(),
                sensors: BTreeMap::new(),
            },
        );

        for raw_device in raw.devices {
            let id = DeviceId::new(raw_device.id.as_str())
                .with_context(|| format!("device id `{}`", raw_device.id))?;
            ensure!(
                id != DeviceId::hub(),
                "`hub` is built in: remove its [[device]] entry (routes may still name it)"
            );
            let name = raw_device.name.unwrap_or_else(|| humanise(id.as_str()));
            let device = Device {
                id: id.clone(),
                class: Some(raw_device.class),
                name,
                sensors: BTreeMap::new(),
            };
            ensure!(
                devices.insert(id.clone(), device).is_none(),
                "device `{id}` is listed twice"
            );
        }

        for (index, route) in raw.routes.into_iter().enumerate() {
            let label = format!("route {} (device `{}`)", index + 1, route.device);
            add_route(&mut devices, route).with_context(|| label)?;
        }

        Ok(Self {
            devices,
            future_ts_threshold,
            ha_max_age,
        })
    }

    /// The device's entry, if it's in the config.
    pub fn device(&self, id: &DeviceId) -> Option<&Device> {
        self.devices.get(id)
    }
}

fn add_route(devices: &mut BTreeMap<DeviceId, Device>, route: RawRoute) -> Result<()> {
    let Some(device) = DeviceId::new(route.device.as_str())
        .ok()
        .and_then(|id| devices.get_mut(&id))
    else {
        bail!("the device isn't listed in a [[device]] entry");
    };

    let window = parse_duration(&route.throttle).context("throttle")?;
    let throttle = match (window.is_zero(), route.mode) {
        // Pass-through forwards every value, so the mode has nothing to do.
        (true, _) => Throttle::PassThrough,
        (false, Some(RawMode::Last)) => Throttle::Last(window),
        (false, Some(RawMode::Mean)) => Throttle::Mean(window),
        (false, Some(RawMode::Change)) => Throttle::Change(window),
        (false, None) => bail!("`mode` is required unless the throttle is \"0s\""),
    };

    ensure!(!route.sensors.is_empty(), "`sensors` is empty");
    let mut discovery = route.discovery;
    for sensor in &route.sensors {
        let sensor_id =
            SensorId::new(sensor.as_str()).with_context(|| format!("sensor `{sensor}`"))?;
        let metadata = build_discovery(&sensor_id, discovery.remove(sensor).unwrap_or_default())
            .with_context(|| format!("discovery for `{sensor}`"))?;
        ensure!(
            !(matches!(throttle, Throttle::Mean(_)) && metadata.is_discrete()),
            "`{sensor}` is a boolean or an enum, so `mean` would give meaningless values \
             like 1.5. Use `change` or `last`"
        );
        let previous = device.sensors.insert(
            sensor_id,
            SensorRoute {
                throttle,
                discovery: metadata,
            },
        );
        ensure!(
            previous.is_none(),
            "sensor `{sensor}` is already in another route for this device"
        );
    }
    if let Some(stray) = discovery.keys().next() {
        bail!("discovery names `{stray}`, which isn't in this route's `sensors`");
    }
    Ok(())
}

fn build_discovery(sensor_id: &SensorId, raw: RawDiscovery) -> Result<Discovery> {
    let component = match raw.component.as_deref() {
        None => "sensor",
        Some(component @ ("sensor" | "binary_sensor")) => component,
        Some(other) => bail!("component `{other}` isn't supported: use sensor or binary_sensor"),
    };
    let mut value_labels = BTreeMap::new();
    for (code, label) in raw.value_labels {
        let code: i64 = code
            .parse()
            .with_context(|| format!("value_labels key `{code}` isn't an integer code"))?;
        value_labels.insert(code, label);
    }
    ensure!(
        component == "sensor" || value_labels.is_empty(),
        "a binary_sensor can't have value_labels"
    );
    Ok(Discovery {
        component: HaComponent::new(component).expect("both components are valid"),
        name: raw.name.unwrap_or_else(|| humanise(sensor_id.as_str())),
        device_class: raw.device_class,
        unit: raw.unit,
        state_class: raw.state_class,
        value_labels,
    })
}

/// `pv_power_w` becomes `Pv power w`: a readable default when no name is
/// given.
fn humanise(id: &str) -> String {
    let spaced = id.replace('_', " ");
    let mut chars = spaced.chars();
    match chars.next() {
        Some(first) => first.to_ascii_uppercase().to_string() + chars.as_str(),
        None => spaced,
    }
}

/// Parses a duration like `500ms`, `10s`, `5m`, `1h` or `1d`.
pub fn parse_duration(text: &str) -> Result<Duration> {
    let split = text
        .find(|ch: char| !ch.is_ascii_digit())
        .unwrap_or(text.len());
    let (number, unit) = text.split_at(split);
    let number: u64 = number
        .parse()
        .with_context(|| format!("`{text}` isn't a duration like 10s or 5m"))?;
    let millis_per_unit = match unit {
        "ms" => 1,
        "s" => 1_000,
        "m" => 60_000,
        "h" => 3_600_000,
        "d" => 86_400_000,
        _ => bail!("`{text}` needs a unit: ms, s, m, h or d"),
    };
    let millis = number
        .checked_mul(millis_per_unit)
        .with_context(|| format!("`{text}` is too long"))?;
    Ok(Duration::from_millis(millis))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The example from the router note.
    const NOTE_EXAMPLE: &str = r#"
[[device]]
id = "sigen_inverter"
class = "guarded"          # see Commands; also generates Mosquitto's acl_file

[[route]]
device = "sigen_inverter"
sensors = ["pv_power_w", "grid_power_w"]
throttle = "10s"
mode = "mean"              # average over each 10s window

[[route]]
device = "sigen_inverter"
sensors = ["battery_soc_pct"]
throttle = "60s"
mode = "last"

[[route]]
device = "sigen_inverter"
sensors = ["run_state", "grid_sensor_connected"]
throttle = "5m"            # heartbeat interval
mode = "change"            # publish immediately on change

[route.discovery]
run_state = { value_labels = { "0" = "standby", "1" = "running" } }
grid_sensor_connected = { component = "binary_sensor" }
"#;

    fn error(text: &str) -> String {
        format!("{:#}", Config::parse(text).unwrap_err())
    }

    fn sensor(id: &str) -> SensorId {
        SensorId::new(id).unwrap()
    }

    #[test]
    fn parses_the_note_example() {
        let config = Config::parse(NOTE_EXAMPLE).unwrap();
        let device = config
            .device(&DeviceId::new("sigen_inverter").unwrap())
            .unwrap();
        assert_eq!(device.class, Some(DeviceClass::Guarded));
        assert_eq!(device.name, "Sigen inverter");

        let throttle = |id: &str| device.sensors[&sensor(id)].throttle;
        assert_eq!(
            throttle("pv_power_w"),
            Throttle::Mean(Duration::from_secs(10))
        );
        assert_eq!(
            throttle("grid_power_w"),
            Throttle::Mean(Duration::from_secs(10))
        );
        assert_eq!(
            throttle("battery_soc_pct"),
            Throttle::Last(Duration::from_secs(60))
        );
        assert_eq!(
            throttle("run_state"),
            Throttle::Change(Duration::from_secs(300))
        );

        let run_state = &device.sensors[&sensor("run_state")].discovery;
        assert_eq!(run_state.component.as_str(), "sensor");
        assert_eq!(
            run_state.value_labels,
            BTreeMap::from([(0, "standby".to_owned()), (1, "running".to_owned())])
        );
        let connected = &device.sensors[&sensor("grid_sensor_connected")].discovery;
        assert_eq!(connected.component.as_str(), "binary_sensor");
        assert!(connected.is_discrete());
    }

    #[test]
    fn discovery_metadata_and_defaults() {
        let config = Config::parse(
            r#"
[[device]]
id = "sigen_inverter"
class = "guarded"
name = "Inverter"

[[route]]
device = "sigen_inverter"
sensors = ["pv_power_w", "grid_power_w"]
throttle = "10s"
mode = "mean"

[route.discovery]
pv_power_w = { name = "PV power", device_class = "power", unit = "W", state_class = "measurement" }
"#,
        )
        .unwrap();
        let device = &config.devices[&DeviceId::new("sigen_inverter").unwrap()];
        assert_eq!(device.name, "Inverter");
        assert_eq!(
            device.sensors[&sensor("pv_power_w")].discovery,
            Discovery {
                component: HaComponent::new("sensor").unwrap(),
                name: "PV power".to_owned(),
                device_class: Some("power".to_owned()),
                unit: Some("W".to_owned()),
                state_class: Some("measurement".to_owned()),
                value_labels: BTreeMap::new(),
            }
        );
        // No metadata given: a plain sensor named after its ID.
        let plain = &device.sensors[&sensor("grid_power_w")].discovery;
        assert_eq!(plain.name, "Grid power w");
        assert_eq!(plain.component.as_str(), "sensor");
        assert!(!plain.is_discrete());
    }

    #[test]
    fn the_hub_is_built_in() {
        let config = Config::parse("").unwrap();
        let hub = config.device(&DeviceId::hub()).unwrap();
        assert_eq!(hub.class, None);
        assert!(hub.sensors.is_empty());

        // Routes may name it without a [[device]] entry.
        let config = Config::parse(
            r#"
[[route]]
device = "hub"
sensors = ["buffer_rows_dropped"]
throttle = "0s"
"#,
        )
        .unwrap();
        assert_eq!(
            config.devices[&DeviceId::hub()].sensors[&sensor("buffer_rows_dropped")].throttle,
            Throttle::PassThrough
        );

        let message = error("[[device]]\nid = \"hub\"\nclass = \"direct\"\n");
        assert!(message.contains("`hub` is built in"), "{message}");
    }

    #[test]
    fn settings_have_defaults_and_can_be_set() {
        let config = Config::parse("").unwrap();
        assert_eq!(config.future_ts_threshold, Duration::from_secs(300));
        assert_eq!(config.ha_max_age, Duration::from_secs(30));

        let config =
            Config::parse("[settings]\nfuture_ts_threshold = \"2m\"\nha_max_age = \"10s\"\n")
                .unwrap();
        assert_eq!(config.future_ts_threshold, Duration::from_secs(120));
        assert_eq!(config.ha_max_age, Duration::from_secs(10));

        assert!(error("[settings]\nha_max_age = \"0s\"\n").contains("more than zero"));
    }

    #[test]
    fn pass_through_needs_no_mode() {
        let config = Config::parse(
            r#"
[[device]]
id = "sigen_inverter"
class = "guarded"

[[route]]
device = "sigen_inverter"
sensors = ["grid_power_w"]
throttle = "0s"
"#,
        )
        .unwrap();
        let device = &config.devices[&DeviceId::new("sigen_inverter").unwrap()];
        assert_eq!(
            device.sensors[&sensor("grid_power_w")].throttle,
            Throttle::PassThrough
        );
    }

    const DEVICE: &str = "[[device]]\nid = \"sigen_inverter\"\nclass = \"guarded\"\n";

    fn with_route(route: &str) -> String {
        format!("{DEVICE}\n[[route]]\ndevice = \"sigen_inverter\"\n{route}")
    }

    #[test]
    fn rejects_mean_for_booleans_and_enums() {
        let boolean = with_route(
            "sensors = [\"grid_sensor_connected\"]\nthrottle = \"10s\"\nmode = \"mean\"\n\
             [route.discovery]\ngrid_sensor_connected = { component = \"binary_sensor\" }\n",
        );
        assert!(
            error(&boolean).contains("is a boolean or an enum"),
            "{}",
            error(&boolean)
        );

        let an_enum = with_route(
            "sensors = [\"run_state\"]\nthrottle = \"10s\"\nmode = \"mean\"\n\
             [route.discovery]\nrun_state = { value_labels = { \"0\" = \"standby\" } }\n",
        );
        assert!(error(&an_enum).contains("is a boolean or an enum"));

        // The same sensors are fine with the other modes.
        for mode in ["last", "change"] {
            let ok = boolean.replace("mean", mode);
            assert!(Config::parse(&ok).is_ok(), "{mode}");
        }
    }

    #[test]
    fn rejects_unknown_devices_in_routes() {
        let message =
            error("[[route]]\ndevice = \"heat_pump\"\nsensors = [\"a\"]\nthrottle = \"0s\"\n");
        assert!(
            message.contains("route 1 (device `heat_pump`)")
                && message.contains("isn't listed in a [[device]] entry"),
            "{message}"
        );
    }

    #[test]
    fn rejects_duplicate_sensors() {
        let same_route = with_route(
            "sensors = [\"pv_power_w\", \"pv_power_w\"]\nthrottle = \"10s\"\nmode = \"last\"\n",
        );
        assert!(error(&same_route).contains("already in another route"));

        let two_routes = format!(
            "{}\n[[route]]\ndevice = \"sigen_inverter\"\nsensors = [\"pv_power_w\"]\n\
             throttle = \"60s\"\nmode = \"last\"\n",
            with_route("sensors = [\"pv_power_w\"]\nthrottle = \"10s\"\nmode = \"mean\"\n")
        );
        let message = error(&two_routes);
        assert!(
            message.contains("route 2") && message.contains("already in another route"),
            "{message}"
        );
    }

    #[test]
    fn rejects_duplicate_and_bad_devices() {
        assert!(error(&format!("{DEVICE}{DEVICE}")).contains("listed twice"));
        assert!(error("[[device]]\nid = \"Sigen\"\nclass = \"guarded\"\n").contains("device id"));
        assert!(
            error("[[device]]\nid = \"router\"\nclass = \"guarded\"\n")
                .contains("reserved service login")
        );
        // The class must be one of the two.
        assert!(Config::parse("[[device]]\nid = \"a\"\nclass = \"open\"\n").is_err());
        assert!(Config::parse("[[device]]\nid = \"a\"\n").is_err());
    }

    #[test]
    fn rejects_other_route_mistakes() {
        let cases = [
            (
                "sensors = [\"a\"]\nthrottle = \"10s\"\n",
                "`mode` is required",
            ),
            (
                "sensors = []\nthrottle = \"10s\"\nmode = \"last\"\n",
                "`sensors` is empty",
            ),
            (
                "sensors = [\"Bad Id\"]\nthrottle = \"10s\"\nmode = \"last\"\n",
                "sensor `Bad Id`",
            ),
            (
                "sensors = [\"a\"]\nthrottle = \"soon\"\nmode = \"last\"\n",
                "throttle",
            ),
            (
                "sensors = [\"a\"]\nthrottle = \"10\"\nmode = \"last\"\n",
                "needs a unit",
            ),
            (
                "sensors = [\"a\"]\nthrottle = \"10s\"\nmode = \"last\"\n[route.discovery]\nb = {}\n",
                "names `b`, which isn't in this route's `sensors`",
            ),
            (
                "sensors = [\"a\"]\nthrottle = \"10s\"\nmode = \"last\"\n[route.discovery]\n\
                 a = { component = \"switch\" }\n",
                "component `switch` isn't supported",
            ),
            (
                "sensors = [\"a\"]\nthrottle = \"10s\"\nmode = \"last\"\n[route.discovery]\n\
                 a = { value_labels = { \"on\" = \"On\" } }\n",
                "isn't an integer code",
            ),
            (
                "sensors = [\"a\"]\nthrottle = \"10s\"\nmode = \"last\"\n[route.discovery]\n\
                 a = { component = \"binary_sensor\", value_labels = { \"1\" = \"On\" } }\n",
                "binary_sensor can't have value_labels",
            ),
        ];
        for (route, expected) in cases {
            let message = error(&with_route(route));
            assert!(
                message.contains(expected),
                "{expected:?} not in {message:?}"
            );
        }
    }

    #[test]
    fn rejects_unknown_keys() {
        assert!(Config::parse("colour = \"blue\"\n").is_err());
        assert!(Config::parse(&format!("{DEVICE}limits = 3\n")).is_err());
        assert!(
            Config::parse(&with_route(
                "sensors = [\"a\"]\nthrottle = \"0s\"\nwindow = \"1s\"\n"
            ))
            .is_err()
        );
        assert!(
            Config::parse(&with_route(
                "sensors = [\"a\"]\nthrottle = \"0s\"\n[route.discovery]\na = { icon = \"x\" }\n"
            ))
            .is_err()
        );
        assert!(Config::parse("[settings]\nflush = \"1s\"\n").is_err());
    }

    #[test]
    fn durations() {
        for (text, millis) in [
            ("0s", 0),
            ("500ms", 500),
            ("10s", 10_000),
            ("5m", 300_000),
            ("1h", 3_600_000),
            ("1d", 86_400_000),
        ] {
            assert_eq!(
                parse_duration(text).unwrap(),
                Duration::from_millis(millis),
                "{text}"
            );
        }
        for bad in [
            "",
            "s",
            "10",
            "10 s",
            "-5s",
            "1.5s",
            "10sec",
            "99999999999999999999s",
        ] {
            assert!(parse_duration(bad).is_err(), "{bad:?}");
        }
    }
}
