//! The database side: one connection, the staging-table flush, and the
//! health queries.
//!
//! Spec: router note, *Buffer and flush* and *Database health metrics*;
//! store note, *Duplicates*.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result};
use time::OffsetDateTime;
use tokio_postgres::binary_copy::BinaryCopyInWriter;
use tokio_postgres::types::Type;
use tokio_postgres::{Client, NoTls};
use tracing::{debug, warn};

use telemetry_spec::{DeviceId, SensorId};

use crate::buffer::Batch;
use crate::series::{Kind, Registry, SeriesEntry, SeriesId};
use crate::state::{CommandRow, RejectedRow, lock};

/// Where the database is and how to log in.
#[derive(Clone, Debug)]
pub struct ConnectInfo {
    /// The host.
    pub host: String,
    /// The port.
    pub port: u16,
    /// The database name.
    pub database: String,
    /// The role to connect as.
    pub user: String,
    /// Its password.
    pub password: String,
}

/// Extra columns to fill in when a series is first registered.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SeriesMeta {
    /// `series.unit`.
    pub unit: Option<String>,
    /// `series.device_class`.
    pub device_class: Option<String>,
    /// `series.value_labels`, as JSON text.
    pub value_labels: Option<String>,
}

/// What one flush did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WriteStats {
    /// Rows written to the hypertables.
    pub inserted: u64,
    /// Rows the unique index turned away.
    pub duplicates: u64,
    /// Rows that couldn't be stored because the database has their series
    /// with the other kind.
    pub mismatched: u64,
}

/// The sizes the health metrics report. Each is `None` if it couldn't be
/// read or doesn't exist yet.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct DbStats {
    /// The newest uncompressed chunk of `sensor_readings`, table plus
    /// indexes.
    pub open_chunk_bytes: Option<f64>,
    /// All of `sensor_readings`.
    pub total_bytes: Option<f64>,
    /// Bytes before compression over bytes after, across compressed chunks.
    pub compression_ratio: Option<f64>,
    /// Rows stored over the last 24 hours.
    pub rows_per_day: Option<f64>,
}

/// One database connection, set up for the router's writes.
pub struct Db {
    client: Client,
}

/// Whether an error means "this data can never be stored" as opposed to
/// "the database is unwell". Only data and integrity errors count: retrying
/// those would fail for ever and hold up everything behind them.
pub fn is_data_error(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<tokio_postgres::Error>()
        .and_then(tokio_postgres::Error::code)
        .is_some_and(|state| state.code().starts_with("22") || state.code().starts_with("23"))
}

fn timestamp(time_ms: i64) -> Result<OffsetDateTime> {
    OffsetDateTime::from_unix_timestamp_nanos(i128::from(time_ms) * 1_000_000)
        .context("a timestamp is out of range")
}

impl Db {
    /// Connects, and creates this session's staging tables.
    pub async fn connect(info: &ConnectInfo) -> Result<Self> {
        let (client, connection) = tokio_postgres::Config::new()
            .host(&info.host)
            .port(info.port)
            .dbname(&info.database)
            .user(&info.user)
            .password(&info.password)
            .application_name("router")
            .connect_timeout(std::time::Duration::from_secs(5))
            .connect(NoTls)
            .await
            .context("connecting to the database")?;
        tokio::spawn(async move {
            if let Err(error) = connection.await {
                debug!(%error, "the database connection ended");
            }
        });

        // The columns are spelled out: `LIKE sensor_readings` would need
        // SELECT on that table, which the router's role doesn't have.
        client
            .batch_execute(
                "CREATE TEMP TABLE staging_readings (
                     time       TIMESTAMPTZ      NOT NULL,
                     series_id  INTEGER          NOT NULL,
                     value      DOUBLE PRECISION NOT NULL
                 ) ON COMMIT DELETE ROWS;
                 CREATE TEMP TABLE staging_text (
                     time       TIMESTAMPTZ NOT NULL,
                     series_id  INTEGER     NOT NULL,
                     value      TEXT        NOT NULL
                 ) ON COMMIT DELETE ROWS;",
            )
            .await
            .context("creating the staging tables")?;
        Ok(Self { client })
    }

    /// Loads the whole `series` table into the registry. Returns how many
    /// series the database has.
    pub async fn load_series(&self, registry: &Mutex<Registry>) -> Result<usize> {
        let rows = self
            .client
            .query(
                "SELECT series_id, device_id, sensor_id, kind FROM series",
                &[],
            )
            .await
            .context("loading the series table")?;
        let mut registry = lock(registry);
        for row in &rows {
            let series_id: i32 = row.get(0);
            let device_id: &str = row.get(1);
            let sensor_id: &str = row.get(2);
            let kind: &str = row.get(3);
            // A row someone added by hand might not follow the naming rules.
            // No message can ever match it, so skip it.
            let (Ok(device_id), Ok(sensor_id), Some(kind)) = (
                DeviceId::new(device_id),
                SensorId::new(sensor_id),
                Kind::from_db(kind),
            ) else {
                debug!(
                    series_id,
                    "skipping a series whose IDs no message could match"
                );
                continue;
            };
            if !registry.load(device_id, sensor_id, kind, series_id) {
                warn!(
                    series_id,
                    "a series was seen with the other kind before the database was reachable: those rows will be dropped"
                );
            }
        }
        Ok(rows.len())
    }

    /// Registers a new series, or finds it if it's already there, and fills
    /// in the entry's `series_id`.
    ///
    /// If the database has the pair with the other kind, the entry is marked
    /// as a mismatch and the registry is updated to match the database.
    pub async fn register(
        &self,
        entry: &SeriesEntry,
        meta: &SeriesMeta,
        source: &str,
        registry: &Mutex<Registry>,
    ) -> Result<()> {
        self.client
            .execute(
                "INSERT INTO series (device_id, sensor_id, kind, unit, device_class, value_labels, source)
                 VALUES ($1, $2, $3, $4, $5, $6::text::jsonb, $7)
                 ON CONFLICT (device_id, sensor_id) DO NOTHING",
                &[
                    &entry.device_id.as_str(),
                    &entry.sensor_id.as_str(),
                    &entry.kind.as_str(),
                    &meta.unit,
                    &meta.device_class,
                    &meta.value_labels,
                    &source,
                ],
            )
            .await
            .context("registering a series")?;
        let row = self
            .client
            .query_one(
                "SELECT series_id, kind FROM series WHERE device_id = $1 AND sensor_id = $2",
                &[&entry.device_id.as_str(), &entry.sensor_id.as_str()],
            )
            .await
            .context("reading back a series")?;
        let series_id: i32 = row.get(0);
        let kind = Kind::from_db(row.get(1)).context("an unknown series kind")?;
        if kind == entry.kind {
            entry.set_series_id(series_id);
        } else {
            warn!(
                device = %entry.device_id,
                sensor = %entry.sensor_id,
                "the database has this series with the other kind: its buffered rows will be dropped"
            );
            lock(registry).load(
                entry.device_id.clone(),
                entry.sensor_id.clone(),
                kind,
                series_id,
            );
        }
        Ok(())
    }

    /// The entries in a batch that have no `series_id` yet, each once.
    pub fn unresolved(batch: &Batch) -> Vec<Arc<SeriesEntry>> {
        let mut seen = HashSet::new();
        batch
            .readings
            .iter()
            .map(|row| &row.series)
            .chain(batch.texts.iter().map(|row| &row.series))
            .filter(|entry| entry.series_id() == SeriesId::Unresolved)
            .filter(|entry| seen.insert(Arc::as_ptr(entry)))
            .cloned()
            .collect()
    }

    /// Writes one batch in one transaction: binary `COPY` into the staging
    /// tables, then `INSERT … ON CONFLICT DO NOTHING` into the hypertables.
    ///
    /// Every entry in the batch must have been through [`Db::register`]
    /// first. Rows whose series is a mismatch are skipped and counted.
    pub async fn write_batch(&mut self, batch: &Batch) -> Result<WriteStats> {
        let mut stats = WriteStats::default();
        let tx = self.client.transaction().await?;

        if !batch.readings.is_empty() {
            let sink = tx
                .copy_in("COPY staging_readings (time, series_id, value) FROM STDIN BINARY")
                .await?;
            let writer =
                BinaryCopyInWriter::new(sink, &[Type::TIMESTAMPTZ, Type::INT4, Type::FLOAT8]);
            tokio::pin!(writer);
            for row in &batch.readings {
                let SeriesId::Resolved(series_id) = row.series.series_id() else {
                    stats.mismatched += 1;
                    continue;
                };
                writer
                    .as_mut()
                    .write(&[&timestamp(row.time_ms)?, &series_id, &row.value])
                    .await?;
            }
            let copied = writer.finish().await?;
            let inserted = tx
                .execute(
                    "INSERT INTO sensor_readings (time, series_id, value)
                     SELECT time, series_id, value FROM staging_readings
                     ON CONFLICT DO NOTHING",
                    &[],
                )
                .await?;
            stats.inserted += inserted;
            stats.duplicates += copied - inserted;
        }

        if !batch.texts.is_empty() {
            let sink = tx
                .copy_in("COPY staging_text (time, series_id, value) FROM STDIN BINARY")
                .await?;
            let writer =
                BinaryCopyInWriter::new(sink, &[Type::TIMESTAMPTZ, Type::INT4, Type::TEXT]);
            tokio::pin!(writer);
            for row in &batch.texts {
                let SeriesId::Resolved(series_id) = row.series.series_id() else {
                    stats.mismatched += 1;
                    continue;
                };
                writer
                    .as_mut()
                    .write(&[&timestamp(row.time_ms)?, &series_id, &row.value])
                    .await?;
            }
            let copied = writer.finish().await?;
            let inserted = tx
                .execute(
                    "INSERT INTO sensor_text (time, series_id, value)
                     SELECT time, series_id, value FROM staging_text
                     ON CONFLICT DO NOTHING",
                    &[],
                )
                .await?;
            stats.inserted += inserted;
            stats.duplicates += copied - inserted;
        }

        tx.commit().await?;
        Ok(stats)
    }

    /// Writes a batch one row at a time, each in its own statement.
    ///
    /// This is the fallback when [`Db::write_batch`] fails with a data
    /// error, so that one row the database refuses doesn't take up to 5,000
    /// good ones with it. Refused rows are counted in the second value.
    ///
    /// A row refused because its series row has gone (a foreign-key error)
    /// also has its `series_id` forgotten, so the series is registered again
    /// at the next flush.
    pub async fn write_rows_individually(&self, batch: &Batch) -> Result<(WriteStats, u64)> {
        let mut stats = WriteStats::default();
        let mut refused = 0;

        for row in &batch.readings {
            let SeriesId::Resolved(series_id) = row.series.series_id() else {
                stats.mismatched += 1;
                continue;
            };
            let result = self
                .client
                .execute(
                    "INSERT INTO sensor_readings (time, series_id, value)
                     VALUES ($1, $2, $3) ON CONFLICT DO NOTHING",
                    &[&timestamp(row.time_ms)?, &series_id, &row.value],
                )
                .await;
            self.tally(result, &row.series, &mut stats, &mut refused)?;
        }
        for row in &batch.texts {
            let SeriesId::Resolved(series_id) = row.series.series_id() else {
                stats.mismatched += 1;
                continue;
            };
            let result = self
                .client
                .execute(
                    "INSERT INTO sensor_text (time, series_id, value)
                     VALUES ($1, $2, $3) ON CONFLICT DO NOTHING",
                    &[&timestamp(row.time_ms)?, &series_id, &row.value],
                )
                .await;
            self.tally(result, &row.series, &mut stats, &mut refused)?;
        }
        Ok((stats, refused))
    }

    fn tally(
        &self,
        result: Result<u64, tokio_postgres::Error>,
        series: &SeriesEntry,
        stats: &mut WriteStats,
        refused: &mut u64,
    ) -> Result<()> {
        match result {
            Ok(1) => stats.inserted += 1,
            Ok(_) => stats.duplicates += 1,
            Err(error) => {
                let error = anyhow::Error::from(error);
                if !is_data_error(&error) {
                    return Err(error);
                }
                warn!(
                    device = %series.device_id,
                    sensor = %series.sensor_id,
                    %error,
                    "the database refused a row: dropping it"
                );
                series.forget_series_id();
                *refused += 1;
            }
        }
        Ok(())
    }

    /// Stores a message in the dead-letter table.
    pub async fn insert_rejected(&self, row: &RejectedRow) -> Result<()> {
        self.client
            .execute(
                "INSERT INTO rejected_messages (time, device_id, topic, reason, detail, payload)
                 VALUES ($1, $2, $3, $4, $5, $6)",
                &[
                    &timestamp(row.time_ms)?,
                    &row.device_id,
                    &row.topic,
                    &row.reason,
                    &row.detail,
                    &row.payload,
                ],
            )
            .await?;
        Ok(())
    }

    /// Stores a command in the command log.
    pub async fn insert_command(&self, row: &CommandRow) -> Result<()> {
        self.client
            .execute(
                "INSERT INTO commands (time, device_id, topic, payload, class, outcome, reason)
                 VALUES ($1, $2, $3, $4, $5, $6, $7)",
                &[
                    &timestamp(row.time_ms)?,
                    &row.device_id,
                    &row.topic,
                    &row.payload,
                    &row.class.as_str(),
                    &row.outcome.as_str(),
                    &row.reason,
                ],
            )
            .await?;
        Ok(())
    }

    /// Reads the sizes for the health metrics.
    ///
    /// Fails only if the connection is gone. A single figure that can't be
    /// read comes back as `None`.
    pub async fn stats(&self) -> Result<DbStats> {
        // The newest chunk that has started, so a stray future-dated reading
        // doesn't make an almost empty chunk look like the open one.
        let open_chunk_bytes = self
            .figure(
                "SELECT d.total_bytes::float8
                 FROM chunks_detailed_size('sensor_readings') d
                 JOIN timescaledb_information.chunks c
                   ON c.chunk_schema = d.chunk_schema AND c.chunk_name = d.chunk_name
                 WHERE c.hypertable_name = 'sensor_readings'
                   AND NOT c.is_compressed
                   AND c.range_start <= now()
                 ORDER BY c.range_end DESC
                 LIMIT 1",
            )
            .await?;
        let total_bytes = self
            .figure("SELECT hypertable_size('sensor_readings')::float8")
            .await?;
        let compression_ratio = self
            .figure(
                "SELECT before_compression_total_bytes::float8
                        / NULLIF(after_compression_total_bytes, 0)
                 FROM hypertable_compression_stats('sensor_readings')",
            )
            .await?;
        let rows_per_day = self
            .figure(
                "SELECT coalesce(sum(count), 0)::float8 FROM readings_1m
                 WHERE bucket > now() - INTERVAL '24 hours'",
            )
            .await?;
        Ok(DbStats {
            open_chunk_bytes,
            total_bytes,
            compression_ratio,
            rows_per_day,
        })
    }

    /// Runs a query that returns at most one nullable float.
    async fn figure(&self, sql: &str) -> Result<Option<f64>> {
        match self.client.query_opt(sql, &[]).await {
            Ok(row) => Ok(row.and_then(|row| row.get::<_, Option<f64>>(0))),
            // The server answered with an error: this figure isn't
            // available, but the connection is fine.
            Err(error) if error.code().is_some() => {
                debug!(%error, "a health query failed");
                Ok(None)
            }
            Err(error) => Err(error.into()),
        }
    }

    /// Whether the connection has gone away.
    pub fn is_closed(&self) -> bool {
        self.client.is_closed()
    }
}
