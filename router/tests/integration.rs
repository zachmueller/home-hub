//! The router against the real dev stack: Mosquitto and TimescaleDB.
//!
//! Each test is a row of the router note's failure table. They need the dev
//! stack up and its `.env` in the environment, so they're ignored by
//! default. Run them with `make test-integration`.
//!
//! The router runs in-process, logging in as `router`. The test side logs in
//! as `admin`, so it can publish as any device and watch every topic. Both
//! connect over TLS with the dev stack's client certificates (`make
//! dev-certs`), as everything does. Each
//! test uses device IDs of its own, so tests don't see each other's data and
//! nothing needs cleaning up between runs.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use router::app;
use router::config::Config;
use router::settings::Settings;
use router::tls::TlsFiles;
use rumqttc::{AsyncClient, Event, MqttOptions, Packet, QoS};
use serde_json::Value;
use telemetry_spec::Timestamp;
use time::OffsetDateTime;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

const FIRMWARE_BASE_URL: &str = "http://hub.test.invalid:8080/firmware/";
const SHA: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
const TIMESCALEDB_CONTAINER: &str = "home-hub-dev-timescaledb-1";
const HUB_AVAILABILITY: &str = "telemetry/hub/availability";
const HUB_STATE: &str = "telemetry/hub/state";

/// The tests share one broker, one database and the router's one client ID,
/// so only one runs at a time.
static ONE_AT_A_TIME: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn env(name: &str) -> String {
    std::env::var(name)
        .unwrap_or_else(|_| panic!("{name} is not set: run these with `make test-integration`"))
}

/// A file in the dev stack's throwaway certificates (`make dev-certs`).
fn dev_cert(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../dev/certs")
        .join(name)
}

/// The CA and a login's certificate and key.
fn tls_files(login: &str) -> TlsFiles {
    TlsFiles {
        ca: dev_cert("ca.pem"),
        cert: dev_cert(&format!("{login}.pem")),
        key: dev_cert(&format!("{login}.key")),
    }
}

/// A device or sensor ID that no other test or earlier run has used.
fn unique(prefix: &str) -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    format!("it_{prefix}_{nanos}")
}

fn now() -> Timestamp {
    Timestamp::new(OffsetDateTime::now_utc()).unwrap()
}

fn telemetry(ts: Timestamp, readings: &str) -> String {
    format!(r#"{{"v":1,"ts":"{ts}","readings":{readings}}}"#)
}

// --- The test's MQTT client --------------------------------------------------

#[derive(Clone, Debug)]
struct Message {
    topic: String,
    payload: Vec<u8>,
    retained: bool,
}

impl Message {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.payload).into_owned()
    }

    fn json(&self) -> Value {
        serde_json::from_slice(&self.payload).unwrap_or(Value::Null)
    }
}

/// An `admin` client that sees every topic.
struct Bench {
    client: AsyncClient,
    messages: mpsc::UnboundedReceiver<Message>,
    /// Every message taken off the queue so far, including the ones a wait
    /// skipped over.
    seen: Vec<Message>,
}

impl Bench {
    async fn connect() -> Self {
        let mut options = MqttOptions::new(
            unique("bench"),
            env("MQTT_HOST"),
            env("MQTT_PORT").parse().unwrap(),
        );
        options
            .set_transport(tls_files("admin").transport().unwrap())
            .set_clean_session(true)
            .set_max_packet_size(1024 * 1024, 1024 * 1024);
        let (client, mut eventloop) = AsyncClient::new(options, 1_000);
        client.subscribe("#", QoS::AtLeastOnce).await.unwrap();

        let (tx, messages) = mpsc::unbounded_channel();
        let (subscribed_tx, subscribed_rx) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            let mut subscribed_tx = Some(subscribed_tx);
            loop {
                match eventloop.poll().await {
                    Ok(Event::Incoming(Packet::SubAck(_))) => {
                        if let Some(done) = subscribed_tx.take() {
                            let _ = done.send(());
                        }
                    }
                    Ok(Event::Incoming(Packet::Publish(publish))) => {
                        let message = Message {
                            topic: publish.topic,
                            payload: publish.payload.to_vec(),
                            retained: publish.retain,
                        };
                        if tx.send(message).is_err() {
                            break;
                        }
                    }
                    Ok(_) => {}
                    Err(_) => tokio::time::sleep(Duration::from_millis(200)).await,
                }
            }
        });
        tokio::time::timeout(Duration::from_secs(10), subscribed_rx)
            .await
            .expect("the broker didn't accept the test client: is the dev stack up?")
            .unwrap();
        Self {
            client,
            messages,
            seen: Vec::new(),
        }
    }

    /// Every message seen so far that matches.
    fn seen(&self, matches: impl Fn(&Message) -> bool) -> Vec<Message> {
        self.seen.iter().filter(|m| matches(m)).cloned().collect()
    }

    async fn publish(&self, topic: &str, payload: &str) {
        self.client
            .publish(topic, QoS::AtLeastOnce, false, payload)
            .await
            .unwrap();
    }

    async fn publish_retained(&self, topic: &str, payload: &str) {
        self.client
            .publish(topic, QoS::AtLeastOnce, true, payload)
            .await
            .unwrap();
    }

    /// Waits for a message that matches, skipping the ones that don't.
    async fn wait_for(&mut self, what: &str, matches: impl Fn(&Message) -> bool) -> Message {
        let wait = async {
            loop {
                let message = self.messages.recv().await.expect("the test client stopped");
                self.seen.push(message.clone());
                if matches(&message) {
                    return message;
                }
            }
        };
        tokio::time::timeout(Duration::from_secs(30), wait)
            .await
            .unwrap_or_else(|_| panic!("timed out waiting for {what}"))
    }

    /// Like [`Bench::wait_for`], but a message that already went by while
    /// waiting for something else counts too.
    async fn eventually(&mut self, what: &str, matches: impl Fn(&Message) -> bool) -> Message {
        if let Some(message) = self.seen.iter().rev().find(|m| matches(m)) {
            return message.clone();
        }
        self.wait_for(what, matches).await
    }

    /// Takes in everything that arrives within `duration`.
    async fn listen_for(&mut self, duration: Duration) {
        let deadline = tokio::time::Instant::now() + duration;
        while let Ok(Some(message)) = tokio::time::timeout_at(deadline, self.messages.recv()).await
        {
            self.seen.push(message);
        }
    }

    /// Waits for a health message from the router that matches.
    async fn wait_for_health(&mut self, what: &str, matches: impl Fn(&Value) -> bool) -> Value {
        self.wait_for(what, |m| {
            m.topic == HUB_STATE && matches(&m.json()["readings"])
        })
        .await
        .json()["readings"]
            .clone()
    }
}

// --- The router under test ---------------------------------------------------

struct RunningRouter {
    stop: CancellationToken,
    task: JoinHandle<anyhow::Result<()>>,
}

impl RunningRouter {
    /// Starts the router and waits until it has subscribed.
    async fn start(bench: &mut Bench, config: &str, overrides: &[(&str, &str)]) -> Self {
        let overrides: BTreeMap<String, String> = overrides
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect();
        let settings = Settings::from_lookup(|name| {
            if let Some(value) = overrides.get(name) {
                return Some(value.clone());
            }
            let path = |file: &str| Some(dev_cert(file).to_str().unwrap().to_owned());
            match name {
                // .env's paths are relative to the repo's root, and tests
                // run from the crate's folder.
                "MQTT_CA_FILE" => path("ca.pem"),
                "MQTT_CERT_FILE" => path("router.pem"),
                "MQTT_KEY_FILE" => path("router.key"),
                "FIRMWARE_BASE_URL" => Some(FIRMWARE_BASE_URL.to_owned()),
                "ROUTER_FLUSH_INTERVAL" => Some("200ms".to_owned()),
                "ROUTER_HEALTH_INTERVAL" => Some("1s".to_owned()),
                "ROUTER_CONFIG" => None,
                _ => std::env::var(name).ok(),
            }
        })
        .unwrap();
        let config = Config::parse(config).unwrap();

        // The router publishes the hub's availability straight after its
        // subscriptions, so seeing `online` means it's ready. Reset it first,
        // so a value left by an earlier run can't be mistaken for that.
        bench.publish_retained(HUB_AVAILABILITY, "offline").await;
        bench
            .wait_for("the availability reset", |m| {
                m.topic == HUB_AVAILABILITY && m.text() == "offline"
            })
            .await;

        let stop = CancellationToken::new();
        let task = tokio::spawn(app::run(settings, config, stop.clone()));
        bench
            .wait_for("the router to come up", |m| {
                m.topic == HUB_AVAILABILITY && m.text() == "online"
            })
            .await;
        Self { stop, task }
    }

    /// Stops the router the way SIGTERM does, and waits for its final flush.
    async fn stop(self) {
        self.stop.cancel();
        tokio::time::timeout(Duration::from_secs(20), self.task)
            .await
            .expect("the router didn't stop")
            .unwrap()
            .unwrap();
    }
}

// --- The database, read as its owner ---------------------------------------------

async fn database() -> tokio_postgres::Client {
    // Keep trying for a while: the outage test restarts the database.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    loop {
        let attempt = tokio_postgres::Config::new()
            .host(env("PG_HOST"))
            .port(env("PG_PORT").parse().unwrap())
            .dbname(env("PG_DATABASE"))
            .user(env("PG_OWNER_USER"))
            .password(env("PG_OWNER_PASSWORD"))
            .connect(tokio_postgres::NoTls)
            .await;
        match attempt {
            Ok((client, connection)) => {
                tokio::spawn(connection);
                return client;
            }
            Err(error) if tokio::time::Instant::now() > deadline => {
                panic!("connecting to the dev database: is the dev stack up? {error}")
            }
            Err(_) => tokio::time::sleep(Duration::from_millis(500)).await,
        }
    }
}

async fn count(db: &tokio_postgres::Client, sql: &str, device: &str) -> i64 {
    db.query_one(sql, &[&device]).await.unwrap().get(0)
}

/// Polls until the count reaches `expected`, then checks it stays there.
async fn wait_for_count(db: &tokio_postgres::Client, sql: &str, device: &str, expected: i64) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        let found = count(db, sql, device).await;
        if found == expected {
            return;
        }
        assert!(
            found < expected && tokio::time::Instant::now() < deadline,
            "expected {expected} rows, found {found}: {sql}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

const READINGS_FOR: &str = "SELECT count(*) FROM readings WHERE device_id = $1";
const REJECTED_FOR: &str = "SELECT count(*) FROM rejected_messages WHERE device_id = $1";

fn docker(args: &[&str]) {
    let output = Command::new("docker").args(args).output().unwrap();
    assert!(
        output.status.success(),
        "docker {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// Starts TimescaleDB again when dropped, so a failed test doesn't leave the
/// dev stack without its database.
struct DatabaseOutage;

impl DatabaseOutage {
    fn begin() -> Self {
        docker(&["stop", TIMESCALEDB_CONTAINER]);
        Self
    }

    fn end(self) {
        // Dropping does the work.
    }
}

impl Drop for DatabaseOutage {
    fn drop(&mut self) {
        let _ = Command::new("docker")
            .args(["start", TIMESCALEDB_CONTAINER])
            .output();
    }
}

// --- The tests -----------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the dev stack: run with `make test-integration`"]
async fn a_message_flows_to_the_database_and_to_home_assistant() {
    let _guard = ONE_AT_A_TIME.lock().await;
    let device = unique("flow");
    let config = format!(
        r#"
[[device]]
id = "{device}"
class = "guarded"

[[route]]
device = "{device}"
sensors = ["grid_import_w"]
throttle = "0s"

[route.discovery]
grid_import_w = {{ device_class = "power", unit = "W" }}
"#
    );
    let mut bench = Bench::connect().await;
    let db = database().await;
    let router = RunningRouter::start(&mut bench, &config, &[]).await;

    // The Discovery config for the allowlisted sensor went out as the router
    // came up.
    let discovery_topic = format!("homeassistant/sensor/{device}/grid_import_w/config");
    let discovery = bench.seen(|m| m.topic == discovery_topic);
    assert_eq!(discovery.len(), 1, "one Discovery config for the sensor");
    assert_eq!(
        discovery[0].json()["state_topic"],
        format!("ha/{device}/state")
    );
    assert_eq!(discovery[0].json()["unit_of_measurement"], "W");

    let ts = now();
    bench
        .publish_retained(&format!("telemetry/{device}/availability"), "online")
        .await;
    bench
        .publish(
            &format!("telemetry/{device}/state"),
            &format!(
                r#"{{"v":1,"ts":"{ts}","readings":{{"grid_import_w":220.5,"pv_power_w":3412.0}},"states":{{"firmware":"V100"}}}}"#
            ),
        )
        .await;

    // Home Assistant gets the allowlisted sensor only, and the availability.
    let state = bench
        .wait_for("the ha state", |m| m.topic == format!("ha/{device}/state"))
        .await;
    assert_eq!(state.text(), r#"{"grid_import_w":220.5}"#);
    let availability = bench
        .eventually("the ha availability", |m| {
            m.topic == format!("ha/{device}/availability")
        })
        .await;
    assert_eq!(availability.text(), "online");

    // The database gets everything, at the sample time.
    wait_for_count(&db, READINGS_FOR, &device, 2).await;
    let row = db
        .query_one(
            "SELECT value, time FROM readings WHERE device_id = $1 AND sensor_id = 'pv_power_w'",
            &[&device],
        )
        .await
        .unwrap();
    assert_eq!(row.get::<_, f64>(0), 3412.0);
    assert_eq!(
        Timestamp::new(row.get::<_, OffsetDateTime>(1)).unwrap(),
        ts,
        "the row has the payload's timestamp, not the arrival time"
    );
    let text: String = db
        .query_one(
            "SELECT t.value FROM sensor_text t JOIN series s USING (series_id)
             WHERE s.device_id = $1 AND s.sensor_id = 'firmware'",
            &[&device],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(text, "V100");

    // The series were registered, with the Discovery metadata where known.
    let unit: Option<String> = db
        .query_one(
            "SELECT unit FROM series WHERE device_id = $1 AND sensor_id = 'grid_import_w'",
            &[&device],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(unit.as_deref(), Some("W"));

    // The router reports its own health as device `hub`, with every metric
    // in the note's table, and that is stored like any other device's data.
    let health = bench
        .wait_for_health("a health message with the sizes", |r| {
            r.get("db_total_bytes").is_some()
        })
        .await;
    for metric in [
        "db_open_chunk_bytes",
        "db_total_bytes",
        "db_rows_per_day",
        "db_duplicates_dropped",
        "buffer_rows_dropped",
        "messages_rejected",
    ] {
        assert!(
            health.get(metric).is_some(),
            "{metric} is missing: {health}"
        );
    }
    assert!(health["db_total_bytes"].as_f64().unwrap() > 0.0);
    wait_for_count(
        &db,
        "SELECT count(*) FROM series WHERE device_id = $1 AND sensor_id = 'db_total_bytes'",
        "hub",
        1,
    )
    .await;

    router.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the dev stack: run with `make test-integration`"]
async fn a_redelivered_message_adds_no_row_and_is_counted() {
    let _guard = ONE_AT_A_TIME.lock().await;
    let device = unique("dup");
    let mut bench = Bench::connect().await;
    let db = database().await;
    let router = RunningRouter::start(&mut bench, "", &[]).await;

    let message = telemetry(now(), r#"{"pv_power_w":1.0,"grid_power_w":2.0}"#);
    let topic = format!("telemetry/{device}/state");
    bench.publish(&topic, &message).await;
    wait_for_count(&db, READINGS_FOR, &device, 2).await;

    // The same message again, as a QoS 1 redelivery would be.
    bench.publish(&topic, &message).await;
    let health = bench
        .wait_for_health("the duplicates to be counted", |r| {
            r["db_duplicates_dropped"].as_f64().unwrap_or(0.0) >= 2.0
        })
        .await;
    assert_eq!(health["db_duplicates_dropped"], 2.0);
    assert_eq!(count(&db, READINGS_FOR, &device).await, 2, "no new rows");

    router.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the dev stack: run with `make test-integration`"]
async fn nothing_published_while_the_router_is_down_is_lost() {
    let _guard = ONE_AT_A_TIME.lock().await;
    let device = unique("restart");
    let topic = format!("telemetry/{device}/state");
    let mut bench = Bench::connect().await;
    let db = database().await;

    let router = RunningRouter::start(&mut bench, "", &[]).await;
    bench
        .publish(&topic, &telemetry(now(), r#"{"counter":0}"#))
        .await;
    wait_for_count(&db, READINGS_FOR, &device, 1).await;

    // A restart, mid-stream. The stop flushes what was buffered.
    router.stop().await;
    for n in 1..=20 {
        tokio::time::sleep(Duration::from_millis(5)).await;
        bench
            .publish(&topic, &telemetry(now(), &format!(r#"{{"counter":{n}}}"#)))
            .await;
    }
    // Nothing can have been stored: the router isn't running.
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(count(&db, READINGS_FOR, &device).await, 1);

    // The broker queued them for the persistent session.
    let router = RunningRouter::start(&mut bench, "", &[]).await;
    wait_for_count(&db, READINGS_FOR, &device, 21).await;
    let distinct = count(
        &db,
        "SELECT count(DISTINCT value) FROM readings WHERE device_id = $1",
        &device,
    )
    .await;
    assert_eq!(distinct, 21, "every message arrived, each once");

    router.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the dev stack: run with `make test-integration`"]
async fn a_database_outage_is_buffered_then_capped_then_drained() {
    let _guard = ONE_AT_A_TIME.lock().await;
    let device = unique("outage");
    let topic = format!("telemetry/{device}/state");
    let config = format!(
        r#"
[[device]]
id = "{device}"
class = "guarded"

[[route]]
device = "{device}"
sensors = ["seq"]
throttle = "0s"
"#
    );
    let mut bench = Bench::connect().await;
    let db = database().await;
    // Room for 400 rows, so the cap is easy to pass.
    let cap_rows = 400;
    let router = RunningRouter::start(
        &mut bench,
        &config,
        &[("ROUTER_BUFFER_MAX_BYTES", &(cap_rows * 24).to_string())],
    )
    .await;

    bench
        .publish(&topic, &telemetry(now(), r#"{"seq":0}"#))
        .await;
    wait_for_count(&db, READINGS_FOR, &device, 1).await;
    drop(db);

    let outage = DatabaseOutage::begin();

    // Home Assistant routing keeps working with the database down.
    bench
        .publish(&topic, &telemetry(now(), r#"{"seq":1}"#))
        .await;
    let state = bench
        .wait_for("an ha state during the outage", |m| {
            m.topic == format!("ha/{device}/state") && m.text() == r#"{"seq":1.0}"#
        })
        .await;
    assert!(!state.retained);

    // The buffer grows…
    bench
        .wait_for_health("the buffer to hold rows", |r| {
            r["buffer_rows"].as_f64().unwrap_or(0.0) > 0.0 && r.get("db_total_bytes").is_none()
        })
        .await;

    // …and past the cap it drops the oldest rows and counts them. Each
    // message carries 10 readings, so 100 messages is 1,000 rows.
    let sent_messages = 100;
    for n in 2..2 + sent_messages {
        let readings: Vec<String> = (0..10)
            .map(|i| format!(r#""s{i}":{n}"#))
            .chain(std::iter::once(format!(r#""seq":{n}"#)))
            .collect();
        tokio::time::sleep(Duration::from_millis(2)).await;
        bench
            .publish(
                &topic,
                &telemetry(now(), &format!("{{{}}}", readings.join(","))),
            )
            .await;
    }
    let health = bench
        .wait_for_health("rows to be dropped at the cap", |r| {
            r["buffer_rows_dropped"].as_f64().unwrap_or(0.0) > 0.0
        })
        .await;
    assert!(
        health["buffer_rows"].as_f64().unwrap() <= cap_rows as f64,
        "the buffer stays under its cap: {health}"
    );
    let last = 1 + sent_messages;
    bench
        .eventually("the last message to reach Home Assistant", |m| {
            m.topic == format!("ha/{device}/state") && m.text() == format!(r#"{{"seq":{last}.0}}"#)
        })
        .await;

    // The database comes back, and the buffer drains.
    outage.end();
    bench
        .wait_for_health("the buffer to drain", |r| {
            r["buffer_rows"].as_f64() == Some(0.0) && r.get("db_total_bytes").is_some()
        })
        .await;

    let db = database().await;
    let stored = count(&db, READINGS_FOR, &device).await;
    let sent_rows = 2 + sent_messages * 11;
    assert!(
        stored > 1 && stored < sent_rows,
        "some rows were dropped and the rest stored: {stored} of {sent_rows}"
    );
    // What survived is the newest data.
    let newest: f64 = db
        .query_one(
            "SELECT max(value) FROM readings WHERE device_id = $1 AND sensor_id = 'seq'",
            &[&device],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(newest, last as f64);

    router.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the dev stack: run with `make test-integration`"]
async fn bad_messages_are_dead_lettered_under_the_rate_limit() {
    let _guard = ONE_AT_A_TIME.lock().await;
    let device = unique("bad");
    let noisy = unique("noisy");
    let topic = format!("telemetry/{device}/state");
    let mut bench = Bench::connect().await;
    let db = database().await;
    let router = RunningRouter::start(&mut bench, "", &[]).await;

    let ts = now();
    bench.publish(&topic, "this is not json").await;
    bench
        .publish(&topic, &format!(r#"{{"v":2,"ts":"{ts}","readings":{{}}}}"#))
        .await;
    // A string in `readings` is in the wrong map. The good value is kept.
    bench
        .publish(
            &topic,
            &telemetry(ts, r#"{"pv_power_w":3412.0,"firmware":"V100"}"#),
        )
        .await;

    wait_for_count(&db, REJECTED_FOR, &device, 3).await;
    let rows = db
        .query(
            "SELECT reason, detail, payload FROM rejected_messages
             WHERE device_id = $1 ORDER BY time, reason",
            &[&device],
        )
        .await
        .unwrap();
    let mut reasons: Vec<String> = rows.iter().map(|row| row.get(0)).collect();
    reasons.sort();
    assert_eq!(reasons, ["malformed", "unknown_version", "wrong_map"]);
    let malformed = rows
        .iter()
        .find(|row| row.get::<_, String>(0) == "malformed")
        .unwrap();
    assert_eq!(
        malformed.get::<_, Vec<u8>>(2),
        b"this is not json",
        "the raw payload is kept"
    );
    let partly_bad = rows
        .iter()
        .find(|row| row.get::<_, String>(0) == "wrong_map")
        .unwrap();
    assert_eq!(
        partly_bad.get::<_, Option<String>>(1).as_deref(),
        Some(r#"readings["firmware"]: wrong_map"#)
    );
    wait_for_count(&db, READINGS_FOR, &device, 1).await;

    // A device publishing junk can't flood the table: 10 a minute are
    // stored, and all are counted.
    let noisy_topic = format!("telemetry/{noisy}/state");
    for _ in 0..40 {
        bench.publish(&noisy_topic, "junk").await;
    }
    let mut counted = 0.0;
    while counted < 43.0 {
        let health = bench
            .wait_for_health("the rejections to be counted", |r| {
                r["messages_rejected"].as_f64().unwrap_or(0.0) > 0.0
            })
            .await;
        counted += health["messages_rejected"].as_f64().unwrap();
    }
    assert_eq!(counted, 43.0, "every rejected message is counted");
    tokio::time::sleep(Duration::from_millis(500)).await;
    let stored = count(&db, REJECTED_FOR, &noisy).await;
    // 10, or up to 20 if the 40 messages happened to straddle a minute.
    assert!(
        (10..=20).contains(&stored),
        "the rate limit holds: {stored} of 40 stored"
    );

    router.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the dev stack: run with `make test-integration`"]
async fn ota_commands_are_validated_logged_and_forwarded() {
    let _guard = ONE_AT_A_TIME.lock().await;
    // The broker only lets the router write the cmd/ topic of a device its
    // ACL lists as guarded, so this test can't use a device of its own. Each
    // run marks its commands with a version no other run has used instead.
    let device = "sigen_inverter";
    let run = unique("run");
    let config = format!("[[device]]\nid = \"{device}\"\nclass = \"guarded\"\n");
    let set_topic = format!("ha/{device}/set");
    let cmd_topic = format!("cmd/{device}/ota");
    let ota =
        |url: &str| format!(r#"{{"ota":{{"url":"{url}","sha256":"{SHA}","version":"{run}"}}}}"#);
    let good = ota(&format!("{FIRMWARE_BASE_URL}sigen-esp32/0.3.1.bin"));
    let bad = ota("http://elsewhere.test.invalid/firmware/sigen-esp32/0.3.1.bin");
    const COMMANDS_IN_RUN: &str = "SELECT count(*) FROM commands
         WHERE device_id = 'sigen_inverter' AND payload LIKE '%' || $1 || '%'";

    let mut bench = Bench::connect().await;
    let db = database().await;

    // A retained command is waiting on the topic before the router
    // subscribes. It must be rejected, however good it looks.
    //
    // This router uses a client ID of its own. The broker marks a message as
    // retained only when it's sent because of a new subscription, and the
    // usual `router` session already has one, so it would get this message
    // from its queue, unmarked.
    let client_id = unique("router");
    bench.publish_retained(&set_topic, &good).await;
    let router = RunningRouter::start(
        &mut bench,
        &config,
        &[("ROUTER_MQTT_CLIENT_ID", &client_id)],
    )
    .await;
    wait_for_count(&db, COMMANDS_IN_RUN, &run, 1).await;
    let row = db
        .query_one(
            "SELECT outcome, reason, class, topic FROM commands
             WHERE payload LIKE '%' || $1 || '%'",
            &[&run],
        )
        .await
        .unwrap();
    assert_eq!(row.get::<_, String>(0), "rejected");
    assert_eq!(
        row.get::<_, Option<String>>(1).as_deref(),
        Some("the command was retained")
    );
    assert_eq!(row.get::<_, String>(2), "guarded");
    assert_eq!(row.get::<_, String>(3), set_topic);
    // Clear it, so it isn't there for the next run. The empty payload that
    // does so isn't a command, and isn't logged as one.
    bench.publish_retained(&set_topic, "").await;

    // A bad URL: logged as rejected, and nothing reaches the device.
    bench.publish(&set_topic, &bad).await;
    wait_for_count(&db, COMMANDS_IN_RUN, &run, 2).await;
    let reason: Option<String> = db
        .query_one("SELECT reason FROM commands WHERE payload = $1", &[&bad])
        .await
        .unwrap()
        .get(0);
    assert_eq!(
        reason.as_deref(),
        Some("the URL isn't on the hub's firmware server")
    );

    // A good one: forwarded to the device in the same wrapped form, not
    // retained, and logged.
    bench.publish(&set_topic, &good).await;
    let forwarded = bench
        .wait_for("the forwarded command", |m| m.topic == cmd_topic)
        .await;
    assert_eq!(forwarded.text(), good);
    assert!(!forwarded.retained);
    wait_for_count(&db, COMMANDS_IN_RUN, &run, 3).await;
    let outcome: String = db
        .query_one(
            "SELECT outcome FROM commands WHERE payload LIKE '%' || $1 || '%'
             ORDER BY time DESC LIMIT 1",
            &[&run],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(outcome, "forwarded");

    // That was the only thing ever sent to the device: neither the retained
    // nor the bad command got through, and the forward wasn't logged twice
    // when it came back on the router's own cmd/# subscription.
    bench.listen_for(Duration::from_secs(1)).await;
    let sent_to_device = bench.seen(|m| m.topic.starts_with(&format!("cmd/{device}/")));
    assert_eq!(sent_to_device.len(), 1, "{sent_to_device:?}");
    assert_eq!(count(&db, COMMANDS_IN_RUN, &run).await, 3);

    router.stop().await;
    forget_session(&client_id).await;
}

/// Removes a persistent session from the broker, by connecting once with
/// the same client ID and a clean session.
async fn forget_session(client_id: &str) {
    let mut options = MqttOptions::new(
        client_id,
        env("MQTT_HOST"),
        env("MQTT_PORT").parse().unwrap(),
    );
    options
        .set_transport(tls_files("router").transport().unwrap())
        .set_clean_session(true);
    let (client, mut eventloop) = AsyncClient::new(options, 10);
    let connected = async {
        loop {
            if let Ok(Event::Incoming(Packet::ConnAck(_))) = eventloop.poll().await {
                break;
            }
        }
        let _ = client.disconnect().await;
        while eventloop.poll().await.is_ok() {}
    };
    let _ = tokio::time::timeout(Duration::from_secs(5), connected).await;
}
