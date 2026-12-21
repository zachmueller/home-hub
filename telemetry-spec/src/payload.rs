//! The batched telemetry payload, and its validation.
//!
//! Spec: *Payload format*.

use std::collections::BTreeMap;
use std::fmt;

use serde::ser::{Error as _, SerializeMap};
use serde::{Serialize, Serializer};
use serde_json::Value;

use crate::SPEC_VERSION;
use crate::id::SensorId;
use crate::timestamp::Timestamp;

/// One batched message: everything a device sampled in one cycle.
///
/// Devices build this and publish [`Payload::to_json`] to
/// `telemetry/<device_id>/state`. Receivers don't deserialise straight into
/// it: they call [`decode`], which keeps the good values of a partly bad
/// message and reports the rest.
///
/// Spec: *Payload format*.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Payload {
    /// The spec version. [`SPEC_VERSION`] for anything this crate builds.
    pub v: u32,

    /// When the readings were taken (not when they were sent).
    pub ts: Timestamp,

    /// Numeric values. Booleans are `0`/`1`, and enums are the device's
    /// integer codes.
    #[serde(serialize_with = "serialize_finite")]
    pub readings: BTreeMap<SensorId, f64>,

    /// Values that really are text, such as a firmware version. Optional:
    /// sent when one changes and once after connecting, not every cycle.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub states: Option<BTreeMap<SensorId, String>>,
}

/// Serialises the readings, refusing non-finite numbers.
///
/// JSON has no NaN or infinity, and `serde_json` would write them as `null`,
/// which a receiver then has to reject. Failing here keeps them off the wire.
fn serialize_finite<S: Serializer>(
    readings: &BTreeMap<SensorId, f64>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    let mut map = serializer.serialize_map(Some(readings.len()))?;
    for (sensor_id, value) in readings {
        if !value.is_finite() {
            return Err(S::Error::custom(format_args!(
                "reading `{sensor_id}` is {value}, which JSON can't carry"
            )));
        }
        map.serialize_entry(sensor_id, value)?;
    }
    map.end()
}

impl Payload {
    /// An empty payload at the current [`SPEC_VERSION`].
    pub fn new(ts: Timestamp) -> Self {
        Self {
            v: SPEC_VERSION,
            ts,
            readings: BTreeMap::new(),
            states: None,
        }
    }

    /// The JSON to publish.
    ///
    /// Fails if any reading is NaN or infinite. Use [`Payload::validate`]
    /// first to drop those and publish the rest.
    pub fn to_json(&self) -> Result<String, EncodeError> {
        serde_json::to_string(self).map_err(|e| EncodeError(e.to_string()))
    }

    /// Splits off the readings that can't be sent (NaN and infinities).
    ///
    /// The IDs and types of a `Payload` are already valid by construction, so
    /// non-finite numbers are the only thing left to check.
    pub fn validate(mut self) -> Decoded {
        let mut rejections = Vec::new();
        self.readings.retain(|sensor_id, value| {
            let keep = value.is_finite();
            if !keep {
                rejections.push(Rejection {
                    map: PayloadMap::Readings,
                    key: sensor_id.to_string(),
                    reason: RejectionReason::NonFinite,
                });
            }
            keep
        });
        Decoded {
            payload: self,
            rejections,
        }
    }
}

/// A payload that couldn't be turned into JSON.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EncodeError(String);

impl fmt::Display for EncodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "can't encode payload: {}", self.0)
    }
}

impl std::error::Error for EncodeError {}

/// Why a whole message is unusable.
///
/// The router stores these messages in `rejected_messages` and keeps nothing
/// from them.
///
/// Spec: *Delivery*, and *Rejected messages* in the router note.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PayloadError {
    /// Not JSON, not an object, or missing or mistyped `v`, `ts` or
    /// `readings`. The string says which.
    Malformed(String),
    /// A well-formed `v` that this crate doesn't know how to read.
    UnknownVersion(u64),
}

impl PayloadError {
    /// The short code stored in `rejected_messages.reason`.
    pub fn code(&self) -> &'static str {
        match self {
            Self::Malformed(_) => "malformed",
            Self::UnknownVersion(_) => "unknown_version",
        }
    }
}

impl fmt::Display for PayloadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Malformed(detail) => write!(f, "malformed payload: {detail}"),
            Self::UnknownVersion(v) => write!(
                f,
                "unknown spec version {v} (this build reads version {SPEC_VERSION})"
            ),
        }
    }
}

impl std::error::Error for PayloadError {}

/// Which of the payload's two maps a value was in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PayloadMap {
    /// `readings`: numbers.
    Readings,
    /// `states`: strings.
    States,
}

impl PayloadMap {
    /// The map's key in the payload.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Readings => "readings",
            Self::States => "states",
        }
    }
}

/// Why one value in an otherwise usable message was dropped.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RejectionReason {
    /// The key isn't a valid `sensor_id`.
    BadSensorId,
    /// A string in `readings`, or a number in `states`.
    WrongMap,
    /// NaN or an infinity. In JSON this shows up as `null` in `readings`,
    /// which is how a non-finite float gets serialised.
    NonFinite,
    /// Any other JSON type: a boolean, array or object in either map, or a
    /// `null` in `states`. Booleans belong in `readings` as `0`/`1`.
    WrongType,
}

impl RejectionReason {
    /// A short code for logs and the dead-letter table.
    pub fn code(self) -> &'static str {
        match self {
            Self::BadSensorId => "bad_sensor_id",
            Self::WrongMap => "wrong_map",
            Self::NonFinite => "non_finite",
            Self::WrongType => "wrong_type",
        }
    }
}

/// One value that was dropped from a message, and why.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Rejection {
    /// The map the value was in.
    pub map: PayloadMap,
    /// The key as it appeared in the payload. Not a [`SensorId`], because it
    /// may be the thing that's invalid.
    pub key: String,
    /// What was wrong.
    pub reason: RejectionReason,
}

impl fmt::Display for Rejection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}[{:?}]: {}",
            self.map.as_str(),
            self.key,
            self.reason.code()
        )
    }
}

/// The result of validating a message: the good values, plus whatever was
/// dropped.
///
/// The router stores `payload` and dead-letters the message if `rejections`
/// isn't empty, so a partly bad message keeps its good rows.
#[derive(Clone, Debug, PartialEq)]
pub struct Decoded {
    /// The values that passed.
    pub payload: Payload,
    /// The values that didn't, in payload order (`readings` then `states`).
    pub rejections: Vec<Rejection>,
}

impl Decoded {
    /// Whether every value passed.
    pub fn is_clean(&self) -> bool {
        self.rejections.is_empty()
    }
}

/// Parses and validates the bytes of a message from
/// `telemetry/<device_id>/state`.
///
/// Spec: *Payload format*.
pub fn decode(bytes: &[u8]) -> Result<Decoded, PayloadError> {
    let value: Value =
        serde_json::from_slice(bytes).map_err(|e| PayloadError::Malformed(e.to_string()))?;
    validate(&value)
}

/// Validates an already-parsed message.
///
/// A message is unusable as a whole ([`PayloadError`]) if it isn't an object,
/// or if `v`, `ts` or `readings` is missing or the wrong type, or if `v` isn't
/// a version this crate reads. Otherwise each value is checked on its own, and
/// the bad ones come back as [`Rejection`]s.
///
/// Unknown top-level fields are ignored, because additive changes don't bump
/// the version.
///
/// One check is left to the caller: that a `sensor_id` stays in the same map
/// for good. That needs the registry of known series, which the router holds.
///
/// Spec: *Payload format* and *Versioning*.
pub fn validate(value: &Value) -> Result<Decoded, PayloadError> {
    let malformed = |detail: &str| PayloadError::Malformed(detail.to_owned());

    let object = value
        .as_object()
        .ok_or_else(|| malformed("not a JSON object"))?;

    // The version comes first: a different version may have a different shape,
    // so nothing else can be judged until it's known.
    let v = object
        .get("v")
        .ok_or_else(|| malformed("missing `v`"))?
        .as_u64()
        .ok_or_else(|| malformed("`v` is not a non-negative integer"))?;
    if v != u64::from(SPEC_VERSION) {
        return Err(PayloadError::UnknownVersion(v));
    }

    let ts: Timestamp = object
        .get("ts")
        .ok_or_else(|| malformed("missing `ts`"))?
        .as_str()
        .ok_or_else(|| malformed("`ts` is not a string"))?
        .parse()
        .map_err(|e| PayloadError::Malformed(format!("`ts` is {e}")))?;

    let raw_readings = object
        .get("readings")
        .ok_or_else(|| malformed("missing `readings`"))?
        .as_object()
        .ok_or_else(|| malformed("`readings` is not an object"))?;

    let raw_states = match object.get("states") {
        None | Some(Value::Null) => None,
        Some(Value::Object(map)) => Some(map),
        Some(_) => return Err(malformed("`states` is not an object")),
    };

    let mut rejections = Vec::new();

    let mut readings = BTreeMap::new();
    for (key, value) in raw_readings {
        let checked = SensorId::new(key.as_str())
            .map_err(|_| RejectionReason::BadSensorId)
            .and_then(|sensor_id| match value {
                Value::Number(n) => match n.as_f64() {
                    Some(x) if x.is_finite() => Ok((sensor_id, x)),
                    _ => Err(RejectionReason::NonFinite),
                },
                Value::Null => Err(RejectionReason::NonFinite),
                Value::String(_) => Err(RejectionReason::WrongMap),
                Value::Bool(_) | Value::Array(_) | Value::Object(_) => {
                    Err(RejectionReason::WrongType)
                }
            });
        match checked {
            Ok((sensor_id, x)) => {
                readings.insert(sensor_id, x);
            }
            Err(reason) => rejections.push(Rejection {
                map: PayloadMap::Readings,
                key: key.clone(),
                reason,
            }),
        }
    }

    let states = raw_states.map(|raw_states| {
        let mut states = BTreeMap::new();
        for (key, value) in raw_states {
            let checked = SensorId::new(key.as_str())
                .map_err(|_| RejectionReason::BadSensorId)
                .and_then(|sensor_id| match value {
                    Value::String(s) => Ok((sensor_id, s.clone())),
                    Value::Number(_) => Err(RejectionReason::WrongMap),
                    Value::Null | Value::Bool(_) | Value::Array(_) | Value::Object(_) => {
                        Err(RejectionReason::WrongType)
                    }
                });
            match checked {
                Ok((sensor_id, s)) => {
                    states.insert(sensor_id, s);
                }
                Err(reason) => rejections.push(Rejection {
                    map: PayloadMap::States,
                    key: key.clone(),
                    reason,
                }),
            }
        }
        states
    });

    Ok(Decoded {
        payload: Payload {
            v: SPEC_VERSION,
            ts,
            readings,
            states,
        },
        rejections,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sensor(id: &str) -> SensorId {
        SensorId::new(id).unwrap()
    }

    fn ts() -> Timestamp {
        "2026-12-19T01:40:00.000Z".parse().unwrap()
    }

    fn rejection(map: PayloadMap, key: &str, reason: RejectionReason) -> Rejection {
        Rejection {
            map,
            key: key.to_owned(),
            reason,
        }
    }

    fn malformed(json: &str) -> String {
        match decode(json.as_bytes()) {
            Err(PayloadError::Malformed(detail)) => detail,
            other => panic!("expected Malformed for {json}, got {other:?}"),
        }
    }

    #[test]
    fn serialises_in_the_exact_wire_form() {
        let mut payload = Payload::new(ts());
        payload.readings.insert(sensor("pv_power_w"), 3412.0);
        payload.readings.insert(sensor("grid_power_w"), -220.0);
        assert_eq!(
            payload.to_json().unwrap(),
            r#"{"v":1,"ts":"2026-12-19T01:40:00.000Z","readings":{"grid_power_w":-220.0,"pv_power_w":3412.0}}"#
        );
    }

    #[test]
    fn states_are_left_out_when_absent_and_written_when_present() {
        let mut payload = Payload::new(ts());
        assert!(!payload.to_json().unwrap().contains("states"));

        payload.states = Some(BTreeMap::from([(
            sensor("inverter_firmware"),
            "V100R001C22SPC116".to_owned(),
        )]));
        assert_eq!(
            payload.to_json().unwrap(),
            r#"{"v":1,"ts":"2026-12-19T01:40:00.000Z","readings":{},"states":{"inverter_firmware":"V100R001C22SPC116"}}"#
        );
    }

    #[test]
    fn to_json_refuses_non_finite_readings() {
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let mut payload = Payload::new(ts());
            payload.readings.insert(sensor("pv_power_w"), bad);
            let err = payload.to_json().unwrap_err().to_string();
            assert!(err.contains("pv_power_w"), "{err}");
        }
    }

    #[test]
    fn validate_splits_off_non_finite_readings() {
        let mut payload = Payload::new(ts());
        payload.readings.insert(sensor("pv_power_w"), 3412.0);
        payload.readings.insert(sensor("grid_power_w"), f64::NAN);
        payload
            .readings
            .insert(sensor("battery_power_w"), f64::INFINITY);

        let decoded = payload.validate();
        assert_eq!(
            decoded.payload.readings,
            BTreeMap::from([(sensor("pv_power_w"), 3412.0)])
        );
        assert_eq!(
            decoded.rejections,
            vec![
                rejection(
                    PayloadMap::Readings,
                    "battery_power_w",
                    RejectionReason::NonFinite
                ),
                rejection(
                    PayloadMap::Readings,
                    "grid_power_w",
                    RejectionReason::NonFinite
                ),
            ]
        );
        // What's left can be sent.
        assert!(decoded.payload.to_json().is_ok());
    }

    #[test]
    fn decodes_a_clean_message() {
        let decoded = decode(
            br#"{"v":1,"ts":"2026-12-19T01:40:00.000Z","readings":{"pv_power_w":3412.0,"run_state":1}}"#,
        )
        .unwrap();
        assert!(decoded.is_clean());
        assert_eq!(decoded.payload.v, 1);
        assert_eq!(decoded.payload.ts, ts());
        assert_eq!(
            decoded.payload.readings,
            BTreeMap::from([(sensor("pv_power_w"), 3412.0), (sensor("run_state"), 1.0)])
        );
        assert_eq!(decoded.payload.states, None);
    }

    #[test]
    fn unknown_top_level_fields_are_ignored() {
        let decoded = decode(
            br#"{"v":1,"ts":"2026-12-19T01:40:00.000Z","readings":{},"seq":42,"extra":{"a":1}}"#,
        )
        .unwrap();
        assert!(decoded.is_clean());
    }

    #[test]
    fn null_states_means_no_states() {
        let decoded =
            decode(br#"{"v":1,"ts":"2026-12-19T01:40:00.000Z","readings":{},"states":null}"#)
                .unwrap();
        assert!(decoded.is_clean());
        assert_eq!(decoded.payload.states, None);
    }

    // --- whole-message rejections ------------------------------------------

    #[test]
    fn rejects_bytes_that_are_not_json() {
        for bad in [
            &b""[..],
            b"online",
            b"{",
            b"\xff\xfe",
            br#"{"v":1,"ts":"2026-12-19T01:40:00.000Z","readings":{"pv_power_w":1e999}}"#,
            br#"{"v":1,"ts":"2026-12-19T01:40:00.000Z","readings":{"pv_power_w":NaN}}"#,
        ] {
            let err = decode(bad).unwrap_err();
            assert_eq!(err.code(), "malformed", "{bad:?}");
        }
    }

    #[test]
    fn rejects_json_that_is_not_an_object() {
        for bad in ["[]", "1", "\"text\"", "null", "true"] {
            assert_eq!(malformed(bad), "not a JSON object");
        }
    }

    #[test]
    fn rejects_a_missing_or_mistyped_version() {
        assert_eq!(
            malformed(r#"{"ts":"2026-12-19T01:40:00.000Z","readings":{}}"#),
            "missing `v`"
        );
        for bad in ["\"1\"", "1.0", "1.5", "-1", "null", "true", "[1]"] {
            let json = format!(r#"{{"v":{bad},"ts":"2026-12-19T01:40:00.000Z","readings":{{}}}}"#);
            assert_eq!(malformed(&json), "`v` is not a non-negative integer");
        }
    }

    #[test]
    fn rejects_an_unknown_version() {
        for v in [0u64, 2, 99, u64::MAX] {
            let json = format!(r#"{{"v":{v},"ts":"2026-12-19T01:40:00.000Z","readings":{{}}}}"#);
            let err = decode(json.as_bytes()).unwrap_err();
            assert_eq!(err, PayloadError::UnknownVersion(v));
            assert_eq!(err.code(), "unknown_version");
        }
    }

    #[test]
    fn an_unknown_version_is_reported_before_anything_else_is_judged() {
        // A future version might not have `ts` or `readings` at all.
        let err = decode(br#"{"v":2,"samples":[]}"#).unwrap_err();
        assert_eq!(err, PayloadError::UnknownVersion(2));
    }

    #[test]
    fn rejects_a_missing_or_bad_timestamp() {
        assert_eq!(malformed(r#"{"v":1,"readings":{}}"#), "missing `ts`");
        assert_eq!(
            malformed(r#"{"v":1,"ts":1797644400000,"readings":{}}"#),
            "`ts` is not a string"
        );
        assert_eq!(
            malformed(r#"{"v":1,"ts":"2026-12-19T01:40:00Z","readings":{}}"#),
            "`ts` is not in the form YYYY-MM-DDTHH:MM:SS.mmmZ"
        );
        assert_eq!(
            malformed(r#"{"v":1,"ts":"2026-02-30T01:40:00.000Z","readings":{}}"#),
            "`ts` is not a real date or time"
        );
    }

    #[test]
    fn rejects_missing_or_mistyped_readings() {
        assert_eq!(
            malformed(r#"{"v":1,"ts":"2026-12-19T01:40:00.000Z"}"#),
            "missing `readings`"
        );
        for bad in ["[]", "null", "1", "\"x\""] {
            let json = format!(r#"{{"v":1,"ts":"2026-12-19T01:40:00.000Z","readings":{bad}}}"#);
            assert_eq!(malformed(&json), "`readings` is not an object");
        }
    }

    #[test]
    fn rejects_mistyped_states() {
        for bad in ["[]", "1", "\"x\"", "true"] {
            let json = format!(
                r#"{{"v":1,"ts":"2026-12-19T01:40:00.000Z","readings":{{}},"states":{bad}}}"#
            );
            assert_eq!(malformed(&json), "`states` is not an object");
        }
    }

    // --- per-value rejections ----------------------------------------------

    #[test]
    fn a_bad_sensor_id_is_dropped_and_the_rest_kept() {
        let decoded = decode(
            br#"{"v":1,"ts":"2026-12-19T01:40:00.000Z",
                "readings":{"pv_power_w":3412.0,"PV Power":1.0,"":2.0},
                "states":{"inverter_firmware":"V1","Firmware":"V2"}}"#,
        )
        .unwrap();
        assert_eq!(
            decoded.payload.readings,
            BTreeMap::from([(sensor("pv_power_w"), 3412.0)])
        );
        assert_eq!(
            decoded.payload.states,
            Some(BTreeMap::from([(
                sensor("inverter_firmware"),
                "V1".to_owned()
            )]))
        );
        assert_eq!(
            decoded.rejections,
            vec![
                rejection(PayloadMap::Readings, "", RejectionReason::BadSensorId),
                rejection(
                    PayloadMap::Readings,
                    "PV Power",
                    RejectionReason::BadSensorId
                ),
                rejection(PayloadMap::States, "Firmware", RejectionReason::BadSensorId),
            ]
        );
    }

    #[test]
    fn a_value_in_the_wrong_map_is_dropped_and_the_rest_kept() {
        let decoded = decode(
            br#"{"v":1,"ts":"2026-12-19T01:40:00.000Z",
                "readings":{"pv_power_w":3412.0,"inverter_firmware":"V1"},
                "states":{"run_state":1,"model":"X"}}"#,
        )
        .unwrap();
        assert_eq!(
            decoded.payload.readings,
            BTreeMap::from([(sensor("pv_power_w"), 3412.0)])
        );
        assert_eq!(
            decoded.payload.states,
            Some(BTreeMap::from([(sensor("model"), "X".to_owned())]))
        );
        assert_eq!(
            decoded.rejections,
            vec![
                rejection(
                    PayloadMap::Readings,
                    "inverter_firmware",
                    RejectionReason::WrongMap
                ),
                rejection(PayloadMap::States, "run_state", RejectionReason::WrongMap),
            ]
        );
    }

    #[test]
    fn a_null_reading_is_a_non_finite_number() {
        // This is what serde_json writes for NaN, so it's what a device that
        // skipped `to_json`'s check would send.
        let decoded = decode(
            br#"{"v":1,"ts":"2026-12-19T01:40:00.000Z","readings":{"pv_power_w":null,"grid_power_w":1.0}}"#,
        )
        .unwrap();
        assert_eq!(
            decoded.payload.readings,
            BTreeMap::from([(sensor("grid_power_w"), 1.0)])
        );
        assert_eq!(
            decoded.rejections,
            vec![rejection(
                PayloadMap::Readings,
                "pv_power_w",
                RejectionReason::NonFinite
            )]
        );
    }

    #[test]
    fn other_json_types_are_dropped_as_the_wrong_type() {
        let decoded = decode(
            br#"{"v":1,"ts":"2026-12-19T01:40:00.000Z",
                "readings":{"a":true,"b":[1],"c":{"x":1},"d":4.0},
                "states":{"e":null,"f":false,"g":[],"h":{}}}"#,
        )
        .unwrap();
        assert_eq!(
            decoded.payload.readings,
            BTreeMap::from([(sensor("d"), 4.0)])
        );
        assert_eq!(decoded.payload.states, Some(BTreeMap::new()));
        let wrong_type = |map, key| rejection(map, key, RejectionReason::WrongType);
        assert_eq!(
            decoded.rejections,
            vec![
                wrong_type(PayloadMap::Readings, "a"),
                wrong_type(PayloadMap::Readings, "b"),
                wrong_type(PayloadMap::Readings, "c"),
                wrong_type(PayloadMap::States, "e"),
                wrong_type(PayloadMap::States, "f"),
                wrong_type(PayloadMap::States, "g"),
                wrong_type(PayloadMap::States, "h"),
            ]
        );
    }

    #[test]
    fn a_bad_id_wins_over_a_bad_value() {
        let decoded =
            decode(br#"{"v":1,"ts":"2026-12-19T01:40:00.000Z","readings":{"Bad Id":"text"}}"#)
                .unwrap();
        assert_eq!(
            decoded.rejections,
            vec![rejection(
                PayloadMap::Readings,
                "Bad Id",
                RejectionReason::BadSensorId
            )]
        );
    }

    #[test]
    fn rejections_have_stable_codes_and_a_readable_form() {
        assert_eq!(RejectionReason::BadSensorId.code(), "bad_sensor_id");
        assert_eq!(RejectionReason::WrongMap.code(), "wrong_map");
        assert_eq!(RejectionReason::NonFinite.code(), "non_finite");
        assert_eq!(RejectionReason::WrongType.code(), "wrong_type");
        assert_eq!(
            rejection(PayloadMap::States, "run_state", RejectionReason::WrongMap).to_string(),
            r#"states["run_state"]: wrong_map"#
        );
    }
}
