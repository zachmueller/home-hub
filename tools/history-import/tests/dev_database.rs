//! The import against the dev database: `make test-import` (needs Docker).
//!
//! It imports the sunny fixture under a device ID of its own, so it can't
//! mix with real imported history, checks what arrived, and deletes it.
//!
//! Its `series` rows are kept for the next run. Deleting a series row makes
//! Postgres check every chunk for readings that still refer to it, which
//! takes minutes once the archive is imported and compressed.
//!
//! Every query is bounded to the fixture's day. With the archive imported
//! and compressed, a query that picks rows by joining to `series` without a
//! time bound decompresses every chunk.

use std::path::Path;
use std::process::Command;

use sigen_core::fields::FIELDS;

const DEVICE: &str = "history_import_test";

fn env(name: &str) -> String {
    std::env::var(name)
        .unwrap_or_else(|_| panic!("{name} isn't set: run this with `make test-import`"))
}

fn import(before: &str) -> String {
    let fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../sigen-archive/tests/fixtures/sunny");
    let out = Command::new(env!("CARGO_BIN_EXE_history-import"))
        .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
        .args([
            "--before",
            before,
            "--from",
            "2026-10-17",
            "--device-id",
            DEVICE,
            "--archive",
        ])
        .arg(&fixture)
        .output()
        .unwrap();
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(
        out.status.success(),
        "{stdout}{}",
        String::from_utf8_lossy(&out.stderr)
    );
    stdout
}

/// The `inserted` and `duplicates` columns of the day's line.
fn counts(stdout: &str) -> (u64, u64) {
    let line = stdout.lines().find(|l| l.starts_with("20261017")).unwrap();
    let cols: Vec<&str> = line.split_whitespace().collect();
    (cols[3].parse().unwrap(), cols[4].parse().unwrap())
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "needs the dev stack: make test-import"]
async fn the_fixture_imports_once_and_only_before_the_cutover() {
    let (owner, connection) = tokio_postgres::Config::new()
        .host(env("PG_HOST"))
        .port(env("PG_PORT").parse().unwrap())
        .dbname(env("PG_DATABASE"))
        .user(env("PG_OWNER_USER"))
        .password(env("PG_OWNER_PASSWORD"))
        .connect(tokio_postgres::NoTls)
        .await
        .unwrap();
    tokio::spawn(connection);
    // By literal series IDs and the fixture's day, so that TimescaleDB only
    // opens the matching batches of compressed chunks. A subquery makes it
    // decompress every chunk, which fails once the archive is imported.
    let clean = || async {
        let ids: Vec<String> = owner
            .query(
                "SELECT series_id FROM series WHERE device_id = $1",
                &[&DEVICE],
            )
            .await
            .unwrap()
            .iter()
            .map(|row| row.get::<_, i32>(0).to_string())
            .collect();
        if ids.is_empty() {
            return;
        }
        // The series rows stay: see the module docs.
        let ids = ids.join(", ");
        owner
            .batch_execute(&format!(
                "DELETE FROM sensor_readings WHERE series_id IN ({ids})
                   AND time >= '2026-10-17' AND time < '2026-10-18';
                 DELETE FROM sensor_text WHERE series_id IN ({ids})
                   AND time >= '2026-10-17' AND time < '2026-10-18';"
            ))
            .await
            .unwrap();
    };
    clean().await;

    // The fixture runs from 23:00 to 23:06 UTC. Cut it at 23:03.
    let (inserted, duplicates) = counts(&import("2026-10-17T23:03:00Z"));
    assert!(inserted > 2000, "{inserted} rows");
    assert_eq!(duplicates, 0);

    let row = owner
        .query_one(
            "SELECT count(*), max(r.time) < '2026-10-17T23:03:00Z', min(r.time) >= '2026-10-17T23:00:00Z'
             FROM sensor_readings r JOIN series s USING (series_id)
             WHERE s.device_id = $1 AND r.time >= '2026-10-17' AND r.time < '2026-10-18'",
            &[&DEVICE],
        )
        .await
        .unwrap();
    let texts: i64 = owner
        .query_one(
            "SELECT count(*) FROM sensor_text t JOIN series s USING (series_id)
             WHERE s.device_id = $1 AND t.time >= '2026-10-17' AND t.time < '2026-10-18'",
            &[&DEVICE],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(row.get::<_, i64>(0) + texts, inserted as i64);
    assert!(row.get::<_, bool>(1), "a row at or after the cutover");
    assert!(row.get::<_, bool>(2));

    // Every field the fixture has became a legacy series, with labels for
    // the enums.
    let series = owner
        .query(
            "SELECT sensor_id, kind, source, value_labels::text FROM series WHERE device_id = $1",
            &[&DEVICE],
        )
        .await
        .unwrap();
    assert!(series.len() >= 50, "{} series", series.len());
    for s in &series {
        assert_eq!(s.get::<_, &str>(2), "legacy");
        let sensor: &str = s.get(0);
        let field = FIELDS.iter().find(|f| f.sensor_id == sensor).unwrap();
        assert_eq!(
            s.get::<_, Option<&str>>(3).is_some(),
            !field.value_labels.is_empty(),
            "{sensor}"
        );
    }
    let serial: String = owner
        .query_one(
            "SELECT t.value FROM sensor_text t JOIN series s USING (series_id)
             WHERE s.device_id = $1 AND s.sensor_id = 'serial_number'
               AND t.time >= '2026-10-17' AND t.time < '2026-10-18'",
            &[&DEVICE],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(serial, "TEST0000000001");

    // The aggregates were refreshed over the day.
    let in_1m: i64 = owner
        .query_one(
            "SELECT coalesce(sum(m.count), 0)::bigint FROM readings_1m m JOIN series s USING (series_id)
             WHERE s.device_id = $1 AND m.bucket >= '2026-10-17' AND m.bucket < '2026-10-18'",
            &[&DEVICE],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(in_1m, row.get::<_, i64>(0));

    // Again: nothing new.
    let (inserted_again, duplicates) = counts(&import("2026-10-17T23:03:00Z"));
    assert_eq!((inserted_again, duplicates), (0, inserted));

    clean().await;
    // One at a time: several statements in one query run as a
    // transaction, which a refresh refuses.
    for view in ["readings_1m", "readings_1h"] {
        owner
            .batch_execute(&format!(
                "CALL refresh_continuous_aggregate('{view}', '2026-10-17', '2026-10-18')"
            ))
            .await
            .unwrap();
    }
}
