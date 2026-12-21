//! `sigen-archive`: look at the old logger's archive, and cut test
//! fixtures from it.
//!
//! ```text
//! sigen-archive summary DIR [YYYYMMDD...]
//! sigen-archive fixture DIR START MINUTES OUT
//! ```
//!
//! `summary` counts each local day's records, as `decode.py --check` does.
//! `fixture` copies the records from START (UTC, `2026-10-18T01:00:00Z`)
//! for MINUTES minutes into OUT, with an anonymised manifest. It never
//! writes into DIR.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, Result, bail, ensure};
use sigen_archive::{Archive, PLAN_HASH, fixture};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("summary") if args.len() >= 2 => summary(Path::new(&args[1]), &args[2..]),
        Some("fixture") if args.len() == 5 => fixture(
            Path::new(&args[1]),
            &args[2],
            &args[3],
            &PathBuf::from(&args[4]),
        ),
        _ => {
            eprintln!(
                "usage: sigen-archive summary DIR [YYYYMMDD...]\n       \
                 sigen-archive fixture DIR START MINUTES OUT"
            );
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("sigen-archive: {error:#}");
            ExitCode::FAILURE
        }
    }
}

fn summary(dir: &Path, dates: &[String]) -> Result<()> {
    let archive = Archive::open(dir)?;
    let dates = if dates.is_empty() {
        archive.dates()
    } else {
        dates.to_vec()
    };
    println!("date      files  records  with data  torn");
    for date in dates {
        let manifest = archive.manifest_on(&date)?;
        let (mut records, mut data, mut torn) = (0, 0, 0);
        let files = archive.files_on(&date);
        for file in &files {
            let mut iter = file.records(&manifest)?;
            for record in iter.by_ref() {
                let record = record?;
                records += 1;
                data += usize::from(record.has_data());
            }
            torn += usize::from(iter.torn());
        }
        println!(
            "{date}  {:>5}  {records:>7}  {data:>9}  {torn:>4}",
            files.len()
        );
    }
    Ok(())
}

/// Parses `YYYY-MM-DDTHH:MM:SSZ` as Unix seconds.
fn parse_utc(text: &str) -> Result<i64> {
    let bad = || format!("not a UTC time like 2026-10-18T01:00:00Z: {text}");
    let b = text.as_bytes();
    ensure!(
        b.len() == 20
            && b[4] == b'-'
            && b[7] == b'-'
            && b[10] == b'T'
            && b[13] == b':'
            && b[16] == b':'
            && b[19] == b'Z',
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

fn fixture(dir: &Path, start: &str, minutes: &str, out: &Path) -> Result<()> {
    let start = parse_utc(start)? as f64;
    let minutes: f64 = minutes.parse().context("MINUTES must be a number")?;
    let end = start + minutes * 60.0;
    let archive = Archive::open(dir)?;
    let files = archive.files_between(start, end)?;
    let Some((first_file, manifest)) = files.first() else {
        bail!("no records in that range");
    };
    let records = archive.records_between(start, end)?;
    ensure!(!records.is_empty(), "no records in that range");

    std::fs::create_dir_all(out)?;
    let mut json = manifest.json.clone();
    fixture::anonymise(&mut json);
    fixture::check_anonymised(&json)?;
    let manifest_path = out.join(format!(
        "sigen-{}-{PLAN_HASH}.manifest.json",
        first_file.date()
    ));
    std::fs::write(&manifest_path, serde_json::to_string_pretty(&json)? + "\n")?;
    let data_path = out.join(format!("sigen-{}-{PLAN_HASH}.bin.gz", first_file.stamp));
    fixture::write_records(&data_path, &records)?;
    println!(
        "wrote {} records to {} and {}",
        records.len(),
        data_path.display(),
        manifest_path.display()
    );
    Ok(())
}
