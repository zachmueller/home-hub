//! The daily manifest: the block plan the records were written with, and
//! the device's identity.

use std::path::Path;

use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;
use sigen_core::plan::{BLOCKS, Schedule, UnitIds, block};
use sigen_core::testing::RegisterImage;

use crate::{FORMAT, PLAN_HASH, plan_hash};

/// The record header's layout, as the manifest names it (Python `struct`).
pub const HEADER_STRUCT: &str = ">dHH";

/// The header's length in bytes.
pub const HEADER_LEN: usize = 8 + 2 + 2;

/// The identity strings the old logger read once at startup. A manifest
/// written while the device wasn't answering has none (FINDINGS 22).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Identity {
    /// `inverter_model_type`.
    pub model: Option<String>,
    /// `inverter_serial_number`.
    pub serial: Option<String>,
    /// `inverter_machine_firmware_version`.
    pub firmware: Option<String>,
}

impl Identity {
    /// Whether there's anything to report.
    pub fn is_empty(&self) -> bool {
        self.model.is_none() && self.serial.is_none() && self.firmware.is_none()
    }

    /// The identity block's bytes, as the inverter would answer them, or
    /// `None` if there are no strings to put in it.
    pub fn block_bytes(&self) -> Option<Vec<u8>> {
        if self.is_empty() {
            return None;
        }
        let mut image = RegisterImage::new();
        for (sensor_id, text) in [
            ("model", &self.model),
            ("serial_number", &self.serial),
            ("inverter_firmware", &self.firmware),
        ] {
            if let Some(text) = text {
                image.set_text(sensor_id, text);
            }
        }
        Some(image.block(block::IDENTITY).to_vec())
    }
}

/// One day's manifest.
#[derive(Clone, Debug)]
pub struct Manifest {
    /// The whole file, for tools that rewrite it.
    pub json: Value,
    /// For each block the manifest lists (by its index there), the index of
    /// the same block in [`BLOCKS`].
    block_map: Vec<usize>,
    /// For each manifest block, its size in bytes.
    sizes: Vec<usize>,
    /// The device's identity, if the logger could read it.
    pub identity: Identity,
}

impl Manifest {
    /// Reads and checks a manifest file.
    pub fn read(path: &Path) -> Result<Self> {
        let text =
            std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        Self::parse(&text).with_context(|| format!("in {}", path.display()))
    }

    /// Parses and checks a manifest: the format, the plan fingerprint, and
    /// that every block is one of `sigen-core`'s.
    pub fn parse(text: &str) -> Result<Self> {
        let json: Value = serde_json::from_str(text).context("not JSON")?;
        let format = json["format"].as_str().unwrap_or("none");
        ensure!(format == FORMAT, "unknown archive format {format:?}");
        let hash = json["plan_hash"].as_str().unwrap_or("none");
        ensure!(
            hash == PLAN_HASH,
            "the manifest is for block plan {hash}, and these tools only decode {PLAN_HASH}"
        );
        // The fingerprint is what log.py computed. Check sigen-core's plan
        // really is the same, so a change there can't go unnoticed.
        ensure!(
            plan_hash(sigen_core::plan::SampleRate::HalfHz) == PLAN_HASH,
            "sigen-core's block plan no longer matches the archive's"
        );
        let header = json["record"]["header_struct"].as_str().unwrap_or("none");
        ensure!(header == HEADER_STRUCT, "unknown record header {header:?}");

        let blocks = json["blocks"].as_array().context("no blocks")?;
        let units = UnitIds::default();
        let mut block_map = Vec::new();
        let mut sizes = Vec::new();
        for (position, b) in blocks.iter().enumerate() {
            let get = |key: &str| {
                b[key]
                    .as_u64()
                    .with_context(|| format!("block {position} has no {key}"))
            };
            ensure!(
                get("index")? == position as u64,
                "the blocks aren't listed in index order"
            );
            let (unit, addr, count, fc) = (get("unit")?, get("addr")?, get("count")?, get("fc")?);
            let Some(core) = BLOCKS.iter().position(|core| {
                u64::from(units.get(core.unit)) == unit
                    && u64::from(core.address) == addr
                    && u64::from(core.count) == count
                    && u64::from(core.function.code()) == fc
            }) else {
                bail!("block {position} ({unit}:{addr}+{count}) isn't in sigen-core's plan");
            };
            ensure!(
                BLOCKS[core].schedule != Schedule::OnConnect,
                "block {position} is the identity block, which was never archived"
            );
            ensure!(
                get("bytes")? == count * 2,
                "block {position} has the wrong size"
            );
            ensure!(
                !block_map.contains(&core),
                "block {position} is listed twice"
            );
            block_map.push(core);
            sizes.push(count as usize * 2);
        }
        ensure!(
            block_map.len() == BLOCKS.len() - 1,
            "the manifest has {} blocks, and the plan has {}",
            block_map.len(),
            BLOCKS.len() - 1
        );
        ensure!(block_map.len() <= 16, "too many blocks for the bitmask");

        let device = &json["device"];
        let text = |key: &str| {
            device[key]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        };
        let identity = Identity {
            model: text("model"),
            serial: text("serial"),
            firmware: text("firmware"),
        };
        Ok(Self {
            json,
            block_map,
            sizes,
            identity,
        })
    }

    /// How many blocks the manifest lists.
    pub fn block_count(&self) -> usize {
        self.block_map.len()
    }

    /// For manifest block `index`, the index of the same block in
    /// [`BLOCKS`].
    pub fn core_index(&self, index: usize) -> usize {
        self.block_map[index]
    }

    /// The size in bytes of manifest block `index`.
    pub fn size(&self, index: usize) -> usize {
        self.sizes[index]
    }

    /// A bitmask of every block the manifest knows.
    pub fn known_mask(&self) -> u16 {
        ((1u32 << self.block_map.len()) - 1) as u16
    }

    /// The fast period the archive was captured at, in seconds.
    pub fn fast_period_s(&self) -> Option<u64> {
        self.json["fast_period_s"].as_u64()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A manifest like `log.py`'s, with fake identity strings.
    pub fn example() -> Value {
        let blocks: Vec<Value> = [
            ("plant_live", 247, 30000, 124, 4, 2, 0),
            ("plant_energy", 247, 30200, 87, 4, 2, 0),
            ("inv_ac_dc", 1, 31000, 106, 4, 2, 0),
            ("inv_battery", 1, 30540, 84, 4, 60, 11),
            ("inv_pv_energy", 1, 31509, 4, 4, 60, 41),
            ("plant_config", 247, 40029, 40, 3, 300, 21),
        ]
        .iter()
        .enumerate()
        .map(|(i, (label, unit, addr, count, fc, period, offset))| {
            serde_json::json!({
                "index": i, "label": label, "unit": unit, "addr": addr,
                "count": count, "fc": fc, "period_s": period, "offset_s": offset,
                "bytes": count * 2,
            })
        })
        .collect();
        serde_json::json!({
            "format": "sigen-raw-1",
            "plan_hash": "08c047b8",
            "fast_period_s": 2,
            "host": null,
            "port": 502,
            "started_at": "2026-12-19T14:40:00+1300",
            "device": {"model": "TEST MODEL", "serial": "TEST0000000001", "firmware": "TEST-FW-1"},
            "record": {"header_struct": ">dHH"},
            "blocks": blocks,
        })
    }

    #[test]
    fn a_manifest_like_log_pys_is_read() {
        let manifest = Manifest::parse(&example().to_string()).unwrap();
        assert_eq!(manifest.block_count(), 6);
        assert_eq!(manifest.core_index(0), block::PLANT_LIVE);
        assert_eq!(manifest.core_index(5), block::PLANT_CONFIG);
        assert_eq!(manifest.size(1), 174);
        assert_eq!(manifest.known_mask(), 0b11_1111);
        assert_eq!(manifest.identity.serial.as_deref(), Some("TEST0000000001"));
        assert_eq!(manifest.fast_period_s(), Some(2));
    }

    #[test]
    fn another_plan_is_refused() {
        let mut json = example();
        json["plan_hash"] = "92297987".into();
        let error = Manifest::parse(&json.to_string()).unwrap_err().to_string();
        assert!(error.contains("only decode 08c047b8"), "{error}");
    }

    #[test]
    fn a_block_outside_the_plan_is_refused() {
        let mut json = example();
        json["blocks"][2]["count"] = 105.into();
        json["blocks"][2]["bytes"] = 210.into();
        assert!(Manifest::parse(&json.to_string()).is_err());
    }

    #[test]
    fn another_format_is_refused() {
        let mut json = example();
        json["format"] = "sigen-raw-2".into();
        assert!(Manifest::parse(&json.to_string()).is_err());
    }

    #[test]
    fn an_identity_error_means_no_identity() {
        let mut json = example();
        json["device"] = serde_json::json!({"error": "timed out"});
        let manifest = Manifest::parse(&json.to_string()).unwrap();
        assert!(manifest.identity.is_empty());
        assert_eq!(manifest.identity.block_bytes(), None);
    }

    #[test]
    fn the_identity_block_decodes_back_with_sigen_core() {
        let manifest = Manifest::parse(&example().to_string()).unwrap();
        let bytes = manifest.identity.block_bytes().unwrap();
        assert_eq!(
            sigen_core::rediscover::serial_of(&bytes).as_deref(),
            Some("TEST0000000001")
        );
    }
}
