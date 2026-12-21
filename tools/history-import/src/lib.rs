//! Which rows the history import stores for each archived record.
//!
//! The firmware's own tier rules decide: each record goes through
//! `sigen_core::publish::Publisher` at 0.5Hz, the archive's rate, so the
//! change-detected fields (state, alarm and config) are thinned to their
//! changes plus heartbeats exactly as the firmware would publish them
//! (decision 34), and slow and static fields come out as the firmware's
//! would. The fast and medium fields keep the archive's full 0.5Hz density,
//! as the build plan asks, unless [`Medium::TenSecond`] is chosen.
//!
//! The archive never held the identity block (the old logger read it once,
//! into the manifest), so the manifest's identity is put into the first
//! record with data, and again whenever it changes, as a reconnect would.
//!
//! Field values come from `sigen_core::fields::Field::value`, and their
//! names from the same rename table the firmware uses (`FIELDS`, which
//! `fields.json` is exported from).

use sigen_archive::Record;
use sigen_core::fields::{FIELDS, Tier, Value};
use sigen_core::plan::{SampleRate, block};
use sigen_core::publish::Publisher;

/// One row to store.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    /// The sample time, Unix milliseconds.
    pub time_ms: i64,
    /// Index into [`FIELDS`].
    pub field: usize,
    /// The value, in published units.
    pub value: Value,
}

/// What to store for the medium fields.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Medium {
    /// Every archived value, at 0.5Hz (the build plan).
    #[default]
    Raw,
    /// The 10s mean or last value, as the firmware publishes them.
    TenSecond,
}

/// The rows to store, record by record.
#[derive(Debug)]
pub struct Thinner {
    publisher: Publisher,
    medium: Medium,
    identity: Option<Vec<u8>>,
    identity_due: bool,
}

impl Thinner {
    /// Starts as the firmware does after boot: nothing published yet.
    pub fn new(medium: Medium) -> Self {
        Self {
            publisher: Publisher::new(SampleRate::HalfHz),
            medium,
            identity: None,
            identity_due: false,
        }
    }

    /// The identity block for the records that follow (from their
    /// manifest). A change is stored with the next record that has data.
    pub fn set_identity(&mut self, identity: Option<Vec<u8>>) {
        if identity.is_some() && identity != self.identity {
            self.identity = identity;
            self.identity_due = true;
        }
    }

    /// The rows for one record. Records must come in time order.
    pub fn rows(&mut self, record: &Record) -> Vec<Row> {
        let time_ms = record.ts_ms();
        let mut sample = record.sample();
        let with_identity = self.identity_due && record.has_data();
        if with_identity {
            sample.blocks[block::IDENTITY] = self.identity.as_deref();
            self.identity_due = false;
        }
        let mut rows = Vec::new();
        for (field, value) in self.publisher.sample(&sample, with_identity) {
            let raw = match FIELDS[field].tier {
                Tier::Fast => true,
                Tier::Medium(_) => self.medium == Medium::Raw,
                _ => false,
            };
            if !raw {
                rows.push(Row {
                    time_ms,
                    field,
                    value,
                });
            }
        }
        for (index, field) in FIELDS.iter().enumerate() {
            let raw = match field.tier {
                Tier::Fast => true,
                Tier::Medium(_) => self.medium == Medium::Raw,
                _ => false,
            };
            if !raw {
                continue;
            }
            if let Some(value) = record
                .block(field.register().block)
                .and_then(|bytes| field.value(bytes))
            {
                rows.push(Row {
                    time_ms,
                    field: index,
                    value,
                });
            }
        }
        rows
    }
}

/// Sorts records by time, keeping file order for equal times. The archive
/// is written in order, but a host clock step could put one out of place,
/// and the tier rules need time order.
pub fn sort_records(records: &mut [Record]) {
    records.sort_by(|a, b| a.host_time_s.total_cmp(&b.host_time_s));
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::Path;

    use sigen_archive::Archive;
    use sigen_core::fields::by_sensor_id;

    use super::*;

    fn fixture(name: &str) -> (Vec<Record>, sigen_archive::Manifest) {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../sigen-archive/tests/fixtures")
            .join(name);
        let archive = Archive::open(&dir).unwrap();
        let file = &archive.files()[0];
        let manifest = archive.manifest_for(file).unwrap();
        (file.read_all(&manifest).unwrap(), manifest)
    }

    fn rows_by_sensor(rows: &[Row]) -> BTreeMap<&'static str, Vec<(i64, Value)>> {
        let mut out: BTreeMap<_, Vec<_>> = BTreeMap::new();
        for row in rows {
            out.entry(FIELDS[row.field].sensor_id)
                .or_default()
                .push((row.time_ms, row.value.clone()));
        }
        out
    }

    fn import(name: &str, medium: Medium) -> (Vec<Record>, Vec<Row>) {
        let (mut records, manifest) = fixture(name);
        sort_records(&mut records);
        let mut thinner = Thinner::new(medium);
        thinner.set_identity(manifest.identity.block_bytes());
        let rows = records.iter().flat_map(|r| thinner.rows(r)).collect();
        (records, rows)
    }

    #[test]
    fn fast_and_medium_fields_keep_every_archived_value() {
        let (records, rows) = import("sunny", Medium::Raw);
        let by = rows_by_sensor(&rows);
        let fast_records = records
            .iter()
            .filter(|r| r.block(block::PLANT_LIVE).is_some())
            .count();
        for sensor in [
            "pv_power_w",
            "grid_power_w",
            "pv1_current_a",
            "grid_frequency_hz",
            "pcs_temp_c",
        ] {
            assert_eq!(by[sensor].len(), fast_records, "{sensor}");
        }
        // And they're the decoded values.
        let pv = by_sensor_id("pv_power_w").unwrap();
        let first = records
            .iter()
            .find(|r| r.block(block::PLANT_LIVE).is_some())
            .unwrap();
        assert_eq!(
            by["pv_power_w"][0],
            (
                first.ts_ms(),
                pv.value(first.block(block::PLANT_LIVE).unwrap()).unwrap()
            )
        );
    }

    #[test]
    fn change_detected_fields_are_thinned_as_the_firmware_would() {
        let (records, rows) = import("sunny", Medium::Raw);
        let by = rows_by_sensor(&rows);
        let span_min = (records.last().unwrap().host_time_s - records[0].host_time_s) / 60.0;
        // run_state doesn't change in 6 minutes: the first sample, then a
        // heartbeat in each new minute.
        let run_state = &by["run_state"];
        assert!(
            run_state.len() as f64 <= span_min + 2.0,
            "{} rows",
            run_state.len()
        );
        for pair in run_state.windows(2) {
            assert_ne!(
                pair[0].0 / 60_000,
                pair[1].0 / 60_000,
                "two heartbeats in a minute"
            );
        }
        // Slow counters: once a minute.
        assert!(by["pv_energy_total_wh"].len() as f64 <= span_min + 2.0);
        // Config: read once or twice in 6 minutes, unchanged, so stored once.
        assert_eq!(by["backup_soc_pct"].len(), 1);
    }

    #[test]
    fn the_manifests_identity_is_stored_once() {
        let (_, rows) = import("sunny", Medium::Raw);
        let by = rows_by_sensor(&rows);
        assert_eq!(
            by["serial_number"],
            [(
                by["serial_number"][0].0,
                Value::Text("TEST0000000001".to_owned())
            )]
        );
        assert_eq!(by["model"].len(), 1);
        assert_eq!(by["battery_rated_capacity_wh"].len(), 1);
    }

    #[test]
    fn a_manifest_without_identity_stores_none() {
        let (_, rows) = import("outage", Medium::Raw);
        let by = rows_by_sensor(&rows);
        assert!(!by.contains_key("serial_number"));
        assert!(by.contains_key("pv_power_w"));
    }

    #[test]
    fn ten_second_medium_fields_match_the_firmware() {
        let (_, rows) = import("sunny", Medium::TenSecond);
        let by = rows_by_sensor(&rows);
        // One value per 10s window, stamped with the first sample after
        // it, which at 0.5Hz is up to about 2s into the next window.
        let freq = &by["grid_frequency_hz"];
        for pair in freq.windows(2) {
            assert_eq!(pair[1].0 / 10_000 - pair[0].0 / 10_000, 1, "{pair:?}");
        }
        for (t, _) in freq {
            assert!(t % 10_000 < 2_500, "{t}");
        }
        assert!(freq.len() >= 30, "{} rows", freq.len());
    }

    #[test]
    fn empty_probe_records_store_nothing() {
        let (records, _) = fixture("outage");
        let mut thinner = Thinner::new(Medium::Raw);
        for record in &records {
            let rows = thinner.rows(record);
            if !record.has_data() {
                assert!(rows.is_empty(), "{rows:?}");
            }
        }
    }
}
