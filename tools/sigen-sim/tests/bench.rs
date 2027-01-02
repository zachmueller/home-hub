//! The end-to-end bench test: a fake inverter, the simulated firmware, the
//! router, TimescaleDB and Home Assistant, all on this machine.
//!
//! Two `fake-modbus` servers replay a sunny morning from the archive. The
//! second one (B) has the same serial and stands in for the inverter at a
//! new address. `sigen-sim` polls A and publishes to the dev Mosquitto as
//! `sigen_inverter`. The router runs in-process with the Pi's
//! `deploy/router.toml`, and the dev Home Assistant has the Pi's alerts.
//!
//! In order:
//!
//! 1. **Warm-up**: data reaches the database at 1Hz and Home Assistant.
//! 2. **A Mosquitto restart** (down for 60s): the firmware buffers, then
//!    replays the backlog, so the database has every second.
//! 3. **A stalls** (B is stalled too): degraded mode starts within 10s, A
//!    only sees a probe every 30s, `modbus_dead_ticks` counts the lost
//!    ticks, and Home Assistant's `sigen_inverter_modbus_dead_ticks` and
//!    `sigen_inverter_no_fresh_data` fire.
//!    Then A recovers, and no energy counter goes backwards across the gap.
//! 4. **The inverter moves**: A stalls for good and B answers. Rediscovery
//!    adopts B, `modbus_host` changes, and `sigen_inverter_address_changed`
//!    fires.
//! 5. **Steady running** until `BENCH_MINUTES` (default 60) have passed.
//!    Then nothing may be in `rejected_messages`, and no counter may have
//!    dropped over the whole run.
//!
//! Needs the dev stack with Home Assistant set up, and the archive's
//! 2026-10-18 in `../data`: `make bench`.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use fake_modbus::{Config as FakeConfig, Control, Replay, Server, Source, fake_identity};
use router::config::Config as RouterConfig;
use router::settings::Settings;
use serde_json::Value as Json;
use sigen_archive::{Archive, parse_utc};
use sigen_core::engine::Status;
use sigen_core::modbus::Endpoint;
use sigen_core::plan::{SampleRate, UnitIds};
use sigen_sim::{MqttConfig, Sim, SimConfig, TlsFiles};
use tokio::runtime::Runtime;
use tokio_util::sync::CancellationToken;

/// A sunny morning: 10:00 local time on 2026-10-18.
const REPLAY_FROM: &str = "2026-10-17T21:00:00Z";

const COUNTERS: [&str; 6] = [
    "pv_energy_total_wh",
    "load_energy_total_wh",
    "battery_charge_energy_total_wh",
    "battery_discharge_energy_total_wh",
    "grid_import_energy_total_wh",
    "grid_export_energy_total_wh",
];

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn env(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| panic!("{name} isn't set: run this with `make bench`"))
}

fn now_s() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs_f64()
}

fn log(message: impl AsRef<str>) {
    let t = now_s();
    eprintln!(
        "[bench {:02}:{:02}:{:02}Z] {}",
        (t / 3600.0) as u64 % 24,
        (t / 60.0) as u64 % 60,
        t as u64 % 60,
        message.as_ref()
    );
}

/// Waits until `check` returns `Some`, polling every `every`, for at most
/// `limit`.
fn wait_for<T>(
    what: &str,
    limit: Duration,
    every: Duration,
    mut check: impl FnMut() -> Option<T>,
) -> T {
    let until = Instant::now() + limit;
    loop {
        if let Some(value) = check() {
            return value;
        }
        assert!(
            Instant::now() < until,
            "timed out after {limit:?} waiting for {what}"
        );
        thread::sleep(every);
    }
}

/// The owner's connection to the dev database.
struct Db {
    rt: Arc<Runtime>,
    client: tokio_postgres::Client,
}

impl Db {
    fn connect(rt: Arc<Runtime>) -> Self {
        let client = rt.block_on(async {
            let (client, connection) = tokio_postgres::Config::new()
                .host(env("PG_HOST"))
                .port(env("PG_PORT").parse().unwrap())
                .dbname(env("PG_DATABASE"))
                .user(env("PG_OWNER_USER"))
                .password(env("PG_OWNER_PASSWORD"))
                .connect(tokio_postgres::NoTls)
                .await
                .expect("connecting to the dev database");
            tokio::spawn(connection);
            client
        });
        Self { rt, client }
    }

    fn number(&self, sql: &str, params: &[&(dyn tokio_postgres::types::ToSql + Sync)]) -> f64 {
        self.rt
            .block_on(self.client.query_one(sql, params))
            .unwrap_or_else(|e| panic!("{sql}: {e}"))
            .get::<_, Option<f64>>(0)
            .unwrap_or(0.0)
    }

    /// Readings of a sensor with `from <= time < to` (Unix seconds).
    fn count(&self, sensor: &str, from: f64, to: f64) -> f64 {
        self.number(
            "SELECT count(*)::float8 FROM sensor_readings r JOIN series s USING (series_id)
             WHERE s.device_id = 'sigen_inverter' AND s.sensor_id = $1
               AND r.time >= to_timestamp($2) AND r.time < to_timestamp($3)",
            &[&sensor, &from, &to],
        )
    }

    /// The largest value of a sensor in the range.
    fn max(&self, sensor: &str, from: f64, to: f64) -> f64 {
        self.number(
            "SELECT max(value) FROM sensor_readings r JOIN series s USING (series_id)
             WHERE s.device_id = 'sigen_inverter' AND s.sensor_id = $1
               AND r.time >= to_timestamp($2) AND r.time < to_timestamp($3)",
            &[&sensor, &from, &to],
        )
    }

    /// How many times a sensor went down from one reading to the next.
    fn drops(&self, sensor: &str, from: f64) -> f64 {
        self.number(
            "SELECT count(*)::float8 FROM (
                 SELECT value - lag(value) OVER (ORDER BY time) AS step
                 FROM sensor_readings r JOIN series s USING (series_id)
                 WHERE s.device_id = 'sigen_inverter' AND s.sensor_id = $1
                   AND r.time >= to_timestamp($2)) steps
             WHERE step < 0",
            &[&sensor, &from],
        )
    }

    /// The newest text value of a sensor since `from`.
    fn text(&self, sensor: &str, from: f64) -> Option<String> {
        self.rt
            .block_on(self.client.query_opt(
                "SELECT t.value FROM sensor_text t JOIN series s USING (series_id)
                 WHERE s.device_id = 'sigen_inverter' AND s.sensor_id = $1
                   AND t.time >= to_timestamp($2)
                 ORDER BY t.time DESC LIMIT 1",
                &[&sensor, &from],
            ))
            .unwrap()
            .map(|row| row.get(0))
    }

    fn rejected_since(&self, from: f64) -> f64 {
        self.number(
            "SELECT count(*)::float8 FROM rejected_messages WHERE time >= to_timestamp($1)",
            &[&from],
        )
    }
}

/// The dev Home Assistant's REST API.
struct Ha {
    base: String,
}

impl Ha {
    fn get(&self, path: &str) -> Json {
        let token = Command::new(repo().join("dev/ha-setup.sh"))
            .arg("token")
            .output()
            .unwrap();
        assert!(
            token.status.success(),
            "no Home Assistant token: run dev/ha-setup.sh"
        );
        let token = String::from_utf8(token.stdout).unwrap();
        let out = Command::new("curl")
            .args(["-sf", &format!("{}{path}", self.base), "-H"])
            .arg(format!("Authorization: Bearer {}", token.trim()))
            .output()
            .unwrap();
        assert!(out.status.success(), "GET {path} failed");
        serde_json::from_slice(&out.stdout).unwrap()
    }

    fn state(&self, entity: &str) -> Json {
        self.get(&format!("/api/states/{entity}"))
    }

    /// When the automation with this `id` last fired.
    fn last_triggered(&self, id: &str) -> Option<String> {
        let states = self.get("/api/states");
        let automation = states
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["attributes"]["id"] == id)
            .unwrap_or_else(|| panic!("no automation {id} in Home Assistant"));
        automation["attributes"]["last_triggered"]
            .as_str()
            .map(str::to_owned)
    }
}

fn fake(records: &[sigen_archive::Record], start: f64) -> (Endpoint, Control) {
    let config = FakeConfig {
        source: Source::Replay(Replay::new(records.to_vec(), Some(start), 1.0, false)),
        identity: fake_identity().block_bytes().unwrap(),
        units: UnitIds::default(),
    };
    let server = Server::bind("127.0.0.1:0".parse().unwrap(), config).unwrap();
    let endpoint = Endpoint {
        host: "127.0.0.1".to_owned(),
        port: server.local_addr().port(),
    };
    (endpoint, server.spawn())
}

fn compose(args: &[&str]) {
    let status = Command::new("docker")
        .current_dir(repo())
        .args(["compose", "--env-file", ".env", "-f", "dev/compose.yaml"])
        .args(args)
        .status()
        .unwrap();
    assert!(status.success(), "docker compose {args:?}");
}

#[test]
#[ignore = "needs the dev stack with Home Assistant, and the archive: make bench"]
fn bench() {
    let minutes: f64 = std::env::var("BENCH_MINUTES").map_or(60.0, |m| m.parse().unwrap());
    let t0 = now_s();
    let started = Instant::now();
    let rt = Arc::new(
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap(),
    );
    let db = Db::connect(Arc::clone(&rt));
    let ha = Ha {
        base: format!("http://127.0.0.1:{}", env("HA_PORT")),
    };

    // The fakes: A is the inverter, B is it "at a new address", stalled
    // until phase 4.
    let start = parse_utc(REPLAY_FROM).unwrap() as f64;
    let archive = Archive::open(&repo().join("../data/sigen-archive"))
        .expect("the archive in ../data/sigen-archive: make archive-sync DAYS=20261018");
    let records = archive
        .records_between(start, start + minutes * 60.0 + 3600.0)
        .unwrap();
    assert!(
        records.len() > 1000,
        "sync 20261018 first: make archive-sync DAYS=20261018"
    );
    let (a, fake_a) = fake(&records, start);
    let (b, fake_b) = fake(&records, start);
    fake_b.stall();
    log(format!("fake inverters: A on {a}, B on {b} (stalled)"));

    // The router, with the Pi's routes and Discovery.
    // `.env`'s certificate paths are relative to the repo, and cargo runs
    // this test from the crate's folder.
    let settings = Settings::from_lookup(|name| {
        let value = std::env::var(name).ok()?;
        if name.ends_with("_FILE") && Path::new(&value).is_relative() {
            Some(repo().join(value).to_string_lossy().into_owned())
        } else {
            Some(value)
        }
    })
    .unwrap();
    let config = RouterConfig::load(&repo().join("deploy/router.toml")).unwrap();
    let router_stop = CancellationToken::new();
    let router = rt.spawn(router::app::run(settings, config, router_stop.clone()));
    thread::sleep(Duration::from_secs(2));

    // The firmware.
    let state = std::env::temp_dir().join(format!("sigen-bench-{}/state.json", std::process::id()));
    let sim_config = SimConfig {
        modbus: a.clone(),
        scan: vec![a.clone(), b.clone()],
        sample_rate: SampleRate::OneHz,
        mqtt: MqttConfig {
            host: env("MQTT_HOST"),
            port: env("MQTT_PORT").parse().unwrap(),
            client_id: "sigen_inverter".to_owned(),
            tls: Some(TlsFiles {
                ca: repo().join("dev/certs/ca.pem"),
                cert: repo().join("dev/certs/sigen_inverter.pem"),
                key: repo().join("dev/certs/sigen_inverter.key"),
            }),
        },
        state_file: state.clone(),
        buffer_bytes: 6 * 1024 * 1024,
        sntp_delay: Duration::ZERO,
        firmware_base_url: format!("{}sigen-esp32/", env("FIRMWARE_BASE_URL")),
    };
    let mut sim = Sim::new(&sim_config).unwrap();
    let status: Arc<Mutex<Status>> = sim.status_handle();
    let sim_stop = Arc::new(AtomicBool::new(false));
    let stop = Arc::clone(&sim_stop);
    let sim_thread = thread::spawn(move || sim.run(&stop));
    let status = move || *status.lock().unwrap();

    // 1. Warm-up.
    log("1. warm-up");
    thread::sleep(Duration::from_secs(90));
    // The router runs as a task, so an error that stops it early would only
    // show at the end, after a failure that says nothing about it.
    if router.is_finished() {
        panic!("the router stopped: {:?}", rt.block_on(router));
    }
    let rows = db.count("pv_power_w", now_s() - 60.0, now_s() - 2.0);
    assert!(
        rows >= 56.0,
        "{rows} pv_power_w rows in the last minute, at 1Hz"
    );
    assert_eq!(
        db.text("serial_number", t0).as_deref(),
        Some("TEST0000000001")
    );
    let pv = wait_for(
        "pv_power_w in Home Assistant",
        Duration::from_secs(60),
        Duration::from_secs(5),
        || {
            ha.state("sensor.sigen_inverter_pv_power_w")["state"]
                .as_str()
                .and_then(|s| s.parse::<f64>().ok())
        },
    );
    log(format!(
        "   {rows} rows a minute; Home Assistant shows {pv} W of PV"
    ));

    // 2. Mosquitto goes away for a minute.
    log("2. stopping Mosquitto for 60s");
    let down_at = now_s();
    compose(&["stop", "mosquitto"]);
    thread::sleep(Duration::from_secs(60));
    let buffered = status().buffered;
    assert!(
        buffered >= 50,
        "only {buffered} messages buffered during the outage"
    );
    compose(&["start", "mosquitto"]);
    let up_at = now_s();
    wait_for(
        "the backlog to drain",
        Duration::from_secs(120),
        Duration::from_secs(1),
        || (status().mqtt_connected && status().buffered == 0).then_some(()),
    );
    thread::sleep(Duration::from_secs(10));
    let (from, to) = (down_at - 5.0, up_at + 15.0);
    let rows = db.count("pv_power_w", from, to);
    assert!(
        rows >= (to - from) - 2.0,
        "{rows} rows for {:.0}s across the outage",
        to - from
    );
    log(format!(
        "   {buffered} messages buffered and replayed; {rows} rows for {:.0}s",
        to - from
    ));

    // 3. A stalls, with B stalled too.
    log("3. stalling the inverter");
    let fresh_before = ha.last_triggered("sigen_inverter_no_fresh_data");
    let dead_before = ha.last_triggered("sigen_inverter_modbus_dead_ticks");
    let stalled_at = now_s();
    let counters_before: Vec<f64> = COUNTERS.iter().map(|c| db.max(c, t0, stalled_at)).collect();
    fake_a.stall();
    thread::sleep(Duration::from_secs(10));
    assert!(status().degraded, "not degraded 10s after the stall");
    let requests_before = fake_a.requests();
    let fired = wait_for(
        "sigen_inverter_no_fresh_data to fire",
        Duration::from_secs(270),
        Duration::from_secs(10),
        || {
            ha.last_triggered("sigen_inverter_no_fresh_data")
                .filter(|t| Some(t) != fresh_before.as_ref())
        },
    );
    let fired_after = now_s() - stalled_at;
    log(format!(
        "   degraded; the freshness alert fired {fired_after:.0}s into the stall ({fired})"
    ));
    // The 60s health report carries the dead ticks, so this one is first.
    let dead = ha.last_triggered("sigen_inverter_modbus_dead_ticks");
    assert!(
        dead.is_some() && dead != dead_before,
        "sigen_inverter_modbus_dead_ticks didn't fire during the stall"
    );
    // Keep it stalled past rediscovery's first sweep at 120s, which finds
    // nothing (B is stalled too).
    thread::sleep(Duration::from_secs_f64(
        (150.0 - (now_s() - stalled_at)).max(0.0),
    ));
    let probe_window = now_s() - stalled_at - 10.0;
    let probes = fake_a.requests() - requests_before;
    // A probe every 30s, plus the sweep's identity read.
    let expected = probe_window / 30.0;
    assert!(
        (probes as f64) >= expected - 1.0 && (probes as f64) <= expected + 3.0,
        "{probes} requests in {probe_window:.0}s of degraded mode"
    );
    let dead = db.max("modbus_dead_ticks", stalled_at + 60.0, now_s());
    assert!(dead >= 55.0, "modbus_dead_ticks peaked at {dead}");
    fake_a.resume();
    let resumed_at = now_s();
    wait_for(
        "data after the stall",
        Duration::from_secs(45),
        Duration::from_secs(1),
        || (!status().degraded).then_some(()),
    );
    thread::sleep(Duration::from_secs(70));
    for (counter, before) in COUNTERS.iter().zip(&counters_before) {
        let after = db.max(counter, resumed_at, now_s());
        assert!(
            after >= *before,
            "{counter} went from {before} to {after} across the stall"
        );
    }
    let gap = db.count("pv_power_w", stalled_at + 1.0, resumed_at);
    log(format!(
        "   {probes} probes in {probe_window:.0}s; up to {dead} dead ticks a minute; {gap} readings in the gap; counters carried on"
    ));

    // 4. The inverter moves to B.
    log("4. moving the inverter to B");
    let moved_before = ha.last_triggered("sigen_inverter_address_changed");
    fake_b.resume();
    fake_a.stall();
    let moved_at = now_s();
    let host = wait_for(
        "modbus_host to become B",
        Duration::from_secs(900),
        Duration::from_secs(10),
        || {
            db.text("modbus_host", moved_at)
                .filter(|h| *h == b.to_string())
        },
    );
    let adopted_after = now_s() - moved_at;
    let fired = wait_for(
        "sigen_inverter_address_changed to fire",
        Duration::from_secs(180),
        Duration::from_secs(10),
        || {
            ha.last_triggered("sigen_inverter_address_changed")
                .filter(|t| Some(t) != moved_before.as_ref())
        },
    );
    assert_eq!(db.max("modbus_rediscoveries", moved_at, now_s()), 1.0);
    thread::sleep(Duration::from_secs(30));
    assert!(
        db.count("pv_power_w", now_s() - 20.0, now_s() - 2.0) >= 16.0,
        "no data from B"
    );
    log(format!(
        "   adopted {host} {adopted_after:.0}s after the move; the address alert fired ({fired})"
    ));
    fake_a.resume();

    // 5. Steady running to the end.
    let left = minutes * 60.0 - started.elapsed().as_secs_f64();
    if left > 0.0 {
        log(format!(
            "5. running steadily for another {:.0} minutes",
            left / 60.0
        ));
        thread::sleep(Duration::from_secs_f64(left));
    }
    thread::sleep(Duration::from_secs(5));
    let rejected = db.rejected_since(t0);
    let mut drops = Vec::new();
    for counter in COUNTERS {
        drops.push((counter, db.drops(counter, t0)));
    }
    let total = db.count("pv_power_w", t0, now_s());
    log(format!(
        "done after {:.0} minutes: {total} pv_power_w readings, {rejected} rejected messages, counter drops {drops:?}",
        started.elapsed().as_secs_f64() / 60.0
    ));
    assert_eq!(rejected, 0.0, "rejected messages during the bench");
    for (counter, n) in drops {
        assert_eq!(n, 0.0, "{counter} went backwards");
    }

    sim_stop.store(true, Ordering::Relaxed);
    sim_thread.join().unwrap();
    router_stop.cancel();
    rt.block_on(router).unwrap().unwrap();
    let _ = std::fs::remove_dir_all(state.parent().unwrap());
}
