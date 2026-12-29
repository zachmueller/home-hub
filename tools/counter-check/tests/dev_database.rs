//! `counter-check` against the dev database: `make test-counter-check`
//! (needs Docker).
//!
//! It writes a few counter readings under a device ID of its own, runs the
//! binary against them as `analyst`, and deletes them. Its `series` rows are
//! kept for the next run, as `history-import`'s test does.

use std::process::{Command, Output};

use counter_check::{counters, format_utc};
use tokio_postgres::NoTls;

const DEVICE: &str = "counter_check_test";

fn env(name: &str) -> String {
    std::env::var(name)
        .unwrap_or_else(|_| panic!("{name} isn't set: run this with `make test-counter-check`"))
}

/// `decode.py --last`'s output for a record at `time_s` with these values
/// (kWh), in `counters()`'s order.
fn last_output(time_s: i64, kwh: &[f64; 6]) -> String {
    let when = format_utc(time_s as f64).replace('T', " ").replace('Z', "");
    let mut text = format!("latest record  {when}  (5s ago, tick latency 40 ms)\n\n");
    for (field, value) in counters().iter().zip(kwh) {
        text.push_str(&format!(
            "  {:<44}{:>22} kWh\n",
            field.register().key,
            value
        ));
    }
    text
}

fn run(old: &str, extra_env: &[(&str, &str)]) -> (Output, String) {
    let path = std::env::temp_dir().join(format!("counter-check-{}.txt", std::process::id()));
    std::fs::write(&path, old).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_counter-check"));
    command
        .args(["--device-id", DEVICE, "--old"])
        .arg(&path)
        .env_remove("PG_CA_FILE");
    for (name, value) in extra_env {
        command.env(name, value);
    }
    let out = command.output().unwrap();
    std::fs::remove_file(&path).unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    (out, text)
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "needs the dev stack: make test-counter-check"]
async fn checks_the_first_readings_after_the_old_record() {
    let (owner, connection) = tokio_postgres::Config::new()
        .host(env("PG_HOST"))
        .port(env("PG_PORT").parse().unwrap())
        .dbname(env("PG_DATABASE"))
        .user(env("PG_OWNER_USER"))
        .password(env("PG_OWNER_PASSWORD"))
        .connect(NoTls)
        .await
        .unwrap();
    tokio::spawn(connection);

    // Two hours ago, to the second, so it's in the open chunk.
    let now_s = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let old_s = now_s - 7200;
    let window = "time BETWEEN to_timestamp($2::float8) - interval '1 day' \
                  AND to_timestamp($2::float8) + interval '1 day'";
    let clear = format!(
        "DELETE FROM sensor_readings WHERE {window} \
         AND series_id IN (SELECT series_id FROM series WHERE device_id = $1)"
    );
    owner
        .execute(&clear, &[&DEVICE, &(old_s as f64)])
        .await
        .unwrap();

    // pv, load, battery charge, battery discharge, grid import, grid export.
    let old_kwh = [7299.17, 4216.82, 956.08, 908.59, 1752.46, 4787.3];
    // Over the 5 minutes: 0.6kWh of PV, 0.2 to the house, 0.1 into the
    // battery and 0.3 exported.
    let rise_wh = [600.0, 200.0, 100.0, 0.0, 0.0, 300.0];
    for (i, field) in counters().iter().enumerate() {
        owner
            .execute(
                "INSERT INTO series (device_id, sensor_id, unit, source) \
                 VALUES ($1, $2, 'Wh', 'live') ON CONFLICT DO NOTHING",
                &[&DEVICE, &field.sensor_id],
            )
            .await
            .unwrap();
        let old_wh = old_kwh[i] * 1000.0;
        // One before the old record and one within its second (decode.py
        // cuts its time to the second, so that's the record itself, as an
        // import would store it), which must both be ignored, and two
        // after it, of which only the first is checked.
        for (offset_s, value) in [
            (-60.0, 1.0),
            (0.6, 3.0),
            (300.0, old_wh + rise_wh[i]),
            (360.0, 2.0),
        ] {
            owner
                .execute(
                    "INSERT INTO sensor_readings (time, series_id, value) \
                     SELECT to_timestamp($3::float8), series_id, $4 FROM series \
                     WHERE device_id = $1 AND sensor_id = $2",
                    &[
                        &DEVICE,
                        &field.sensor_id,
                        &(old_s as f64 + offset_s),
                        &value,
                    ],
                )
                .await
                .unwrap();
        }
    }

    // The old logger's last values, carried on.
    let (out, text) = run(&last_output(old_s, &old_kwh), &[]);
    assert_eq!(out.status.code(), Some(0), "{text}");
    assert!(text.contains("PASS"), "{text}");
    assert!(text.contains("+600"), "{text}");
    assert!(text.contains("5m 00s"), "{text}");

    // An old load counter above the new one: a drop, and a broken balance.
    let mut higher = old_kwh;
    higher[1] += 1.0;
    let (out, text) = run(&last_output(old_s, &higher), &[]);
    assert_eq!(out.status.code(), Some(1), "{text}");
    assert!(
        text.contains("DROPPED") && text.contains("BROKEN"),
        "{text}"
    );

    // No readings after a later old record.
    let (out, text) = run(&last_output(now_s - 60, &old_kwh), &[]);
    assert_eq!(out.status.code(), Some(1), "{text}");
    assert!(
        text.contains("No readings from counter_check_test"),
        "{text}"
    );

    // An old record in the future: decode.py ran without TZ=UTC.
    let (out, text) = run(&last_output(now_s + 13 * 3600, &old_kwh), &[]);
    assert_eq!(out.status.code(), Some(2), "{text}");
    assert!(text.contains("TZ=UTC"), "{text}");

    // Another machine's database without PG_CA_FILE is refused before any
    // connection is made (a documentation address, never reached).
    let (out, text) = run(&last_output(old_s, &old_kwh), &[("PG_HOST", "192.0.2.1")]);
    assert_eq!(out.status.code(), Some(2), "{text}");
    assert!(text.contains("verified TLS"), "{text}");

    owner
        .execute(&clear, &[&DEVICE, &(old_s as f64)])
        .await
        .unwrap();
}
