//! Message handling: what the router does with each MQTT message.
//!
//! Spec: router note, *Data flow*, *Commands*, *Rejected messages* and
//! *Handling failures*.
//!
//! This is synchronous and does no I/O. Each message is parsed, its rows go
//! into the shared buffer, and anything to publish comes back to the caller.
//! That is what keeps the MQTT side independent of the database: nothing
//! here waits for TimescaleDB, so Home Assistant routing carries on while
//! it's down.

use std::collections::BTreeMap;
use std::sync::Arc;

use telemetry_spec::{Availability, Command, DeviceId, Topic, check_ota_url, decode};
use tracing::{debug, info, warn};

use crate::buffer::{ReadingRow, TextRow};
use crate::commands::ForwardedCommands;
use crate::config::{Config, DeviceClass};
use crate::discovery;
use crate::ha::HaRouter;
use crate::rejected::RateLimiter;
use crate::series::Kind;
use crate::state::{CommandRow, Counters, Outcome, RejectedRow, Shared, lock};

/// A message for the router to publish. Everything goes out at QoS 1.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outgoing {
    /// The topic.
    pub topic: String,
    /// The payload.
    pub payload: Vec<u8>,
    /// Whether to set the retain flag.
    pub retain: bool,
}

/// Handles every message the router receives.
pub struct Ingest {
    config: Arc<Config>,
    firmware_base_url: String,
    shared: Arc<Shared>,
    ha: HaRouter,
    limiter: RateLimiter,
    forwarded: ForwardedCommands,
    /// The Discovery config for every allowlisted sensor: topic to payload.
    discovery: BTreeMap<String, String>,
}

impl Ingest {
    /// Sets up message handling for `config`.
    pub fn new(config: Arc<Config>, firmware_base_url: String, shared: Arc<Shared>) -> Self {
        Self {
            ha: HaRouter::new(&config),
            discovery: discovery::configs(&config),
            config,
            firmware_base_url,
            shared,
            limiter: RateLimiter::default(),
            forwarded: ForwardedCommands::default(),
        }
    }

    /// What to publish each time the broker connection comes up: the
    /// Discovery config of every allowlisted sensor, and the hub's own
    /// availability. All retained.
    pub fn on_connect(&self) -> Vec<Outgoing> {
        let mut out: Vec<Outgoing> = self
            .discovery
            .iter()
            .map(|(topic, payload)| Outgoing {
                topic: topic.clone(),
                payload: payload.clone().into_bytes(),
                retain: true,
            })
            .collect();
        out.push(Outgoing {
            topic: Topic::TelemetryAvailability(DeviceId::hub()).to_string(),
            payload: Availability::Online.as_str().into(),
            retain: true,
        });
        out
    }

    /// Closes the throttle windows that have ended. Call a few times a
    /// second.
    pub fn tick(&mut self, now_ms: i64) -> Vec<Outgoing> {
        self.ha
            .on_tick(now_ms)
            .into_iter()
            .map(|(device_id, json)| ha_state(device_id, json))
            .collect()
    }

    /// Handles one received message, arriving at `now_ms`. Returns what to
    /// publish as a result.
    pub fn handle(
        &mut self,
        topic: &str,
        payload: &[u8],
        retained: bool,
        now_ms: i64,
    ) -> Vec<Outgoing> {
        let mut out = Vec::new();
        match topic.parse::<Topic>() {
            Ok(Topic::TelemetryState(device_id)) => {
                self.telemetry(&device_id, topic, payload, now_ms, &mut out);
            }
            Ok(Topic::TelemetryAvailability(device_id)) => {
                self.availability(device_id, topic, payload, now_ms, &mut out);
            }
            // An empty payload on a command topic is how a retained message
            // is cleared. It can't be a command, so there's nothing to log.
            Ok(Topic::HaSet(_) | Topic::Command { .. }) if payload.is_empty() => {
                debug!(topic, "ignoring an empty payload on a command topic");
            }
            Ok(Topic::HaSet(device_id)) => {
                self.ha_set(device_id, topic, payload, retained, now_ms, &mut out);
            }
            Ok(Topic::Command { device_id, .. }) => {
                self.observed_command(device_id, topic, payload, retained, now_ms);
            }
            Ok(Topic::HaDiscovery { .. }) => {
                self.stale_discovery(topic, payload, retained, &mut out);
            }
            // The router doesn't subscribe to these.
            Ok(Topic::HaState(_) | Topic::HaAvailability(_)) => {}
            // Something else under homeassistant/ that isn't a config topic
            // of ours: leave it alone.
            Err(_) if topic.starts_with("homeassistant/") => {}
            Err(error) => {
                self.reject(
                    None,
                    topic,
                    "bad_topic",
                    Some(error.to_string()),
                    payload,
                    now_ms,
                );
            }
        }
        out
    }

    fn telemetry(
        &mut self,
        device_id: &DeviceId,
        topic: &str,
        payload: &[u8],
        now_ms: i64,
        out: &mut Vec<Outgoing>,
    ) {
        let decoded = match decode(payload) {
            Ok(decoded) => decoded,
            Err(error) => {
                self.reject(
                    Some(device_id),
                    topic,
                    error.code(),
                    Some(error.to_string()),
                    payload,
                    now_ms,
                );
                return;
            }
        };
        let ts_ms = decoded.payload.ts.unix_millis();

        // A `ts` in the past is normal during replay. One well in the future
        // means the device's clock is wrong. The message is still stored.
        let ahead_ms = ts_ms - now_ms;
        if ahead_ms > self.config.future_ts_threshold.as_millis() as i64 {
            Counters::add(&self.shared.counters.messages_future_ts, 1);
            warn!(
                device = %device_id,
                ts = %decoded.payload.ts,
                ahead_s = ahead_ms / 1000,
                "message timestamp is in the future: check the device's clock"
            );
        }

        let mut reason = decoded.rejections.first().map(|r| r.reason.code());
        let mut problems: Vec<String> =
            decoded.rejections.iter().map(ToString::to_string).collect();
        let mut routed = BTreeMap::new();
        let mut chunk_filled = false;
        {
            let mut registry = lock(&self.shared.registry);
            let mut buffer = lock(&self.shared.buffer);
            for (sensor_id, value) in decoded.payload.readings {
                match registry.resolve(device_id, &sensor_id, Kind::Numeric) {
                    Ok(series) => {
                        chunk_filled |= buffer.push_reading(ReadingRow {
                            time_ms: ts_ms,
                            series,
                            value,
                        });
                        routed.insert(sensor_id, value);
                    }
                    Err(mismatch) => {
                        reason.get_or_insert("kind_mismatch");
                        problems.push(format!(
                            "readings[{:?}]: kind_mismatch (the series is {})",
                            sensor_id.as_str(),
                            mismatch.registered.as_str()
                        ));
                    }
                }
            }
            for (sensor_id, value) in decoded.payload.states.unwrap_or_default() {
                match registry.resolve(device_id, &sensor_id, Kind::Text) {
                    Ok(series) => buffer.push_text(TextRow {
                        time_ms: ts_ms,
                        series,
                        value: storable_text(&value),
                    }),
                    Err(mismatch) => {
                        reason.get_or_insert("kind_mismatch");
                        problems.push(format!(
                            "states[{:?}]: kind_mismatch (the series is {})",
                            sensor_id.as_str(),
                            mismatch.registered.as_str()
                        ));
                    }
                }
            }
        }
        if chunk_filled {
            self.shared.flush_now.notify_one();
        }

        // A partly bad message keeps its good rows, and is recorded once.
        if let Some(reason) = reason {
            self.reject(
                Some(device_id),
                topic,
                reason,
                Some(problems.join("; ")),
                payload,
                now_ms,
            );
        }

        if let Some(json) = self.ha.on_readings(device_id, ts_ms, now_ms, &routed) {
            out.push(ha_state(device_id.clone(), json));
        }
    }

    /// Passes a device's availability through to Home Assistant.
    fn availability(
        &mut self,
        device_id: DeviceId,
        topic: &str,
        payload: &[u8],
        now_ms: i64,
        out: &mut Vec<Outgoing>,
    ) {
        let Ok(availability) = Availability::from_payload(payload) else {
            self.reject(
                Some(&device_id),
                topic,
                "malformed",
                Some("availability is neither `online` nor `offline`".to_owned()),
                payload,
                now_ms,
            );
            return;
        };
        // Home Assistant only has entities for devices in the config.
        if self.config.device(&device_id).is_none() {
            debug!(device = %device_id, "availability from a device that isn't in the config");
            return;
        }
        out.push(Outgoing {
            topic: Topic::HaAvailability(device_id).to_string(),
            payload: availability.as_str().into(),
            retain: true,
        });
    }

    /// A command from Home Assistant on `ha/<device_id>/set`.
    fn ha_set(
        &mut self,
        device_id: DeviceId,
        topic: &str,
        payload: &[u8],
        retained: bool,
        now_ms: i64,
        out: &mut Vec<Outgoing>,
    ) {
        let Some(class) = self.class_of(&device_id) else {
            self.reject(
                Some(&device_id),
                topic,
                "unknown_device",
                Some("a command for a device that takes none".to_owned()),
                payload,
                now_ms,
            );
            return;
        };

        let verdict = if retained {
            Err("the command was retained".to_owned())
        } else if class != DeviceClass::Guarded {
            Err("not a guarded device: its commands go straight to its cmd/ topic".to_owned())
        } else {
            Command::from_json(payload)
                .map_err(|error| error.to_string())
                .and_then(|command| {
                    // OTA is the only command in V1, so its check is the
                    // whole of the per-device limits for now.
                    let Command::Ota(ota) = &command;
                    check_ota_url(&ota.url, &self.firmware_base_url)
                        .map(|()| command)
                        .map_err(|error| error.to_string())
                })
        };

        let (outcome, reason) = match verdict {
            Ok(command) => {
                // Forwarded in the same wrapped form, and never retained.
                let forward_topic = command.topic(device_id.clone()).to_string();
                let forward_payload = command.to_json().into_bytes();
                self.forwarded
                    .remember(&forward_topic, &forward_payload, now_ms);
                info!(device = %device_id, command = command.name(), "forwarding a command");
                out.push(Outgoing {
                    topic: forward_topic,
                    payload: forward_payload,
                    retain: false,
                });
                (Outcome::Forwarded, None)
            }
            Err(reason) => {
                warn!(device = %device_id, %reason, "rejected a command");
                (Outcome::Rejected, Some(reason))
            }
        };
        self.log_command(&device_id, topic, payload, class, outcome, reason, now_ms);
    }

    /// A command seen on `cmd/<device_id>/…`, where the router only listens.
    fn observed_command(
        &mut self,
        device_id: DeviceId,
        topic: &str,
        payload: &[u8],
        retained: bool,
        now_ms: i64,
    ) {
        let Some(class) = self.class_of(&device_id) else {
            self.reject(
                Some(&device_id),
                topic,
                "unknown_device",
                Some("a command for a device that takes none".to_owned()),
                payload,
                now_ms,
            );
            return;
        };

        let (outcome, reason) = if retained {
            // Devices drop these too. A retained command would replay every
            // time the device reconnects.
            warn!(device = %device_id, topic, "a retained command is on a cmd/ topic");
            (
                Outcome::Rejected,
                Some("the command was retained".to_owned()),
            )
        } else if class == DeviceClass::Direct {
            (Outcome::Observed, None)
        } else if self.forwarded.take(topic, payload, now_ms) {
            // The router's own forward coming back. It's already logged.
            return;
        } else {
            warn!(device = %device_id, topic, "a command for a guarded device didn't come through the router");
            (
                Outcome::Observed,
                Some("not forwarded by the router".to_owned()),
            )
        };
        self.log_command(&device_id, topic, payload, class, outcome, reason, now_ms);
    }

    /// A retained Discovery config the broker still holds. If the router
    /// published it and its sensor has since left the allowlist, clear it.
    fn stale_discovery(
        &mut self,
        topic: &str,
        payload: &[u8],
        retained: bool,
        out: &mut Vec<Outgoing>,
    ) {
        if retained
            && !payload.is_empty()
            && !self.discovery.contains_key(topic)
            && discovery::published_by_router(payload)
        {
            info!(
                topic,
                "clearing the Discovery config of a sensor that left the allowlist"
            );
            out.push(Outgoing {
                topic: topic.to_owned(),
                payload: Vec::new(),
                retain: true,
            });
        }
    }

    fn class_of(&self, device_id: &DeviceId) -> Option<DeviceClass> {
        self.config.device(device_id)?.class
    }

    #[allow(clippy::too_many_arguments)]
    fn log_command(
        &mut self,
        device_id: &DeviceId,
        topic: &str,
        payload: &[u8],
        class: DeviceClass,
        outcome: Outcome,
        reason: Option<String>,
        now_ms: i64,
    ) {
        let row = CommandRow {
            time_ms: now_ms,
            device_id: device_id.to_string(),
            topic: storable_text(topic),
            payload: storable_text(&String::from_utf8_lossy(payload)),
            class,
            outcome,
            reason,
        };
        if !lock(&self.shared.ops).push_command(row) {
            warn!(device = %device_id, topic, "the command log queue is full: this command is only in the log");
        }
    }

    /// Counts a message that couldn't be ingested, and stores it in the
    /// dead-letter queue if the rate limit allows.
    fn reject(
        &mut self,
        device_id: Option<&DeviceId>,
        topic: &str,
        reason: &str,
        detail: Option<String>,
        payload: &[u8],
        now_ms: i64,
    ) {
        Counters::add(&self.shared.counters.messages_rejected, 1);
        if !self.limiter.allow(device_id.map(DeviceId::as_str), now_ms) {
            debug!(
                topic,
                reason, "rejected a message (over the rate limit, not stored)"
            );
            return;
        }
        warn!(
            topic,
            reason,
            detail = detail.as_deref().unwrap_or(""),
            "rejected a message"
        );
        let row = RejectedRow {
            time_ms: now_ms,
            device_id: device_id.map(ToString::to_string),
            topic: storable_text(topic),
            reason: reason.to_owned(),
            detail: detail.as_deref().map(storable_text),
            payload: payload.to_vec(),
        };
        if !lock(&self.shared.ops).push_rejected(row) {
            debug!(
                topic,
                "the dead-letter queue is full: this message is only in the log"
            );
        }
    }
}

/// Postgres can't store a NUL character in a TEXT column, and one bad string
/// would fail the whole batch it's in. Replace any with U+FFFD.
fn storable_text(text: &str) -> String {
    text.replace('\0', "\u{fffd}")
}

fn ha_state(device_id: DeviceId, json: String) -> Outgoing {
    Outgoing {
        topic: Topic::HaState(device_id).to_string(),
        payload: json.into_bytes(),
        retain: true,
    }
}

#[cfg(test)]
mod tests;
