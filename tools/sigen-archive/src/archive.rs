//! An archive folder: the daily manifests and the hourly data files.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use flate2::read::MultiGzDecoder;

use crate::PLAN_HASH;
use crate::manifest::Manifest;
use crate::record::{Record, Records};

/// One hourly data file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DataFile {
    /// Where it is.
    pub path: PathBuf,
    /// The time in its name, `YYYYMMDDTHHMMSS`, in the Pi's local time.
    pub stamp: String,
    /// The plan fingerprint in its name.
    pub plan_hash: String,
    /// Whether it's gzipped (`.bin.gz`) rather than plain (`.bin`, a file
    /// the logger still had open).
    pub gzipped: bool,
}

impl DataFile {
    /// Parses a name like `sigen-20261018T005344-08c047b8.bin.gz`. Returns
    /// `None` for anything that isn't a data file.
    pub fn parse(path: &Path) -> Option<Self> {
        let name = path.file_name()?.to_str()?;
        let (rest, gzipped) = match name.strip_suffix(".bin.gz") {
            Some(rest) => (rest, true),
            None => (name.strip_suffix(".bin")?, false),
        };
        let rest = rest.strip_prefix("sigen-")?;
        let (stamp, hash) = rest.split_once('-')?;
        let stamp_ok = stamp.len() == 15
            && stamp.char_indices().all(
                |(i, c)| {
                    if i == 8 { c == 'T' } else { c.is_ascii_digit() }
                },
            );
        let hash_ok = hash.len() == 8 && hash.bytes().all(|b| b.is_ascii_hexdigit());
        (stamp_ok && hash_ok).then(|| Self {
            path: path.to_owned(),
            stamp: stamp.to_owned(),
            plan_hash: hash.to_owned(),
            gzipped,
        })
    }

    /// The local date in its name, `YYYYMMDD`.
    pub fn date(&self) -> &str {
        &self.stamp[..8]
    }

    /// Its records, decoded with `manifest`'s block plan. Refuses a file
    /// whose name carries another plan than the manifest's, as `decode.py`
    /// does.
    pub fn records(&self, manifest: &Manifest) -> Result<Records<Box<dyn Read>>> {
        if self.plan_hash != PLAN_HASH {
            bail!(
                "{}: file plan {}, manifest plan {PLAN_HASH}. Refusing to decode it, since a \
                 different block plan changes where every field sits",
                self.path.display(),
                self.plan_hash
            );
        }
        let file =
            File::open(&self.path).with_context(|| format!("opening {}", self.path.display()))?;
        let reader: Box<dyn Read> = if self.gzipped {
            Box::new(MultiGzDecoder::new(BufReader::new(file)))
        } else {
            Box::new(BufReader::new(file))
        };
        Ok(Records::new(reader, manifest))
    }

    /// Every record in it, failing on a read error.
    pub fn read_all(&self, manifest: &Manifest) -> Result<Vec<Record>> {
        self.records(manifest)?
            .collect::<Result<Vec<_>>>()
            .with_context(|| format!("reading {}", self.path.display()))
    }

    /// The host time of its first record, or `None` if it has none.
    pub fn first_time_s(&self, manifest: &Manifest) -> Result<Option<f64>> {
        Ok(self
            .records(manifest)?
            .next()
            .transpose()
            .with_context(|| format!("reading {}", self.path.display()))?
            .map(|r| r.host_time_s))
    }
}

/// An archive folder, as `make archive-sync` fills it.
#[derive(Clone, Debug)]
pub struct Archive {
    /// Manifest paths by local date, `YYYYMMDD`.
    manifests: BTreeMap<String, PathBuf>,
    /// Data files, oldest first.
    files: Vec<DataFile>,
}

impl Archive {
    /// Lists the folder. Files that aren't part of an archive are ignored.
    pub fn open(dir: &Path) -> Result<Self> {
        let mut manifests = BTreeMap::new();
        let mut files = Vec::new();
        for entry in std::fs::read_dir(dir).with_context(|| format!("listing {}", dir.display()))? {
            let path = entry?.path();
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if let Some(rest) = name.strip_suffix(".manifest.json")
                && let Some((date, _hash)) =
                    rest.strip_prefix("sigen-").and_then(|r| r.split_once('-'))
            {
                manifests.insert(date.to_owned(), path.clone());
            } else if let Some(file) = DataFile::parse(&path) {
                files.push(file);
            }
        }
        // By the time in the name, as decode.py sorts them, so `*.bin
        // *.bin.gz` can't come out of order.
        files.sort_by(|a, b| (&a.stamp, &a.path).cmp(&(&b.stamp, &b.path)));
        Ok(Self { manifests, files })
    }

    /// Every data file, oldest first.
    pub fn files(&self) -> &[DataFile] {
        &self.files
    }

    /// The data files whose names start on local `date` (`YYYYMMDD`).
    pub fn files_on(&self, date: &str) -> Vec<&DataFile> {
        self.files.iter().filter(|f| f.date() == date).collect()
    }

    /// The local dates that have data files.
    pub fn dates(&self) -> Vec<String> {
        let mut dates: Vec<String> = self.files.iter().map(|f| f.date().to_owned()).collect();
        dates.dedup();
        dates
    }

    /// The manifest for `file`: the one written on the same local date,
    /// which is how `log.py` pairs them.
    pub fn manifest_for(&self, file: &DataFile) -> Result<Manifest> {
        self.manifest_on(file.date())
    }

    /// The manifest written on local `date`.
    pub fn manifest_on(&self, date: &str) -> Result<Manifest> {
        let path = self
            .manifests
            .get(date)
            .with_context(|| format!("no manifest for {date}"))?;
        Manifest::read(path)
    }

    /// The data files that may hold records with host times in
    /// `[start_s, end_s)`, each with its manifest.
    ///
    /// A file holds the records from its first one until the next file's
    /// first one, so this reads the first record of each file near the
    /// range. File names are in the Pi's local time, which is never more
    /// than 14 hours from UTC, so only files named within two days of the
    /// range are looked at.
    pub fn files_between(&self, start_s: f64, end_s: f64) -> Result<Vec<(DataFile, Manifest)>> {
        let lo = date_of(start_s - 2.0 * 86_400.0);
        let hi = date_of(end_s + 2.0 * 86_400.0);
        let near: Vec<&DataFile> = self
            .files
            .iter()
            .filter(|f| f.date() >= lo.as_str() && f.date() <= hi.as_str())
            .collect();
        let mut firsts = Vec::new();
        for file in &near {
            let manifest = self.manifest_for(file)?;
            if let Some(first) = file.first_time_s(&manifest)? {
                firsts.push(((*file).clone(), manifest, first));
            }
        }
        let mut out = Vec::new();
        for (i, (file, manifest, first)) in firsts.iter().enumerate() {
            let next = firsts.get(i + 1).map(|(_, _, t)| *t);
            if *first < end_s && next.is_none_or(|next| next > start_s) {
                out.push((file.clone(), manifest.clone()));
            }
        }
        Ok(out)
    }

    /// Every record with a host time in `[start_s, end_s)`, in file order.
    pub fn records_between(&self, start_s: f64, end_s: f64) -> Result<Vec<Record>> {
        let mut out = Vec::new();
        for (file, manifest) in self.files_between(start_s, end_s)? {
            for record in file.read_all(&manifest)? {
                if record.host_time_s >= start_s && record.host_time_s < end_s {
                    out.push(record);
                }
            }
        }
        Ok(out)
    }
}

/// The UTC date of a Unix time, `YYYYMMDD`.
pub fn date_of(unix_s: f64) -> String {
    let date = time::OffsetDateTime::from_unix_timestamp(unix_s.floor() as i64)
        .unwrap_or(time::OffsetDateTime::UNIX_EPOCH)
        .date();
    format!(
        "{:04}{:02}{:02}",
        date.year(),
        u8::from(date.month()),
        date.day()
    )
}

/// Parses `YYYY-MM-DDTHH:MM:SSZ` as Unix seconds.
pub fn parse_utc(text: &str) -> Result<i64> {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_file_names_are_parsed() {
        let f = DataFile::parse(Path::new("a/sigen-20261018T005344-08c047b8.bin.gz")).unwrap();
        assert_eq!(f.stamp, "20261018T005344");
        assert_eq!(f.date(), "20261018");
        assert_eq!(f.plan_hash, "08c047b8");
        assert!(f.gzipped);
        let f = DataFile::parse(Path::new("sigen-20261018T005344-08c047b8.bin")).unwrap();
        assert!(!f.gzipped);
        for bad in [
            "sigen-20261018-08c047b8.manifest.json",
            "sigen-20261018T00534-08c047b8.bin.gz",
            "sigen-20261018X005344-08c047b8.bin.gz",
            "sigen-20261018T005344-08c047b.bin.gz",
            "other-20261018T005344-08c047b8.bin.gz",
            "sigen-20261018T005344-08c047b8.bin.gz.tmp",
        ] {
            assert!(DataFile::parse(Path::new(bad)).is_none(), "{bad}");
        }
    }

    #[test]
    fn a_file_with_another_plan_is_refused() {
        let manifest = Manifest::parse(&crate::manifest::tests::example().to_string()).unwrap();
        let f = DataFile::parse(Path::new("sigen-20261018T005344-92297987.bin.gz")).unwrap();
        let error = f.records(&manifest).err().unwrap().to_string();
        assert!(error.contains("file plan 92297987"), "{error}");
    }

    #[test]
    fn utc_times_are_parsed() {
        assert_eq!(parse_utc("2026-12-19T01:40:00Z").unwrap(), 1_797_644_400);
        assert!(parse_utc("2026-12-19T01:40:00").is_err());
        assert!(parse_utc("2026-13-19T01:40:00Z").is_err());
    }

    #[test]
    fn dates_are_utc() {
        assert_eq!(date_of(1_797_644_400.0), "20261219");
        assert_eq!(date_of(0.0), "19700101");
    }
}
