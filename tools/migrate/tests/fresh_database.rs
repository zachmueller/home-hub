//! Runs every migration on a brand new TimescaleDB container, then checks the
//! result against the store note: the policies, the chunk intervals, and what
//! the `router` and `analyst` roles can and can't do.
//!
//! Needs Docker, so it's ignored by default. Run it with `make test-db`.

use std::process::Command;
use std::time::{Duration, Instant};

use migrate::{MANAGED_ROLES, MIGRATIONS, Migration, apply, connect, migrate, set_role_password};
use tokio_postgres::Client;
use tokio_postgres::error::SqlState;

const DATABASE: &str = "telemetry";
const OWNER: &str = "postgres";

/// A throwaway TimescaleDB container, removed when dropped.
struct Container {
    id: String,
    port: u16,
}

impl Container {
    fn start(owner_password: &str) -> Self {
        let image = image_from_compose();
        let id = docker(&[
            "run",
            "--detach",
            "--rm",
            "--env",
            &format!("POSTGRES_PASSWORD={owner_password}"),
            "--env",
            &format!("POSTGRES_DB={DATABASE}"),
            // Loopback only, on a port Docker picks.
            "--publish",
            "127.0.0.1::5432",
            &image,
        ]);
        let mapping = docker(&["port", &id, "5432/tcp"]);
        let port = mapping
            .lines()
            .next()
            .and_then(|line| line.rsplit(':').next())
            .and_then(|port| port.parse().ok())
            .unwrap_or_else(|| panic!("can't read the port from {mapping:?}"));
        Self { id, port }
    }
}

impl Drop for Container {
    fn drop(&mut self) {
        let _ = Command::new("docker")
            .args(["rm", "--force", "--volumes", &self.id])
            .output();
    }
}

fn docker(args: &[&str]) -> String {
    let output = Command::new("docker")
        .args(args)
        .output()
        .expect("running docker: is it installed?");
    assert!(
        output.status.success(),
        "docker {} failed: {}",
        args.first().unwrap_or(&""),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

/// The TimescaleDB image the dev stack uses, so the test and the stack can't
/// drift apart.
fn image_from_compose() -> String {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../dev/compose.yaml");
    std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .filter_map(|line| line.trim().strip_prefix("image: "))
        .find(|image| image.starts_with("timescale/timescaledb:"))
        .expect("dev/compose.yaml names a timescale/timescaledb image")
        .to_owned()
}

/// A password that's different on every run, without a dependency.
fn throwaway_password(label: &str) -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    format!("{label}-{}-{nanos}", std::process::id())
}

async fn connect_as(port: u16, user: &str, password: &str) -> anyhow::Result<Client> {
    connect("127.0.0.1", port, DATABASE, user, password).await
}

/// The image runs a setup pass before the real server starts, so keep trying
/// until it accepts a login.
async fn wait_for_owner(port: u16, password: &str) -> Client {
    let deadline = Instant::now() + Duration::from_secs(90);
    loop {
        match connect_as(port, OWNER, password).await {
            Ok(client) => return client,
            Err(error) if Instant::now() > deadline => {
                panic!("the database never came up: {error:#}")
            }
            Err(_) => tokio::time::sleep(Duration::from_millis(500)).await,
        }
    }
}

/// The SQLSTATE of a statement that's expected to fail.
async fn sqlstate(client: &Client, sql: &str) -> SqlState {
    match client.batch_execute(sql).await {
        Ok(()) => panic!("expected this to fail, but it worked: {sql}"),
        Err(error) => error
            .code()
            .unwrap_or_else(|| panic!("no SQLSTATE for {sql}: {error}"))
            .clone(),
    }
}

async fn count(client: &Client, sql: &str) -> i64 {
    client.query_one(sql, &[]).await.unwrap().get(0)
}

#[tokio::test]
#[ignore = "needs Docker: run with `make test-db`"]
async fn migrations_on_a_fresh_container() {
    let owner_password = throwaway_password("owner");
    let router_password = throwaway_password("router");
    let analyst_password = throwaway_password("analyst");

    let container = Container::start(&owner_password);
    let mut owner = wait_for_owner(container.port, &owner_password).await;

    // --- Every migration applies, and a second run does nothing -------------
    let first = migrate(&mut owner).await.unwrap();
    let names: Vec<&str> = MIGRATIONS.iter().map(|m| m.name).collect();
    assert_eq!(first.applied, names);
    assert_eq!(first.already_applied, 0);

    let second = migrate(&mut owner).await.unwrap();
    assert!(second.applied.is_empty(), "a second run must be a no-op");
    assert_eq!(second.already_applied, MIGRATIONS.len());
    assert_eq!(
        count(&owner, "SELECT count(*) FROM schema_migrations").await,
        MIGRATIONS.len() as i64
    );

    check_schema(&owner).await;
    check_policies(&owner).await;
    check_roles_cannot_log_in_without_a_password(container.port).await;

    set_role_password(&owner, "router", &router_password)
        .await
        .unwrap();
    set_role_password(&owner, "analyst", &analyst_password)
        .await
        .unwrap();
    assert!(
        set_role_password(&owner, OWNER, "x").await.is_err(),
        "only the managed roles' passwords can be set"
    );

    check_router(container.port, &router_password).await;
    check_analyst(container.port, &analyst_password, &router_password).await;
    check_tampering_is_caught(&mut owner).await;
}

async fn check_schema(owner: &Client) {
    // Chunk intervals, from the store note.
    let hypertables: Vec<String> = owner
        .query(
            "SELECT hypertable_name::text FROM timescaledb_information.hypertables
             WHERE hypertable_schema = 'public' ORDER BY 1",
            &[],
        )
        .await
        .unwrap()
        .iter()
        .map(|row| row.get(0))
        .collect();
    assert_eq!(
        hypertables,
        [
            "commands",
            "rejected_messages",
            "sensor_readings",
            "sensor_text"
        ]
    );
    for (table, days) in [
        ("sensor_readings", 1),
        ("sensor_text", 30),
        ("commands", 90),
        ("rejected_messages", 1),
    ] {
        let matches = count(
            owner,
            &format!(
                "SELECT count(*) FROM timescaledb_information.dimensions
                 WHERE hypertable_name = '{table}'
                   AND time_interval = INTERVAL '{days} days'"
            ),
        )
        .await;
        assert_eq!(matches, 1, "{table} should have {days}-day chunks");
    }

    // The unique indexes that block duplicates.
    for index in [
        "sensor_readings_series_id_time_idx",
        "sensor_text_series_id_time_idx",
    ] {
        let unique = count(
            owner,
            &format!(
                "SELECT count(*) FROM pg_indexes
                 WHERE indexname = '{index}' AND indexdef LIKE 'CREATE UNIQUE INDEX%'"
            ),
        )
        .await;
        assert_eq!(unique, 1, "{index} should be a unique index");
    }

    // The convenience view, and both aggregates with real-time aggregation on.
    assert_eq!(
        count(
            owner,
            "SELECT count(*) FROM pg_views WHERE schemaname = 'public' AND viewname = 'readings'"
        )
        .await,
        1
    );
    assert_eq!(
        count(
            owner,
            "SELECT count(*) FROM timescaledb_information.continuous_aggregates
             WHERE view_name IN ('readings_1m', 'readings_1h') AND NOT materialized_only"
        )
        .await,
        2
    );
}

async fn check_policies(owner: &Client) {
    let job = |proc: &'static str, table: &'static str, config: &'static str| async move {
        count(
            owner,
            &format!(
                "SELECT count(*) FROM timescaledb_information.jobs
                 WHERE proc_name = '{proc}' AND hypertable_name = '{table}' AND {config}"
            ),
        )
        .await
    };

    assert_eq!(
        count(
            owner,
            "SELECT count(*) FROM timescaledb_information.hypertables
             WHERE hypertable_name = 'sensor_readings' AND compression_enabled"
        )
        .await,
        1,
        "compression should be on for sensor_readings"
    );
    assert_eq!(
        job(
            "policy_compression",
            "sensor_readings",
            "config->>'compress_after' = '1 day'"
        )
        .await,
        1,
        "sensor_readings should compress after 1 day"
    );
    assert_eq!(
        job(
            "policy_retention",
            "rejected_messages",
            "config->>'drop_after' = '30 days'"
        )
        .await,
        1,
        "rejected_messages should be kept for 30 days"
    );
    assert_eq!(
        job(
            "policy_refresh_continuous_aggregate",
            "readings_1m",
            "config->>'start_offset' = '3 days'
             AND (config->>'end_offset')::interval = INTERVAL '1 minute'
             AND schedule_interval = INTERVAL '5 minutes'"
        )
        .await,
        1,
        "readings_1m refresh policy"
    );
    assert_eq!(
        job(
            "policy_refresh_continuous_aggregate",
            "readings_1h",
            "config->>'start_offset' = '7 days'
             AND (config->>'end_offset')::interval = INTERVAL '1 hour'
             AND schedule_interval = INTERVAL '30 minutes'"
        )
        .await,
        1,
        "readings_1h refresh policy"
    );

    // readings_1m compresses after a week, segmented by series (migration
    // 0006). readings_1h stays uncompressed.
    assert_eq!(
        count(
            owner,
            "SELECT count(*) FROM timescaledb_information.continuous_aggregates
             WHERE view_name = 'readings_1m' AND compression_enabled"
        )
        .await,
        1,
        "compression should be on for readings_1m"
    );
    assert_eq!(
        count(
            owner,
            "SELECT count(*) FROM timescaledb_information.continuous_aggregates
             WHERE view_name = 'readings_1h' AND compression_enabled"
        )
        .await,
        0,
        "readings_1h should stay uncompressed"
    );
    assert_eq!(
        count(
            owner,
            "SELECT count(*) FROM timescaledb_information.compression_settings s
             JOIN timescaledb_information.continuous_aggregates a
               ON a.materialization_hypertable_schema = s.hypertable_schema
              AND a.materialization_hypertable_name = s.hypertable_name
             WHERE a.view_name = 'readings_1m'
               AND ((s.attname = 'series_id' AND s.segmentby_column_index = 1)
                 OR (s.attname = 'bucket' AND s.orderby_column_index = 1 AND NOT s.orderby_asc))"
        )
        .await,
        2,
        "readings_1m should be segmented by series and ordered newest first"
    );
    assert_eq!(
        job(
            "policy_compression",
            "readings_1m",
            "config->>'compress_after' = '7 days'"
        )
        .await,
        1,
        "readings_1m should compress after 7 days"
    );

    // Raw data is kept forever: the only retention policy is the dead-letter
    // table's.
    assert_eq!(
        count(
            owner,
            "SELECT count(*) FROM timescaledb_information.jobs WHERE proc_name = 'policy_retention'"
        )
        .await,
        1,
        "nothing but rejected_messages may have a retention policy"
    );
}

async fn check_roles_cannot_log_in_without_a_password(port: u16) {
    for role in MANAGED_ROLES {
        assert!(
            connect_as(port, role, "").await.is_err(),
            "`{role}` has no password yet, so it must not be able to log in"
        );
        assert!(connect_as(port, role, role).await.is_err());
    }
}

async fn check_router(port: u16, password: &str) {
    assert!(
        connect_as(port, "router", "wrong").await.is_err(),
        "a wrong password must be refused"
    );
    let router = connect_as(port, "router", password).await.unwrap();

    // Auto-registering a series: insert, then read the ID back.
    router
        .batch_execute(
            "INSERT INTO series (device_id, sensor_id) VALUES ('sigen_inverter', 'pv_power_w')
             ON CONFLICT DO NOTHING",
        )
        .await
        .unwrap();
    let series_id: i32 = router
        .query_one(
            "SELECT series_id FROM series
             WHERE device_id = 'sigen_inverter' AND sensor_id = 'pv_power_w'",
            &[],
        )
        .await
        .unwrap()
        .get(0);

    // The flush path: a temporary staging table, then INSERT … ON CONFLICT DO
    // NOTHING. The staging table's columns are spelled out, because `LIKE
    // sensor_readings` needs SELECT on that table and the router doesn't
    // have it.
    router
        .batch_execute(
            "CREATE TEMP TABLE staging_readings (
                 time TIMESTAMPTZ NOT NULL,
                 series_id INTEGER NOT NULL,
                 value DOUBLE PRECISION NOT NULL
             ) ON COMMIT DELETE ROWS",
        )
        .await
        .unwrap();
    let flush = format!(
        "BEGIN;
         INSERT INTO staging_readings VALUES ('2026-12-19T01:40:00Z', {series_id}, 3412.0);
         INSERT INTO sensor_readings SELECT * FROM staging_readings ON CONFLICT DO NOTHING;
         COMMIT;"
    );
    router.batch_execute(&flush).await.unwrap();
    // A redelivered duplicate is dropped by the unique index, not an error.
    router.batch_execute(&flush).await.unwrap();

    router
        .batch_execute(
            "INSERT INTO sensor_text VALUES (now(), 1, 'V100');
             INSERT INTO commands VALUES (now(), 'd', 'cmd/d/ota', '{}', 'guarded', 'forwarded', NULL);
             INSERT INTO rejected_messages VALUES (now(), 'd', 'telemetry/d/state', 'malformed', NULL, '\\x00');",
        )
        .await
        .unwrap();

    // The size functions the health metrics use.
    router
        .batch_execute(
            "SELECT hypertable_size('sensor_readings');
             SELECT * FROM chunks_detailed_size('sensor_readings');
             SELECT * FROM hypertable_compression_stats('sensor_readings');
             SELECT chunk_name, is_compressed FROM timescaledb_information.chunks
             WHERE hypertable_name = 'sensor_readings';",
        )
        .await
        .unwrap();

    // The one thing it may read back: the one-minute rollup, for the
    // `db_rows_per_day` health metric.
    let rows_per_day: i64 = router
        .query_one(
            "SELECT coalesce(sum(count), 0)::bigint FROM readings_1m
             WHERE bucket > '2026-12-19T00:00:00Z'::timestamptz - INTERVAL '24 hours'",
            &[],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(rows_per_day, 1, "the duplicate must not be counted");

    // Beyond that it adds rows, and that's all: no reading the raw data back,
    // no changing or removing it, and no schema changes.
    for sql in [
        "SELECT count(*) FROM sensor_readings",
        "SELECT count(*) FROM readings",
        "SELECT count(*) FROM readings_1h",
        "SELECT count(*) FROM sensor_text",
        "SELECT count(*) FROM commands",
        "SELECT count(*) FROM rejected_messages",
        "UPDATE sensor_readings SET value = 0",
        "DELETE FROM sensor_readings",
        "TRUNCATE sensor_readings",
        "UPDATE series SET sensor_id = 'x'",
        "DELETE FROM series",
        "DELETE FROM commands",
        "DELETE FROM rejected_messages",
        "CREATE TABLE router_made_this (a int)",
        "ALTER TABLE sensor_readings ADD COLUMN extra int",
        "DROP TABLE sensor_readings",
        "SELECT remove_compression_policy('sensor_readings')",
        "CREATE ROLE intruder",
    ] {
        assert_eq!(
            sqlstate(&router, sql).await,
            SqlState::INSUFFICIENT_PRIVILEGE,
            "router: {sql}"
        );
    }
}

async fn check_analyst(port: u16, password: &str, router_password: &str) {
    assert!(connect_as(port, "analyst", "wrong").await.is_err());
    assert!(
        connect_as(port, "analyst", router_password).await.is_err(),
        "each role has its own password"
    );
    let analyst = connect_as(port, "analyst", password).await.unwrap();

    // It can read every table and view, and sees the row the router wrote,
    // exactly once despite the duplicate.
    assert_eq!(
        count(
            &analyst,
            "SELECT count(*) FROM readings
             WHERE device_id = 'sigen_inverter' AND sensor_id = 'pv_power_w'"
        )
        .await,
        1
    );
    for table in [
        "series",
        "sensor_readings",
        "sensor_text",
        "commands",
        "rejected_messages",
        "readings_1m",
        "readings_1h",
    ] {
        analyst
            .batch_execute(&format!("SELECT * FROM {table} LIMIT 1"))
            .await
            .unwrap_or_else(|error| panic!("analyst can't read {table}: {error}"));
    }
    // Real-time aggregation: the row shows up in the rollup before any
    // refresh has run.
    assert_eq!(
        count(&analyst, "SELECT count::bigint FROM readings_1m").await,
        1
    );

    // It can't write anywhere, including temporary tables.
    for sql in [
        "INSERT INTO series (device_id, sensor_id) VALUES ('a', 'b')",
        "INSERT INTO sensor_readings VALUES (now(), 1, 1.0)",
        "UPDATE sensor_readings SET value = 0",
        "DELETE FROM sensor_readings",
        "TRUNCATE sensor_text",
        "INSERT INTO commands VALUES (now(), 'd', 't', 'p', 'direct', 'observed', NULL)",
        "DELETE FROM rejected_messages",
        "DELETE FROM schema_migrations",
        "CREATE TABLE analyst_made_this (a int)",
        "CREATE TEMP TABLE analyst_temp (a int)",
        "DROP VIEW readings",
        "CALL refresh_continuous_aggregate('readings_1m', NULL, NULL)",
        "CREATE ROLE intruder",
    ] {
        assert_eq!(
            sqlstate(&analyst, sql).await,
            SqlState::INSUFFICIENT_PRIVILEGE,
            "analyst: {sql}"
        );
    }

    // The limits from the Access table.
    let timeout: String = analyst
        .query_one("SHOW statement_timeout", &[])
        .await
        .unwrap()
        .get(0);
    assert_eq!(timeout, "1min");

    // Three connections at most: this one plus two more, and the fourth is
    // refused.
    let second = connect_as(port, "analyst", password).await.unwrap();
    let third = connect_as(port, "analyst", password).await.unwrap();
    let fourth = connect_as(port, "analyst", password).await;
    assert!(fourth.is_err(), "analyst is limited to 3 connections");
    drop((second, third));
}

async fn check_tampering_is_caught(owner: &mut Client) {
    // An applied migration whose SQL has changed since.
    let mut edited: Vec<Migration> = MIGRATIONS.to_vec();
    edited[0].sql = "SELECT 1";
    let error = apply(owner, &edited).await.unwrap_err().to_string();
    assert!(error.contains("edited after it was applied"), "{error}");

    // A database that's ahead of the build.
    let older = &MIGRATIONS[..MIGRATIONS.len() - 1];
    let error = apply(owner, older).await.unwrap_err().to_string();
    assert!(error.contains("doesn't know"), "{error}");

    // A new migration is applied on top, and a failing one leaves no trace.
    let mut extended: Vec<Migration> = MIGRATIONS.to_vec();
    extended.push(Migration {
        version: 99,
        name: "0099_broken",
        sql: "CREATE TABLE half_made (a int); SELECT no_such_function();",
    });
    assert!(apply(owner, &extended).await.is_err());
    assert_eq!(
        count(
            owner,
            "SELECT count(*) FROM pg_tables WHERE tablename = 'half_made'"
        )
        .await,
        0,
        "a failed migration must roll back completely"
    );
    assert_eq!(
        count(
            owner,
            "SELECT count(*) FROM schema_migrations WHERE version = 99"
        )
        .await,
        0
    );

    // None of that broke the real thing.
    let report = migrate(owner).await.unwrap();
    assert!(report.applied.is_empty());
}
