//! Checks the ESP32's first lifetime energy counters against the old
//! logger's last ones, at the cutover (`docs/cutover.md`).
//!
//! The six `*_energy_total_wh` counters only grow. So across the data gap
//! each must stay level or rise, by no more than the gap's length allows,
//! and the energy that came in (PV, grid import, battery discharge) must
//! still match the energy that went out (load, grid export, battery
//! charge). A drop, a jump or a broken balance means the decode, the gain
//! or the kWh → Wh conversion is wrong somewhere.
//!
//! The old values are the text `decode.py --last` prints, with `--fields`
//! naming the six counters' old keys and `TZ=UTC` so its time is UTC. The
//! new ones are the first readings after that time in TimescaleDB, which
//! `main.rs` fetches.

use anyhow::{Context, Result, bail, ensure};
use sigen_core::fields::{FIELDS, Field};

/// How far the balance (energy in minus energy out, over the six counters)
/// may move between the old logger's last record and the ESP32's first
/// readings, in Wh. Over all 5.5M records in the archive it stayed between
/// −10 and +30 Wh (decision 66), so it can move by about 40. A unit or
/// decode mistake moves it by thousands.
pub const BALANCE_TOLERANCE_WH: f64 = 100.0;

/// The default ceiling on any counter's mean rate across the gap, in W.
/// Generous for a single-phase house: a 63A supply is about 14.5kW.
pub const DEFAULT_MAX_POWER_W: f64 = 20_000.0;

/// The counters that count energy into the house's balance. The others
/// count energy out of it.
const ENERGY_IN: [&str; 3] = [
    "pv_energy_total_wh",
    "grid_import_energy_total_wh",
    "battery_discharge_energy_total_wh",
];

/// The six lifetime counters, from the rename table.
pub fn counters() -> Vec<&'static Field> {
    FIELDS
        .iter()
        .filter(|f| f.sensor_id.ends_with("_energy_total_wh"))
        .collect()
}

/// The `--fields` value for `decode.py --last`: the counters' old keys.
pub fn decode_py_fields() -> String {
    counters()
        .iter()
        .map(|f| f.register().key)
        .collect::<Vec<_>>()
        .join(",")
}

/// One counter as the old logger last recorded it.
#[derive(Clone, Debug, PartialEq)]
pub struct OldCounter {
    /// Its published name.
    pub sensor_id: &'static str,
    /// The value, in Wh.
    pub wh: f64,
    /// How far the printed value can be from the real one, in Wh.
    /// `decode.py` prints with `%g`, which keeps 6 significant digits, so
    /// above 10,000 kWh it rounds away the counter's last digit.
    pub uncertainty_wh: f64,
}

/// The old logger's last record, from `decode.py --last`.
#[derive(Clone, Debug, PartialEq)]
pub struct OldRecord {
    /// When it was read, in Unix seconds (UTC).
    pub time_s: i64,
    /// `decode.py` said the device wasn't answering, so these are the last
    /// good values, from `time_s`.
    pub not_answering: bool,
    /// The six counters, in [`counters`]'s order.
    pub counters: Vec<OldCounter>,
}

/// Reads `decode.py --last`'s output.
pub fn parse_last(text: &str) -> Result<OldRecord> {
    if text.contains("NO DATA in this archive") || text.contains("no complete records yet") {
        bail!("decode.py found no data in the files it was given: give it the last day's files");
    }
    let not_answering = text.contains("DEVICE NOT ANSWERING");
    let time_label = if not_answering {
        "last good sample"
    } else {
        "latest record"
    };
    let time_s = text
        .lines()
        .find_map(|line| line.trim_start().strip_prefix(time_label))
        .with_context(|| {
            format!("no `{time_label}` line: is this the output of `decode.py ... --last`?")
        })
        .and_then(|rest| parse_local_utc(rest.trim_start()))?;

    let mut found = Vec::new();
    let mut missing = Vec::new();
    for field in counters() {
        let key = field.register().key;
        let line = text
            .lines()
            .find(|line| line.split_whitespace().next() == Some(key));
        match line {
            Some(line) if !line.contains("(not available)") => {
                found.push(old_counter(field, line)?);
            }
            _ => missing.push(key),
        }
    }
    ensure!(
        missing.is_empty(),
        "decode.py printed no value for {}. Run it with --fields {}",
        missing.join(", "),
        decode_py_fields()
    );
    Ok(OldRecord {
        time_s,
        not_answering,
        counters: found,
    })
}

/// `2026-12-21 05:50:12`, the start of `rest`, read as UTC.
fn parse_local_utc(rest: &str) -> Result<i64> {
    let text = rest.get(..19).unwrap_or(rest);
    let bad = || format!("not a time like 2026-12-21 05:50:12: {text}");
    let b = text.as_bytes();
    ensure!(
        b.len() == 19
            && b[4] == b'-'
            && b[7] == b'-'
            && b[10] == b' '
            && b[13] == b':'
            && b[16] == b':',
        bad()
    );
    let num =
        |range: std::ops::Range<usize>| -> Result<u32> { text[range].parse().with_context(bad) };
    let date = time::Date::from_calendar_date(
        num(0..4)? as i32,
        time::Month::try_from(num(5..7)? as u8).with_context(bad)?,
        num(8..10)? as u8,
    )
    .with_context(bad)?;
    let clock = time::Time::from_hms(num(11..13)? as u8, num(14..16)? as u8, num(17..19)? as u8)
        .with_context(bad)?;
    Ok(time::PrimitiveDateTime::new(date, clock)
        .assume_utc()
        .unix_timestamp())
}

/// One `  <key>   <value> kWh` line.
fn old_counter(field: &'static Field, line: &str) -> Result<OldCounter> {
    let key = field.register().key;
    let mut words = line.split_whitespace().skip(1);
    let value = words
        .next()
        .with_context(|| format!("no value for {key}"))?;
    let unit = words.next().unwrap_or("");
    ensure!(
        unit == "kWh",
        "{key} is in `{unit}`, not kWh: is this the regmap decode.py was written for?"
    );
    let kwh: f64 = value
        .parse()
        .with_context(|| format!("{key}'s value isn't a number: {value}"))?;
    ensure!(kwh.is_finite(), "{key}'s value isn't a number: {value}");

    // The register's own resolution (gain 100: 0.01 kWh), and the one %g
    // left: the 6th significant digit.
    let register_kwh = 1.0 / f64::from(field.register().gain);
    let digits = if kwh == 0.0 {
        1
    } else {
        kwh.abs().log10().floor() as i32 + 1
    };
    let printed_kwh = 10f64.powi(digits - 6);
    let resolution_wh = register_kwh * field.factor;
    let (wh, uncertainty_wh) = if printed_kwh > register_kwh * 1.000_001 {
        (kwh * field.factor, printed_kwh * field.factor / 2.0)
    } else {
        // Exact: snap away the binary float's noise.
        (
            (kwh * field.factor / resolution_wh).round() * resolution_wh,
            0.0,
        )
    };
    Ok(OldCounter {
        sensor_id: field.sensor_id,
        wh,
        uncertainty_wh,
    })
}

/// A counter's first reading from the ESP32.
#[derive(Clone, Debug, PartialEq)]
pub struct NewReading {
    /// Its published name.
    pub sensor_id: String,
    /// Its `ts`, in Unix seconds.
    pub time_s: f64,
    /// Its value, in Wh.
    pub wh: f64,
}

/// What the check found for one counter.
#[derive(Clone, Debug, PartialEq)]
pub enum Verdict {
    /// Level or risen, by a plausible amount.
    Ok,
    /// Fell.
    Drop,
    /// Rose by more than the gap allows.
    Jump {
        /// The most it could have risen, in Wh.
        limit_wh: f64,
    },
    /// No reading from the ESP32 yet.
    NoReading,
}

/// One counter's row of the report.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    /// The old logger's last value.
    pub old: OldCounter,
    /// The ESP32's first reading, if there is one.
    pub new: Option<NewReading>,
    /// What the check found.
    pub verdict: Verdict,
}

impl Row {
    /// The rise across the gap, in Wh.
    pub fn change_wh(&self) -> Option<f64> {
        self.new.as_ref().map(|new| new.wh - self.old.wh)
    }
}

/// The balance across the gap.
#[derive(Clone, Debug, PartialEq)]
pub struct Balance {
    /// Energy in minus energy out, at the old logger's last record, in Wh.
    pub old_wh: f64,
    /// The same at the ESP32's first readings.
    pub new_wh: f64,
    /// How far it may move: [`BALANCE_TOLERANCE_WH`] and the old values'
    /// rounding.
    pub tolerance_wh: f64,
}

impl Balance {
    /// Whether it moved by more than it may.
    pub fn broken(&self) -> bool {
        (self.new_wh - self.old_wh).abs() > self.tolerance_wh
    }
}

/// The whole report.
#[derive(Clone, Debug, PartialEq)]
pub struct Report {
    /// The old logger's last record's time, in Unix seconds.
    pub old_time_s: i64,
    /// One row per counter.
    pub rows: Vec<Row>,
    /// The balance, once every counter has a reading.
    pub balance: Option<Balance>,
}

impl Report {
    /// Whether everything passed.
    pub fn ok(&self) -> bool {
        self.rows.iter().all(|r| r.verdict == Verdict::Ok)
            && self.balance.as_ref().is_some_and(|b| !b.broken())
    }
}

/// Checks each counter's first new reading against its old value.
/// `max_power_w` caps each counter's mean rate across the gap.
pub fn check(old: &OldRecord, new: &[NewReading], max_power_w: f64) -> Report {
    let rows: Vec<Row> = old
        .counters
        .iter()
        .map(|old_counter| {
            let reading = new
                .iter()
                .filter(|n| n.sensor_id == old_counter.sensor_id)
                .min_by(|a, b| a.time_s.total_cmp(&b.time_s))
                .cloned();
            let verdict = match &reading {
                None => Verdict::NoReading,
                Some(reading) => {
                    let change = reading.wh - old_counter.wh;
                    let gap_s = (reading.time_s - old.time_s as f64).max(0.0);
                    // Half a Wh for float noise in either value.
                    let slack = old_counter.uncertainty_wh + 0.5;
                    let limit_wh = max_power_w * gap_s / 3600.0 + slack;
                    if change < -slack {
                        Verdict::Drop
                    } else if change > limit_wh {
                        Verdict::Jump { limit_wh }
                    } else {
                        Verdict::Ok
                    }
                }
            };
            Row {
                old: old_counter.clone(),
                new: reading,
                verdict,
            }
        })
        .collect();

    let balance = rows.iter().all(|r| r.new.is_some()).then(|| {
        let sign = |id: &str| if ENERGY_IN.contains(&id) { 1.0 } else { -1.0 };
        let sum = |value: &dyn Fn(&Row) -> f64| {
            rows.iter()
                .map(|r| sign(r.old.sensor_id) * value(r))
                .sum::<f64>()
        };
        Balance {
            old_wh: sum(&|r| r.old.wh),
            new_wh: sum(&|r| r.new.as_ref().map_or(0.0, |n| n.wh)),
            tolerance_wh: BALANCE_TOLERANCE_WH
                + rows.iter().map(|r| r.old.uncertainty_wh).sum::<f64>(),
        }
    });

    Report {
        old_time_s: old.time_s,
        rows,
        balance,
    }
}

/// `2026-12-21T05:50:12Z`.
pub fn format_utc(time_s: f64) -> String {
    match time::OffsetDateTime::from_unix_timestamp(time_s.floor() as i64) {
        Ok(t) => format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
            t.year(),
            u8::from(t.month()),
            t.day(),
            t.hour(),
            t.minute(),
            t.second()
        ),
        Err(_) => format!("{time_s}s"),
    }
}

/// `1h 02m 03s`.
pub fn format_duration(seconds: f64) -> String {
    let s = seconds.max(0.0).round() as u64;
    let (h, m, s) = (s / 3600, s / 60 % 60, s % 60);
    if h > 0 {
        format!("{h}h {m:02}m {s:02}s")
    } else {
        format!("{m}m {s:02}s")
    }
}

/// The report as text, for a terminal.
pub fn render(report: &Report) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "The old logger's last record: {}\n\n",
        format_utc(report.old_time_s as f64)
    ));
    out.push_str(&format!(
        "{:<36}{:>14}{:>14}{:>12}  {:<22}{:>12}  {}\n",
        "counter", "old (Wh)", "new (Wh)", "change", "first new reading", "gap", "result"
    ));
    for row in &report.rows {
        let old = if row.old.uncertainty_wh > 0.0 {
            format!("{:.0}±{:.0}", row.old.wh, row.old.uncertainty_wh)
        } else {
            format!("{:.0}", row.old.wh)
        };
        let (new, change, when, gap) = match &row.new {
            Some(n) => (
                format!("{:.0}", n.wh),
                format!("{:+.0}", n.wh - row.old.wh),
                format_utc(n.time_s),
                format_duration(n.time_s - report.old_time_s as f64),
            ),
            None => Default::default(),
        };
        let result = match &row.verdict {
            Verdict::Ok => "ok".to_owned(),
            Verdict::Drop => "DROPPED".to_owned(),
            Verdict::Jump { limit_wh } => format!("JUMPED (more than {limit_wh:.0} Wh)"),
            Verdict::NoReading => "NO READING YET".to_owned(),
        };
        out.push_str(&format!(
            "{:<36}{:>14}{:>14}{:>12}  {:<22}{:>12}  {}\n",
            row.old.sensor_id, old, new, change, when, gap, result
        ));
    }
    out.push('\n');
    match &report.balance {
        Some(b) => out.push_str(&format!(
            "Energy in minus energy out: {:+.0} Wh before, {:+.0} Wh after, moved {:+.0} Wh \
             (may move {:.0}): {}\n",
            b.old_wh,
            b.new_wh,
            b.new_wh - b.old_wh,
            b.tolerance_wh,
            if b.broken() { "BROKEN" } else { "ok" }
        )),
        None => out.push_str("Energy balance: not checked until every counter has a reading\n"),
    }
    out.push_str(if report.ok() {
        "\nPASS: every counter carries on from the old logger's.\n"
    } else {
        "\nFAIL: see the rows above. Don't import the history or decommission AWS until it's understood.\n"
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Real `decode.py --last` output, from the archive's last day (the
    /// counters aren't identifying).
    const LAST: &str = "\
latest record  2026-12-21 05:50:12  (669873s ago, tick latency 40 ms)
blocks present plant_live, plant_energy, inv_ac_dc

  plant_accumulated_pv_energy                                7299.17 kWh
  plant_accumulated_consumed_energy                          4216.82 kWh
  plant_accumulated_battery_charge_energy                     956.08 kWh
  plant_accumulated_battery_discharge_energy                  908.59 kWh
  plant_accumulated_grid_import_energy                       1752.46 kWh
  plant_accumulated_grid_export_energy                        4787.3 kWh

  WARNING: no record of ANY kind for 669873s (> 90s) -- the logger itself may have stalled. Check status.sh and logs/sigen.err
";

    const T0: i64 = 1_797_832_212; // 2026-12-21T05:50:12Z

    fn wh(record: &OldRecord, sensor_id: &str) -> f64 {
        record
            .counters
            .iter()
            .find(|c| c.sensor_id == sensor_id)
            .unwrap()
            .wh
    }

    /// The ESP32's readings `seconds` after the old record, each counter
    /// risen by its entry in `rise` (Wh).
    fn readings(old: &OldRecord, seconds: f64, rise: &[(&str, f64)]) -> Vec<NewReading> {
        old.counters
            .iter()
            .map(|c| NewReading {
                sensor_id: c.sensor_id.to_owned(),
                time_s: old.time_s as f64 + seconds,
                wh: c.wh
                    + rise
                        .iter()
                        .find(|(id, _)| *id == c.sensor_id)
                        .map_or(0.0, |(_, r)| *r),
            })
            .collect()
    }

    #[test]
    fn there_are_six_counters_and_the_balance_knows_each() {
        let ids: Vec<_> = counters().iter().map(|f| f.sensor_id).collect();
        assert_eq!(ids.len(), 6, "{ids:?}");
        for id in ENERGY_IN {
            assert!(ids.contains(&id), "{id}");
        }
        assert_eq!(
            decode_py_fields(),
            "plant_accumulated_pv_energy,plant_accumulated_consumed_energy,\
             plant_accumulated_battery_charge_energy,plant_accumulated_battery_discharge_energy,\
             plant_accumulated_grid_import_energy,plant_accumulated_grid_export_energy"
        );
    }

    #[test]
    fn reads_decode_py_output() {
        let old = parse_last(LAST).unwrap();
        assert_eq!(old.time_s, T0);
        assert_eq!(format_utc(old.time_s as f64), "2026-12-21T05:50:12Z");
        assert!(!old.not_answering);
        assert_eq!(wh(&old, "pv_energy_total_wh"), 7_299_170.0);
        assert_eq!(wh(&old, "load_energy_total_wh"), 4_216_820.0);
        assert_eq!(wh(&old, "grid_export_energy_total_wh"), 4_787_300.0);
        assert!(old.counters.iter().all(|c| c.uncertainty_wh == 0.0));
    }

    #[test]
    fn above_ten_thousand_kwh_the_printed_value_is_rounded() {
        let text = LAST.replace("7299.17", "12345.7");
        let old = parse_last(&text).unwrap();
        let pv = &old.counters[0];
        assert_eq!(pv.sensor_id, "pv_energy_total_wh");
        assert_eq!(pv.wh, 12_345_700.0);
        assert_eq!(pv.uncertainty_wh, 50.0);
        // So a new value 40 Wh lower isn't a drop...
        let new = readings(&old, 60.0, &[("pv_energy_total_wh", -40.0)]);
        assert_eq!(
            check(&old, &new, DEFAULT_MAX_POWER_W).rows[0].verdict,
            Verdict::Ok
        );
        // ...but 60 Wh lower is.
        let new = readings(&old, 60.0, &[("pv_energy_total_wh", -60.0)]);
        assert_eq!(
            check(&old, &new, DEFAULT_MAX_POWER_W).rows[0].verdict,
            Verdict::Drop
        );
        // And %g's exponent form still reads.
        let text = LAST.replace("7299.17", "1.23457e+06");
        assert_eq!(
            parse_last(&text).unwrap().counters[0].uncertainty_wh,
            5_000.0
        );
    }

    #[test]
    fn a_device_that_had_stopped_answering_gives_its_last_good_sample() {
        let text = "\
!! DEVICE NOT ANSWERING -- no data for 3.0 min
   last good sample   2026-12-21 05:47:12
   logger is HEALTHY: still writing empty probe records, newest 2s ago (90 consecutive empties)
   values below are the LAST KNOWN GOOD, not current

"
        .to_owned()
            + LAST.split_once("\n\n").unwrap().1;
        let old = parse_last(&text).unwrap();
        assert!(old.not_answering);
        assert_eq!(old.time_s, T0 - 180);
    }

    #[test]
    fn refuses_output_it_cant_use() {
        let error = |text: &str| format!("{:#}", parse_last(text).unwrap_err());
        assert!(error("NO DATA in this archive at all. 3 empty records").contains("no data"));
        assert!(error("plant_ess_soc 50 %").contains("latest record"));
        // The default fields have only two of the counters.
        let partial: String = LAST
            .lines()
            .filter(|l| !l.contains("pv_energy") && !l.contains("battery"))
            .map(|l| format!("{l}\n"))
            .collect();
        let message = error(&partial);
        assert!(
            message
                .contains("plant_accumulated_pv_energy, plant_accumulated_battery_charge_energy")
                && message.contains("--fields plant_accumulated_pv_energy,"),
            "{message}"
        );
        let unavailable = LAST.replace("4787.3 kWh", " kWh   (not available)");
        assert!(error(&unavailable).contains("plant_accumulated_grid_export_energy"));
        assert!(error(&LAST.replace("4787.3 kWh", "4787.3 Wh")).contains("not kWh"));
        assert!(
            error(&LAST.replace("2026-12-21 05:50:12", "2026-12-21T05:50:12"))
                .contains("not a time")
        );
    }

    #[test]
    fn a_balanced_rise_passes() {
        let old = parse_last(LAST).unwrap();
        // 30 minutes: 1.2kWh of PV, 0.5 of it to the house and 0.7 exported.
        let new = readings(
            &old,
            1800.0,
            &[
                ("pv_energy_total_wh", 1200.0),
                ("load_energy_total_wh", 500.0),
                ("grid_export_energy_total_wh", 700.0),
            ],
        );
        let report = check(&old, &new, DEFAULT_MAX_POWER_W);
        assert!(report.ok(), "{}", render(&report));
        let text = render(&report);
        assert!(text.contains("PASS"), "{text}");
        assert!(text.contains("30m 00s"), "{text}");
        assert!(text.contains("+1200"), "{text}");
    }

    #[test]
    fn a_counter_that_fell_fails() {
        let old = parse_last(LAST).unwrap();
        let new = readings(&old, 600.0, &[("grid_import_energy_total_wh", -10.0)]);
        let report = check(&old, &new, DEFAULT_MAX_POWER_W);
        assert!(!report.ok());
        let row = report
            .rows
            .iter()
            .find(|r| r.old.sensor_id == "grid_import_energy_total_wh")
            .unwrap();
        assert_eq!(row.verdict, Verdict::Drop);
        assert!(render(&report).contains("DROPPED"));
    }

    #[test]
    fn a_rise_too_big_for_the_gap_fails() {
        let old = parse_last(LAST).unwrap();
        // 10 minutes at 20kW is 3.33kWh.
        let ok = readings(
            &old,
            600.0,
            &[
                ("pv_energy_total_wh", 3300.0),
                ("grid_export_energy_total_wh", 3300.0),
            ],
        );
        assert!(check(&old, &ok, DEFAULT_MAX_POWER_W).ok());
        let jump = readings(
            &old,
            600.0,
            &[
                ("pv_energy_total_wh", 3400.0),
                ("grid_export_energy_total_wh", 3400.0),
            ],
        );
        let report = check(&old, &jump, DEFAULT_MAX_POWER_W);
        assert!(matches!(report.rows[0].verdict, Verdict::Jump { .. }));
        assert!(!report.ok());
        // A lower ceiling is stricter.
        assert!(!check(&old, &ok, 5_000.0).ok());
    }

    #[test]
    fn a_unit_mistake_breaks_the_balance_and_jumps() {
        let old = parse_last(LAST).unwrap();
        // Wh published as kWh is a huge drop, and one counter scaled by 10 a
        // huge jump: the rows catch those. A counter read from the wrong
        // register can keep every row plausible, and only the balance
        // catches it.
        let mut swapped = readings(&old, 3600.0, &[]);
        let (a, b) = (
            swapped
                .iter()
                .position(|n| n.sensor_id == "pv_energy_total_wh")
                .unwrap(),
            swapped
                .iter()
                .position(|n| n.sensor_id == "load_energy_total_wh")
                .unwrap(),
        );
        swapped[a].wh += 2_000.0;
        swapped[b].wh += 200.0;
        let report = check(&old, &swapped, DEFAULT_MAX_POWER_W);
        assert!(report.rows.iter().all(|r| r.verdict == Verdict::Ok));
        assert!(
            report.balance.as_ref().unwrap().broken(),
            "{}",
            render(&report)
        );
        assert!(!report.ok());
        assert!(render(&report).contains("BROKEN"));
    }

    #[test]
    fn a_counter_with_no_reading_yet_fails() {
        let old = parse_last(LAST).unwrap();
        let mut new = readings(&old, 60.0, &[]);
        new.retain(|n| n.sensor_id != "battery_charge_energy_total_wh");
        let report = check(&old, &new, DEFAULT_MAX_POWER_W);
        assert!(!report.ok());
        assert!(report.balance.is_none());
        assert!(render(&report).contains("NO READING YET"));
    }

    #[test]
    fn the_earliest_new_reading_is_the_one_checked() {
        let old = parse_last(LAST).unwrap();
        let mut new = readings(&old, 120.0, &[]);
        let mut later = readings(&old, 180.0, &[("pv_energy_total_wh", -500.0)]);
        new.append(&mut later);
        assert!(check(&old, &new, DEFAULT_MAX_POWER_W).ok());
    }

    #[test]
    fn durations_read_well() {
        assert_eq!(format_duration(59.6), "1m 00s");
        assert_eq!(format_duration(3723.0), "1h 02m 03s");
    }
}
