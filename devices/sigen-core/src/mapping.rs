//! The rename table as JSON, for the history import and anything else that
//! isn't Rust.
//!
//! `make export-mapping` writes it to `devices/sigen-core/fields.json`, and
//! a test fails if the committed copy is out of date.
//!
//! Note: *Firmware* ("it's also the import mapping").

use serde_json::{Map as JsonMap, Value as Json, json};

use crate::fields::{FIELDS, Map, Tier};
use crate::plan::BLOCKS;
use crate::regmap::Dtype;

/// The rename table as pretty-printed JSON, ending with a newline.
pub fn to_json() -> String {
    let fields: Vec<Json> = FIELDS
        .iter()
        .map(|field| {
            let register = field.register();
            let labels: JsonMap<String, Json> = field
                .value_labels
                .iter()
                .map(|(code, label)| (code.to_string(), json!(label)))
                .collect();
            json!({
                "sensor_id": field.sensor_id,
                "key": register.key,
                "address": register.address,
                "count": register.count,
                "dtype": dtype_name(register.dtype),
                "gain": register.gain,
                "block": BLOCKS[register.block].name,
                "factor": field.factor,
                "tier": field.tier.name(),
                "mode": match field.tier {
                    Tier::Medium(mode) => json!(mode.name()),
                    _ => Json::Null,
                },
                "map": match field.map {
                    Map::Readings => "readings",
                    Map::States => "states",
                },
                "value_labels": labels,
            })
        })
        .collect();
    let doc = json!({
        "comment": "Generated from devices/sigen-core/data/fields.toml by `make export-mapping`. Don't edit.",
        "device_id": crate::DEVICE_ID,
        "value": "raw * factor / gain, where raw is the register's integer after the no-value check",
        "fields": fields,
    });
    let mut out = serde_json::to_string_pretty(&doc).expect("JSON values always serialise");
    out.push('\n');
    out
}

fn dtype_name(dtype: Dtype) -> &'static str {
    match dtype {
        Dtype::U16 => "U16",
        Dtype::S16 => "S16",
        Dtype::U32 => "U32",
        Dtype::S32 => "S32",
        Dtype::U64 => "U64",
        Dtype::Text => "STRING",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_committed_fields_json_is_current() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/fields.json");
        let committed = std::fs::read_to_string(path).unwrap_or_default();
        assert!(
            committed == to_json(),
            "devices/sigen-core/fields.json is out of date: run `make export-mapping`"
        );
    }

    #[test]
    fn each_field_carries_what_the_import_needs() {
        let doc: Json = serde_json::from_str(&to_json()).unwrap();
        let fields = doc["fields"].as_array().unwrap();
        assert_eq!(fields.len(), FIELDS.len());
        let soc = fields
            .iter()
            .find(|f| f["sensor_id"] == "battery_soc_pct")
            .unwrap();
        assert_eq!(soc["key"], "plant_ess_soc");
        assert_eq!(soc["address"], 30014);
        assert_eq!(soc["gain"], 10);
        assert_eq!(soc["factor"], 1.0);
        assert_eq!(soc["tier"], "fast");
        assert_eq!(soc["map"], "readings");
        let freq = fields
            .iter()
            .find(|f| f["sensor_id"] == "grid_frequency_hz")
            .unwrap();
        assert_eq!(freq["mode"], "mean");
        let pf = fields
            .iter()
            .find(|f| f["sensor_id"] == "power_factor")
            .unwrap();
        assert_eq!(pf["dtype"], "S16");
        let run_state = fields
            .iter()
            .find(|f| f["sensor_id"] == "run_state")
            .unwrap();
        assert_eq!(run_state["value_labels"]["7"], "environmental abnormality");
    }
}
