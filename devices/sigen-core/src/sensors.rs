//! Every `sensor_id` the firmware publishes: the register fields of the
//! rename table, and the values that come from the firmware itself (its
//! health, version and OTA state).
//!
//! Each has a one-byte [`SensorIndex`], which is how the ring buffer stores
//! it.
//!
//! Note: *Static* and *Resilience* ("Device health").

use telemetry_spec::SensorId;

use crate::fields::{FIELDS, Map};

/// A value that comes from the firmware, not from a register.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Extra {
    /// The median Modbus tick latency over the last 60s, over ticks that
    /// returned data only.
    ModbusLatencyP50Ms,
    /// The 95th percentile of the same.
    ModbusLatencyP95Ms,
    /// Sample ticks in the last 60s that got no data.
    ModbusDeadTicks,
    /// Unexpected Modbus reconnects in the last 60s.
    ModbusReconnects,
    /// Scheduled (hourly) connection recycles in the last 60s.
    ModbusRecycles,
    /// Times rediscovery adopted a new address in the last 60s.
    ModbusRediscoveries,
    /// Messages waiting in the ring buffer.
    BufferSamples,
    /// Messages the ring buffer overwrote in the last 60s.
    BufferSamplesDropped,
    /// Seconds since boot.
    UptimeS,
    /// Free heap, in bytes.
    FreeHeapBytes,
    /// Why the board last reset. Text, once per boot.
    ResetReason,
    /// The firmware's own version. Text.
    FirmwareVersion,
    /// `ok`, `pending_verify` or `rolled_back`. Text.
    OtaState,
    /// The Modbus address being polled. Text.
    ModbusHost,
}

impl Extra {
    /// All of them, in index order.
    pub const ALL: [Self; 14] = [
        Self::ModbusLatencyP50Ms,
        Self::ModbusLatencyP95Ms,
        Self::ModbusDeadTicks,
        Self::ModbusReconnects,
        Self::ModbusRecycles,
        Self::ModbusRediscoveries,
        Self::BufferSamples,
        Self::BufferSamplesDropped,
        Self::UptimeS,
        Self::FreeHeapBytes,
        Self::ResetReason,
        Self::FirmwareVersion,
        Self::OtaState,
        Self::ModbusHost,
    ];

    /// Its published name.
    pub fn sensor_id(self) -> &'static str {
        match self {
            Self::ModbusLatencyP50Ms => "modbus_latency_p50_ms",
            Self::ModbusLatencyP95Ms => "modbus_latency_p95_ms",
            Self::ModbusDeadTicks => "modbus_dead_ticks",
            Self::ModbusReconnects => "modbus_reconnects",
            Self::ModbusRecycles => "modbus_recycles",
            Self::ModbusRediscoveries => "modbus_rediscoveries",
            Self::BufferSamples => "buffer_samples",
            Self::BufferSamplesDropped => "buffer_samples_dropped",
            Self::UptimeS => "uptime_s",
            Self::FreeHeapBytes => "free_heap_bytes",
            Self::ResetReason => "reset_reason",
            Self::FirmwareVersion => "firmware_version",
            Self::OtaState => "ota_state",
            Self::ModbusHost => "modbus_host",
        }
    }

    /// Which payload map it goes in.
    pub fn map(self) -> Map {
        match self {
            Self::ResetReason | Self::FirmwareVersion | Self::OtaState | Self::ModbusHost => {
                Map::States
            }
            _ => Map::Readings,
        }
    }

    /// Its index.
    pub fn index(self) -> SensorIndex {
        let position = Self::ALL.iter().position(|e| *e == self).unwrap();
        SensorIndex((FIELDS.len() + position) as u8)
    }
}

/// A published sensor, as one byte: the rename table's fields first, then
/// the [`Extra`]s.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SensorIndex(pub u8);

/// How many sensors there are.
pub const COUNT: usize = FIELDS.len() + Extra::ALL.len();

const _: () = assert!(COUNT <= 256, "a SensorIndex is one byte");

impl SensorIndex {
    /// The index of the rename table's field `index`.
    pub fn field(index: usize) -> Self {
        assert!(index < FIELDS.len());
        Self(index as u8)
    }

    /// Whether this is a known sensor.
    pub fn is_valid(self) -> bool {
        usize::from(self.0) < COUNT
    }

    /// Its published name.
    pub fn name(self) -> &'static str {
        let index = usize::from(self.0);
        match FIELDS.get(index) {
            Some(field) => field.sensor_id,
            None => Extra::ALL[index - FIELDS.len()].sensor_id(),
        }
    }

    /// Its published name, as a `SensorId`.
    pub fn sensor_id(self) -> SensorId {
        SensorId::new(self.name()).expect("every sensor name is checked by a test")
    }

    /// Which payload map it goes in.
    pub fn map(self) -> Map {
        let index = usize::from(self.0);
        match FIELDS.get(index) {
            Some(field) => field.map,
            None => Extra::ALL[index - FIELDS.len()].map(),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    #[test]
    fn every_sensor_has_a_unique_valid_name() {
        let mut names = BTreeSet::new();
        for index in 0..COUNT {
            let sensor = SensorIndex(index as u8);
            assert!(sensor.is_valid());
            sensor.sensor_id();
            assert!(names.insert(sensor.name()), "{} twice", sensor.name());
        }
        assert!(!SensorIndex(COUNT as u8).is_valid());
    }

    #[test]
    fn extras_follow_the_fields() {
        assert_eq!(Extra::ModbusLatencyP50Ms.index().0 as usize, FIELDS.len());
        assert_eq!(Extra::ModbusHost.index().name(), "modbus_host");
        assert_eq!(Extra::ModbusHost.index().map(), Map::States);
        assert_eq!(Extra::UptimeS.index().map(), Map::Readings);
    }

    #[test]
    fn every_inverter_sensor_the_router_routes_is_published() {
        let config: toml::Table = include_str!("../../../deploy/router.toml").parse().unwrap();
        let mut routed = 0;
        for route in config["route"].as_array().unwrap() {
            if route["device"].as_str() != Some(crate::DEVICE_ID) {
                continue;
            }
            for sensor in route["sensors"].as_array().unwrap() {
                let name = sensor.as_str().unwrap();
                let index = (0..COUNT)
                    .map(|i| SensorIndex(i as u8))
                    .find(|s| s.name() == name);
                let index = index.unwrap_or_else(|| panic!("{name} is routed but never published"));
                assert_eq!(
                    index.map(),
                    Map::Readings,
                    "{name}: only numbers are routed"
                );
                routed += 1;
            }
        }
        assert_eq!(routed, 4 + 1 + 4 + 12 + 6 + 8);
    }

    #[test]
    fn the_health_names_match_the_routers_config() {
        // deploy/router.toml routes these eight to Home Assistant.
        let routed = [
            "modbus_latency_p50_ms",
            "modbus_latency_p95_ms",
            "modbus_dead_ticks",
            "modbus_reconnects",
            "buffer_samples",
            "buffer_samples_dropped",
            "uptime_s",
            "free_heap_bytes",
        ];
        let config = include_str!("../../../deploy/router.toml");
        for name in routed {
            assert!(
                Extra::ALL.iter().any(|e| e.sensor_id() == name),
                "{name} isn't published"
            );
            assert!(
                config.contains(&format!("\"{name}\"")),
                "{name} isn't routed"
            );
        }
    }
}
