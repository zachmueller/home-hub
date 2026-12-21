//! The rename table: which registers are published, under which
//! `sensor_id`, how often and in what unit.
//!
//! [`FIELDS`] is generated from `data/fields.toml` by `build.rs`.
//!
//! Note: *Registers and sample rates*.

use crate::regmap::{REGISTERS, Raw, Register};
pub use crate::tables::FIELDS;

/// How often a field is published. Note: the tier sections under
/// *Registers and sample rates*.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tier {
    /// Every sample.
    Fast,
    /// Read every sample (or with its slow block), and published when it
    /// changes, plus a 60s heartbeat.
    State,
    /// Read every sample, and published every 10s as the window's mean or
    /// last value.
    Medium(MediumMode),
    /// Every 60s.
    Slow,
    /// Read every 300s, and published when it changes, plus a daily
    /// heartbeat.
    Config,
    /// At boot, after each reconnect and when it changes.
    Static,
}

impl Tier {
    /// The name used in `fields.toml` and `fields.json`.
    pub fn name(self) -> &'static str {
        match self {
            Self::Fast => "fast",
            Self::State => "state",
            Self::Medium(_) => "medium",
            Self::Slow => "slow",
            Self::Config => "config",
            Self::Static => "static",
        }
    }
}

/// What a medium field publishes for each 10s window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediumMode {
    /// The mean of the window's readings, for analogue values.
    Mean,
    /// The window's last reading, for slow-moving ones.
    Last,
}

impl MediumMode {
    /// The name used in `fields.toml` and `fields.json`.
    pub fn name(self) -> &'static str {
        match self {
            Self::Mean => "mean",
            Self::Last => "last",
        }
    }
}

/// Which map of the payload a field goes in (spec: *Payload format*).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Map {
    /// Numbers.
    Readings,
    /// Text.
    States,
}

/// One published field.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Field {
    /// The published name.
    pub sensor_id: &'static str,
    /// Its register, as an index into [`REGISTERS`].
    pub register_index: usize,
    /// The unit factor applied after the gain: 1000 turns kW into W and kWh
    /// into Wh.
    pub factor: f64,
    /// How often it's published.
    pub tier: Tier,
    /// Which payload map it goes in.
    pub map: Map,
    /// For enums, each code's label, sorted by code.
    pub value_labels: &'static [(i64, &'static str)],
}

/// A decoded value.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    /// For `readings`.
    Number(f64),
    /// For `states`.
    Text(String),
}

impl Field {
    /// Its register.
    pub fn register(&self) -> &'static Register {
        &REGISTERS[self.register_index]
    }

    /// Its value from a response for its register's block, in published
    /// units, or `None` for the "no value" marker.
    ///
    /// Numbers are `raw × factor / gain`. That's the quirk's `raw / gain`
    /// with the unit factor applied first, so a counter in kWh with gain 100
    /// becomes an exact whole number of Wh.
    pub fn value(&self, block_bytes: &[u8]) -> Option<Value> {
        let register = self.register();
        let scale = |raw: f64| raw * self.factor / f64::from(register.gain);
        Some(match register.raw(block_bytes)? {
            Raw::Unsigned(raw) => Value::Number(scale(raw as f64)),
            Raw::Signed(raw) => Value::Number(scale(raw as f64)),
            Raw::Text(text) => Value::Text(text),
        })
    }
}

/// Finds a field by its `sensor_id`.
pub fn by_sensor_id(sensor_id: &str) -> Option<&'static Field> {
    FIELDS.iter().find(|f| f.sensor_id == sensor_id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::{BLOCKS, Schedule, block};

    fn count(tier: &str) -> usize {
        FIELDS.iter().filter(|f| f.tier.name() == tier).count()
    }

    fn value(sensor_id: &str, bytes: &[u8]) -> Option<Value> {
        let field = by_sensor_id(sensor_id).unwrap();
        let register = field.register();
        let mut response = vec![0; register.block().len_bytes()];
        let start = usize::from(register.offset);
        response[start..start + bytes.len()].copy_from_slice(bytes);
        field.value(&response)
    }

    #[test]
    fn the_tiers_have_the_notes_fields() {
        assert_eq!(count("fast"), 13);
        assert_eq!(count("state"), 16);
        assert_eq!(count("medium"), 9);
        // The note's heading says 18, but its table has 16 rows.
        assert_eq!(count("slow"), 16);
        assert_eq!(count("config"), 10);
        // Plus firmware_version and ota_state, which aren't registers.
        assert_eq!(count("static"), 4);
    }

    #[test]
    fn kilowatts_are_published_as_watts() {
        // 3.412 kW with gain 1000 is raw 3412.
        assert_eq!(
            value("pv_power_w", &3412i32.to_be_bytes()),
            Some(Value::Number(3412.0))
        );
        assert_eq!(
            value("grid_power_w", &(-220i32).to_be_bytes()),
            Some(Value::Number(-220.0))
        );
    }

    #[test]
    fn counters_are_published_as_whole_watt_hours() {
        // 12345.67 kWh with gain 100.
        assert_eq!(
            value("grid_import_energy_total_wh", &1_234_567u64.to_be_bytes()),
            Some(Value::Number(12_345_670.0))
        );
        // A raw value far beyond u32 stays exact.
        let raw = 9_000_000_000_123u64;
        assert_eq!(
            value("pv_energy_total_wh", &raw.to_be_bytes()),
            Some(Value::Number(90_000_000_001_230.0))
        );
    }

    #[test]
    fn the_gain_divides() {
        assert_eq!(
            value("battery_soc_pct", &785u16.to_be_bytes()),
            Some(Value::Number(78.5))
        );
        assert_eq!(
            value("pv1_current_a", &1234i16.to_be_bytes()),
            Some(Value::Number(12.34))
        );
        assert_eq!(
            value("power_factor", &64538u16.to_be_bytes()),
            Some(Value::Number(-0.998))
        );
        assert_eq!(
            value("insulation_resistance_mohm", &3000u16.to_be_bytes()),
            Some(Value::Number(3.0))
        );
    }

    #[test]
    fn unset_config_limits_are_left_out() {
        assert_eq!(value("grid_export_limit_w", &[0xFF; 4]), None);
        assert_eq!(
            value("grid_export_limit_w", &5000u32.to_be_bytes()),
            Some(Value::Number(5000.0))
        );
    }

    #[test]
    fn identity_text_goes_in_states() {
        let serial = by_sensor_id("serial_number").unwrap();
        assert_eq!(serial.map, Map::States);
        assert_eq!(serial.register().block, block::IDENTITY);
        assert_eq!(
            value("serial_number", b"TEST0000000001\0\0\0\0\0\0"),
            Some(Value::Text("TEST0000000001".to_owned()))
        );
        let capacity = by_sensor_id("battery_rated_capacity_wh").unwrap();
        assert_eq!((capacity.tier, capacity.map), (Tier::Static, Map::Readings));
    }

    #[test]
    fn enums_carry_their_labels() {
        let run_state = by_sensor_id("run_state").unwrap();
        assert_eq!(
            run_state.value_labels,
            &[
                (0, "standby"),
                (1, "running"),
                (2, "fault"),
                (3, "shutdown"),
                (7, "environmental abnormality")
            ]
        );
        assert!(
            by_sensor_id("grid_power_w")
                .unwrap()
                .value_labels
                .is_empty()
        );
    }

    #[test]
    fn fast_and_medium_fields_come_from_the_fast_blocks() {
        for field in FIELDS.iter() {
            let schedule = BLOCKS[field.register().block].schedule;
            if matches!(field.tier, Tier::Fast | Tier::Medium(_)) {
                assert_eq!(schedule, Schedule::Fast, "{}", field.sensor_id);
            }
        }
        let alarm = by_sensor_id("inverter_alarm1").unwrap();
        assert_eq!(alarm.register().block, block::INV_BATTERY);
    }

    #[test]
    fn every_sensor_id_is_valid_for_the_spec() {
        for field in FIELDS.iter() {
            telemetry_spec::SensorId::new(field.sensor_id).unwrap();
        }
    }
}
