//! The running router: the MQTT session, wired to message handling, the
//! database writer and the health metrics.
//!
//! Spec: router note, *MQTT session* and *Handling failures*.

use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use rumqttc::{
    AsyncClient, Event, EventLoop, LastWill, MqttOptions, Outgoing as MqttOutgoing, Packet, QoS,
};
use telemetry_spec::topic::filter;
use telemetry_spec::{Availability, DeviceId, Timestamp, Topic};
use time::OffsetDateTime;
use tokio::sync::{mpsc, oneshot};
use tokio::time::MissedTickBehavior;
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};

use crate::config::Config;
use crate::db::ConnectInfo;
use crate::health;
use crate::ingest::{Ingest, Outgoing};
use crate::settings::{MQTT_LOGIN, PG_ROLE, Settings};
use crate::state::Shared;
use crate::writer::{StatsRequest, Writer};

/// How often the throttle windows are checked.
const TICK: Duration = Duration::from_millis(250);

/// How many outgoing requests may wait for the broker. While it's down,
/// publishes beyond this are dropped and logged.
const REQUEST_QUEUE: usize = 10_000;

/// The largest MQTT packet accepted or sent. A batched payload from a large
/// device is a few KB, and the client's default of 10KB is too close to that.
const MAX_PACKET_BYTES: usize = 1024 * 1024;

const MIN_RECONNECT: Duration = Duration::from_secs(1);
const MAX_RECONNECT: Duration = Duration::from_secs(30);

/// How long to wait for the health figures before publishing without them.
const STATS_TIMEOUT: Duration = Duration::from_secs(10);

/// Everything the router subscribes to, all at QoS 1.
///
/// The first three are the spec's. `homeassistant/#` is how the router finds
/// Discovery configs it published before and should now clear.
const SUBSCRIPTIONS: [&str; 4] = [
    filter::TELEMETRY_ALL,
    filter::HA_SET_ALL,
    filter::CMD_ALL,
    "homeassistant/#",
];

fn now_ms() -> i64 {
    (OffsetDateTime::now_utc().unix_timestamp_nanos() / 1_000_000) as i64
}

fn mqtt_options(settings: &Settings) -> Result<MqttOptions> {
    let mut options = MqttOptions::new(
        settings.mqtt_client_id.clone(),
        settings.mqtt_host.clone(),
        settings.mqtt_port,
    );
    match (&settings.mqtt_tls, &settings.mqtt_password) {
        // The client certificate is the login: its common name is `router`.
        (Some(tls), _) => {
            options.set_transport(tls.transport()?);
        }
        (None, Some(password)) => {
            options.set_credentials(MQTT_LOGIN, password.clone());
        }
        (None, None) => anyhow::bail!("no way to log in to the broker"),
    }
    options
        // A persistent session: the broker queues QoS 1 messages for this
        // client ID while the router is away.
        .set_clean_session(false)
        // Ack each message once it's been handled, not on receipt.
        .set_manual_acks(true)
        .set_keep_alive(Duration::from_secs(30))
        .set_max_packet_size(MAX_PACKET_BYTES, MAX_PACKET_BYTES)
        // If the router dies, the hub's entities go unavailable.
        .set_last_will(LastWill::new(
            Topic::TelemetryAvailability(DeviceId::hub()).to_string(),
            Availability::LAST_WILL.as_str(),
            QoS::AtLeastOnce,
            true,
        ));
    Ok(options)
}

fn publish(client: &AsyncClient, message: Outgoing) {
    if let Err(error) = client.try_publish(
        message.topic.as_str(),
        QoS::AtLeastOnce,
        message.retain,
        message.payload,
    ) {
        warn!(topic = message.topic, %error, "couldn't queue a publish");
    }
}

/// Runs the router until `shutdown` is cancelled.
///
/// On shutdown it stops taking messages, marks the hub offline, and flushes
/// everything buffered to the database before returning. Messages that
/// arrive while it's down are queued by the broker for its persistent
/// session.
pub async fn run(settings: Settings, config: Config, shutdown: CancellationToken) -> Result<()> {
    // First, so a missing certificate stops start-up before anything runs.
    let options = mqtt_options(&settings)?;
    let config = Arc::new(config);
    let shared = Arc::new(Shared::new(
        settings.buffer_max_bytes,
        settings.flush_max_rows,
    ));

    // The database writer has its own stop signal, so it can do its final
    // flush after message handling has stopped.
    let writer_stop = CancellationToken::new();
    let (stats_tx, stats_rx) = mpsc::channel::<StatsRequest>(4);
    let writer = Writer::new(
        Arc::clone(&shared),
        Arc::clone(&config),
        ConnectInfo {
            host: settings.pg_host.clone(),
            port: settings.pg_port,
            database: settings.pg_database.clone(),
            user: PG_ROLE.to_owned(),
            password: settings.pg_password.clone(),
        },
    );
    let writer_task =
        tokio::spawn(writer.run(settings.flush_interval, stats_rx, writer_stop.clone()));

    let (client, eventloop) = AsyncClient::new(options, REQUEST_QUEUE);

    let health_task = tokio::spawn(publish_health(
        client.clone(),
        Arc::clone(&shared),
        stats_tx,
        settings.health_interval,
    ));

    let ingest = Ingest::new(
        Arc::clone(&config),
        settings.firmware_base_url.clone(),
        Arc::clone(&shared),
    );
    info!(
        devices = config.devices.len(),
        client_id = settings.mqtt_client_id,
        "the router is starting"
    );
    session(client, eventloop, ingest, &shutdown).await;

    health_task.abort();
    writer_stop.cancel();
    if let Err(error) = writer_task.await {
        warn!(%error, "the database writer ended badly");
    }
    info!("the router has stopped");
    Ok(())
}

/// The MQTT loop: receive, handle, ack, publish. Reconnects with backoff.
async fn session(
    client: AsyncClient,
    mut eventloop: EventLoop,
    mut ingest: Ingest,
    shutdown: &CancellationToken,
) {
    let mut tick = tokio::time::interval(TICK);
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut reconnect_delay = MIN_RECONNECT;

    loop {
        tokio::select! {
            () = shutdown.cancelled() => break,
            _ = tick.tick() => {
                for message in ingest.tick(now_ms()) {
                    publish(&client, message);
                }
            }
            event = eventloop.poll() => match event {
                Ok(Event::Incoming(Packet::ConnAck(ack))) => {
                    info!(session_present = ack.session_present, "connected to the broker");
                    reconnect_delay = MIN_RECONNECT;
                    // Subscribing again is harmless when the session was
                    // kept, and makes the broker resend retained messages:
                    // every device's availability, and any stale Discovery
                    // configs.
                    let filters = SUBSCRIPTIONS
                        .iter()
                        .map(|filter| rumqttc::SubscribeFilter::new((*filter).to_owned(), QoS::AtLeastOnce));
                    if let Err(error) = client.try_subscribe_many(filters) {
                        warn!(%error, "couldn't queue the subscriptions");
                    }
                    for message in ingest.on_connect() {
                        publish(&client, message);
                    }
                }
                Ok(Event::Incoming(Packet::Publish(message))) => {
                    let out = ingest.handle(
                        &message.topic,
                        &message.payload,
                        message.retain,
                        now_ms(),
                    );
                    // Ack as soon as the message is parsed and buffered, not
                    // once its rows are committed. That keeps delivery going
                    // while the database is down.
                    if let Err(error) = client.try_ack(&message) {
                        warn!(%error, "couldn't queue an ack: the broker will redeliver");
                    }
                    for message in out {
                        publish(&client, message);
                    }
                }
                Ok(_) => {}
                Err(error) => {
                    warn!(%error, retry_in = ?reconnect_delay, "the broker connection failed");
                    tokio::select! {
                        () = shutdown.cancelled() => break,
                        () = tokio::time::sleep(reconnect_delay) => {}
                    }
                    reconnect_delay = (reconnect_delay * 2).min(MAX_RECONNECT);
                }
            }
        }
    }

    // A clean stop doesn't trigger the Last Will, so say it ourselves.
    publish(
        &client,
        Outgoing {
            topic: Topic::TelemetryAvailability(DeviceId::hub()).to_string(),
            payload: Availability::Offline.as_str().into(),
            retain: true,
        },
    );
    let _ = client.try_disconnect();
    let goodbye = async {
        loop {
            match eventloop.poll().await {
                Ok(Event::Outgoing(MqttOutgoing::Disconnect)) | Err(_) => break,
                Ok(_) => {}
            }
        }
    };
    if tokio::time::timeout(Duration::from_secs(2), goodbye)
        .await
        .is_err()
    {
        debug!("the broker didn't take the disconnect in time");
    }
}

/// Publishes the health metrics as device `hub`, every `interval`.
async fn publish_health(
    client: AsyncClient,
    shared: Arc<Shared>,
    stats_requests: mpsc::Sender<StatsRequest>,
    interval: Duration,
) {
    let mut timer = tokio::time::interval(interval);
    timer.set_missed_tick_behavior(MissedTickBehavior::Delay);
    // The first tick fires at once. Skip it: there's nothing to report yet.
    timer.tick().await;
    loop {
        timer.tick().await;

        // Ask the writer for the sizes. No answer in time, or no database,
        // means the counters go out on their own.
        let (reply_tx, reply_rx) = oneshot::channel();
        let stats = match stats_requests.try_send(reply_tx) {
            Ok(()) => tokio::time::timeout(STATS_TIMEOUT, reply_rx)
                .await
                .ok()
                .and_then(Result::ok)
                .flatten(),
            Err(_) => None,
        };

        let Ok(ts) = Timestamp::new(OffsetDateTime::now_utc()) else {
            continue;
        };
        let payload = health::payload(ts, &shared, stats.as_ref());
        match payload.to_json() {
            Ok(json) => publish(
                &client,
                Outgoing {
                    topic: Topic::TelemetryState(DeviceId::hub()).to_string(),
                    payload: json.into_bytes(),
                    retain: false,
                },
            ),
            Err(error) => warn!(%error, "couldn't encode the health metrics"),
        }
    }
}
