//! Home Assistant routing: which values are republished to
//! `ha/<device_id>/state`, and when.
//!
//! Spec: router note, *HA routing config*.
//!
//! Home Assistant gets one retained JSON object per device, holding the latest
//! published value of every allowlisted sensor. Each throttle mode decides
//! when a sensor's value in that object changes:
//!
//! | Mode | The value changes |
//! |---|---|
//! | pass-through | on every reading |
//! | `change` | when the reading differs from the published value |
//! | `last` | at the end of each window, to the latest reading in it |
//! | `mean` | at the end of each window, to the average over it |
//!
//! The whole object is published whenever any value in it changes, and on a
//! `change` sensor's heartbeat. Publishing the whole object (not only what
//! changed) is what lets the retained message restore every entity after
//! Home Assistant restarts. Home Assistant doesn't record a state that hasn't
//! changed, so the throttle still decides how much its recorder stores.
//!
//! **A value is only repeated while its readings keep arriving.** Once a
//! sensor has had no reading for twice its throttle (and at least 30
//! seconds), the next publish sends it as `null`, and keeps doing so until a
//! reading arrives. The Discovery templates turn `null` into Home
//! Assistant's unknown. Otherwise every publish would report its old value
//! again, and Home Assistant couldn't tell a sensor that has stopped from
//! one that is steady: an alert on "no `pv_power_w` for 2 minutes" would
//! never fire while anything else on the device was still reporting.
//!
//! It has to be an explicit `null`, not just a missing key (decision 75).
//! Home Assistant's MQTT entities skip a report whose value hasn't changed,
//! and one with no value for them at all, so an entity's `last_reported`
//! stands still both while a value is steady (PV at 0 W all night) and once
//! it has stopped. Only a change of state tells the two apart.
//!
//! Going stale doesn't publish anything by itself: it's noticed at the next
//! publish the device causes. That keeps a sensor that reports rarely (the
//! hub's, every 15 minutes) from flickering to unknown between reports. A
//! device whose sensor stops still publishes its other values, such as the
//! ESP32's 60s health report while Modbus is down.
//!
//! Only numeric readings are routed. Text values (the payload's `states`) are
//! stored but not sent to Home Assistant in V1.
//!
//! This module does no I/O and reads no clock: the caller passes the time in,
//! so the timing can be tested exactly.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use telemetry_spec::{DeviceId, SensorId};

use crate::config::{Config, Throttle};

#[derive(Debug)]
struct SensorState {
    throttle: Throttle,
    /// The window the samples below belong to: `time / window length`.
    window: i64,
    sum: f64,
    count: u32,
    last: f64,
    /// When a `change` sensor's value was last sent, for its heartbeat.
    last_sent_ms: Option<i64>,
    /// When a reading for this sensor last arrived.
    last_reading_ms: i64,
    /// How long after that its value may still be repeated.
    stale_after_ms: i64,
}

/// The shortest time a value stays in the object without a new reading.
const MIN_STALE_AFTER_MS: i64 = 30_000;

/// How long a sensor's value may be repeated without a new reading: twice
/// its throttle, and at least 30 seconds.
fn stale_after_ms(throttle: Throttle) -> i64 {
    let throttle_ms = match throttle {
        Throttle::PassThrough => 0,
        Throttle::Last(t) | Throttle::Mean(t) | Throttle::Change(t) => t.as_millis() as i64,
    };
    (2 * throttle_ms).max(MIN_STALE_AFTER_MS)
}

#[derive(Debug)]
struct DeviceState {
    sensors: HashMap<SensorId, SensorState>,
    /// What Home Assistant currently has.
    published: BTreeMap<SensorId, f64>,
    /// Sensors that have gone quiet, sent as `null` until a value is
    /// published for them again.
    stale: BTreeSet<SensorId>,
    /// The newest sample time routed so far.
    newest_ts_ms: i64,
}

/// The throttle state for every allowlisted sensor.
#[derive(Debug)]
pub struct HaRouter {
    devices: HashMap<DeviceId, DeviceState>,
    max_age_ms: i64,
}

fn window_ms(throttle: Throttle) -> Option<i64> {
    match throttle {
        Throttle::Last(window) | Throttle::Mean(window) => Some(window.as_millis() as i64),
        Throttle::PassThrough | Throttle::Change(_) => None,
    }
}

impl DeviceState {
    /// Closes every window that has ended and fires any heartbeat that's
    /// due. Returns whether the object needs publishing.
    fn close_due(&mut self, now_ms: i64) -> bool {
        let mut dirty = false;
        for (sensor_id, sensor) in &mut self.sensors {
            if let Some(length) = window_ms(sensor.throttle) {
                if sensor.count == 0 || sensor.window >= now_ms.div_euclid(length) {
                    continue;
                }
                let value = match sensor.throttle {
                    Throttle::Mean(_) => sensor.sum / f64::from(sensor.count),
                    _ => sensor.last,
                };
                sensor.sum = 0.0;
                sensor.count = 0;
                if value.is_finite() {
                    self.stale.remove(sensor_id);
                    self.published.insert(sensor_id.clone(), value);
                    dirty = true;
                }
            } else if let Throttle::Change(heartbeat) = sensor.throttle
                && let Some(sent) = sensor.last_sent_ms
                && now_ms - sent >= heartbeat.as_millis() as i64
            {
                sensor.last_sent_ms = Some(now_ms);
                dirty = true;
            }
        }
        dirty
    }

    /// The object to publish at `now_ms`: every published value whose
    /// sensor is still reporting, and `null` for each that has gone quiet.
    fn snapshot(&mut self, now_ms: i64) -> Option<String> {
        // Forget the values of sensors that have gone quiet, and send them as
        // `null` instead. If one comes back, it then counts as a change.
        let sensors = &self.sensors;
        let stale = &mut self.stale;
        self.published.retain(|sensor_id, _| {
            let fresh = sensors
                .get(sensor_id)
                .is_some_and(|sensor| now_ms - sensor.last_reading_ms <= sensor.stale_after_ms);
            if !fresh {
                stale.insert(sensor_id.clone());
            }
            fresh
        });
        if self.published.is_empty() && self.stale.is_empty() {
            return None;
        }
        let object: BTreeMap<&SensorId, Option<f64>> = self
            .published
            .iter()
            .map(|(sensor_id, &value)| (sensor_id, Some(value)))
            .chain(self.stale.iter().map(|sensor_id| (sensor_id, None)))
            .collect();
        // Every value in the map is finite, so this can't fail.
        serde_json::to_string(&object).ok()
    }
}

impl HaRouter {
    /// Builds the state for every routed sensor in `config`.
    pub fn new(config: &Config) -> Self {
        let devices = config
            .devices
            .iter()
            .filter(|(_, device)| !device.sensors.is_empty())
            .map(|(id, device)| {
                let sensors = device
                    .sensors
                    .iter()
                    .map(|(sensor_id, route)| {
                        let state = SensorState {
                            throttle: route.throttle,
                            window: 0,
                            sum: 0.0,
                            count: 0,
                            last: 0.0,
                            last_sent_ms: None,
                            last_reading_ms: i64::MIN / 2,
                            stale_after_ms: stale_after_ms(route.throttle),
                        };
                        (sensor_id.clone(), state)
                    })
                    .collect();
                let state = DeviceState {
                    sensors,
                    published: BTreeMap::new(),
                    stale: BTreeSet::new(),
                    newest_ts_ms: i64::MIN,
                };
                (id.clone(), state)
            })
            .collect();
        Self {
            devices,
            max_age_ms: config.ha_max_age.as_millis() as i64,
        }
    }

    /// Takes the readings of one message, sampled at `ts_ms` and arriving at
    /// `now_ms`. Returns the JSON to publish to `ha/<device_id>/state` now,
    /// if anything in it changed.
    ///
    /// A message is ignored here (it is still stored) if its sample time is
    /// older than the configured maximum age, or older than a message already
    /// routed. That keeps a device's replayed backlog from showing up in Home
    /// Assistant as current values.
    pub fn on_readings(
        &mut self,
        device_id: &DeviceId,
        ts_ms: i64,
        now_ms: i64,
        readings: &BTreeMap<SensorId, f64>,
    ) -> Option<String> {
        let device = self.devices.get_mut(device_id)?;
        if now_ms - ts_ms > self.max_age_ms || ts_ms < device.newest_ts_ms {
            return None;
        }
        // A clock that runs ahead mustn't lock out everything that follows
        // once it's corrected.
        device.newest_ts_ms = ts_ms.min(now_ms);

        let mut dirty = device.close_due(now_ms);
        for (sensor_id, &value) in readings {
            let Some(sensor) = device.sensors.get_mut(sensor_id) else {
                continue;
            };
            if !value.is_finite() {
                continue;
            }
            sensor.last_reading_ms = now_ms;
            match sensor.throttle {
                Throttle::PassThrough => {
                    device.stale.remove(sensor_id);
                    device.published.insert(sensor_id.clone(), value);
                    dirty = true;
                }
                Throttle::Change(_) => {
                    if device.published.get(sensor_id) != Some(&value) {
                        device.stale.remove(sensor_id);
                        device.published.insert(sensor_id.clone(), value);
                        sensor.last_sent_ms = Some(now_ms);
                        dirty = true;
                    }
                }
                Throttle::Last(window) | Throttle::Mean(window) => {
                    sensor.window = now_ms.div_euclid(window.as_millis() as i64);
                    sensor.sum += value;
                    sensor.count += 1;
                    sensor.last = value;
                }
            }
        }
        if dirty { device.snapshot(now_ms) } else { None }
    }

    /// Closes the windows that have ended by `now_ms` and fires due
    /// heartbeats. Returns the devices to publish, with their JSON. Call it a
    /// few times a second.
    pub fn on_tick(&mut self, now_ms: i64) -> Vec<(DeviceId, String)> {
        let mut due = Vec::new();
        for (device_id, device) in &mut self.devices {
            if device.close_due(now_ms)
                && let Some(json) = device.snapshot(now_ms)
            {
                due.push((device_id.clone(), json));
            }
        }
        due
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONFIG: &str = r#"
[[device]]
id = "sigen_inverter"
class = "guarded"

[[route]]
device = "sigen_inverter"
sensors = ["pv_power_w", "grid_power_w"]
throttle = "10s"
mode = "mean"

[[route]]
device = "sigen_inverter"
sensors = ["battery_soc_pct"]
throttle = "60s"
mode = "last"

[[route]]
device = "sigen_inverter"
sensors = ["run_state"]
throttle = "5m"
mode = "change"

[[route]]
device = "sigen_inverter"
sensors = ["grid_import_w"]
throttle = "0s"
"#;

    fn device() -> DeviceId {
        DeviceId::new("sigen_inverter").unwrap()
    }

    fn router() -> HaRouter {
        HaRouter::new(&Config::parse(CONFIG).unwrap())
    }

    fn readings(values: &[(&str, f64)]) -> BTreeMap<SensorId, f64> {
        values
            .iter()
            .map(|(id, value)| (SensorId::new(*id).unwrap(), *value))
            .collect()
    }

    /// Feeds a live message: sampled and arriving at the same moment.
    fn feed(router: &mut HaRouter, at_ms: i64, values: &[(&str, f64)]) -> Option<String> {
        router.on_readings(&device(), at_ms, at_ms, &readings(values))
    }

    fn tick(router: &mut HaRouter, at_ms: i64) -> Option<String> {
        let mut due = router.on_tick(at_ms);
        assert!(due.len() <= 1);
        due.pop().map(|(id, json)| {
            assert_eq!(id, device());
            json
        })
    }

    #[test]
    fn pass_through_forwards_every_value() {
        let mut router = router();
        assert_eq!(
            feed(&mut router, 1_000, &[("grid_import_w", 100.0)]).unwrap(),
            r#"{"grid_import_w":100.0}"#
        );
        // Even an unchanged one.
        assert_eq!(
            feed(&mut router, 2_000, &[("grid_import_w", 100.0)]).unwrap(),
            r#"{"grid_import_w":100.0}"#
        );
        assert_eq!(
            feed(&mut router, 3_000, &[("grid_import_w", 250.0)]).unwrap(),
            r#"{"grid_import_w":250.0}"#
        );
    }

    #[test]
    fn mean_publishes_the_average_at_the_end_of_the_window() {
        let mut router = router();
        // Three samples in the window 0s..10s: nothing goes out yet.
        assert_eq!(feed(&mut router, 1_000, &[("pv_power_w", 100.0)]), None);
        assert_eq!(feed(&mut router, 2_000, &[("pv_power_w", 200.0)]), None);
        assert_eq!(feed(&mut router, 9_000, &[("pv_power_w", 600.0)]), None);
        assert_eq!(tick(&mut router, 9_999), None);

        // The window ends at 10s.
        assert_eq!(
            tick(&mut router, 10_000).unwrap(),
            r#"{"pv_power_w":300.0}"#
        );
        // And it's only published once.
        assert_eq!(tick(&mut router, 10_250), None);
    }

    #[test]
    fn mean_publishes_nothing_for_an_empty_window() {
        let mut router = router();
        feed(&mut router, 1_000, &[("pv_power_w", 100.0)]);
        assert!(tick(&mut router, 10_000).is_some());
        // No samples between 10s and 20s, so nothing at 20s or after.
        assert_eq!(tick(&mut router, 20_000), None);
        assert_eq!(tick(&mut router, 30_000), None);
    }

    #[test]
    fn a_window_is_also_closed_by_the_next_reading() {
        // If a reading arrives before the tick that would have closed the
        // window, the old window's value mustn't be mixed into the new one.
        let mut router = router();
        feed(&mut router, 5_000, &[("pv_power_w", 100.0)]);
        assert_eq!(
            feed(&mut router, 12_000, &[("pv_power_w", 900.0)]).unwrap(),
            r#"{"pv_power_w":100.0}"#
        );
        assert_eq!(
            tick(&mut router, 20_000).unwrap(),
            r#"{"pv_power_w":900.0}"#
        );
    }

    #[test]
    fn last_publishes_the_latest_value_at_the_end_of_the_window() {
        let mut router = router();
        assert_eq!(feed(&mut router, 1_000, &[("battery_soc_pct", 78.0)]), None);
        assert_eq!(
            feed(&mut router, 30_000, &[("battery_soc_pct", 78.5)]),
            None
        );
        assert_eq!(
            feed(&mut router, 59_000, &[("battery_soc_pct", 79.0)]),
            None
        );
        assert_eq!(
            tick(&mut router, 60_000).unwrap(),
            r#"{"battery_soc_pct":79.0}"#
        );
    }

    #[test]
    fn change_publishes_at_once_and_only_when_the_value_changes() {
        let mut router = router();
        assert_eq!(
            feed(&mut router, 1_000, &[("run_state", 1.0)]).unwrap(),
            r#"{"run_state":1.0}"#
        );
        assert_eq!(feed(&mut router, 2_000, &[("run_state", 1.0)]), None);
        assert_eq!(feed(&mut router, 3_000, &[("run_state", 1.0)]), None);
        assert_eq!(
            feed(&mut router, 4_000, &[("run_state", 2.0)]).unwrap(),
            r#"{"run_state":2.0}"#
        );
    }

    #[test]
    fn change_sends_a_heartbeat_every_throttle() {
        let mut router = router();
        feed(&mut router, 1_000, &[("run_state", 1.0)]);
        // Unchanged for five minutes: one heartbeat at 5m after the send.
        assert_eq!(tick(&mut router, 300_999), None);
        assert_eq!(tick(&mut router, 301_000).unwrap(), r#"{"run_state":1.0}"#);
        assert_eq!(tick(&mut router, 301_250), None);
        // The next is five minutes after that.
        assert_eq!(tick(&mut router, 601_000).unwrap(), r#"{"run_state":1.0}"#);

        // A change restarts the heartbeat.
        feed(&mut router, 700_000, &[("run_state", 2.0)]);
        assert_eq!(tick(&mut router, 901_000), None);
        assert_eq!(
            tick(&mut router, 1_000_000).unwrap(),
            r#"{"run_state":2.0}"#
        );
    }

    #[test]
    fn the_object_holds_the_latest_value_of_every_sensor() {
        let mut router = router();
        feed(
            &mut router,
            1_000,
            &[
                ("pv_power_w", 100.0),
                ("grid_power_w", -50.0),
                ("run_state", 1.0),
            ],
        );
        feed(&mut router, 2_000, &[("grid_import_w", 10.0)]);
        // The 10s window closes: both means join what's already there.
        assert_eq!(
            tick(&mut router, 10_000).unwrap(),
            r#"{"grid_import_w":10.0,"grid_power_w":-50.0,"pv_power_w":100.0,"run_state":1.0}"#
        );
    }

    #[test]
    fn sensors_in_one_route_publish_together() {
        // Windows are aligned to the clock, so two sensors with the same
        // throttle close at the same moment and share one message.
        let mut router = router();
        feed(&mut router, 3_000, &[("pv_power_w", 100.0)]);
        feed(&mut router, 7_000, &[("grid_power_w", -50.0)]);
        let due = router.on_tick(10_000);
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].1, r#"{"grid_power_w":-50.0,"pv_power_w":100.0}"#);
    }

    #[test]
    fn a_sensor_whose_readings_stop_is_sent_as_null() {
        // The inverter stops answering at 5s, so pv_power_w stops. The
        // device itself is fine and keeps publishing something else.
        let mut router = router();
        feed(&mut router, 5_000, &[("pv_power_w", 3000.0)]);
        for second in 6..=60 {
            let out = feed(&mut router, second * 1_000, &[("grid_import_w", 1.0)]).unwrap();
            // The 10s window that ended at 10s puts the mean in the object.
            // It stays for 30s after the last reading (twice the throttle,
            // at least 30s), and then it's null: Home Assistant's entity
            // turns unknown, which is how it can tell.
            match second {
                10..=35 => assert!(
                    out.contains(r#""pv_power_w":3000.0"#),
                    "at {second}s: {out}"
                ),
                36.. => assert_eq!(
                    out, r#"{"grid_import_w":1.0,"pv_power_w":null}"#,
                    "at {second}s"
                ),
                _ => {}
            }
        }

        // When readings come back, so does the value.
        feed(&mut router, 61_000, &[("pv_power_w", 2500.0)]);
        let out = feed(&mut router, 70_000, &[("grid_import_w", 1.0)]).unwrap();
        assert_eq!(out, r#"{"grid_import_w":1.0,"pv_power_w":2500.0}"#);
    }

    #[test]
    fn a_change_sensor_that_comes_back_with_the_same_value_is_published_again() {
        let mut router = router();
        feed(&mut router, 1_000, &[("run_state", 1.0)]);
        // Nothing for 11 minutes: past twice its 5-minute throttle. The
        // heartbeat stops vouching for it.
        assert_eq!(tick(&mut router, 301_000).unwrap(), r#"{"run_state":1.0}"#);
        assert_eq!(tick(&mut router, 661_000).unwrap(), r#"{"run_state":null}"#);
        // It comes back unchanged. Home Assistant needs to hear that.
        assert_eq!(
            feed(&mut router, 700_000, &[("run_state", 1.0)]).unwrap(),
            r#"{"run_state":1.0}"#
        );
    }

    #[test]
    fn a_steady_value_is_never_sent_as_null() {
        // PV sits at exactly 0 W all night. Its readings keep arriving, so
        // the value keeps being sent: steady isn't stale.
        let mut router = router();
        let mut published = 0;
        for second in 1..=600 {
            let fed = feed(&mut router, second * 1_000, &[("pv_power_w", 0.0)]);
            let ticked = tick(&mut router, second * 1_000 + 500);
            for out in fed.into_iter().chain(ticked) {
                assert_eq!(out, r#"{"pv_power_w":0.0}"#, "at {second}s");
                published += 1;
            }
        }
        // Once per 10s window.
        assert_eq!(published, 60);
    }

    #[test]
    fn going_stale_publishes_nothing_by_itself() {
        // A sensor that reports every 15 minutes, like the hub's. Between
        // reports nothing else is published for its device, so Home
        // Assistant keeps its value rather than flickering to unknown.
        let mut router = router();
        assert!(feed(&mut router, 1_000, &[("grid_import_w", 5.0)]).is_some());
        for second in 2..900 {
            assert_eq!(tick(&mut router, second * 1_000), None, "at {second}s");
        }
        assert_eq!(
            feed(&mut router, 901_000, &[("grid_import_w", 6.0)]).unwrap(),
            r#"{"grid_import_w":6.0}"#
        );
    }

    #[test]
    fn null_is_sent_until_a_value_is_published_again() {
        let mut router = router();
        feed(&mut router, 5_000, &[("pv_power_w", 3000.0)]);
        feed(&mut router, 10_000, &[("grid_import_w", 1.0)]);
        assert_eq!(
            feed(&mut router, 40_000, &[("grid_import_w", 1.0)]).unwrap(),
            r#"{"grid_import_w":1.0,"pv_power_w":null}"#
        );
        // A reading arrives, but its window hasn't closed: still null.
        feed(&mut router, 41_000, &[("pv_power_w", 2000.0)]);
        assert_eq!(
            feed(&mut router, 42_000, &[("grid_import_w", 1.0)]).unwrap(),
            r#"{"grid_import_w":1.0,"pv_power_w":null}"#
        );
        // The window closes, and the value replaces the null.
        assert_eq!(
            feed(&mut router, 50_000, &[("grid_import_w", 1.0)]).unwrap(),
            r#"{"grid_import_w":1.0,"pv_power_w":2000.0}"#
        );
    }

    #[test]
    fn how_long_a_value_is_repeated_depends_on_its_throttle() {
        use std::time::Duration;
        assert_eq!(stale_after_ms(Throttle::PassThrough), 30_000);
        assert_eq!(
            stale_after_ms(Throttle::Mean(Duration::from_secs(10))),
            30_000
        );
        assert_eq!(
            stale_after_ms(Throttle::Last(Duration::from_secs(60))),
            120_000
        );
        assert_eq!(
            stale_after_ms(Throttle::Change(Duration::from_secs(300))),
            600_000
        );
    }

    #[test]
    fn sensors_that_are_not_allowlisted_are_ignored() {
        let mut router = router();
        assert_eq!(feed(&mut router, 1_000, &[("pv1_voltage_v", 400.0)]), None);
        assert_eq!(tick(&mut router, 600_000), None);

        // So is a device with no routes at all.
        let other = DeviceId::new("hp_living_room").unwrap();
        assert_eq!(
            router.on_readings(&other, 1_000, 1_000, &readings(&[("pv_power_w", 1.0)])),
            None
        );
    }

    #[test]
    fn a_replayed_backlog_is_not_shown_as_current_values() {
        let mut router = router();
        let now = 1_000_000;
        feed(&mut router, now, &[("grid_import_w", 100.0)]);

        // An hour-old sample, replayed now.
        assert_eq!(
            router.on_readings(
                &device(),
                now - 3_600_000,
                now + 1_000,
                &readings(&[("grid_import_w", 999.0)])
            ),
            None
        );
        // Just past the 30s limit.
        assert_eq!(
            router.on_readings(
                &device(),
                now - 29_500,
                now + 1_000,
                &readings(&[("grid_import_w", 999.0)])
            ),
            None
        );
        // A recent sample that's older than one already routed.
        assert_eq!(
            router.on_readings(
                &device(),
                now - 500,
                now + 1_000,
                &readings(&[("grid_import_w", 999.0)])
            ),
            None
        );
        // Live data carries on as normal.
        assert_eq!(
            feed(&mut router, now + 2_000, &[("grid_import_w", 120.0)]).unwrap(),
            r#"{"grid_import_w":120.0}"#
        );
    }

    #[test]
    fn a_clock_that_ran_ahead_does_not_lock_out_later_messages() {
        let mut router = router();
        let now = 1_000_000;
        // The device's clock is an hour fast.
        assert!(
            router
                .on_readings(
                    &device(),
                    now + 3_600_000,
                    now,
                    &readings(&[("grid_import_w", 1.0)])
                )
                .is_some()
        );
        // It's corrected. The next message must still get through.
        assert!(feed(&mut router, now + 1_000, &[("grid_import_w", 2.0)]).is_some());
    }

    #[test]
    fn non_finite_values_never_reach_home_assistant() {
        let mut router = router();
        assert_eq!(
            feed(&mut router, 1_000, &[("grid_import_w", f64::NAN)]),
            None
        );
        feed(&mut router, 2_000, &[("pv_power_w", f64::MAX)]);
        feed(&mut router, 3_000, &[("pv_power_w", f64::MAX)]);
        // The sum overflowed to infinity, so the window publishes nothing.
        assert_eq!(tick(&mut router, 10_000), None);
    }
}
