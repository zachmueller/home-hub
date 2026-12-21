//! `sigen-archive`: look at the old logger's archive.
//!
//! ```text
//! sigen-archive summary DIR [YYYYMMDD...]
//! ```
//!
//! `summary` counts each local day's records, as `decode.py --check` does.

use std::path::Path;
use std::process::ExitCode;

use anyhow::Result;
use sigen_archive::Archive;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("summary") if args.len() >= 2 => summary(Path::new(&args[1]), &args[2..]),
        _ => {
            eprintln!("usage: sigen-archive summary DIR [YYYYMMDD...]");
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
