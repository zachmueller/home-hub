//! The example payload from the spec's *Payload format* section, copied
//! verbatim, must decode cleanly and survive a round trip.

use std::collections::BTreeMap;

use telemetry_spec::{Payload, SPEC_VERSION, SensorId, Timestamp, decode};

const SPEC_EXAMPLE: &str = r#"{
  "v": 1,
  "ts": "2026-12-19T01:40:00.000Z",
  "readings": {
    "pv_power_w": 3412.0,
    "battery_soc_pct": 78.5,
    "grid_power_w": -220.0,
    "grid_sensor_connected": 1,
    "run_state": 1
  },
  "states": {
    "inverter_firmware": "V100R001C22SPC116"
  }
}"#;

fn sensor(id: &str) -> SensorId {
    SensorId::new(id).unwrap()
}

fn expected() -> Payload {
    Payload {
        v: 1,
        ts: "2026-12-19T01:40:00.000Z".parse::<Timestamp>().unwrap(),
        readings: BTreeMap::from([
            (sensor("pv_power_w"), 3412.0),
            (sensor("battery_soc_pct"), 78.5),
            (sensor("grid_power_w"), -220.0),
            (sensor("grid_sensor_connected"), 1.0),
            (sensor("run_state"), 1.0),
        ]),
        states: Some(BTreeMap::from([(
            sensor("inverter_firmware"),
            "V100R001C22SPC116".to_owned(),
        )])),
    }
}

#[test]
fn the_spec_example_decodes_with_nothing_rejected() {
    let decoded = decode(SPEC_EXAMPLE.as_bytes()).unwrap();
    assert!(decoded.is_clean(), "{:?}", decoded.rejections);
    assert_eq!(decoded.payload, expected());
    assert_eq!(decoded.payload.v, SPEC_VERSION);
}

#[test]
fn the_spec_example_round_trips() {
    let first = decode(SPEC_EXAMPLE.as_bytes()).unwrap().payload;
    let json = first.to_json().unwrap();
    let second = decode(json.as_bytes()).unwrap();
    assert!(second.is_clean());
    assert_eq!(second.payload, first);

    // Encoding is stable: a second pass gives the same bytes.
    assert_eq!(second.payload.to_json().unwrap(), json);
}

#[test]
fn the_encoded_form_is_compact_json_with_the_timestamp_unchanged() {
    let json = expected().to_json().unwrap();
    assert_eq!(
        json,
        concat!(
            r#"{"v":1,"ts":"2026-12-19T01:40:00.000Z","#,
            r#""readings":{"battery_soc_pct":78.5,"grid_power_w":-220.0,"#,
            r#""grid_sensor_connected":1.0,"pv_power_w":3412.0,"run_state":1.0},"#,
            r#""states":{"inverter_firmware":"V100R001C22SPC116"}}"#,
        )
    );
}

#[test]
fn the_encoded_form_means_the_same_as_the_spec_example() {
    // Compared as numbers, because the example writes `1` where this crate
    // writes `1.0`.
    let ours: serde_json::Value = serde_json::from_str(&expected().to_json().unwrap()).unwrap();
    let theirs: serde_json::Value = serde_json::from_str(SPEC_EXAMPLE).unwrap();

    assert_eq!(ours["v"], theirs["v"]);
    assert_eq!(ours["ts"], theirs["ts"]);
    assert_eq!(ours["states"], theirs["states"]);

    let ours = ours["readings"].as_object().unwrap();
    let theirs = theirs["readings"].as_object().unwrap();
    assert_eq!(ours.len(), theirs.len());
    for (key, value) in theirs {
        assert_eq!(ours[key].as_f64(), value.as_f64(), "{key}");
    }
}
