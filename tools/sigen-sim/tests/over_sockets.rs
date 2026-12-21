//! The firmware's engine with the simulator's real clock, sockets and
//! store, polling a `fake-modbus` on loopback. MQTT is `sigen-core`'s
//! recording fake, so this needs no broker; the bench test (`bench.rs`)
//! runs the whole chain.

use std::sync::mpsc;
use std::time::{Duration, Instant};

use fake_modbus::{Config as FakeConfig, Control, Server, Source, fake_identity};
use sigen_core::engine::{Board, Config, Engine, Parts};
use sigen_core::io::Mqtt;
use sigen_core::modbus::Endpoint;
use sigen_core::plan::UnitIds;
use sigen_core::testing::{FakeMqtt, RegisterImage};
use sigen_sim::{FileStore, FixedScanner, MqttConfig, SimClock, SimMqtt, SimSystem, TcpTransport};

struct Bench;

impl Board for Bench {
    type Clock = SimClock;
    type Transport = TcpTransport;
    type Scanner = FixedScanner;
    type Mqtt = FakeMqtt;
    type Store = FileStore;
    type System = SimSystem;
    type Buffer = Vec<u8>;
}

fn fake(image: RegisterImage) -> (Endpoint, Control) {
    let config = FakeConfig {
        source: Source::Fixed(image),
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

/// Steps the engine for `duration` of real time.
fn run_for(engine: &mut Engine<Bench>, duration: Duration) {
    let until = Instant::now() + duration;
    while Instant::now() < until {
        let wait = engine.step().min(100);
        std::thread::sleep(Duration::from_millis(wait));
    }
}

#[test]
fn the_engine_polls_a_fake_over_tcp_and_degrades_when_it_stalls() {
    let mut image = RegisterImage::new();
    image.set("pv_power_w", 3412.0).set("battery_soc_pct", 78.5);
    let (endpoint, control) = fake(image);
    let state =
        std::env::temp_dir().join(format!("sigen-sim-test-{}/state.json", std::process::id()));
    let mqtt = FakeMqtt::default();
    mqtt.set_connected(true);
    let parts = Parts::<Bench> {
        clock: SimClock::new(Duration::ZERO),
        transport: TcpTransport::default(),
        scanner: FixedScanner::new(vec![endpoint.clone()]).unwrap(),
        mqtt: mqtt.clone(),
        store: FileStore::new(state.clone()),
        system: SimSystem,
        buffer: vec![0; 64 * 1024],
    };
    let mut engine = Engine::new(
        Config::new(
            endpoint,
            "http://hub.example.invalid/firmware/sigen-esp32/",
            "test",
        ),
        parts,
    );
    engine.on_mqtt_connected();

    run_for(&mut engine, Duration::from_millis(3500));
    let published = mqtt.take();
    assert_eq!(published[0].topic, "telemetry/sigen_inverter/availability");
    assert_eq!(published[0].payload, "online");
    let states: Vec<serde_json::Value> = published
        .iter()
        .filter(|p| p.topic == "telemetry/sigen_inverter/state")
        .map(|p| serde_json::from_str(&p.payload).unwrap())
        .collect();
    assert!((3..=5).contains(&states.len()), "{} messages", states.len());
    for message in &states {
        assert_eq!(message["readings"]["pv_power_w"], 3412.0);
    }
    assert_eq!(states[0]["readings"]["battery_soc_pct"], 78.5);
    assert_eq!(states[0]["states"]["serial_number"], "TEST0000000001");
    assert_eq!(states[0]["states"]["reset_reason"], "sim_start");
    // The serial was saved to "NVS" for rediscovery.
    let saved: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&state).unwrap()).unwrap();
    assert_eq!(saved["saved_serial"], "TEST0000000001");
    assert!(!engine.status().degraded);

    // The fake stops answering: after 5s with no data, degraded mode.
    control.stall();
    run_for(&mut engine, Duration::from_secs(7));
    assert!(engine.status().degraded);
    // From then on it probes only every 30 ticks, so a few seconds pass
    // with at most one more request.
    let before = control.requests();
    run_for(&mut engine, Duration::from_secs(4));
    assert!(
        control.requests() - before <= 1,
        "{} requests",
        control.requests() - before
    );
    std::fs::remove_dir_all(state.parent().unwrap()).unwrap();
}

#[test]
fn a_publish_fails_rather_than_queues_while_disconnected() {
    // Nothing listens on port 9 on loopback.
    let (tx, _events) = mpsc::channel();
    let mut mqtt = SimMqtt::start(
        &MqttConfig {
            host: "127.0.0.1".to_owned(),
            port: 9,
            username: "sigen_inverter".to_owned(),
            password: "unused".to_owned(),
        },
        tx,
    );
    std::thread::sleep(Duration::from_millis(200));
    assert!(!mqtt.is_connected());
    let started = Instant::now();
    assert!(
        mqtt.publish("telemetry/sigen_inverter/state", b"{}", false)
            .is_err()
    );
    assert!(started.elapsed() < Duration::from_millis(50));
}
