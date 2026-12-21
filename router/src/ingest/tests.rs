use super::*;
use crate::state::Ops;

const CONFIG: &str = r#"
[[device]]
id = "sigen_inverter"
class = "guarded"

[[device]]
id = "hp_living_room"
class = "direct"

[[route]]
device = "sigen_inverter"
sensors = ["grid_import_w"]
throttle = "0s"

[[route]]
device = "sigen_inverter"
sensors = ["run_state"]
throttle = "5m"
mode = "change"
"#;

const BASE: &str = "http://hub.example.invalid:8080/firmware/";
const SHA: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

/// 2026-12-19T01:40:00.000Z, the time in the spec's example payload.
const NOW: i64 = 1_797_644_400_000;
const TS: &str = "2026-12-19T01:40:00.000Z";

/// A buffered reading: sensor, time, value.
type Reading = (String, i64, f64);
/// A buffered text value: sensor, time, value.
type Text = (String, i64, String);

struct Fixture {
    ingest: Ingest,
    shared: Arc<Shared>,
}

fn fixture() -> Fixture {
    let config = Arc::new(Config::parse(CONFIG).unwrap());
    let shared = Arc::new(Shared::new(1_000_000, 100));
    Fixture {
        ingest: Ingest::new(config, BASE.to_owned(), Arc::clone(&shared)),
        shared,
    }
}

impl Fixture {
    fn handle(&mut self, topic: &str, payload: &str) -> Vec<Outgoing> {
        self.ingest.handle(topic, payload.as_bytes(), false, NOW)
    }

    fn handle_retained(&mut self, topic: &str, payload: &str) -> Vec<Outgoing> {
        self.ingest.handle(topic, payload.as_bytes(), true, NOW)
    }

    /// Everything buffered so far: `(sensor, time, value)` for readings and
    /// for text values.
    fn buffered(&self) -> (Vec<Reading>, Vec<Text>) {
        let mut readings = Vec::new();
        let mut texts = Vec::new();
        let mut buffer = lock(&self.shared.buffer);
        while let Some(batch) = buffer.take_batch() {
            for row in &batch.readings {
                readings.push((row.series.sensor_id.to_string(), row.time_ms, row.value));
            }
            for row in &batch.texts {
                texts.push((
                    row.series.sensor_id.to_string(),
                    row.time_ms,
                    row.value.clone(),
                ));
            }
            buffer.batch_written(batch);
        }
        (readings, texts)
    }

    fn ops(&self) -> Ops {
        std::mem::take(&mut *lock(&self.shared.ops))
    }

    fn rejected_count(&self) -> u64 {
        Counters::take(&self.shared.counters.messages_rejected)
    }
}

fn state(readings: &str) -> String {
    format!(r#"{{"v":1,"ts":"{TS}","readings":{readings}}}"#)
}

fn ota(url: &str) -> String {
    format!(r#"{{"ota":{{"url":"{url}","sha256":"{SHA}","version":"0.3.1"}}}}"#)
}

fn good_ota() -> String {
    ota(&format!("{BASE}sigen-esp32/0.3.1.bin"))
}

// --- Telemetry ---------------------------------------------------------------

#[test]
fn telemetry_is_buffered_and_the_allowlisted_part_goes_to_home_assistant() {
    let mut f = fixture();
    let out = f.handle(
        "telemetry/sigen_inverter/state",
        &format!(
            r#"{{"v":1,"ts":"{TS}","readings":{{"pv_power_w":3412.0,"grid_import_w":220.0}},"states":{{"inverter_firmware":"V100"}}}}"#
        ),
    );

    // Every reading is stored, with the sample time from the payload.
    let (readings, texts) = f.buffered();
    assert_eq!(
        readings,
        [
            ("grid_import_w".to_owned(), NOW, 220.0),
            ("pv_power_w".to_owned(), NOW, 3412.0),
        ]
    );
    assert_eq!(
        texts,
        [("inverter_firmware".to_owned(), NOW, "V100".to_owned())]
    );

    // Only the allowlisted sensor is republished, retained.
    assert_eq!(
        out,
        [Outgoing {
            topic: "ha/sigen_inverter/state".to_owned(),
            payload: br#"{"grid_import_w":220.0}"#.to_vec(),
            retain: true,
        }]
    );
    assert!(f.ops().rejected.is_empty());
    assert_eq!(f.rejected_count(), 0);
}

#[test]
fn a_device_that_is_not_in_the_config_is_still_stored() {
    let mut f = fixture();
    let out = f.handle(
        "telemetry/garden_sensor/state",
        &state(r#"{"soil_pct":41.0}"#),
    );
    assert!(out.is_empty(), "nothing is allowlisted for it");
    assert_eq!(f.buffered().0.len(), 1);
    assert!(f.ops().rejected.is_empty());
}

#[test]
fn malformed_and_unknown_version_messages_are_dead_lettered() {
    let mut f = fixture();
    for (payload, reason) in [
        ("not json", "malformed"),
        (r#"{"v":1,"readings":{}}"#, "malformed"),
        (
            r#"{"v":2,"ts":"2026-12-19T01:40:00.000Z","readings":{}}"#,
            "unknown_version",
        ),
    ] {
        assert!(
            f.handle("telemetry/sigen_inverter/state", payload)
                .is_empty()
        );
        let rejected = f.ops().rejected;
        assert_eq!(rejected.len(), 1, "{payload}");
        let row = &rejected[0];
        assert_eq!(row.reason, reason);
        assert_eq!(row.device_id.as_deref(), Some("sigen_inverter"));
        assert_eq!(row.topic, "telemetry/sigen_inverter/state");
        assert_eq!(row.payload, payload.as_bytes(), "the raw bytes are kept");
        assert_eq!(row.time_ms, NOW);
        assert!(row.detail.is_some());
    }
    assert_eq!(f.rejected_count(), 3);
    assert!(f.buffered().0.is_empty());
}

#[test]
fn a_partly_bad_message_keeps_its_good_rows() {
    let mut f = fixture();
    let payload = state(r#"{"pv_power_w":3412.0,"Bad Id":1.0,"inverter_firmware":"V100"}"#);
    f.handle("telemetry/sigen_inverter/state", &payload);

    let (readings, _) = f.buffered();
    assert_eq!(readings, [("pv_power_w".to_owned(), NOW, 3412.0)]);

    let rejected = f.ops().rejected;
    assert_eq!(rejected.len(), 1, "the message is recorded once");
    assert_eq!(rejected[0].reason, "bad_sensor_id");
    assert_eq!(
        rejected[0].detail.as_deref(),
        Some(r#"readings["Bad Id"]: bad_sensor_id; readings["inverter_firmware"]: wrong_map"#)
    );
    assert_eq!(rejected[0].payload, payload.as_bytes());
    assert_eq!(f.rejected_count(), 1);
}

#[test]
fn a_sensor_stays_in_the_map_it_first_arrived_in() {
    let mut f = fixture();
    f.handle(
        "telemetry/sigen_inverter/state",
        &state(r#"{"run_state":1}"#),
    );
    f.buffered();

    // The same sensor now turns up as text, next to a good reading.
    let out = f.handle(
        "telemetry/sigen_inverter/state",
        &format!(
            r#"{{"v":1,"ts":"{TS}","readings":{{"grid_import_w":5.0}},"states":{{"run_state":"running"}}}}"#
        ),
    );
    let (readings, texts) = f.buffered();
    assert_eq!(readings, [("grid_import_w".to_owned(), NOW, 5.0)]);
    assert!(texts.is_empty(), "the mismatched value is dropped");
    assert_eq!(
        out.len(),
        1,
        "the good reading still reaches Home Assistant"
    );

    let rejected = f.ops().rejected;
    assert_eq!(rejected[0].reason, "kind_mismatch");
    assert_eq!(
        rejected[0].detail.as_deref(),
        Some(r#"states["run_state"]: kind_mismatch (the series is numeric)"#)
    );
}

#[test]
fn stored_rejections_are_rate_limited_but_all_are_counted() {
    let mut f = fixture();
    for _ in 0..25 {
        f.handle("telemetry/sigen_inverter/state", "junk");
    }
    // Another device has its own allowance.
    f.handle("telemetry/hp_living_room/state", "junk");

    let rejected = f.ops().rejected;
    assert_eq!(
        rejected.len(),
        11,
        "10 for the noisy device, 1 for the other"
    );
    assert_eq!(f.rejected_count(), 26);
}

#[test]
fn a_timestamp_well_in_the_future_is_counted_but_still_stored() {
    let mut f = fixture();
    let future = |ts: &str| format!(r#"{{"v":1,"ts":"{ts}","readings":{{"pv_power_w":1.0}}}}"#);

    // Four minutes ahead: inside the five-minute allowance.
    f.handle(
        "telemetry/sigen_inverter/state",
        &future("2026-12-19T01:44:00.000Z"),
    );
    assert_eq!(Counters::take(&f.shared.counters.messages_future_ts), 0);

    // Six minutes ahead.
    f.handle(
        "telemetry/sigen_inverter/state",
        &future("2026-12-19T01:46:00.000Z"),
    );
    assert_eq!(Counters::take(&f.shared.counters.messages_future_ts), 1);

    assert_eq!(f.buffered().0.len(), 2, "both are stored");
    assert!(f.ops().rejected.is_empty(), "it isn't a rejection");

    // A timestamp in the past is normal: that's a replay.
    f.handle(
        "telemetry/sigen_inverter/state",
        &future("2026-12-18T01:40:00.000Z"),
    );
    assert_eq!(Counters::take(&f.shared.counters.messages_future_ts), 0);
}

#[test]
fn a_replayed_backlog_is_stored_but_not_sent_to_home_assistant() {
    let mut f = fixture();
    let out = f.handle(
        "telemetry/sigen_inverter/state",
        r#"{"v":1,"ts":"2026-12-19T00:40:00.000Z","readings":{"grid_import_w":999.0}}"#,
    );
    assert!(out.is_empty());
    assert_eq!(f.buffered().0.len(), 1);
}

#[test]
fn a_topic_outside_the_table_is_dead_lettered_without_a_device() {
    let mut f = fixture();
    f.handle("telemetry/sigen_inverter/other", "x");
    f.handle("telemetry/Bad-Id/state", "x");
    let rejected = f.ops().rejected;
    assert_eq!(rejected.len(), 2);
    for row in &rejected {
        assert_eq!(row.reason, "bad_topic");
        assert_eq!(row.device_id, None);
    }
}

#[test]
fn nul_characters_are_replaced_before_text_is_stored() {
    // Postgres refuses them in TEXT columns, and one would fail the batch.
    let mut f = fixture();
    f.handle(
        "telemetry/sigen_inverter/state",
        &format!(r#"{{"v":1,"ts":"{TS}","readings":{{}},"states":{{"model":"a\u0000b"}}}}"#),
    );
    assert_eq!(f.buffered().1[0].2, "a\u{fffd}b");

    f.handle("cmd/hp_living_room/set_mode", "he\0at");
    assert_eq!(f.ops().commands[0].payload, "he\u{fffd}at");
}

// --- Availability ------------------------------------------------------------

#[test]
fn availability_is_passed_through_to_home_assistant() {
    let mut f = fixture();
    for value in ["online", "offline"] {
        assert_eq!(
            f.handle_retained("telemetry/sigen_inverter/availability", value),
            [Outgoing {
                topic: "ha/sigen_inverter/availability".to_owned(),
                payload: value.as_bytes().to_vec(),
                retain: true,
            }]
        );
    }
    // The hub's own availability comes back round the same way.
    assert_eq!(
        f.handle_retained("telemetry/hub/availability", "online")[0].topic,
        "ha/hub/availability"
    );
}

#[test]
fn availability_from_an_unlisted_device_or_with_a_bad_payload_goes_nowhere() {
    let mut f = fixture();
    assert!(
        f.handle_retained("telemetry/garden_sensor/availability", "online")
            .is_empty()
    );
    assert!(f.ops().rejected.is_empty());

    assert!(
        f.handle_retained("telemetry/sigen_inverter/availability", "Online")
            .is_empty()
    );
    assert_eq!(f.ops().rejected[0].reason, "malformed");
}

// --- Commands ----------------------------------------------------------------

#[test]
fn a_good_ota_command_is_logged_and_forwarded_in_the_same_wrapped_form() {
    let mut f = fixture();
    let out = f.handle("ha/sigen_inverter/set", &good_ota());
    assert_eq!(
        out,
        [Outgoing {
            topic: "cmd/sigen_inverter/ota".to_owned(),
            payload: good_ota().into_bytes(),
            retain: false,
        }]
    );

    let commands = f.ops().commands;
    assert_eq!(
        commands,
        [CommandRow {
            time_ms: NOW,
            device_id: "sigen_inverter".to_owned(),
            topic: "ha/sigen_inverter/set".to_owned(),
            payload: good_ota(),
            class: DeviceClass::Guarded,
            outcome: Outcome::Forwarded,
            reason: None,
        }]
    );

    // The forward comes back on the router's own cmd/# subscription. It's
    // already logged, so it adds nothing.
    assert!(f.handle("cmd/sigen_inverter/ota", &good_ota()).is_empty());
    assert!(f.ops().commands.is_empty());
}

#[test]
fn bad_ota_commands_are_logged_and_not_forwarded() {
    let cases = [
        (
            ota("http://evil.example.invalid/firmware/a.bin"),
            "isn't on the hub's firmware server",
        ),
        (ota(&format!("{BASE}../a.bin")), "segment"),
        (
            format!(r#"{{"ota":{{"url":"{BASE}a.bin","sha256":"abc","version":"1"}}}}"#),
            "64 hexadecimal digits",
        ),
        (r#"{"reboot":{}}"#.to_owned(), "bad command"),
        ("not json".to_owned(), "bad command"),
    ];
    for (payload, expected) in cases {
        let mut f = fixture();
        assert!(
            f.handle("ha/sigen_inverter/set", &payload).is_empty(),
            "{payload}"
        );
        let commands = f.ops().commands;
        assert_eq!(commands.len(), 1);
        assert_eq!(commands[0].outcome, Outcome::Rejected);
        assert_eq!(commands[0].payload, payload);
        let reason = commands[0].reason.as_deref().unwrap();
        assert!(reason.contains(expected), "{expected:?} not in {reason:?}");
    }
}

#[test]
fn a_retained_command_is_rejected_even_if_it_is_otherwise_good() {
    let mut f = fixture();
    assert!(
        f.handle_retained("ha/sigen_inverter/set", &good_ota())
            .is_empty()
    );
    let commands = f.ops().commands;
    assert_eq!(commands[0].outcome, Outcome::Rejected);
    assert_eq!(
        commands[0].reason.as_deref(),
        Some("the command was retained")
    );

    // On a cmd/ topic too.
    f.handle_retained("cmd/hp_living_room/set_mode", "heat");
    let commands = f.ops().commands;
    assert_eq!(commands[0].outcome, Outcome::Rejected);
    assert_eq!(commands[0].class, DeviceClass::Direct);
}

#[test]
fn an_empty_payload_on_a_command_topic_is_not_a_command() {
    // That's how a retained message is cleared.
    let mut f = fixture();
    for topic in [
        "ha/sigen_inverter/set",
        "cmd/sigen_inverter/ota",
        "cmd/hp_living_room/set_mode",
        "ha/garden_sensor/set",
    ] {
        assert!(f.handle(topic, "").is_empty());
        assert!(f.handle_retained(topic, "").is_empty());
    }
    let ops = f.ops();
    assert!(ops.commands.is_empty() && ops.rejected.is_empty());
    assert_eq!(f.rejected_count(), 0);
}

#[test]
fn ha_set_is_only_for_guarded_devices() {
    let mut f = fixture();
    assert!(f.handle("ha/hp_living_room/set", &good_ota()).is_empty());
    let commands = f.ops().commands;
    assert_eq!(commands[0].class, DeviceClass::Direct);
    assert_eq!(commands[0].outcome, Outcome::Rejected);
    assert!(
        commands[0]
            .reason
            .as_deref()
            .unwrap()
            .contains("not a guarded device")
    );
}

#[test]
fn a_direct_devices_commands_are_only_observed() {
    let mut f = fixture();
    assert!(f.handle("cmd/hp_living_room/set_mode", "heat").is_empty());
    assert_eq!(
        f.ops().commands,
        [CommandRow {
            time_ms: NOW,
            device_id: "hp_living_room".to_owned(),
            topic: "cmd/hp_living_room/set_mode".to_owned(),
            payload: "heat".to_owned(),
            class: DeviceClass::Direct,
            outcome: Outcome::Observed,
            reason: None,
        }]
    );
}

#[test]
fn a_command_on_a_guarded_devices_topic_that_the_router_did_not_send_is_noted() {
    let mut f = fixture();
    f.handle("cmd/sigen_inverter/ota", &good_ota());
    let commands = f.ops().commands;
    assert_eq!(commands[0].class, DeviceClass::Guarded);
    assert_eq!(commands[0].outcome, Outcome::Observed);
    assert_eq!(
        commands[0].reason.as_deref(),
        Some("not forwarded by the router")
    );
}

#[test]
fn commands_for_devices_that_take_none_are_dead_lettered() {
    let mut f = fixture();
    for topic in [
        "ha/garden_sensor/set",
        "cmd/garden_sensor/ota",
        "ha/hub/set",
        "cmd/hub/ota",
    ] {
        assert!(f.handle(topic, &good_ota()).is_empty());
    }
    let ops = f.ops();
    assert!(ops.commands.is_empty());
    assert_eq!(ops.rejected.len(), 4);
    assert!(
        ops.rejected
            .iter()
            .all(|row| row.reason == "unknown_device")
    );
}

// --- Discovery ---------------------------------------------------------------

#[test]
fn on_connect_publishes_every_discovery_config_and_the_hubs_availability() {
    let f = fixture();
    let out = f.ingest.on_connect();
    let topics: Vec<&str> = out.iter().map(|o| o.topic.as_str()).collect();
    assert_eq!(
        topics,
        [
            "homeassistant/sensor/sigen_inverter/grid_import_w/config",
            "homeassistant/sensor/sigen_inverter/run_state/config",
            "telemetry/hub/availability",
        ]
    );
    assert!(out.iter().all(|o| o.retain));
    assert_eq!(out[2].payload, b"online");
}

#[test]
fn a_config_for_a_sensor_that_left_the_allowlist_is_cleared() {
    let mut f = fixture();
    let ours = r#"{"name":"Old","origin":{"name":"home-hub-router"}}"#;
    let stale = "homeassistant/sensor/sigen_inverter/old_sensor_w/config";
    assert_eq!(
        f.handle_retained(stale, ours),
        [Outgoing {
            topic: stale.to_owned(),
            payload: Vec::new(),
            retain: true,
        }]
    );
    // A whole device that left the config is cleared the same way.
    let gone = "homeassistant/sensor/old_device/temp_c/config";
    assert_eq!(f.handle_retained(gone, ours).len(), 1);
}

#[test]
fn other_discovery_messages_are_left_alone() {
    let mut f = fixture();
    let ours = r#"{"name":"x","origin":{"name":"home-hub-router"}}"#;
    let current = "homeassistant/sensor/sigen_inverter/grid_import_w/config";
    let stale = "homeassistant/sensor/sigen_inverter/old_sensor_w/config";

    // Still on the allowlist.
    assert!(f.handle_retained(current, ours).is_empty());
    // Not retained: the echo of a publish, not something the broker holds.
    assert!(f.handle(stale, ours).is_empty());
    // Already cleared.
    assert!(f.handle_retained(stale, "").is_empty());
    // Published by something else.
    assert!(
        f.handle_retained(stale, r#"{"origin":{"name":"zigbee2mqtt"}}"#)
            .is_empty()
    );
    assert!(f.handle_retained(stale, r#"{"name":"x"}"#).is_empty());
    // Not a config topic at all.
    assert!(
        f.handle_retained("homeassistant/status", "online")
            .is_empty()
    );

    let ops = f.ops();
    assert!(ops.rejected.is_empty() && ops.commands.is_empty());
}

// --- Throttle windows ----------------------------------------------------------

#[test]
fn tick_publishes_heartbeats() {
    let mut f = fixture();
    f.handle(
        "telemetry/sigen_inverter/state",
        &state(r#"{"run_state":1}"#),
    );
    assert!(f.ingest.tick(NOW + 299_000).is_empty());
    assert_eq!(
        f.ingest.tick(NOW + 300_000),
        [Outgoing {
            topic: "ha/sigen_inverter/state".to_owned(),
            payload: br#"{"run_state":1.0}"#.to_vec(),
            retain: true,
        }]
    );
}
