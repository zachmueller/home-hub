//! Which register fields go in each message: the tier rules.
//!
//! [`Publisher`] is pure: it's given each sample's time and the blocks that
//! were read, and returns the field values to publish with it. So the
//! history import can run the archive through the same rules and store what
//! the live firmware would have published.
//!
//! The rules, per field:
//!
//! | Tier | Published |
//! |---|---|
//! | fast | every sample |
//! | state | when it changes, and when its 60s heartbeat is due |
//! | medium | the mean or last value of each 10s window, in the first sample after the window |
//! | slow | when its 60s heartbeat is due |
//! | config | when it changes, and when its daily heartbeat is due |
//! | static | when its block is read (the identity block is read after each reconnect), when it changes, and whenever the caller asks |
//!
//! Windows and heartbeats are aligned to the clock (UTC), using the sample
//! time: a heartbeat is due when the field was last published in an earlier
//! minute (or day, for config). A field read less often than its heartbeat,
//! such as an inverter alarm from the 60s block, is published every time
//! it's read.
//!
//! Note: *Registers and sample rates*.

use crate::fields::{FIELDS, Field, MediumMode, Tier, Value};
use crate::plan::{BLOCKS, SampleRate, Schedule};

/// The medium tier's window.
pub const MEDIUM_WINDOW_MS: i64 = 10_000;
/// The heartbeat for state fields, and the slow tier's period.
pub const MINUTE_MS: i64 = 60_000;
/// The heartbeat for config fields.
pub const DAY_MS: i64 = 86_400_000;

/// One tick's reads: the sample time and the bytes of each block that was
/// read.
#[derive(Clone, Copy, Debug)]
pub struct Sample<'a> {
    /// When the fast blocks were read (or the tick started, if they
    /// weren't), Unix milliseconds.
    pub ts_ms: i64,
    /// Each block's response, by index into [`BLOCKS`], or `None` if it
    /// wasn't read this tick.
    pub blocks: [Option<&'a [u8]>; BLOCKS.len()],
}

impl<'a> Sample<'a> {
    /// A sample at `ts_ms` with no blocks read.
    pub fn new(ts_ms: i64) -> Self {
        Self {
            ts_ms,
            blocks: [None; BLOCKS.len()],
        }
    }

    /// Adds block `index`'s response.
    pub fn with(mut self, index: usize, bytes: &'a [u8]) -> Self {
        self.blocks[index] = Some(bytes);
        self
    }

    /// Whether any block was read.
    pub fn has_data(&self) -> bool {
        self.blocks.iter().any(Option::is_some)
    }
}

#[derive(Clone, Debug, Default)]
struct FieldState {
    /// What was last published, and when.
    last_sent: Option<(Value, i64)>,
    /// The medium tier's open window.
    window: Option<i64>,
    sum: f64,
    count: u32,
    last: Option<f64>,
}

/// The tier rules' memory: what each field last published, and the open
/// medium windows.
#[derive(Clone, Debug)]
pub struct Publisher {
    rate: SampleRate,
    fields: Vec<FieldState>,
}

impl Publisher {
    /// Starts with nothing published.
    pub fn new(rate: SampleRate) -> Self {
        Self {
            rate,
            fields: vec![FieldState::default(); FIELDS.len()],
        }
    }

    /// The last value published for field `index` (into [`FIELDS`]).
    pub fn last_published(&self, index: usize) -> Option<&Value> {
        self.fields[index].last_sent.as_ref().map(|(v, _)| v)
    }

    /// The field values to publish with `sample`, as indexes into
    /// [`FIELDS`]. With `send_static`, every static field's latest value is
    /// included too: the caller asks after boot and each reconnect.
    pub fn sample(&mut self, sample: &Sample<'_>, send_static: bool) -> Vec<(usize, Value)> {
        let ts = sample.ts_ms;
        let mut out = Vec::new();
        for (index, field) in FIELDS.iter().enumerate() {
            let fresh = sample.blocks[field.register().block].and_then(|b| field.value(b));
            let block_period_ms = self.block_period_ms(field);
            let state = &mut self.fields[index];
            let publish = match field.tier {
                Tier::Fast => fresh,
                Tier::Medium(mode) => state.medium(ts, mode, fresh),
                Tier::State => fresh.filter(|v| {
                    state.changed(v) || state.heartbeat_due(ts, MINUTE_MS, block_period_ms)
                }),
                Tier::Slow => fresh.filter(|_| state.heartbeat_due(ts, MINUTE_MS, block_period_ms)),
                Tier::Config => fresh.filter(|v| {
                    state.changed(v) || state.heartbeat_due(ts, DAY_MS, block_period_ms)
                }),
                Tier::Static => match fresh {
                    // Text comes from the identity block, which is only read
                    // after a connect.
                    Some(v @ Value::Text(_)) => Some(v),
                    Some(v) if send_static || state.changed(&v) => Some(v),
                    Some(_) => None,
                    None if send_static => state.last_sent.as_ref().map(|(v, _)| v.clone()),
                    None => None,
                },
            };
            if let Some(value) = publish {
                if !matches!(field.tier, Tier::Medium(_)) {
                    state.last_sent = Some((value.clone(), ts));
                }
                out.push((index, value));
            }
        }
        out
    }

    fn block_period_ms(&self, field: &Field) -> i64 {
        match BLOCKS[field.register().block].schedule {
            Schedule::Fast => self.rate.period_s() as i64 * 1000,
            Schedule::Every { period_s, .. } => i64::from(period_s) * 1000,
            Schedule::OnConnect => i64::MAX,
        }
    }
}

fn window(ts: i64, period: i64) -> i64 {
    ts.div_euclid(period)
}

impl FieldState {
    fn changed(&self, value: &Value) -> bool {
        self.last_sent.as_ref().is_none_or(|(v, _)| v != value)
    }

    /// Never published, published in an earlier window, or read so rarely
    /// that every read is a heartbeat.
    fn heartbeat_due(&self, ts: i64, period: i64, block_period_ms: i64) -> bool {
        match &self.last_sent {
            None => true,
            Some((_, at)) => block_period_ms >= period || window(*at, period) != window(ts, period),
        }
    }

    /// Closes the open window if `ts` is past it, returning its value, then
    /// adds `fresh` to the window `ts` is in.
    ///
    /// A window's value is published only in the window straight after it.
    /// If the loop stalled for longer than that, it's dropped rather than
    /// published with a time that's well past it.
    fn medium(&mut self, ts: i64, mode: MediumMode, fresh: Option<Value>) -> Option<Value> {
        let now = window(ts, MEDIUM_WINDOW_MS);
        let mut closed = None;
        if self.window != Some(now) {
            if self.window == Some(now - 1) && self.count > 0 {
                closed = Some(Value::Number(match mode {
                    MediumMode::Mean => self.sum / f64::from(self.count),
                    MediumMode::Last => self.last.unwrap(),
                }));
            }
            self.window = Some(now);
            self.sum = 0.0;
            self.count = 0;
            self.last = None;
        }
        if let Some(Value::Number(n)) = fresh {
            self.sum += n;
            self.count += 1;
            self.last = Some(n);
        }
        closed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fields::by_sensor_id;
    use crate::plan::block;
    use crate::testing::RegisterImage;

    // 2026-12-19T01:40:00.000Z, on a minute (and a 10s) boundary.
    const T0: i64 = 1_797_644_400_000;

    fn index(sensor_id: &str) -> usize {
        FIELDS
            .iter()
            .position(|f| f.sensor_id == sensor_id)
            .unwrap()
    }

    fn names(out: &[(usize, Value)]) -> Vec<&'static str> {
        out.iter().map(|(i, _)| FIELDS[*i].sensor_id).collect()
    }

    fn get(out: &[(usize, Value)], sensor_id: &str) -> Option<f64> {
        out.iter().find_map(|(i, v)| match v {
            Value::Number(n) if FIELDS[*i].sensor_id == sensor_id => Some(*n),
            _ => None,
        })
    }

    /// Runs one sample with the blocks due at `tick` (1Hz unless said
    /// otherwise), read from `image`.
    fn tick(p: &mut Publisher, image: &RegisterImage, tick: u64, ts: i64) -> Vec<(usize, Value)> {
        let mut sample = Sample::new(ts);
        for (i, b) in BLOCKS.iter().enumerate() {
            if b.is_due(tick, p.rate) {
                sample = sample.with(i, image.block(i));
            }
        }
        p.sample(&sample, false)
    }

    #[test]
    fn fast_fields_go_out_every_sample() {
        let mut p = Publisher::new(SampleRate::OneHz);
        let mut image = RegisterImage::new();
        for t in 0..5 {
            image.set("pv_power_w", 1000.0 + t as f64);
            let out = tick(&mut p, &image, t, T0 + t as i64 * 1000);
            assert_eq!(get(&out, "pv_power_w"), Some(1000.0 + t as f64));
            assert_eq!(get(&out, "pv1_voltage_v"), Some(0.0));
        }
    }

    #[test]
    fn a_field_with_no_value_is_left_out() {
        let mut p = Publisher::new(SampleRate::OneHz);
        let mut image = RegisterImage::new();
        image.set_no_value("battery_soc_pct");
        let out = tick(&mut p, &image, 0, T0);
        assert_eq!(get(&out, "battery_soc_pct"), None);
        assert!(get(&out, "pv_power_w").is_some());
    }

    #[test]
    fn state_fields_go_out_on_change_and_on_the_minute() {
        let mut p = Publisher::new(SampleRate::OneHz);
        let mut image = RegisterImage::new();
        image.set("run_state", 1.0);
        // The first sample publishes everything.
        let out = tick(&mut p, &image, 0, T0 + 500);
        assert_eq!(get(&out, "run_state"), Some(1.0));
        assert_eq!(get(&out, "plant_alarm2"), Some(0.0));

        let mut sent = Vec::new();
        for t in 1..130 {
            if t == 30 {
                image.set("plant_alarm2", 16.0);
            }
            let out = tick(&mut p, &image, t, T0 + 500 + t as i64 * 1000);
            if get(&out, "plant_alarm2").is_some() {
                sent.push((t, get(&out, "plant_alarm2").unwrap()));
            }
            // Never changes, so only its heartbeats.
            if get(&out, "run_state").is_some() {
                assert!(t == 60 || t == 120, "run_state at {t}");
            }
        }
        // The change at once, then the heartbeat in each new minute.
        assert_eq!(sent, [(30, 16.0), (60, 16.0), (120, 16.0)]);
    }

    #[test]
    fn a_change_is_published_with_that_samples_time() {
        let mut p = Publisher::new(SampleRate::OneHz);
        let mut image = RegisterImage::new();
        tick(&mut p, &image, 0, T0);
        image.set("grid_mode", 1.0);
        let out = tick(&mut p, &image, 1, T0 + 1000);
        assert!(names(&out).contains(&"grid_mode"));
        assert_eq!(get(&out, "grid_mode"), Some(1.0));
    }

    #[test]
    fn inverter_alarms_go_out_each_time_their_block_is_read() {
        let mut p = Publisher::new(SampleRate::OneHz);
        let image = RegisterImage::new();
        let mut at = Vec::new();
        for t in 0..200 {
            let out = tick(&mut p, &image, t, T0 + t as i64 * 1000);
            if get(&out, "inverter_alarm1").is_some() {
                at.push(t);
            }
        }
        assert_eq!(at, [11, 71, 131, 191]);
    }

    #[test]
    fn medium_fields_go_out_as_the_mean_or_last_of_each_10s_window() {
        let mut p = Publisher::new(SampleRate::OneHz);
        let mut image = RegisterImage::new();
        let mut published = Vec::new();
        for t in 0..25 {
            image.set("grid_frequency_hz", 50.0 + (t % 10) as f64 / 100.0);
            image.set("pcs_temp_c", 30.0 + t as f64 / 10.0);
            let out = tick(&mut p, &image, t, T0 + t as i64 * 1000);
            if let Some(f) = get(&out, "grid_frequency_hz") {
                published.push((t, f, get(&out, "pcs_temp_c").unwrap()));
            }
        }
        // Window [0, 10) closes at t=10, and [10, 20) at t=20.
        assert_eq!(published.len(), 2);
        let (t, mean, last) = published[0];
        assert_eq!(t, 10);
        assert!((mean - 50.045).abs() < 1e-9, "{mean}");
        assert_eq!(last, 30.9);
        assert_eq!(published[1].0, 20);
        assert_eq!(published[1].2, 31.9);
    }

    #[test]
    fn medium_means_skip_samples_without_the_field() {
        let mut p = Publisher::new(SampleRate::OneHz);
        let mut image = RegisterImage::new();
        image.set("grid_voltage_v", 240.0);
        tick(&mut p, &image, 0, T0);
        image.set("grid_voltage_v", 230.0);
        tick(&mut p, &image, 1, T0 + 1000);
        // Two seconds with no fast blocks read.
        p.sample(&Sample::new(T0 + 2000), false);
        p.sample(&Sample::new(T0 + 3000), false);
        let out = p.sample(&Sample::new(T0 + 10_000), false);
        assert_eq!(get(&out, "grid_voltage_v"), Some(235.0));
        // A window with no samples publishes nothing.
        let out = p.sample(&Sample::new(T0 + 20_000), false);
        assert_eq!(get(&out, "grid_voltage_v"), None);
    }

    #[test]
    fn a_medium_window_is_dropped_after_a_long_stall() {
        let mut p = Publisher::new(SampleRate::OneHz);
        let image = RegisterImage::new();
        tick(&mut p, &image, 0, T0);
        // The loop stalls for 25s: the window [0, 10) isn't published at 25s.
        let out = tick(&mut p, &image, 1, T0 + 25_000);
        assert_eq!(get(&out, "grid_frequency_hz"), None);
    }

    #[test]
    fn slow_fields_go_out_once_a_minute() {
        let mut p = Publisher::new(SampleRate::OneHz);
        let image = RegisterImage::new();
        let mut totals = Vec::new();
        let mut cells = Vec::new();
        for t in 0..185 {
            let out = tick(&mut p, &image, t, T0 + 300 + t as i64 * 1000);
            if get(&out, "pv_energy_total_wh").is_some() {
                totals.push(t);
            }
            if get(&out, "battery_cell_voltage_v").is_some() {
                cells.push(t);
            }
        }
        // From a fast block: on the first sample of each minute.
        assert_eq!(totals, [0, 60, 120, 180]);
        // From the 60s battery block: whenever it's read.
        assert_eq!(cells, [11, 71, 131]);
    }

    #[test]
    fn config_goes_out_on_change_and_once_a_day() {
        let mut p = Publisher::new(SampleRate::OneHz);
        let mut image = RegisterImage::new();
        image.set_no_value("grid_export_limit_w");
        image.set("backup_soc_pct", 20.0);
        let mut seen = Vec::new();
        // The config block is read every 300s, at offset 21.
        for read in 0..4u64 {
            let t = 21 + read * 300;
            if read == 2 {
                image.set("backup_soc_pct", 30.0);
            }
            let out = tick(&mut p, &image, t, T0 + t as i64 * 1000);
            seen.push(get(&out, "backup_soc_pct"));
            // Unset limits are never published.
            assert_eq!(get(&out, "grid_export_limit_w"), None);
        }
        assert_eq!(seen, [Some(20.0), None, Some(30.0), None]);
        // The next UTC day, it goes out again unchanged.
        let next_day = (T0 / DAY_MS + 1) * DAY_MS + 5_000;
        let out = tick(&mut p, &image, 21, next_day);
        assert_eq!(get(&out, "backup_soc_pct"), Some(30.0));
    }

    #[test]
    fn static_fields_go_out_with_the_identity_block_on_change_and_on_request() {
        let mut p = Publisher::new(SampleRate::OneHz);
        let mut image = RegisterImage::new();
        image
            .set_text("model", "TEST MODEL")
            .set_text("serial_number", "TEST0000000001")
            .set_text("inverter_firmware", "TEST-FW-1")
            .set("battery_rated_capacity_wh", 8_060.0);
        let identity = image.block(block::IDENTITY).to_vec();
        let live = image.block(block::PLANT_LIVE).to_vec();

        let sample = Sample::new(T0)
            .with(block::PLANT_LIVE, &live)
            .with(block::IDENTITY, &identity);
        let out = p.sample(&sample, false);
        assert_eq!(
            names(&out)
                .into_iter()
                .filter(|n| [
                    "model",
                    "serial_number",
                    "inverter_firmware",
                    "battery_rated_capacity_wh"
                ]
                .contains(n))
                .count(),
            4
        );

        // Unchanged, and no identity read: nothing.
        let out = p.sample(
            &Sample::new(T0 + 1000).with(block::PLANT_LIVE, &live),
            false,
        );
        assert!(!names(&out).contains(&"battery_rated_capacity_wh"));
        assert!(!names(&out).contains(&"serial_number"));

        // Asked for (after an MQTT reconnect): the last values again.
        let out = p.sample(&Sample::new(T0 + 2000), true);
        assert!(names(&out).contains(&"serial_number"));
        assert_eq!(get(&out, "battery_rated_capacity_wh"), Some(8_060.0));

        // A change goes out by itself.
        image.set("battery_rated_capacity_wh", 16_120.0);
        let live = image.block(block::PLANT_LIVE).to_vec();
        let out = p.sample(
            &Sample::new(T0 + 3000).with(block::PLANT_LIVE, &live),
            false,
        );
        assert_eq!(get(&out, "battery_rated_capacity_wh"), Some(16_120.0));
        assert_eq!(
            p.last_published(index("serial_number")),
            Some(&Value::Text("TEST0000000001".to_owned()))
        );
    }

    #[test]
    fn at_half_hz_the_tiers_keep_their_timing() {
        let mut p = Publisher::new(SampleRate::HalfHz);
        let image = RegisterImage::new();
        let mut pv = 0;
        let mut medium = Vec::new();
        let mut totals = Vec::new();
        for t in 0..125 {
            let out = tick(&mut p, &image, t, T0 + t as i64 * 1000);
            pv += usize::from(get(&out, "pv_power_w").is_some());
            if get(&out, "grid_frequency_hz").is_some() {
                medium.push(t);
            }
            if get(&out, "pv_energy_total_wh").is_some() {
                totals.push(t);
            }
        }
        assert_eq!(pv, 63);
        assert_eq!(medium[..3], [10, 20, 30]);
        assert_eq!(totals, [0, 60, 120]);
        let _ = by_sensor_id("pv_power_w");
    }
}
