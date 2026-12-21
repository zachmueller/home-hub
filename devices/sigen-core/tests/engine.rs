//! The whole firmware logic, driven by a fake clock against a fake
//! inverter and a fake broker, all in-process on loopback.

use std::collections::BTreeMap;

use sigen_core::engine::{CommandOutcome, Config, Engine, Parts};
use sigen_core::io::{Clock, OtaState};
use sigen_core::modbus::Endpoint;
use sigen_core::plan::SampleRate;
use sigen_core::testing::{
    FAKE_EPOCH_MS, FakeBoard, FakeClock, FakeDevice, FakeMqtt, FakeNetwork, FakeScanner, FakeStore,
    FakeSystem, Published, RegisterImage, fake_endpoint,
};
use telemetry_spec::{Payload, decode};

const SERIAL: &str = "TEST0000000001";
const BASE: &str = "http://hub.example.invalid:8080/firmware/sigen-esp32/";
const STATE: &str = "telemetry/sigen_inverter/state";

fn image() -> RegisterImage {
    let mut image = RegisterImage::new();
    image
        .set("pv_power_w", 3412.0)
        .set("battery_soc_pct", 78.5)
        .set("run_state", 1.0)
        .set_no_value("grid_export_limit_w")
        .set_text("model", "TEST MODEL")
        .set_text("serial_number", SERIAL)
        .set_text("inverter_firmware", "TEST-FW-1")
        .set("battery_rated_capacity_wh", 8_060.0);
    image
}

struct Bench {
    clock: FakeClock,
    net: FakeNetwork,
    scanner: FakeScanner,
    mqtt: FakeMqtt,
    store: FakeStore,
    system: FakeSystem,
    engine: Engine<FakeBoard>,
}

impl Bench {
    fn with(
        clock: FakeClock,
        store: FakeStore,
        buffer_bytes: usize,
        tweak: impl FnOnce(&mut Config),
    ) -> Self {
        let mut net = FakeNetwork::new(&clock);
        net.add(fake_endpoint(1), FakeDevice::new(image()).latency(19));
        let scanner = FakeScanner::new(vec![]);
        let mqtt = FakeMqtt::default();
        let system = FakeSystem::default();
        let mut config = Config::new(fake_endpoint(1), BASE, "0.1.0");
        tweak(&mut config);
        let engine = Engine::new(
            config,
            Parts {
                clock: clock.clone(),
                transport: net.clone(),
                scanner: scanner.clone(),
                mqtt: mqtt.clone(),
                store: store.clone(),
                system: system.clone(),
                buffer: vec![0; buffer_bytes],
            },
        );
        Self {
            clock,
            net,
            scanner,
            mqtt,
            store,
            system,
            engine,
        }
    }

    /// Synced, connected to the broker, with a 1MB buffer.
    fn new() -> Self {
        let mut bench = Self::with(FakeClock::synced(), FakeStore::default(), 1 << 20, |_| {});
        bench.connect_mqtt();
        bench
    }

    fn connect_mqtt(&mut self) {
        self.mqtt.set_connected(true);
        self.engine.on_mqtt_connected();
    }

    fn disconnect_mqtt(&mut self) {
        self.mqtt.set_connected(false);
        self.engine.on_mqtt_disconnected();
    }

    /// Runs the loop as the firmware would, for `ms` of fake time.
    fn run_for(&mut self, ms: u64) {
        let end = self.clock.monotonic_ms() + ms;
        while self.clock.monotonic_ms() < end {
            let wait = self.engine.step().max(1);
            let next = (self.clock.monotonic_ms() + wait).min(end);
            if next > self.clock.monotonic_ms() {
                self.clock.set(next);
            }
        }
    }

    /// The telemetry published since last asked, decoded, checked clean.
    fn telemetry(&self) -> Vec<Payload> {
        self.mqtt
            .take()
            .into_iter()
            .filter(|p| p.topic == STATE)
            .map(|p| {
                assert!(!p.retain, "telemetry is never retained");
                let decoded = decode(p.payload.as_bytes()).unwrap();
                assert!(decoded.is_clean(), "{:?}", decoded.rejections);
                decoded.payload
            })
            .collect()
    }
}

fn reading(p: &Payload, id: &str) -> Option<f64> {
    p.readings.get(id).copied()
}

fn state<'a>(p: &'a Payload, id: &str) -> Option<&'a str> {
    p.states.as_ref()?.get(id).map(String::as_str)
}

/// Seconds since the fake epoch.
fn secs(p: &Payload) -> f64 {
    (p.ts.unix_millis() - FAKE_EPOCH_MS) as f64 / 1000.0
}

#[test]
fn nothing_is_polled_or_published_before_the_first_sntp_sync() {
    let clock = FakeClock::unsynced();
    let mut bench = Bench::with(clock, FakeStore::default(), 1 << 20, |_| {});
    bench.connect_mqtt();
    bench.run_for(30_000);
    assert!(bench.net.requests().is_empty());
    // Only availability, which isn't data and has no time in it.
    let published = bench.mqtt.take();
    assert_eq!(published.len(), 1);
    assert!(published[0].topic.ends_with("/availability"));
    assert!(!bench.engine.status().polling);

    bench.clock.sync();
    bench.run_for(3_000);
    let messages = bench.telemetry();
    assert_eq!(messages.len(), 3);
    // Every time is from after the sync, which came at 30s.
    assert!(messages.iter().all(|p| secs(p) >= 30.0));
    assert!(bench.engine.status().polling);
}

#[test]
fn goes_online_retained_when_the_broker_connects() {
    let mut bench = Bench::with(FakeClock::synced(), FakeStore::default(), 1 << 20, |_| {});
    bench.connect_mqtt();
    let published = bench.mqtt.take();
    assert_eq!(
        published,
        [Published {
            topic: "telemetry/sigen_inverter/availability".to_owned(),
            payload: "online".to_owned(),
            retain: true,
        }]
    );
    assert_eq!(bench.engine.availability_topic(), published[0].topic);
    assert_eq!(Engine::<FakeBoard>::last_will_payload(), "offline");
    assert_eq!(
        Engine::<FakeBoard>::command_filter(),
        "cmd/sigen_inverter/#"
    );
}

#[test]
fn every_tick_reads_the_fast_blocks_together_with_at_most_four_requests() {
    let mut bench = Bench::new();
    bench.run_for(600_000);
    let mut per_tick: BTreeMap<u64, Vec<u16>> = BTreeMap::new();
    for r in bench.net.requests() {
        per_tick.entry(r.at_ms / 1000).or_default().push(r.address);
    }
    assert_eq!(per_tick.len(), 600);
    for (tick, addresses) in &per_tick {
        assert!(addresses.len() <= 4, "tick {tick}: {addresses:?}");
        assert_eq!(addresses[..3], [30000, 30200, 31000], "tick {tick}");
    }
    assert_eq!(per_tick[&11][3], 30540);
    assert_eq!(per_tick[&41][3], 31509);
    assert_eq!(per_tick[&21][3], 40029);
    // The identity block, after the boot connect.
    assert_eq!(per_tick[&0][3], 30500);
}

#[test]
fn each_tiers_timing() {
    let mut bench = Bench::new();
    bench.run_for(130_000);
    let messages = bench.telemetry();
    assert_eq!(messages.len(), 130, "one message per tick");
    let when = |id: &str| -> Vec<f64> {
        messages
            .iter()
            .filter(|p| p.readings.contains_key(id) || state(p, id).is_some())
            .map(secs)
            .collect()
    };
    // Fast: every second.
    assert_eq!(when("pv_power_w").len(), 130);
    // State: at boot, then the heartbeat each minute (it never changes).
    assert_eq!(when("run_state"), [0.0, 60.0, 120.0]);
    // Medium: at the end of each 10s window.
    assert_eq!(when("grid_frequency_hz")[..3], [10.0, 20.0, 30.0]);
    // Slow, from a fast block: each minute. From the battery block: each read.
    assert_eq!(when("pv_energy_total_wh"), [0.0, 60.0, 120.0]);
    assert_eq!(when("battery_cell_voltage_v"), [11.0, 71.0]);
    // Config: once, unchanged. An unset limit never.
    assert_eq!(when("backup_soc_pct"), [21.0]);
    assert!(when("grid_export_limit_w").is_empty());
    // Health: each minute after the first.
    assert_eq!(when("uptime_s"), [60.0, 120.0]);
    // Static: at boot.
    assert_eq!(when("serial_number"), [0.0]);
    assert_eq!(when("firmware_version"), [0.0]);
}

#[test]
fn a_change_goes_out_at_once_with_that_ticks_time() {
    let mut bench = Bench::new();
    bench.run_for(5_000);
    bench.telemetry();
    bench.net.device(1).update(|image| {
        image.set("plant_alarm2", 16.0);
    });
    bench.run_for(1_000);
    let messages = bench.telemetry();
    assert_eq!(messages.len(), 1);
    assert_eq!(reading(&messages[0], "plant_alarm2"), Some(16.0));
    assert_eq!(secs(&messages[0]), 5.0);
}

#[test]
fn at_half_hz_the_fast_blocks_are_read_every_other_second() {
    let clock = FakeClock::synced();
    let mut bench = Bench::with(clock, FakeStore::default(), 1 << 20, |c| {
        c.sample_rate = SampleRate::HalfHz;
    });
    bench.connect_mqtt();
    bench.run_for(60_000);
    let messages = bench.telemetry();
    let pv = messages
        .iter()
        .filter(|p| reading(p, "pv_power_w").is_some())
        .count();
    assert_eq!(pv, 30);
    let fast_reads = bench
        .net
        .requests()
        .iter()
        .filter(|r| r.address == 30000)
        .count();
    assert_eq!(fast_reads, 30);
}

#[test]
fn static_values_go_out_at_boot_and_after_each_reconnect() {
    let mut bench = Bench::new();
    bench.run_for(1_000);
    let first = &bench.telemetry()[0];
    assert_eq!(state(first, "model"), Some("TEST MODEL"));
    assert_eq!(state(first, "serial_number"), Some(SERIAL));
    assert_eq!(state(first, "inverter_firmware"), Some("TEST-FW-1"));
    assert_eq!(state(first, "firmware_version"), Some("0.1.0"));
    assert_eq!(state(first, "ota_state"), Some("ok"));
    assert_eq!(state(first, "reset_reason"), Some("power_on"));
    assert_eq!(state(first, "modbus_host"), Some("127.0.0.1:15001"));
    assert_eq!(reading(first, "battery_rated_capacity_wh"), Some(8_060.0));
    // The serial is saved for rediscovery.
    use sigen_core::io::Store;
    assert_eq!(bench.store.saved_serial().as_deref(), Some(SERIAL));

    bench.run_for(10_000);
    assert!(bench.telemetry().iter().all(|p| p.states.is_none()));

    // After an MQTT reconnect: all of them again, but the reset reason only
    // ever goes out once per boot.
    bench.disconnect_mqtt();
    bench.connect_mqtt();
    bench.mqtt.take();
    bench.run_for(1_000);
    let again = &bench.telemetry()[0];
    assert_eq!(state(again, "serial_number"), Some(SERIAL));
    assert_eq!(state(again, "firmware_version"), Some("0.1.0"));
    assert_eq!(state(again, "reset_reason"), None);
    assert_eq!(reading(again, "battery_rated_capacity_wh"), Some(8_060.0));

    // After a Modbus reconnect, the identity block is read again.
    bench.net.device(1).drop_connection();
    bench.run_for(2_000);
    let reads = bench
        .net
        .requests()
        .iter()
        .filter(|r| r.address == 30500)
        .count();
    assert_eq!(reads, 2);
    assert!(
        bench
            .telemetry()
            .iter()
            .any(|p| state(p, "serial_number").is_some())
    );
}

#[test]
fn an_ota_state_change_is_published() {
    let mut bench = Bench::new();
    bench.system.set_ota_state(OtaState::PendingVerify);
    bench.run_for(1_000);
    assert_eq!(
        state(&bench.telemetry()[0], "ota_state"),
        Some("pending_verify")
    );
    bench.run_for(5_000);
    bench.telemetry();
    bench.system.set_ota_state(OtaState::Ok);
    bench.run_for(1_000);
    assert_eq!(state(&bench.telemetry()[0], "ota_state"), Some("ok"));
}

#[test]
fn health_goes_out_each_minute() {
    let mut bench = Bench::new();
    bench.run_for(61_000);
    let messages = bench.telemetry();
    let health = messages
        .iter()
        .find(|p| reading(p, "uptime_s").is_some())
        .unwrap();
    assert_eq!(secs(health), 60.0);
    // Each tick's reads take 19ms a request.
    assert_eq!(reading(health, "modbus_latency_p50_ms"), Some(57.0));
    assert_eq!(reading(health, "modbus_latency_p95_ms"), Some(76.0));
    assert_eq!(reading(health, "modbus_dead_ticks"), Some(0.0));
    assert_eq!(reading(health, "modbus_reconnects"), Some(0.0));
    assert_eq!(reading(health, "modbus_recycles"), Some(0.0));
    assert_eq!(reading(health, "buffer_samples"), Some(0.0));
    assert_eq!(reading(health, "buffer_samples_dropped"), Some(0.0));
    assert_eq!(reading(health, "uptime_s"), Some(60.0));
    assert_eq!(reading(health, "free_heap_bytes"), Some(200_000.0));
}

#[test]
fn buffers_while_the_broker_is_down_then_replays_behind_live_data() {
    let mut bench = Bench::new();
    bench.run_for(10_000);
    bench.telemetry();
    bench.disconnect_mqtt();
    bench.run_for(100_000);
    assert_eq!(bench.engine.status().buffered, 100);

    bench.connect_mqtt();
    bench.mqtt.take();
    // 100 messages at 20 a second takes 5s, during which 5 live ticks run.
    bench.run_for(6_000);
    let messages = bench.telemetry();
    assert_eq!(messages.len(), 106);
    assert_eq!(bench.engine.status().buffered, 0);
    let order: Vec<f64> = messages.iter().map(secs).collect();
    // The first tick after reconnecting goes before any backlog.
    assert_eq!(order[0], 110.0);
    let backlog: Vec<f64> = order.iter().copied().filter(|&t| t < 110.0).collect();
    let live: Vec<f64> = order.iter().copied().filter(|&t| t >= 110.0).collect();
    // The backlog comes out oldest first, each with its own time.
    assert_eq!(backlog, (10..110).map(f64::from).collect::<Vec<_>>());
    assert_eq!(live, [110.0, 111.0, 112.0, 113.0, 114.0, 115.0]);
}

#[test]
fn the_replay_is_paced() {
    let mut bench = Bench::new();
    bench.disconnect_mqtt();
    bench.run_for(60_000);
    bench.connect_mqtt();
    bench.mqtt.take();
    // In the first second back: one live tick, and no more than 20 from the
    // backlog (19 here, since the tick's reads take 76ms).
    bench.run_for(1_000);
    let messages = bench.telemetry();
    let live = messages.iter().filter(|p| secs(p) >= 60.0).count();
    assert_eq!(live, 1);
    assert_eq!(messages.len() - live, 19);
}

#[test]
fn a_full_buffer_overwrites_the_oldest_and_counts_them() {
    // About 60 bytes a message: room for about 30.
    let clock = FakeClock::synced();
    let mut bench = Bench::with(clock, FakeStore::default(), 2_000, |_| {});
    bench.run_for(60_000);
    // A minute buffered, so the health message at 60s goes in too.
    bench.run_for(1_000);
    let buffered = bench.engine.status().buffered;
    assert!((15..40).contains(&buffered), "{buffered}");
    bench.connect_mqtt();
    bench.mqtt.take();
    bench.run_for(60_000);
    let messages = bench.telemetry();
    // The oldest survivors are well after the start.
    let buffered: Vec<&Payload> = messages.iter().filter(|p| secs(p) < 61.0).collect();
    assert!(secs(buffered[0]) > 20.0, "{}", secs(buffered[0]));
    // The health readings count every message that was lost: what arrived
    // from the first 61s, plus what was dropped, is one a second.
    let dropped: f64 = messages
        .iter()
        .filter_map(|p| reading(p, "buffer_samples_dropped"))
        .sum();
    assert!(dropped > 20.0, "{dropped}");
    assert_eq!(buffered.len() as f64 + dropped, 61.0);
}

#[test]
fn degraded_mode_probes_every_30s_and_counts_dead_ticks() {
    let mut bench = Bench::new();
    bench.run_for(60_000);
    bench.telemetry();
    let before = bench.net.connect_attempts().len();
    bench.net.device(1).go_down();
    bench.run_for(120_000);
    assert!(bench.engine.status().degraded);
    // After the first few seconds, one connect per probe: 4 in 2 minutes.
    let attempts: Vec<u64> = bench.net.connect_attempts()[before..]
        .iter()
        .map(|(_, at)| at / 1000)
        .collect();
    let probes: Vec<u64> = attempts.iter().copied().filter(|&s| s > 70).collect();
    assert_eq!(probes, [90, 120, 150]);
    let messages = bench.telemetry();
    // No PV power while the inverter is gone, but health keeps coming.
    assert!(
        messages
            .iter()
            .all(|p| secs(p) < 61.0 || reading(p, "pv_power_w").is_none())
    );
    let health: Vec<&Payload> = messages
        .iter()
        .filter(|p| reading(p, "uptime_s").is_some())
        .collect();
    let last = health.last().unwrap();
    assert_eq!(reading(last, "modbus_dead_ticks"), Some(60.0));
    // No latency figure without data.
    assert_eq!(reading(last, "modbus_latency_p50_ms"), None);

    bench.net.device(1).come_up();
    bench.run_for(31_000);
    assert!(!bench.engine.status().degraded);
    assert!(
        bench
            .telemetry()
            .iter()
            .any(|p| reading(p, "pv_power_w").is_some())
    );
}

#[test]
fn a_stalled_inverter_costs_one_timeout_per_probe() {
    let mut bench = Bench::new();
    bench.run_for(10_000);
    bench.net.device(1).stall();
    bench.run_for(300_000);
    // Each probe waits out one 2s connect timeout, so the loop keeps time.
    let late = bench
        .net
        .connect_attempts()
        .iter()
        .filter(|(_, at)| *at >= 30_000)
        .count();
    assert_eq!(late, 10);
    let messages = bench.telemetry();
    let health = messages
        .iter()
        .filter(|p| reading(p, "uptime_s").is_some())
        .count();
    assert_eq!(health, 5);
}

#[test]
fn rediscovery_adopts_the_inverters_new_address() {
    let clock = FakeClock::synced();
    let mut bench = Bench::with(clock, FakeStore::with_serial(SERIAL), 1 << 20, |_| {});
    bench.connect_mqtt();
    bench.run_for(10_000);
    // The inverter's lease moved: the old address is something else now, and
    // the inverter answers on two new ones, the wired one faster. A third
    // Modbus device has another serial.
    bench.net.device(1).go_down();
    bench
        .net
        .add(fake_endpoint(2), FakeDevice::new(image()).latency(70));
    bench
        .net
        .add(fake_endpoint(3), FakeDevice::new(image()).latency(19));
    let mut other = image();
    other.set_text("serial_number", "TEST0000000002");
    bench.net.add(fake_endpoint(4), FakeDevice::new(other));
    bench
        .scanner
        .set(vec![fake_endpoint(2), fake_endpoint(3), fake_endpoint(4)]);
    bench.telemetry();
    bench.run_for(200_000);
    assert_eq!(bench.scanner.scans(), 1);
    let messages = bench.telemetry();
    let adopted = messages
        .iter()
        .find(|p| state(p, "modbus_host").is_some())
        .unwrap();
    assert_eq!(state(adopted, "modbus_host"), Some("127.0.0.1:15003"));
    // The first probe tick 120s after the last data (at 9s). Its time is
    // when its reads started, after the sweep.
    assert!((150.0..151.0).contains(&secs(adopted)), "{}", secs(adopted));
    let health = messages
        .iter()
        .find(|p| reading(p, "modbus_rediscoveries") == Some(1.0))
        .unwrap();
    assert_eq!(secs(health), 180.0);
    assert_eq!(reading(health, "modbus_reconnects"), Some(0.0));
    // Data flows again, from the new address.
    assert!(
        messages
            .iter()
            .any(|p| secs(p) > 150.0 && reading(p, "pv_power_w").is_some())
    );
    assert!(!bench.engine.status().degraded);
    let last = bench.net.requests().last().unwrap().endpoint.clone();
    assert_eq!(last, fake_endpoint(3));
}

#[test]
fn without_a_saved_serial_rediscovery_adopts_nothing() {
    let mut bench = Bench::new();
    // An identity read with no serial, so none is saved.
    bench.net.device(1).update(|image| {
        image.set_text("serial_number", "");
    });
    bench.net.add(fake_endpoint(2), FakeDevice::new(image()));
    bench.scanner.set(vec![fake_endpoint(2)]);
    bench.run_for(5_000);
    bench.net.device(1).go_down();
    bench.run_for(800_000);
    assert_eq!(bench.scanner.scans(), 0);
    assert!(bench.engine.status().degraded);
}

#[test]
fn the_hourly_recycle_reconnects_without_counting_a_reconnect() {
    let mut bench = Bench::new();
    bench.run_for(3_661_000);
    let connects = bench.net.connect_attempts();
    assert_eq!(connects.len(), 2);
    assert_eq!(connects[1].1 / 1000, 3600);
    let messages = bench.telemetry();
    let health = messages
        .iter()
        .find(|p| reading(p, "modbus_recycles") == Some(1.0))
        .unwrap();
    // In the report for the minute it happened in.
    assert_eq!(secs(health), 3600.0);
    assert_eq!(reading(health, "modbus_reconnects"), Some(0.0));
    // The identity block is read again on the new connection.
    let identity: Vec<u64> = bench
        .net
        .requests()
        .iter()
        .filter(|r| r.address == 30500)
        .map(|r| r.at_ms / 1000)
        .collect();
    assert_eq!(identity, [0, 3600]);
}

#[test]
fn an_unexpected_reconnect_is_counted() {
    let mut bench = Bench::new();
    bench.run_for(30_000);
    bench.net.device(1).drop_connection();
    bench.run_for(31_000);
    let messages = bench.telemetry();
    let health = messages
        .iter()
        .find(|p| reading(p, "uptime_s").is_some())
        .unwrap();
    assert_eq!(reading(health, "modbus_reconnects"), Some(1.0));
    // The retry on the new connection saved the sample.
    assert_eq!(reading(health, "modbus_dead_ticks"), Some(0.0));
}

#[test]
fn a_long_stall_moves_the_schedule_on_instead_of_catching_up() {
    let mut bench = Bench::new();
    bench.run_for(5_000);
    let before = bench.net.requests().len();
    // Something held the loop for 20s.
    bench.clock.advance(20_000);
    bench.run_for(3_000);
    let fast_reads = bench.net.requests()[before..]
        .iter()
        .filter(|r| r.address == 30000)
        .count();
    assert_eq!(fast_reads, 3);
}

#[test]
fn ota_commands_are_checked_then_handed_to_the_board() {
    let mut bench = Bench::new();
    let digest = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
    let ota =
        |url: &str| format!(r#"{{"ota":{{"url":"{url}","sha256":"{digest}","version":"0.2.0"}}}}"#);
    let good = ota(&format!("{BASE}0.2.0.bin"));
    let topic = "cmd/sigen_inverter/ota";

    assert!(matches!(
        bench.engine.on_message(topic, good.as_bytes(), true),
        CommandOutcome::Rejected(_)
    ));
    assert!(matches!(
        bench.engine.on_message(
            topic,
            ota("http://evil.example.invalid/a.bin").as_bytes(),
            false
        ),
        CommandOutcome::Rejected(_)
    ));
    assert_eq!(
        bench.engine.on_message(topic, b"", true),
        CommandOutcome::Ignored
    );
    assert!(bench.system.ota_started().is_empty());

    match bench.engine.on_message(topic, good.as_bytes(), false) {
        CommandOutcome::OtaStarted(command) => assert_eq!(command.version, "0.2.0"),
        other => panic!("{other:?}"),
    }
    assert_eq!(bench.system.ota_started().len(), 1);
}

#[test]
fn the_configured_endpoint_is_only_loopback_in_tests() {
    // A guard on the fakes themselves: a real address panics.
    let clock = FakeClock::synced();
    let mut net = FakeNetwork::new(&clock);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        use sigen_core::modbus::Transport;
        let _ = net.connect(&Endpoint::new("inverter.example.invalid"), 2000);
    }));
    assert!(result.is_err());
}

#[test]
fn status_shows_no_data_while_the_inverter_has_never_answered() {
    let mut bench = Bench::new();
    bench.net.device(1).go_down();
    bench.run_for(60_000);
    let status = bench.engine.status();
    assert!(status.polling);
    assert_eq!(status.last_data_ms, None);
}

#[test]
fn a_refused_identity_read_is_not_retried_on_every_tick() {
    let mut bench = Bench::new();
    // A device that answers exception 2 for the identity span.
    bench.net.device(1).update(|image| {
        image.refuse_identity();
    });
    bench.run_for(10_000);
    let identity = bench
        .net
        .requests()
        .iter()
        .filter(|r| r.address == 30500)
        .count();
    assert_eq!(identity, 1);
}
