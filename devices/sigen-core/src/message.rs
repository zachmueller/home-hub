//! One outgoing message: a sample time and the values published with it.
//!
//! It becomes a `telemetry_spec::Payload` when it's published, and a compact
//! binary record when it waits in the ring buffer.
//!
//! Note: *Resilience* ("compact binary samples, not JSON").

use std::collections::BTreeMap;
use std::fmt;

use telemetry_spec::{Payload, Timestamp, TimestampError};

use crate::fields::{Map, Value};
use crate::sensors::SensorIndex;

/// One message's worth of values.
#[derive(Clone, Debug, PartialEq)]
pub struct Message {
    /// The sample time, Unix milliseconds.
    pub ts_ms: i64,
    /// The values, in the order they were added.
    pub entries: Vec<(SensorIndex, Value)>,
}

impl Message {
    /// An empty message at `ts_ms`.
    pub fn new(ts_ms: i64) -> Self {
        Self {
            ts_ms,
            entries: Vec::new(),
        }
    }

    /// Adds a number.
    pub fn number(&mut self, sensor: SensorIndex, value: f64) {
        self.entries.push((sensor, Value::Number(value)));
    }

    /// Adds a text value.
    pub fn text(&mut self, sensor: SensorIndex, value: impl Into<String>) {
        self.entries.push((sensor, Value::Text(value.into())));
    }

    /// Whether it has no values.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The value for `sensor`, if it's in the message.
    pub fn get(&self, sensor: SensorIndex) -> Option<&Value> {
        self.entries
            .iter()
            .find(|(s, _)| *s == sensor)
            .map(|(_, value)| value)
    }

    /// The spec's payload. A value in the wrong map for its sensor, or a
    /// non-finite number, is left out (neither can come from this crate).
    pub fn to_payload(&self) -> Result<Payload, TimestampError> {
        let mut payload = Payload::new(Timestamp::from_unix_millis(self.ts_ms)?);
        let mut states = BTreeMap::new();
        for (sensor, value) in &self.entries {
            match (sensor.map(), value) {
                (Map::Readings, Value::Number(n)) if n.is_finite() => {
                    payload.readings.insert(sensor.sensor_id(), *n);
                }
                (Map::States, Value::Text(t)) => {
                    states.insert(sensor.sensor_id(), t.clone());
                }
                _ => log::error!("dropping {} from a message: wrong type", sensor.name()),
            }
        }
        if !states.is_empty() {
            payload.states = Some(states);
        }
        Ok(payload)
    }

    /// The JSON to publish on `telemetry/<device_id>/state`.
    pub fn to_json(&self) -> Result<String, String> {
        let payload = self.to_payload().map_err(|e| e.to_string())?;
        payload.to_json().map_err(|e| e.to_string())
    }

    /// The compact binary form, for the ring buffer.
    ///
    /// The time is 8 bytes. Each value is a sensor byte and a tag byte, then:
    ///
    /// - a number that's a whole multiple of 1, 0.1, 0.01 or 0.001 (most of
    ///   them, since they're integers divided by a power of ten): the tag is
    ///   that power, and the mantissa follows as a zigzag varint
    /// - any other number: [`TAG_F64`] and the 8 bytes of the `f64`
    /// - text: [`TAG_TEXT`], a varint length and the UTF-8 bytes
    ///
    /// Every number comes back bit for bit. A fast sample is about 60 bytes.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(8 + self.entries.len() * 4);
        out.extend_from_slice(&self.ts_ms.to_le_bytes());
        for (sensor, value) in &self.entries {
            out.push(sensor.0);
            match value {
                Value::Number(n) => match decimal(*n) {
                    Some((scale, mantissa)) => {
                        out.push(scale);
                        put_varint(&mut out, zigzag(mantissa));
                    }
                    None => {
                        out.push(TAG_F64);
                        out.extend_from_slice(&n.to_le_bytes());
                    }
                },
                Value::Text(t) => {
                    out.push(TAG_TEXT);
                    put_varint(&mut out, t.len() as u64);
                    out.extend_from_slice(t.as_bytes());
                }
            }
        }
        out
    }

    /// Reads back what [`Message::encode`] wrote.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut input = Input(bytes);
        let ts_ms = i64::from_le_bytes(input.take(8)?.try_into().unwrap());
        let mut message = Self::new(ts_ms);
        while !input.0.is_empty() {
            let sensor = SensorIndex(input.byte()?);
            if !sensor.is_valid() {
                return Err(DecodeError("unknown sensor"));
            }
            let value = match input.byte()? {
                scale @ 0..=MAX_SCALE => {
                    let mantissa = unzigzag(input.varint()?);
                    Value::Number(mantissa as f64 / POWERS[usize::from(scale)])
                }
                TAG_F64 => Value::Number(f64::from_le_bytes(input.take(8)?.try_into().unwrap())),
                TAG_TEXT => {
                    let len = usize::try_from(input.varint()?)
                        .map_err(|_| DecodeError("text too long"))?;
                    let text = std::str::from_utf8(input.take(len)?)
                        .map_err(|_| DecodeError("text isn't UTF-8"))?;
                    Value::Text(text.to_owned())
                }
                _ => return Err(DecodeError("unknown tag")),
            };
            message.entries.push((sensor, value));
        }
        Ok(message)
    }
}

/// The tag for a number stored as an `f64`.
pub const TAG_F64: u8 = 4;
/// The tag for text.
pub const TAG_TEXT: u8 = TAG_F64 + 1;
const MAX_SCALE: u8 = 3;
const POWERS: [f64; 4] = [1.0, 10.0, 100.0, 1000.0];
/// Mantissas stay within the integers an `f64` holds exactly.
const MAX_MANTISSA: f64 = 9_007_199_254_740_992.0;

/// The smallest power of ten that `n` is a whole multiple of the inverse
/// of, with its mantissa, if dividing the mantissa by it gives `n` back
/// exactly.
fn decimal(n: f64) -> Option<(u8, i64)> {
    for (scale, power) in POWERS.iter().enumerate() {
        let mantissa = (n * power).round();
        if mantissa.abs() < MAX_MANTISSA {
            // Checked through the integer, so -0.0 isn't stored as 0.
            let mantissa = mantissa as i64;
            if (mantissa as f64 / power).to_bits() == n.to_bits() {
                return Some((scale as u8, mantissa));
            }
        }
    }
    None
}

fn zigzag(n: i64) -> u64 {
    ((n << 1) ^ (n >> 63)) as u64
}

fn unzigzag(n: u64) -> i64 {
    ((n >> 1) as i64) ^ -((n & 1) as i64)
}

fn put_varint(out: &mut Vec<u8>, mut n: u64) {
    while n >= 0x80 {
        out.push((n as u8) | 0x80);
        n >>= 7;
    }
    out.push(n as u8);
}

struct Input<'a>(&'a [u8]);

impl<'a> Input<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], DecodeError> {
        if self.0.len() < n {
            return Err(DecodeError("truncated"));
        }
        let (head, rest) = self.0.split_at(n);
        self.0 = rest;
        Ok(head)
    }

    fn byte(&mut self) -> Result<u8, DecodeError> {
        Ok(self.take(1)?[0])
    }

    fn varint(&mut self) -> Result<u64, DecodeError> {
        let mut n = 0u64;
        for shift in (0..64).step_by(7) {
            let b = self.byte()?;
            n |= u64::from(b & 0x7F) << shift;
            if b & 0x80 == 0 {
                return Ok(n);
            }
        }
        Err(DecodeError("varint too long"))
    }
}

/// A record that isn't a message [`Message::encode`] wrote.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DecodeError(&'static str);

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "bad buffered message: {}", self.0)
    }
}

impl std::error::Error for DecodeError {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fields::{FIELDS, by_sensor_id};
    use crate::sensors::Extra;

    fn sensor(id: &str) -> SensorIndex {
        let index = FIELDS
            .iter()
            .position(|f| f.sensor_id == id)
            .unwrap_or_else(|| panic!("{id}"));
        SensorIndex::field(index)
    }

    /// A typical 1Hz sample: the 13 fast fields.
    fn fast_sample() -> Message {
        let mut m = Message::new(1_797_644_400_123);
        for (id, v) in [
            ("grid_power_w", -2203.0),
            ("load_power_w", 1450.0),
            ("battery_power_w", 3012.0),
            ("pv_power_w", 6665.0),
            ("battery_soc_pct", 78.5),
            ("pv1_voltage_v", 412.3),
            ("pv2_voltage_v", 409.8),
            ("pv3_voltage_v", 398.1),
            ("pv4_voltage_v", 401.0),
            ("pv1_current_a", 8.12),
            ("pv2_current_a", 7.99),
            ("pv3_current_a", 0.0),
            ("pv4_current_a", -0.01),
        ] {
            m.number(sensor(id), v);
        }
        m
    }

    #[test]
    fn round_trips_bit_for_bit() {
        let mut m = fast_sample();
        m.number(sensor("power_factor"), -0.998);
        // A 10s mean is rarely a short decimal.
        m.number(sensor("grid_frequency_hz"), 50.013_333_333_333_33);
        m.number(sensor("pv_energy_total_wh"), 90_000_000_001_230.0);
        m.number(sensor("battery_temp_min_c"), -1.0);
        m.number(sensor("grid_current_a"), -0.0);
        m.text(sensor("serial_number"), "TEST0000000001");
        m.text(Extra::FirmwareVersion.index(), "0.1.0-ü");
        let decoded = Message::decode(&m.encode()).unwrap();
        assert_eq!(decoded.ts_ms, m.ts_ms);
        assert_eq!(decoded.entries.len(), m.entries.len());
        for ((s1, v1), (s2, v2)) in m.entries.iter().zip(&decoded.entries) {
            assert_eq!(s1, s2);
            match (v1, v2) {
                (Value::Number(a), Value::Number(b)) => assert_eq!(a.to_bits(), b.to_bits()),
                _ => assert_eq!(v1, v2),
            }
        }
    }

    #[test]
    fn every_value_a_register_can_give_round_trips() {
        // Every register value is raw × factor / gain. Check a spread of raws
        // for every gain and factor in the table.
        for field in FIELDS.iter() {
            let gain = f64::from(field.register().gain);
            for raw in [
                -32768i64,
                -1,
                0,
                1,
                7,
                99,
                1234,
                32767,
                65534,
                4_294_967_294,
            ] {
                let v = raw as f64 * field.factor / gain;
                let mut m = Message::new(0);
                m.number(SensorIndex(0), v);
                let back = Message::decode(&m.encode()).unwrap();
                assert_eq!(back.entries[0].1, Value::Number(v), "{}", field.sensor_id);
            }
        }
    }

    #[test]
    fn a_fast_sample_is_well_under_100_bytes() {
        // The note budgets about 100 bytes a sample: 6MB is then ~16 hours.
        let len = fast_sample().encode().len();
        assert!(len <= 80, "{len} bytes");
    }

    #[test]
    fn becomes_a_spec_payload() {
        let mut m = Message::new(1_797_644_400_000);
        m.number(sensor("pv_power_w"), 3412.0);
        m.text(sensor("inverter_firmware"), "V100R001C22SPC116");
        m.number(Extra::UptimeS.index(), 42.0);
        assert_eq!(
            m.to_json().unwrap(),
            r#"{"v":1,"ts":"2026-12-19T01:40:00.000Z","readings":{"pv_power_w":3412.0,"uptime_s":42.0},"states":{"inverter_firmware":"V100R001C22SPC116"}}"#
        );
    }

    #[test]
    fn a_value_in_the_wrong_map_is_left_out() {
        let mut m = Message::new(0);
        m.text(sensor("pv_power_w"), "oops");
        m.number(sensor("serial_number"), 1.0);
        m.number(sensor("grid_power_w"), f64::NAN);
        let payload = m.to_payload().unwrap();
        assert!(payload.readings.is_empty());
        assert!(payload.states.is_none());
        let _ = by_sensor_id("pv_power_w");
    }

    #[test]
    fn corrupt_records_are_refused() {
        let good = fast_sample().encode();
        for bad in [
            &good[..5],
            &good[..good.len() - 1],
            &[0u8; 8]
                .iter()
                .chain(&[250, 0, 0])
                .copied()
                .collect::<Vec<_>>()[..],
            &[0u8; 8]
                .iter()
                .chain(&[0, 9, 0])
                .copied()
                .collect::<Vec<_>>()[..],
        ] {
            assert!(Message::decode(bad).is_err(), "{bad:?}");
        }
    }
}
