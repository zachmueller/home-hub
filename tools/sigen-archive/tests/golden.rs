//! Golden tests: `sigen-core` must decode the archive exactly as the old
//! logger's `decode.py` does.
//!
//! The fixtures in `tests/fixtures/` are a few minutes cut from the archive
//! by `sigen-archive fixture`, with the identity replaced, and
//! `decode-py.jsonl.gz` is `decode.py --all --format jsonl` run over each
//! (`make golden-fixtures` regenerates them). So these run anywhere.
//!
//! `whole_days_agree_with_decode_py` does the same over every synced day in
//! `../data`, using the published fields only. It's `#[ignore]`d, since it
//! needs the archive: `make test-golden`.
//!
//! Numbers are compared to within one unit in the last place. `decode.py`
//! computes `raw / gain` and these tests apply the unit factor to that,
//! while `sigen-core` computes `raw × factor / gain` (decision 31), so the
//! two can round differently in the last bit, but never by more.

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

use flate2::read::GzDecoder;
use serde_json::Value as Json;
use sigen_archive::{Archive, Record, fixture};
use sigen_core::fields::{FIELDS, Value};
use sigen_core::plan::{BLOCKS, Schedule, block};
use sigen_core::regmap::{REGISTERS, Raw, Register};

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

/// Whether two numbers are equal or one bit apart.
fn within_one_ulp(a: f64, b: f64) -> bool {
    a == b || (a.signum() == b.signum() && (a.to_bits() as i64 - b.to_bits() as i64).abs() <= 1)
}

/// Every record in an archive folder, oldest first.
fn records(dir: &Path) -> Vec<Record> {
    let archive = Archive::open(dir).unwrap();
    let mut out = Vec::new();
    for file in archive.files() {
        let manifest = archive.manifest_for(file).unwrap();
        out.extend(file.read_all(&manifest).unwrap());
    }
    out
}

fn read_jsonl(path: &Path) -> impl Iterator<Item = Json> {
    let file = std::fs::File::open(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    BufReader::new(GzDecoder::new(file))
        .lines()
        .map(|line| serde_json::from_str(&line.unwrap()).unwrap())
}

/// A register's value as `decode.py` computes it: `raw / gain`.
fn register_value(register: &Register, record: &Record) -> Option<f64> {
    let raw = register.raw(record.block(register.block)?)?;
    let gain = f64::from(register.gain);
    match raw {
        Raw::Unsigned(raw) => Some(raw as f64 / gain),
        Raw::Signed(raw) => Some(raw as f64 / gain),
        Raw::Text(_) => None,
    }
}

fn archived(register: &Register) -> bool {
    BLOCKS[register.block].schedule != Schedule::OnConnect
}

/// Compares one record's published fields with `decode.py`'s row. Returns
/// how many values were compared.
fn compare_fields(record: &Record, row: &Json, at: &str) -> usize {
    let mut compared = 0;
    for field in FIELDS.iter().filter(|f| archived(f.register())) {
        let key = field.register().key;
        let python = row
            .get(key)
            .unwrap_or_else(|| panic!("{at}: decode.py has no {key}"));
        let ours = record
            .block(field.register().block)
            .and_then(|bytes| field.value(bytes));
        match (python.as_f64(), ours) {
            (None, None) => {}
            (Some(py), Some(Value::Number(n))) => {
                let expected = py * field.factor;
                assert!(
                    within_one_ulp(n, expected),
                    "{at}: {} is {n}, decode.py gives {py} × {} = {expected}",
                    field.sensor_id,
                    field.factor
                );
            }
            (py, ours) => panic!(
                "{at}: {}: decode.py {py:?}, sigen-core {ours:?}",
                field.sensor_id
            ),
        }
        compared += 1;
    }
    compared
}

fn check_fixture(name: &str) -> Vec<Record> {
    let dir = fixtures().join(name);
    let records = records(&dir);
    let rows: Vec<Json> = read_jsonl(&dir.join("decode-py.jsonl.gz")).collect();
    assert_eq!(records.len(), rows.len(), "{name}: record count");

    // decode.py --all emits every readable register its blocks cover, which
    // must be exactly the decode table's archived registers.
    let mut python_keys: Vec<&str> = rows[0]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .filter(|k| !["host_time", "latency_ms"].contains(k))
        .collect();
    let mut our_keys: Vec<&str> = REGISTERS
        .iter()
        .filter(|r| archived(r))
        .map(|r| r.key)
        .collect();
    python_keys.sort_unstable();
    our_keys.sort_unstable();
    assert_eq!(python_keys, our_keys, "{name}: the registers decoded");

    for (i, (record, row)) in records.iter().zip(&rows).enumerate() {
        let at = format!("{name} record {i}");
        assert_eq!(
            record.host_time_s,
            row["host_time"].as_f64().unwrap(),
            "{at}"
        );
        assert_eq!(
            u64::from(record.latency_ms),
            row["latency_ms"].as_u64().unwrap(),
            "{at}"
        );
        // Every register, in the map's units.
        for register in REGISTERS.iter().filter(|r| archived(r)) {
            let python = row[register.key].as_f64();
            let ours = register_value(register, record);
            match (python, ours) {
                (None, None) => {}
                (Some(py), Some(n)) => assert!(
                    within_one_ulp(n, py),
                    "{at}: {} is {n}, decode.py gives {py}",
                    register.key
                ),
                (py, n) => panic!("{at}: {}: decode.py {py:?}, sigen-core {n:?}", register.key),
            }
        }
        // And every published field, in published units.
        compare_fields(record, row, &at);
    }
    records
}

#[test]
fn a_sunny_midday_agrees_with_decode_py() {
    let records = check_fixture("sunny");
    // What the cut covers: every archived block, and real PV output.
    for (index, b) in BLOCKS.iter().enumerate() {
        if b.schedule != Schedule::OnConnect {
            assert!(
                records.iter().any(|r| r.block(index).is_some()),
                "no {} in the fixture",
                b.name
            );
        }
    }
    let pv = sigen_core::fields::by_sensor_id("pv_power_w").unwrap();
    let max = records
        .iter()
        .filter_map(|r| match pv.value(r.block(block::PLANT_LIVE)?) {
            Some(Value::Number(n)) => Some(n),
            _ => None,
        })
        .fold(0.0, f64::max);
    assert!(max > 5000.0, "PV peaked at {max} W");
}

#[test]
fn the_start_of_an_outage_agrees_with_decode_py() {
    let records = check_fixture("outage");
    // The device answers, stops answering for over a minute (the logger
    // writes empty probe records), then comes back for a while before the
    // hours-long outage that follows the cut.
    let first_empty = records.iter().position(|r| !r.has_data()).unwrap();
    let back = first_empty
        + records[first_empty..]
            .iter()
            .position(Record::has_data)
            .unwrap();
    assert!(first_empty > 0);
    assert!(records[back].host_time_s - records[first_empty].host_time_s > 60.0);
    assert!(records.last().unwrap().has_data());
}

#[test]
fn the_fixtures_are_anonymised() {
    // The outage day's manifest is one the old logger wrote while the
    // device wasn't answering, so it has an error instead of an identity
    // (FINDINGS 22).
    for (name, serial) in [("sunny", Some("TEST0000000001")), ("outage", None)] {
        let archive = Archive::open(&fixtures().join(name)).unwrap();
        let manifest = archive.manifest_for(&archive.files()[0]).unwrap();
        fixture::check_anonymised(&manifest.json).unwrap();
        assert_eq!(manifest.identity.serial.as_deref(), serial, "{name}");
    }
}

/// `../data`, next to the repo.
fn data() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../data")
}

#[test]
#[ignore = "needs the archive in ../data: make test-golden"]
fn whole_days_agree_with_decode_py() {
    let archive_dir = data().join("sigen-archive");
    let decoded = data().join("decode-py");
    let archive = Archive::open(&archive_dir).unwrap();
    let mut days = 0;
    let mut values = 0;
    for date in archive.dates() {
        let path = decoded.join(format!("{date}.jsonl.gz"));
        if !path.exists() {
            eprintln!("skipping {date}: no {}", path.display());
            continue;
        }
        let manifest = archive.manifest_on(&date).unwrap();
        let mut rows = read_jsonl(&path);
        let mut n = 0;
        for file in archive.files_on(&date) {
            for record in file.records(&manifest).unwrap() {
                let record = record.unwrap();
                let row = rows
                    .next()
                    .unwrap_or_else(|| panic!("{date}: decode.py has fewer records"));
                let at = format!("{date} record {n}");
                assert_eq!(
                    record.host_time_s,
                    row["host_time"].as_f64().unwrap(),
                    "{at}"
                );
                values += compare_fields(&record, &row, &at);
                n += 1;
            }
        }
        assert!(rows.next().is_none(), "{date}: decode.py has more records");
        eprintln!("{date}: {n} records agree");
        days += 1;
    }
    assert!(days > 0, "no decoded days in {}", decoded.display());
    eprintln!("{days} days, {values} values compared");
}
