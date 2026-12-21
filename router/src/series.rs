//! The in-memory registry of series: one entry per `(device_id, sensor_id)`
//! pair, with its kind and, once known, its `series_id`.
//!
//! Spec: router note, *Series registration*.
//!
//! Message handling never waits for the database. A pair seen for the first
//! time gets an entry straight away, with its kind taken from the map the
//! value arrived in, and rows are buffered against that entry. The database
//! side fills in the `series_id` later, when it registers the pair.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicI32, Ordering};

use telemetry_spec::{DeviceId, SensorId};

/// Whether a series holds numbers or strings: `series.kind`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// From the payload's `readings` map. Stored in `sensor_readings`.
    Numeric,
    /// From the payload's `states` map. Stored in `sensor_text`.
    Text,
}

impl Kind {
    /// The value stored in the `series.kind` column.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Numeric => "numeric",
            Self::Text => "text",
        }
    }

    /// Reads a `series.kind` value.
    pub fn from_db(text: &str) -> Option<Self> {
        match text {
            "numeric" => Some(Self::Numeric),
            "text" => Some(Self::Text),
            _ => None,
        }
    }
}

/// What's known about an entry's `series_id`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SeriesId {
    /// Not registered in the database yet.
    Unresolved,
    /// Registered, with this ID.
    Resolved(i32),
    /// The database has this pair with the other kind, so rows held against
    /// this entry can't be stored.
    Mismatch,
}

const UNRESOLVED: i32 = 0;
const MISMATCH: i32 = -1;

/// One `(device_id, sensor_id)` pair. Buffered rows point at it, so its
/// `series_id` can be filled in after they were buffered.
#[derive(Debug)]
pub struct SeriesEntry {
    /// The device.
    pub device_id: DeviceId,
    /// The sensor.
    pub sensor_id: SensorId,
    /// Numbers or strings.
    pub kind: Kind,
    // Identity columns start at 1, so 0 and -1 are free to mean "not yet"
    // and "can't be".
    id: AtomicI32,
}

impl SeriesEntry {
    fn new(device_id: DeviceId, sensor_id: SensorId, kind: Kind, id: i32) -> Arc<Self> {
        Arc::new(Self {
            device_id,
            sensor_id,
            kind,
            id: AtomicI32::new(id),
        })
    }

    /// The entry's `series_id`, if it has one.
    pub fn series_id(&self) -> SeriesId {
        match self.id.load(Ordering::Relaxed) {
            UNRESOLVED => SeriesId::Unresolved,
            MISMATCH => SeriesId::Mismatch,
            id => SeriesId::Resolved(id),
        }
    }

    /// Records the ID the database gave this pair.
    pub fn set_series_id(&self, id: i32) {
        self.id.store(id, Ordering::Relaxed);
    }

    /// Forgets the ID, so the pair is registered again at the next flush.
    /// For when the database no longer has the row the ID pointed at.
    pub fn forget_series_id(&self) {
        self.id.store(UNRESOLVED, Ordering::Relaxed);
    }

    fn mark_mismatch(&self) {
        self.id.store(MISMATCH, Ordering::Relaxed);
    }
}

/// A value arrived in the wrong map for its series.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KindMismatch {
    /// The kind the series is registered with.
    pub registered: Kind,
}

/// Every series seen so far.
#[derive(Debug, Default)]
pub struct Registry {
    devices: HashMap<DeviceId, HashMap<SensorId, Arc<SeriesEntry>>>,
}

impl Registry {
    /// Finds the entry for a value that arrived as `kind`, creating it if the
    /// pair is new.
    ///
    /// A `sensor_id` stays in the same map for good, so a value of the other
    /// kind is refused.
    pub fn resolve(
        &mut self,
        device_id: &DeviceId,
        sensor_id: &SensorId,
        kind: Kind,
    ) -> Result<Arc<SeriesEntry>, KindMismatch> {
        if let Some(entry) = self
            .devices
            .get(device_id)
            .and_then(|sensors| sensors.get(sensor_id))
        {
            return if entry.kind == kind {
                Ok(Arc::clone(entry))
            } else {
                Err(KindMismatch {
                    registered: entry.kind,
                })
            };
        }
        let entry = SeriesEntry::new(device_id.clone(), sensor_id.clone(), kind, UNRESOLVED);
        self.devices
            .entry(device_id.clone())
            .or_default()
            .insert(sensor_id.clone(), Arc::clone(&entry));
        Ok(entry)
    }

    /// Records a series as the database has it.
    ///
    /// The database wins. If the registry already holds the pair with the
    /// other kind (it was first seen while the database was unreachable),
    /// that entry is marked as a mismatch, so its buffered rows are dropped,
    /// and it's replaced. Returns `false` in that case.
    pub fn load(
        &mut self,
        device_id: DeviceId,
        sensor_id: SensorId,
        kind: Kind,
        series_id: i32,
    ) -> bool {
        let sensors = self.devices.entry(device_id.clone()).or_default();
        if let Some(existing) = sensors.get(&sensor_id) {
            if existing.kind == kind {
                existing.set_series_id(series_id);
                return true;
            }
            existing.mark_mismatch();
        }
        let agreed = !sensors.contains_key(&sensor_id);
        sensors.insert(
            sensor_id.clone(),
            SeriesEntry::new(device_id, sensor_id, kind, series_id),
        );
        agreed
    }

    /// How many series are known.
    pub fn len(&self) -> usize {
        self.devices.values().map(HashMap::len).sum()
    }

    /// Whether no series are known.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device() -> DeviceId {
        DeviceId::new("sigen_inverter").unwrap()
    }

    fn sensor(id: &str) -> SensorId {
        SensorId::new(id).unwrap()
    }

    #[test]
    fn a_new_pair_gets_an_unresolved_entry_with_the_kind_it_arrived_as() {
        let mut registry = Registry::default();
        let entry = registry
            .resolve(&device(), &sensor("pv_power_w"), Kind::Numeric)
            .unwrap();
        assert_eq!(entry.kind, Kind::Numeric);
        assert_eq!(entry.series_id(), SeriesId::Unresolved);
        assert_eq!(registry.len(), 1);
    }

    #[test]
    fn the_same_pair_resolves_to_the_same_entry() {
        let mut registry = Registry::default();
        let first = registry
            .resolve(&device(), &sensor("pv_power_w"), Kind::Numeric)
            .unwrap();
        let second = registry
            .resolve(&device(), &sensor("pv_power_w"), Kind::Numeric)
            .unwrap();
        assert!(Arc::ptr_eq(&first, &second));

        // An ID set later is seen through every handle, including ones held
        // by buffered rows.
        second.set_series_id(7);
        assert_eq!(first.series_id(), SeriesId::Resolved(7));
    }

    #[test]
    fn a_value_in_the_wrong_map_is_refused() {
        let mut registry = Registry::default();
        registry
            .resolve(&device(), &sensor("pv_power_w"), Kind::Numeric)
            .unwrap();
        assert_eq!(
            registry
                .resolve(&device(), &sensor("pv_power_w"), Kind::Text)
                .unwrap_err(),
            KindMismatch {
                registered: Kind::Numeric
            }
        );
        // The same sensor name on another device is a different series.
        let other = DeviceId::new("hp_living_room").unwrap();
        assert!(
            registry
                .resolve(&other, &sensor("pv_power_w"), Kind::Text)
                .is_ok()
        );
    }

    #[test]
    fn loading_from_the_database_fills_in_ids() {
        let mut registry = Registry::default();
        assert!(registry.load(device(), sensor("pv_power_w"), Kind::Numeric, 3));
        let entry = registry
            .resolve(&device(), &sensor("pv_power_w"), Kind::Numeric)
            .unwrap();
        assert_eq!(entry.series_id(), SeriesId::Resolved(3));

        // A pair first seen before the load keeps its entry and gains the ID.
        let early = registry
            .resolve(&device(), &sensor("grid_power_w"), Kind::Numeric)
            .unwrap();
        assert!(registry.load(device(), sensor("grid_power_w"), Kind::Numeric, 4));
        assert_eq!(early.series_id(), SeriesId::Resolved(4));
    }

    #[test]
    fn the_database_wins_a_kind_disagreement() {
        let mut registry = Registry::default();
        // Seen as text while the database was down…
        let early = registry
            .resolve(&device(), &sensor("run_state"), Kind::Text)
            .unwrap();
        // …but the database has it as numeric.
        assert!(!registry.load(device(), sensor("run_state"), Kind::Numeric, 9));

        // Rows buffered against the old entry can't be stored.
        assert_eq!(early.series_id(), SeriesId::Mismatch);
        // New values are judged against the database's kind.
        let entry = registry
            .resolve(&device(), &sensor("run_state"), Kind::Numeric)
            .unwrap();
        assert_eq!(entry.series_id(), SeriesId::Resolved(9));
        assert!(
            registry
                .resolve(&device(), &sensor("run_state"), Kind::Text)
                .is_err()
        );
        assert_eq!(registry.len(), 1);
    }

    #[test]
    fn kinds_round_trip_through_the_column_values() {
        for kind in [Kind::Numeric, Kind::Text] {
            assert_eq!(Kind::from_db(kind.as_str()), Some(kind));
        }
        assert_eq!(Kind::from_db("other"), None);
    }
}
