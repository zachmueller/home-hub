//! Home Assistant MQTT Discovery configs.
//!
//! Spec: router note, *Responsibilities* 5; `docs/spec.md`, *Topic layout*.
//!
//! The router publishes one retained config per allowlisted sensor, so the
//! entities Home Assistant has always match the allowlist. When a sensor
//! leaves the allowlist, its config is cleared with an empty retained
//! payload.

use std::collections::BTreeMap;

use serde_json::{Map, Value, json};
use telemetry_spec::{DeviceId, SensorId, Topic};

use crate::config::{Config, Device, Discovery};

/// The name in each config's `origin` block. It marks a config as published
/// by this router, and only configs carrying it are ever cleared.
pub const ORIGIN_NAME: &str = "home-hub-router";

/// The retained config for every allowlisted sensor: topic to JSON payload.
pub fn configs(config: &Config) -> BTreeMap<String, String> {
    let mut configs = BTreeMap::new();
    for device in config.devices.values() {
        for (sensor_id, route) in &device.sensors {
            let topic = Topic::HaDiscovery {
                component: route.discovery.component.clone(),
                device_id: device.id.clone(),
                object_id: sensor_id.clone(),
            };
            let payload = payload(device, sensor_id, &route.discovery);
            configs.insert(topic.to_string(), payload.to_string());
        }
    }
    configs
}

/// Whether a retained Discovery payload was published by this router.
pub fn published_by_router(payload: &[u8]) -> bool {
    serde_json::from_slice::<Value>(payload)
        .ok()
        .and_then(|config| Some(config.get("origin")?.get("name")? == ORIGIN_NAME))
        .unwrap_or(false)
}

fn payload(device: &Device, sensor_id: &SensorId, discovery: &Discovery) -> Value {
    let mut config = Map::new();
    let mut set = |key: &str, value: Value| {
        config.insert(key.to_owned(), value);
    };

    set("name", json!(discovery.name));
    set("unique_id", json!(format!("{}_{sensor_id}", device.id)));
    // A fixed entity ID, so automations and recorder filters can name it:
    // `sensor.sigen_inverter_pv_power_w`.
    set(
        "default_entity_id",
        json!(entity_id(device, sensor_id, discovery)),
    );
    set(
        "state_topic",
        json!(Topic::HaState(device.id.clone()).to_string()),
    );
    // The payloads are `online` and `offline`, which are Home Assistant's
    // defaults.
    set(
        "availability_topic",
        json!(Topic::HaAvailability(device.id.clone()).to_string()),
    );
    set(
        "value_template",
        json!(value_template(sensor_id, discovery)),
    );
    set(
        "device",
        json!({ "identifiers": [device_identifier(&device.id)], "name": device.name }),
    );
    set(
        "origin",
        json!({ "name": ORIGIN_NAME, "sw_version": env!("CARGO_PKG_VERSION") }),
    );

    let is_enum = !discovery.value_labels.is_empty();
    match (&discovery.device_class, is_enum) {
        (Some(device_class), _) => set("device_class", json!(device_class)),
        (None, true) => set("device_class", json!("enum")),
        (None, false) => {}
    }
    if is_enum {
        let options: Vec<&String> = discovery.value_labels.values().collect();
        set("options", json!(options));
    }
    if let Some(unit) = &discovery.unit {
        set("unit_of_measurement", json!(unit));
    }
    match &discovery.state_class {
        Some(state_class) => set("state_class", json!(state_class)),
        // Every routed value is a number, so say so. Home Assistant only
        // ignores an empty template result (a sensor that isn't in the state
        // object yet) for sensors it expects to be numeric.
        None if !discovery.is_discrete() => set("state_class", json!("measurement")),
        None => {}
    }
    Value::Object(config)
}

/// The entity ID Home Assistant should give a sensor:
/// `<component>.<device_id>_<sensor_id>`.
pub fn entity_id(device: &Device, sensor_id: &SensorId, discovery: &Discovery) -> String {
    format!("{}.{}_{sensor_id}", discovery.component, device.id)
}

fn device_identifier(device_id: &DeviceId) -> String {
    format!("home_hub_{device_id}")
}

/// The template that picks this sensor's value out of the device's state
/// object.
///
/// Each one leaves the entity as it was when the sensor isn't in the object
/// yet (for a while after the router restarts, say). For a number or a
/// boolean that means rendering nothing, which Home Assistant ignores. An
/// enum has to render one of its options, or Home Assistant logs a warning,
/// so it renders the entity's current state again, or `None` (unknown) if it
/// has none yet.
///
/// A sensor that has gone quiet is in the object as `null` (see
/// [`crate::ha`]), and every template renders that as `None`, which Home
/// Assistant shows as unknown. A number's does so by itself: `default` only
/// replaces an undefined value, and Jinja renders `null` as `None`.
fn value_template(sensor_id: &SensorId, discovery: &Discovery) -> String {
    let value = format!("value_json.{sensor_id}");
    if discovery.component.as_str() == "binary_sensor" {
        // Booleans arrive as 0 or 1.
        format!(
            "{{% if {value} is defined %}}{{{{ 'None' if {value} is none \
             else 'ON' if {value} | float(0) != 0 else 'OFF' }}}}{{% endif %}}"
        )
    } else if !discovery.value_labels.is_empty() {
        // Enums arrive as integer codes. A code with no label renders as
        // `None`, which Home Assistant shows as unknown. `this` is the
        // entity's current state.
        let labels: BTreeMap<String, &String> = discovery
            .value_labels
            .iter()
            .map(|(code, label)| (code.to_string(), label))
            .collect();
        let labels = serde_json::to_string(&labels).expect("a map of strings serialises");
        format!(
            "{{% set labels = {labels} %}}\
             {{% if {value} is defined %}}{{{{ 'None' if {value} is none \
             else labels.get({value} | int | string, 'None') }}}}\
             {{% elif this.state in labels.values() %}}{{{{ this.state }}}}\
             {{% else %}}None{{% endif %}}"
        )
    } else {
        format!("{{{{ {value} | default('') }}}}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONFIG: &str = r#"
[[device]]
id = "sigen_inverter"
class = "guarded"
name = "Inverter"

[[route]]
device = "sigen_inverter"
sensors = ["pv_power_w"]
throttle = "10s"
mode = "mean"

[route.discovery]
pv_power_w = { name = "PV power", device_class = "power", unit = "W", state_class = "measurement" }

[[route]]
device = "sigen_inverter"
sensors = ["run_state", "grid_sensor_connected", "plain"]
throttle = "5m"
mode = "change"

[route.discovery]
run_state = { value_labels = { "0" = "standby", "1" = "running" } }
grid_sensor_connected = { component = "binary_sensor", device_class = "connectivity" }
"#;

    fn all() -> BTreeMap<String, Value> {
        configs(&Config::parse(CONFIG).unwrap())
            .into_iter()
            .map(|(topic, payload)| (topic, serde_json::from_str(&payload).unwrap()))
            .collect()
    }

    #[test]
    fn one_config_per_allowlisted_sensor_on_the_discovery_topics() {
        let topics: Vec<String> = all().into_keys().collect();
        assert_eq!(
            topics,
            [
                "homeassistant/binary_sensor/sigen_inverter/grid_sensor_connected/config",
                "homeassistant/sensor/sigen_inverter/plain/config",
                "homeassistant/sensor/sigen_inverter/pv_power_w/config",
                "homeassistant/sensor/sigen_inverter/run_state/config",
            ]
        );
    }

    #[test]
    fn a_numeric_sensor() {
        let config = &all()["homeassistant/sensor/sigen_inverter/pv_power_w/config"];
        assert_eq!(
            *config,
            json!({
                "name": "PV power",
                "unique_id": "sigen_inverter_pv_power_w",
                "default_entity_id": "sensor.sigen_inverter_pv_power_w",
                "state_topic": "ha/sigen_inverter/state",
                "availability_topic": "ha/sigen_inverter/availability",
                "value_template": "{{ value_json.pv_power_w | default('') }}",
                "device_class": "power",
                "unit_of_measurement": "W",
                "state_class": "measurement",
                "device": { "identifiers": ["home_hub_sigen_inverter"], "name": "Inverter" },
                "origin": { "name": "home-hub-router", "sw_version": env!("CARGO_PKG_VERSION") },
            })
        );
    }

    #[test]
    fn a_sensor_with_no_metadata_is_a_bare_entity() {
        let config = &all()["homeassistant/sensor/sigen_inverter/plain/config"];
        assert_eq!(config["name"], "Plain");
        assert_eq!(config["default_entity_id"], "sensor.sigen_inverter_plain");
        for absent in ["device_class", "unit_of_measurement", "options"] {
            assert!(config.get(absent).is_none(), "{absent}");
        }
        // It's still a number, and Home Assistant is told so.
        assert_eq!(config["state_class"], "measurement");
    }

    #[test]
    fn a_binary_sensor_maps_0_and_1_to_off_and_on() {
        let config =
            &all()["homeassistant/binary_sensor/sigen_inverter/grid_sensor_connected/config"];
        assert_eq!(config["device_class"], "connectivity");
        assert_eq!(
            config["default_entity_id"],
            "binary_sensor.sigen_inverter_grid_sensor_connected"
        );
        assert!(config.get("state_class").is_none());
        assert_eq!(
            config["value_template"],
            "{% if value_json.grid_sensor_connected is defined %}\
             {{ 'None' if value_json.grid_sensor_connected is none \
             else 'ON' if value_json.grid_sensor_connected | float(0) != 0 else 'OFF' }}\
             {% endif %}"
        );
    }

    #[test]
    fn an_enum_maps_codes_to_labels() {
        let config = &all()["homeassistant/sensor/sigen_inverter/run_state/config"];
        assert_eq!(config["device_class"], "enum");
        assert_eq!(config["options"], json!(["standby", "running"]));
        assert_eq!(
            config["value_template"],
            "{% set labels = {\"0\":\"standby\",\"1\":\"running\"} %}\
             {% if value_json.run_state is defined %}\
             {{ 'None' if value_json.run_state is none \
             else labels.get(value_json.run_state | int | string, 'None') }}\
             {% elif this.state in labels.values() %}{{ this.state }}\
             {% else %}None{% endif %}"
        );
        assert!(config.get("state_class").is_none());
    }

    #[test]
    fn every_config_points_at_the_devices_state_and_availability() {
        for (topic, config) in all() {
            assert_eq!(config["state_topic"], "ha/sigen_inverter/state", "{topic}");
            assert_eq!(
                config["availability_topic"], "ha/sigen_inverter/availability",
                "{topic}"
            );
            assert_eq!(config["origin"]["name"], ORIGIN_NAME, "{topic}");
        }
    }

    #[test]
    fn devices_with_no_routes_get_no_configs() {
        let config =
            Config::parse("[[device]]\nid = \"hp_living_room\"\nclass = \"direct\"\n").unwrap();
        assert!(configs(&config).is_empty());
    }

    #[test]
    fn recognises_its_own_configs() {
        for payload in configs(&Config::parse(CONFIG).unwrap()).values() {
            assert!(published_by_router(payload.as_bytes()));
        }
        for other in [
            &b""[..],
            b"not json",
            b"{}",
            br#"{"name":"x"}"#,
            br#"{"origin":"home-hub-router"}"#,
            br#"{"origin":{"name":"zigbee2mqtt"}}"#,
        ] {
            assert!(!published_by_router(other), "{other:?}");
        }
    }
}
