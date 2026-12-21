//! The router's own health metrics, published as device `hub`.
//!
//! Spec: router note, *Database health metrics*.

use telemetry_spec::{Payload, SensorId, Timestamp};

use crate::db::DbStats;
use crate::state::{Counters, Shared, lock};

/// Builds the payload for `telemetry/hub/state`.
///
/// The counters are totals since the last call, so they can be summed over
/// any time range. Reading them here resets them.
///
/// `stats` is `None` while the database is unreachable. The size metrics are
/// then left out, but the counters are still published, so the alert on
/// dropped rows still fires.
pub fn payload(ts: Timestamp, shared: &Shared, stats: Option<&DbStats>) -> Payload {
    let mut payload = Payload::new(ts);
    let mut set = |id: &str, value: f64| {
        let id = SensorId::new(id).expect("the metric names are valid sensor IDs");
        payload.readings.insert(id, value);
    };

    if let Some(stats) = stats {
        for (id, value) in [
            ("db_open_chunk_bytes", stats.open_chunk_bytes),
            ("db_total_bytes", stats.total_bytes),
            ("db_compression_ratio", stats.compression_ratio),
            ("db_rows_per_day", stats.rows_per_day),
        ] {
            if let Some(value) = value.filter(|value| value.is_finite()) {
                set(id, value);
            }
        }
    }

    let counters = &shared.counters;
    let (dropped, waiting) = {
        let mut buffer = lock(&shared.buffer);
        (buffer.take_dropped(), buffer.len())
    };
    set(
        "db_duplicates_dropped",
        Counters::take(&counters.duplicates_dropped) as f64,
    );
    set("buffer_rows_dropped", dropped as f64);
    set(
        "messages_rejected",
        Counters::take(&counters.messages_rejected) as f64,
    );
    // Not in the note's table: the count behind the future-timestamp flag,
    // and how many rows are waiting for the database right now.
    set(
        "messages_future_ts",
        Counters::take(&counters.messages_future_ts) as f64,
    );
    set("buffer_rows", waiting as f64);
    payload
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::buffer::ReadingRow;
    use crate::series::Kind;
    use telemetry_spec::DeviceId;

    fn ts() -> Timestamp {
        "2026-12-19T01:40:00.000Z".parse().unwrap()
    }

    fn names(payload: &Payload) -> Vec<&str> {
        payload.readings.keys().map(SensorId::as_str).collect()
    }

    #[test]
    fn publishes_every_metric_in_the_notes_table() {
        let shared = Shared::new(1_000_000, 100);
        let stats = DbStats {
            open_chunk_bytes: Some(1.0e8),
            total_bytes: Some(5.0e9),
            compression_ratio: Some(21.5),
            rows_per_day: Some(1.2e6),
        };
        let payload = payload(ts(), &shared, Some(&stats));
        assert_eq!(
            names(&payload),
            [
                "buffer_rows",
                "buffer_rows_dropped",
                "db_compression_ratio",
                "db_duplicates_dropped",
                "db_open_chunk_bytes",
                "db_rows_per_day",
                "db_total_bytes",
                "messages_future_ts",
                "messages_rejected",
            ]
        );
        assert_eq!(payload.readings["db_open_chunk_bytes"], 1.0e8);
        assert_eq!(payload.readings["db_compression_ratio"], 21.5);
        assert_eq!(payload.ts, ts());
        assert!(payload.to_json().is_ok());
    }

    #[test]
    fn the_counters_are_still_published_while_the_database_is_down() {
        let shared = Shared::new(1_000_000, 100);
        let payload = payload(ts(), &shared, None);
        assert_eq!(
            names(&payload),
            [
                "buffer_rows",
                "buffer_rows_dropped",
                "db_duplicates_dropped",
                "messages_future_ts",
                "messages_rejected",
            ]
        );
    }

    #[test]
    fn a_figure_that_does_not_exist_yet_is_left_out() {
        // Nothing has been compressed on a new database.
        let shared = Shared::new(1_000_000, 100);
        let stats = DbStats {
            total_bytes: Some(1.0),
            ..DbStats::default()
        };
        let payload = payload(ts(), &shared, Some(&stats));
        assert!(payload.readings.contains_key("db_total_bytes"));
        assert!(!payload.readings.contains_key("db_compression_ratio"));
        assert!(!payload.readings.contains_key("db_open_chunk_bytes"));
    }

    #[test]
    fn counters_are_totals_since_the_last_publish() {
        // A buffer with room for 8 rows, in chunks of 2.
        let shared = Shared::new(8 * 24, 2);
        Counters::add(&shared.counters.duplicates_dropped, 3);
        Counters::add(&shared.counters.messages_rejected, 5);
        Counters::add(&shared.counters.messages_future_ts, 1);
        {
            let series = lock(&shared.registry)
                .resolve(
                    &DeviceId::new("sigen_inverter").unwrap(),
                    &SensorId::new("pv_power_w").unwrap(),
                    Kind::Numeric,
                )
                .unwrap();
            let mut buffer = lock(&shared.buffer);
            for time_ms in 0..10 {
                buffer.push_reading(ReadingRow {
                    time_ms,
                    series: series.clone(),
                    value: 1.0,
                });
            }
        }

        let first = payload(ts(), &shared, None);
        assert_eq!(first.readings["db_duplicates_dropped"], 3.0);
        assert_eq!(first.readings["messages_rejected"], 5.0);
        assert_eq!(first.readings["messages_future_ts"], 1.0);
        assert_eq!(first.readings["buffer_rows_dropped"], 2.0);
        assert_eq!(first.readings["buffer_rows"], 8.0);

        // Nothing new since: the counters are back to zero, and the gauge
        // still shows what's waiting.
        let second = payload(ts(), &shared, None);
        assert_eq!(second.readings["db_duplicates_dropped"], 0.0);
        assert_eq!(second.readings["messages_rejected"], 0.0);
        assert_eq!(second.readings["messages_future_ts"], 0.0);
        assert_eq!(second.readings["buffer_rows_dropped"], 0.0);
        assert_eq!(second.readings["buffer_rows"], 8.0);
    }
}
