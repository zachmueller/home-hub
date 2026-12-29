//! `history-import`: the old logger's archive into TimescaleDB.
//!
//! ```text
//! history-import --before UTC --from YYYY-MM-DD [--to YYYY-MM-DD]
//!                [--archive DIR] [--router-config FILE] [--device-id ID]
//!                [--medium raw|10s] [--dry-run]
//! ```
//!
//! - `--before`: the cutover, `2026-12-21T00:00:00Z`. Nothing at or after
//!   it is imported, so old and new rows can't overlap.
//! - `--from`/`--to`: the UTC days to import, one at a time (`--to`
//!   defaults to `--from`).
//! - `--archive`: default `../data/sigen-archive`.
//! - `--router-config`: where new series get their unit, device class and
//!   labels (default `deploy/router.toml`), as the router fills them in.
//! - `--device-id`: default `sigen_inverter`, so the history joins the live
//!   series (open question 9).
//! - `--medium`: `raw` keeps the archive's 0.5Hz (default), `10s` stores
//!   the firmware's 10s values.
//! - `--dry-run`: count the rows without touching the database.
//!
//! The database comes from the environment, as for the router (`make
//! history-import` reads `.env`). Rows are written as the `router` role,
//! through the router's own staging tables and `ON CONFLICT DO NOTHING`,
//! so a day can be imported again safely. New series are registered with
//! `source = 'legacy'`. The owner decompresses a day's chunk first if it's
//! compressed, and refreshes the continuous aggregates over it afterwards.
//!
//! It only runs against a database on this machine: `PG_HOST` is loopback
//! (the dev stack), or a Unix socket directory (the Pi, in the `history-import`
//! container, which has no network: `docs/cutover.md`, part E). Either
//! password can come from a file instead, named by `PG_ROUTER_PASSWORD_FILE`
//! or `PG_OWNER_PASSWORD_FILE` (Compose secrets).

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use anyhow::{Context, Result, bail};
use history_import::{Medium, Row, Thinner, sort_records};
use router::buffer::{Batch, ReadingRow, TextRow};
use router::config::Config as RouterConfig;
use router::db::{ConnectInfo, Db, SeriesMeta, WriteStats, is_data_error};
use router::series::{Kind, Registry, SeriesEntry};
use router::state::lock;
use sigen_archive::{Archive, parse_utc};
use sigen_core::fields::{FIELDS, Map, Value};
use telemetry_spec::{DeviceId, SensorId};

const DAY_S: i64 = 86_400;
const BATCH_ROWS: usize = 5_000;

struct Args {
    before_s: i64,
    from_s: i64,
    to_s: i64,
    archive: PathBuf,
    router_config: PathBuf,
    device_id: DeviceId,
    medium: Medium,
    dry_run: bool,
}

fn day(text: &str) -> Result<i64> {
    parse_utc(&format!("{text}T00:00:00Z"))
        .with_context(|| format!("not a day like 2026-10-18: {text}"))
}

fn parse_args(raw: Vec<String>) -> Result<Args> {
    let mut before = None;
    let mut from = None;
    let mut to = None;
    let mut archive = PathBuf::from("../data/sigen-archive");
    let mut router_config = PathBuf::from("deploy/router.toml");
    let mut device_id = sigen_core::DEVICE_ID.to_owned();
    let mut medium = Medium::Raw;
    let mut dry_run = false;
    let mut iter = raw.into_iter();
    while let Some(flag) = iter.next() {
        let mut value = || iter.next().with_context(|| format!("{flag} needs a value"));
        match flag.as_str() {
            "--before" => before = Some(parse_utc(&value()?)?),
            "--from" => from = Some(day(&value()?)?),
            "--to" => to = Some(day(&value()?)?),
            "--archive" => archive = value()?.into(),
            "--router-config" => router_config = value()?.into(),
            "--device-id" => device_id = value()?,
            "--medium" => {
                medium = match value()?.as_str() {
                    "raw" => Medium::Raw,
                    "10s" => Medium::TenSecond,
                    other => bail!("--medium is raw or 10s, not {other}"),
                }
            }
            "--dry-run" => dry_run = true,
            _ => bail!("unknown option {flag}: see tools/history-import/src/main.rs"),
        }
    }
    let from_s = from.context("--from is required")?;
    let to_s = to.unwrap_or(from_s);
    if to_s < from_s {
        bail!("--to is before --from");
    }
    Ok(Args {
        before_s: before.context("--before (the cutover) is required")?,
        from_s,
        to_s,
        archive,
        router_config,
        device_id: DeviceId::new(device_id).context("--device-id")?,
        medium,
        dry_run,
    })
}

fn env(name: &str) -> Result<String> {
    std::env::var(name)
        .with_context(|| format!("{name} isn't set (run it with `make history-import`)"))
}

/// `name`'s value, or the contents of the file `<name>_FILE` names.
fn secret(name: &str) -> Result<String> {
    match std::env::var(format!("{name}_FILE")) {
        Ok(path) if !path.is_empty() => Ok(std::fs::read_to_string(&path)
            .with_context(|| format!("{name}_FILE: reading {path}"))?
            .trim_end_matches(['\r', '\n'])
            .to_owned()),
        _ => env(name),
    }
}

/// Whether `host` is this machine: loopback, or a Unix socket directory.
fn is_this_machine(host: &str) -> bool {
    matches!(host, "127.0.0.1" | "localhost" | "::1") || host.starts_with('/')
}

fn utc_day(s: i64) -> String {
    sigen_archive::archive::date_of(s as f64)
}

/// What a day's import did.
#[derive(Debug, Default)]
struct DayReport {
    records: usize,
    rows_by_tier: BTreeMap<&'static str, usize>,
    stats: WriteStats,
    refused: u64,
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    match run(parse_args(std::env::args().skip(1).collect())).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("history-import: {error:#}");
            ExitCode::FAILURE
        }
    }
}

async fn run(args: Result<Args>) -> Result<()> {
    let args = args?;
    let archive = Archive::open(&args.archive)?;
    let router_config = RouterConfig::load(&args.router_config)?;
    let mut thinner = Thinner::new(args.medium);

    let mut target = None;
    if !args.dry_run {
        let host = env("PG_HOST")?;
        if !is_this_machine(&host) {
            bail!(
                "PG_HOST is {host}: this only runs against a database on this machine \
                 (loopback, or a Unix socket directory)"
            );
        }
        let port: u16 = env("PG_PORT")?.parse().context("PG_PORT")?;
        let database = env("PG_DATABASE")?;
        let info = ConnectInfo {
            host: host.clone(),
            port,
            database: database.clone(),
            user: "router".to_owned(),
            password: secret("PG_ROUTER_PASSWORD")?,
        };
        let db = Db::connect(&info).await?;
        let registry = Mutex::new(Registry::default());
        db.load_series(&registry).await?;
        let (owner, connection) = tokio_postgres::Config::new()
            .host(&host)
            .port(port)
            .dbname(&database)
            .user(env("PG_OWNER_USER")?)
            .password(secret("PG_OWNER_PASSWORD")?)
            .application_name("history-import")
            .connect(tokio_postgres::NoTls)
            .await
            .context("connecting as the owner")?;
        tokio::spawn(connection);
        target = Some((db, registry, owner));
    }

    println!("day        records     rows  inserted  duplicates  seconds");
    let mut day_s = args.from_s;
    let mut totals = DayReport::default();
    while day_s <= args.to_s && day_s < args.before_s {
        let started = Instant::now();
        let end_s = (day_s + DAY_S).min(args.before_s);
        let mut records = archive.records_between(day_s as f64, end_s as f64)?;
        sort_records(&mut records);
        let mut report = DayReport {
            records: records.len(),
            ..DayReport::default()
        };
        let mut rows = Vec::new();
        // Each record's manifest gives the identity in force: the manifest
        // of the newest file that starts at or before it.
        let mut identities = Vec::new();
        for (file, manifest) in archive.files_between(day_s as f64, end_s as f64)? {
            if let Some(first) = file.first_time_s(&manifest)? {
                identities.push((first, manifest.identity.block_bytes()));
            }
        }
        for record in &records {
            if let Some((_, identity)) = identities
                .iter()
                .rev()
                .find(|(t, _)| *t <= record.host_time_s)
            {
                thinner.set_identity(identity.clone());
            }
            rows.extend(thinner.rows(record));
        }
        for row in &rows {
            *report
                .rows_by_tier
                .entry(FIELDS[row.field].tier.name())
                .or_default() += 1;
        }
        if let Some((db, registry, owner)) = target.as_mut() {
            write_day(
                db,
                registry,
                owner,
                &router_config,
                &args.device_id,
                day_s,
                &rows,
                &mut report,
            )
            .await?;
        }
        println!(
            "{}  {:>7}  {:>7}  {:>8}  {:>10}  {:>7.1}",
            utc_day(day_s),
            report.records,
            rows.len(),
            report.stats.inserted,
            report.stats.duplicates,
            started.elapsed().as_secs_f64()
        );
        totals.records += report.records;
        for (tier, n) in report.rows_by_tier {
            *totals.rows_by_tier.entry(tier).or_default() += n;
        }
        totals.stats.inserted += report.stats.inserted;
        totals.stats.duplicates += report.stats.duplicates;
        totals.refused += report.refused;
        day_s += DAY_S;
    }
    println!("rows by tier: {:?}", totals.rows_by_tier);
    if totals.refused > 0 {
        bail!("the database refused {} rows", totals.refused);
    }
    Ok(())
}

/// The series entry for a field, registered if it's new.
async fn entry(
    db: &Db,
    registry: &Mutex<Registry>,
    config: &RouterConfig,
    device: &DeviceId,
    field: usize,
) -> Result<Arc<SeriesEntry>> {
    let f = &FIELDS[field];
    let sensor = SensorId::new(f.sensor_id).expect("the rename table's IDs are valid");
    let kind = match f.map {
        Map::Readings => Kind::Numeric,
        Map::States => Kind::Text,
    };
    let entry = lock(registry)
        .resolve(device, &sensor, kind)
        .map_err(|m| anyhow::anyhow!("{sensor} is registered as {:?}", m.registered))?;
    if entry.series_id() == router::series::SeriesId::Unresolved {
        let mut meta: SeriesMeta = router::writer::series_meta(config, &entry);
        if meta.value_labels.is_none() && !f.value_labels.is_empty() {
            let labels: BTreeMap<String, &str> = f
                .value_labels
                .iter()
                .map(|(code, label)| (code.to_string(), *label))
                .collect();
            meta.value_labels = Some(serde_json::to_string(&labels)?);
        }
        db.register(&entry, &meta, "legacy", registry).await?;
    }
    Ok(entry)
}

#[allow(clippy::too_many_arguments)]
async fn write_day(
    db: &mut Db,
    registry: &Mutex<Registry>,
    owner: &tokio_postgres::Client,
    config: &RouterConfig,
    device: &DeviceId,
    start_s: i64,
    rows: &[Row],
    report: &mut DayReport,
) -> Result<()> {
    // Writing into a compressed chunk works, but slowly. The compression
    // policy compresses it again later.
    owner
        .execute(
            "SELECT decompress_chunk(c, if_compressed => true)
             FROM show_chunks('sensor_readings', newer_than => to_timestamp($1), older_than => to_timestamp($2)) c",
            &[&(start_s as f64), &((start_s + DAY_S) as f64)],
        )
        .await
        .context("decompressing the day's chunk")?;

    let mut entries: BTreeMap<usize, Arc<SeriesEntry>> = BTreeMap::new();
    for chunk in rows.chunks(BATCH_ROWS) {
        let mut batch = Batch::default();
        for row in chunk {
            let series = match entries.get(&row.field) {
                Some(e) => Arc::clone(e),
                None => {
                    let e = entry(db, registry, config, device, row.field).await?;
                    entries.insert(row.field, Arc::clone(&e));
                    e
                }
            };
            match &row.value {
                Value::Number(value) => batch.readings.push(ReadingRow {
                    time_ms: row.time_ms,
                    series,
                    value: *value,
                }),
                Value::Text(value) => batch.texts.push(TextRow {
                    time_ms: row.time_ms,
                    series,
                    value: value.clone(),
                }),
            }
        }
        let stats = match db.write_batch(&batch).await {
            Ok(stats) => stats,
            Err(error) if is_data_error(&error) => {
                let (stats, refused) = db.write_rows_individually(&batch).await?;
                report.refused += refused;
                stats
            }
            Err(error) => return Err(error),
        };
        report.stats.inserted += stats.inserted;
        report.stats.duplicates += stats.duplicates;
        report.stats.mismatched += stats.mismatched;
    }
    if report.stats.mismatched > 0 {
        bail!(
            "{} rows belong to a series registered with the other kind",
            report.stats.mismatched
        );
    }

    // The aggregates' policies only look back a few days, so imported days
    // are refreshed by hand (store note, Refresh policies).
    for view in ["readings_1m", "readings_1h"] {
        owner
            .batch_execute(&format!(
                "CALL refresh_continuous_aggregate('{view}', to_timestamp({start_s}), to_timestamp({}))",
                start_s + DAY_S
            ))
            .await
            .with_context(|| format!("refreshing {view}"))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_this_machine_is_allowed() {
        for host in ["127.0.0.1", "localhost", "::1", "/var/run/postgresql"] {
            assert!(is_this_machine(host), "{host}");
        }
        for host in ["192.0.2.10", "timescaledb", "db.example.invalid", ""] {
            assert!(!is_this_machine(host), "{host}");
        }
    }
}
