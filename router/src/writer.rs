//! The task that moves buffered rows into the database.
//!
//! Spec: router note, *Buffer and flush* and *Handling failures*.
//!
//! It flushes every interval, or as soon as a chunk of the buffer fills.
//! While the database is unreachable it keeps trying to reconnect, with
//! backoff, and the buffer keeps filling behind it. On shutdown it flushes
//! whatever is buffered before returning.

use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use tokio::sync::{mpsc, oneshot};
use tokio::time::{Instant, MissedTickBehavior};
use tokio_util::sync::CancellationToken;
use tracing::{debug, error, info, warn};

use crate::buffer::Batch;
use crate::config::Config;
use crate::db::{ConnectInfo, Db, DbStats, SeriesMeta, WriteStats, is_data_error};
use crate::series::SeriesEntry;
use crate::state::{Counters, Shared, lock};

/// A request for the health figures. The answer is `None` while the database
/// is unreachable.
pub type StatsRequest = oneshot::Sender<Option<DbStats>>;

/// How long the final flush may take at shutdown.
const SHUTDOWN_FLUSH_TIMEOUT: Duration = Duration::from_secs(10);

const MIN_BACKOFF: Duration = Duration::from_secs(1);
const MAX_BACKOFF: Duration = Duration::from_secs(30);

/// The value of `series.source` for series the router registers.
pub const SOURCE_LIVE: &str = "live";

/// The writer's state.
pub struct Writer {
    shared: Arc<Shared>,
    config: Arc<Config>,
    info: ConnectInfo,
    db: Option<Db>,
    retry_at: Instant,
    backoff: Duration,
}

impl Writer {
    /// A writer that isn't connected yet.
    pub fn new(shared: Arc<Shared>, config: Arc<Config>, info: ConnectInfo) -> Self {
        Self {
            shared,
            config,
            info,
            db: None,
            retry_at: Instant::now(),
            backoff: MIN_BACKOFF,
        }
    }

    /// Runs until `shutdown` is cancelled, then flushes and returns.
    pub async fn run(
        mut self,
        flush_interval: Duration,
        mut stats_requests: mpsc::Receiver<StatsRequest>,
        shutdown: CancellationToken,
    ) {
        let mut interval = tokio::time::interval(flush_interval);
        interval.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = interval.tick() => self.flush().await,
                () = self.shared.flush_now.notified() => self.flush().await,
                Some(reply) = stats_requests.recv() => {
                    // The asker may have given up waiting: that's fine.
                    let _ = reply.send(self.stats().await);
                }
                () = shutdown.cancelled() => break,
            }
        }

        // SIGTERM: store whatever is buffered before exiting.
        self.retry_at = Instant::now();
        if tokio::time::timeout(SHUTDOWN_FLUSH_TIMEOUT, self.flush())
            .await
            .is_err()
        {
            warn!("the final flush timed out");
        }
        let left = lock(&self.shared.buffer).len();
        if left > 0 {
            warn!(
                rows = left,
                "shutting down with rows that couldn't be stored"
            );
        } else {
            info!("everything buffered was stored before shutdown");
        }
    }

    /// Connects if needed, then writes everything that's waiting.
    pub async fn flush(&mut self) {
        if self.db.as_ref().is_some_and(Db::is_closed) {
            self.lost("the connection closed");
        }
        if self.db.is_none() && !self.connect().await {
            return;
        }
        if let Err(error) = self.drain().await {
            self.lost(&format!("{error:#}"));
        }
    }

    async fn connect(&mut self) -> bool {
        if Instant::now() < self.retry_at {
            return false;
        }
        let connected = async {
            let db = Db::connect(&self.info).await?;
            let series = db.load_series(&self.shared.registry).await?;
            Ok::<_, anyhow::Error>((db, series))
        };
        match connected.await {
            Ok((db, series)) => {
                let waiting = lock(&self.shared.buffer).len();
                info!(series, waiting, "connected to the database");
                self.db = Some(db);
                self.backoff = MIN_BACKOFF;
                true
            }
            Err(error) => {
                // Say so once, then stay quiet until it's back.
                if self.backoff == MIN_BACKOFF {
                    warn!(error = %format!("{error:#}"), "the database is unreachable: buffering");
                } else {
                    debug!(error = %format!("{error:#}"), "the database is still unreachable");
                }
                self.retry_at = Instant::now() + self.backoff;
                self.backoff = (self.backoff * 2).min(MAX_BACKOFF);
                false
            }
        }
    }

    fn lost(&mut self, why: &str) {
        warn!(
            why,
            "lost the database connection: buffering until it's back"
        );
        self.db = None;
        self.retry_at = Instant::now() + MIN_BACKOFF;
        self.backoff = MIN_BACKOFF * 2;
    }

    /// Writes every waiting batch, then the operational rows. Stops at the
    /// first error that isn't about the data, leaving the rest buffered.
    async fn drain(&mut self) -> Result<()> {
        let Some(db) = self.db.as_mut() else {
            return Ok(());
        };

        loop {
            let Some(batch) = lock(&self.shared.buffer).take_batch() else {
                break;
            };
            match store(db, &batch, &self.shared, &self.config).await {
                Ok((stats, refused)) => {
                    let mut buffer = lock(&self.shared.buffer);
                    if refused == 0 {
                        buffer.batch_written(batch);
                    } else {
                        buffer.batch_abandoned(batch, refused);
                    }
                    drop(buffer);
                    Counters::add(&self.shared.counters.duplicates_dropped, stats.duplicates);
                    if stats.mismatched > 0 {
                        warn!(
                            rows = stats.mismatched,
                            "dropped rows whose series has the other kind in the database"
                        );
                    }
                }
                Err(error) => {
                    lock(&self.shared.buffer).return_batch(batch);
                    return Err(error);
                }
            }
        }

        loop {
            let Some(row) = lock(&self.shared.ops).rejected.pop_front() else {
                break;
            };
            match db.insert_rejected(&row).await {
                Ok(()) => {}
                Err(error) if is_data_error(&error) => {
                    error!(error = %format!("{error:#}"), topic = row.topic, "the database refused a dead-letter row: dropping it");
                }
                Err(error) => {
                    lock(&self.shared.ops).rejected.push_front(row);
                    return Err(error);
                }
            }
        }
        loop {
            let Some(row) = lock(&self.shared.ops).commands.pop_front() else {
                break;
            };
            match db.insert_command(&row).await {
                Ok(()) => {}
                Err(error) if is_data_error(&error) => {
                    error!(error = %format!("{error:#}"), topic = row.topic, "the database refused a command log row: dropping it");
                }
                Err(error) => {
                    lock(&self.shared.ops).commands.push_front(row);
                    return Err(error);
                }
            }
        }
        Ok(())
    }

    async fn stats(&mut self) -> Option<DbStats> {
        let db = self.db.as_ref()?;
        match db.stats().await {
            Ok(stats) => Some(stats),
            Err(error) => {
                self.lost(&format!("{error:#}"));
                None
            }
        }
    }
}

/// Registers the batch's new series, then writes it. If the database
/// refuses the batch because of its data, falls back to writing the rows one
/// at a time, so only the bad ones are lost. Returns the write's figures and
/// how many rows were refused.
async fn store(
    db: &mut Db,
    batch: &Batch,
    shared: &Shared,
    config: &Config,
) -> Result<(WriteStats, u64)> {
    for entry in Db::unresolved(batch) {
        db.register(
            &entry,
            &series_meta(config, &entry),
            SOURCE_LIVE,
            &shared.registry,
        )
        .await?;
    }
    match db.write_batch(batch).await {
        Ok(stats) => Ok((stats, 0)),
        Err(error) if is_data_error(&error) => {
            warn!(error = %format!("{error:#}"), "the database refused a batch: retrying its rows one at a time");
            db.write_rows_individually(batch).await
        }
        Err(error) => Err(error),
    }
}

/// The unit, device class and enum labels to record for a new series, taken
/// from its Discovery metadata if it's allowlisted.
pub fn series_meta(config: &Config, entry: &SeriesEntry) -> SeriesMeta {
    let Some(route) = config
        .device(&entry.device_id)
        .and_then(|device| device.sensors.get(&entry.sensor_id))
    else {
        return SeriesMeta::default();
    };
    let discovery = &route.discovery;
    let value_labels = (!discovery.value_labels.is_empty()).then(|| {
        let labels: std::collections::BTreeMap<String, &String> = discovery
            .value_labels
            .iter()
            .map(|(code, label)| (code.to_string(), label))
            .collect();
        serde_json::to_string(&labels).expect("a map of strings serialises")
    });
    SeriesMeta {
        unit: discovery.unit.clone(),
        device_class: discovery.device_class.clone(),
        value_labels,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::series::{Kind, Registry};
    use telemetry_spec::{DeviceId, SensorId};

    fn entry(sensor: &str) -> Arc<SeriesEntry> {
        Registry::default()
            .resolve(
                &DeviceId::new("sigen_inverter").unwrap(),
                &SensorId::new(sensor).unwrap(),
                Kind::Numeric,
            )
            .unwrap()
    }

    #[test]
    fn a_new_series_takes_its_metadata_from_the_discovery_config() {
        let config = Config::parse(
            r#"
[[device]]
id = "sigen_inverter"
class = "guarded"

[[route]]
device = "sigen_inverter"
sensors = ["pv_power_w", "run_state"]
throttle = "5m"
mode = "last"

[route.discovery]
pv_power_w = { device_class = "power", unit = "W" }
run_state = { value_labels = { "0" = "standby", "1" = "running" } }
"#,
        )
        .unwrap();

        assert_eq!(
            series_meta(&config, &entry("pv_power_w")),
            SeriesMeta {
                unit: Some("W".to_owned()),
                device_class: Some("power".to_owned()),
                value_labels: None,
            }
        );
        assert_eq!(
            series_meta(&config, &entry("run_state"))
                .value_labels
                .as_deref(),
            Some(r#"{"0":"standby","1":"running"}"#)
        );
        // Not allowlisted: nothing is known about it.
        assert_eq!(
            series_meta(&config, &entry("pv1_voltage_v")),
            SeriesMeta::default()
        );
    }
}
