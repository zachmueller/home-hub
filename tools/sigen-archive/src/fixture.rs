//! Cutting small, anonymised test fixtures out of the archive.
//!
//! The repo is public, so a fixture keeps only the register blocks and the
//! block plan. The manifest's identity strings (model, serial and firmware)
//! are replaced with fake ones, and the address the logger polled is
//! removed. The archived blocks hold no identity: the identity block was
//! read only for the manifest, never into a record.

use std::fs::File;
use std::io::Write;
use std::path::Path;

use anyhow::{Context, Result, ensure};
use flate2::Compression;
use flate2::write::GzEncoder;
use serde_json::Value;

use crate::record::Record;

/// The fake model, serial and firmware a fixture's manifest carries.
pub const FAKE_IDENTITY: [(&str, &str); 3] = [
    ("model", "TEST MODEL"),
    ("serial", "TEST0000000001"),
    ("firmware", "TEST-FW-1"),
];

/// Replaces a manifest's identity strings with [`FAKE_IDENTITY`], and its
/// polled address with `null` (as `log.py` writes it with
/// `manifest_identity` off). An identity read that failed keeps its key but
/// loses its message, which can name an address.
pub fn anonymise(manifest: &mut Value) {
    manifest["host"] = Value::Null;
    let device = &mut manifest["device"];
    if device.get("error").is_some() {
        *device = serde_json::json!({"error": "removed from the fixture"});
    } else {
        *device = FAKE_IDENTITY
            .iter()
            .map(|(k, v)| ((*k).to_owned(), Value::from(*v)))
            .collect::<serde_json::Map<_, _>>()
            .into();
    }
}

/// Checks a manifest has been through [`anonymise`]: no address, and only
/// the fake identity strings.
pub fn check_anonymised(manifest: &Value) -> Result<()> {
    ensure!(manifest["host"].is_null(), "the manifest names a host");
    let device = manifest["device"].as_object().context("no device")?;
    for (key, value) in device {
        let fake = FAKE_IDENTITY
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| *v)
            .unwrap_or("removed from the fixture");
        ensure!(
            value.as_str() == Some(fake),
            "the manifest's device {key} isn't the fake value"
        );
    }
    Ok(())
}

/// Writes `records` to a gzipped data file.
pub fn write_records(path: &Path, records: &[Record]) -> Result<()> {
    let file = File::create(path).with_context(|| format!("creating {}", path.display()))?;
    let mut gz = GzEncoder::new(file, Compression::best());
    for record in records {
        gz.write_all(&record.encode())?;
    }
    gz.finish()?.sync_all()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::tests::example;

    #[test]
    fn identity_and_host_are_replaced() {
        let mut json = example();
        json["host"] = "192.0.2.1".into();
        json["device"]["serial"] = "REAL-LOOKING-1".into();
        assert!(check_anonymised(&json).is_err());
        anonymise(&mut json);
        check_anonymised(&json).unwrap();
        assert_eq!(json["device"]["serial"], "TEST0000000001");
        assert!(json["host"].is_null());

        let mut json = example();
        json["device"] = serde_json::json!({"error": "no route to 192.0.2.1"});
        anonymise(&mut json);
        check_anonymised(&json).unwrap();
        assert!(!json.to_string().contains("192.0.2.1"));
    }
}
