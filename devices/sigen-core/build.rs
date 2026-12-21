//! Generates the inverter's tables from `data/regmap.json` and
//! `data/fields.toml`:
//!
//! - the block plan: the old logger's validated spans, hard-coded below
//! - the decode table: every readable register inside a block, with its
//!   address, width, type, gain and place in the block
//! - the rename table: every published field, checked against both
//!
//! Anything inconsistent fails the build, so a bad edit to either data file
//! can't reach the firmware.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::Path;
use std::{env, fs};

use serde::Deserialize;

/// The block plan, copied from the old logger's `log.py` (`build_tiers` and
/// `identity_block`). Every span was validated against the real device:
/// a read must start and end on a field boundary, or it answers exception 2.
/// Don't change a span without checking it against the device first.
///
/// (name, unit, start, count, register kind, schedule)
const BLOCK_PLAN: [(&str, Unit, u32, u32, Kind, Schedule); 7] = [
    (
        "plant_live",
        Unit::Plant,
        30000,
        124,
        Kind::Input,
        Schedule::Fast,
    ),
    (
        "plant_energy",
        Unit::Plant,
        30200,
        87,
        Kind::Input,
        Schedule::Fast,
    ),
    (
        "inv_ac_dc",
        Unit::Inverter,
        31000,
        106,
        Kind::Input,
        Schedule::Fast,
    ),
    (
        "inv_battery",
        Unit::Inverter,
        30540,
        84,
        Kind::Input,
        Schedule::Every(60, 11),
    ),
    (
        "inv_pv_energy",
        Unit::Inverter,
        31509,
        4,
        Kind::Input,
        Schedule::Every(60, 41),
    ),
    (
        "plant_config",
        Unit::Plant,
        40029,
        40,
        Kind::Holding,
        Schedule::Every(300, 21),
    ),
    (
        "identity",
        Unit::Inverter,
        30500,
        40,
        Kind::Input,
        Schedule::OnConnect,
    ),
];

/// The register map's type errors, corrected (old `lib.py`
/// `DTYPE_OVERRIDE`). A power factor is bounded to [-1, 1], so a U16 gain-1000
/// read of 64538 can only be S16 -998 (FINDINGS quirk 5).
const DTYPE_OVERRIDE: [(&str, &str); 1] = [("inverter_power_factor", "S16")];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Unit {
    Plant,
    Inverter,
}

/// Which Modbus table a block reads. `ro` registers are input registers and
/// `rw` ones are holding registers (FINDINGS quirk 1). `wo` registers are
/// never read.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Input,
    Holding,
}

#[derive(Clone, Copy)]
enum Schedule {
    Fast,
    Every(u32, u32),
    OnConnect,
}

#[derive(Deserialize)]
struct Regmap {
    groups: BTreeMap<String, Vec<RegmapField>>,
}

#[derive(Deserialize)]
struct RegmapField {
    key: String,
    addr: u32,
    count: u32,
    rtype: String,
    dtype: String,
    gain: u32,
    unit: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FieldsFile {
    field: Vec<FieldRow>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FieldRow {
    sensor_id: String,
    key: String,
    address: u32,
    #[serde(default = "one")]
    factor: u32,
    tier: String,
    mode: Option<String>,
    #[serde(default)]
    value_labels: BTreeMap<String, String>,
}

fn one() -> u32 {
    1
}

/// A register the firmware can decode: readable, and inside a block.
struct Register<'a> {
    field: &'a RegmapField,
    unit: Unit,
    dtype: &'a str,
    block: usize,
}

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-changed=data/regmap.json");
    println!("cargo::rerun-if-changed=data/fields.toml");

    let regmap: Regmap = serde_json::from_str(&read("data/regmap.json")).expect("regmap.json");
    let fields: FieldsFile = toml::from_str(&read("data/fields.toml")).expect("fields.toml");

    let registers = decode_table(&regmap);
    let mut out = String::new();
    write_blocks(&mut out);
    write_registers(&mut out, &registers);
    write_fields(&mut out, &registers, &fields.field);

    let path = Path::new(&env::var("OUT_DIR").unwrap()).join("tables.rs");
    fs::write(path, out).unwrap();
}

fn read(path: &str) -> String {
    fs::read_to_string(path).unwrap_or_else(|e| panic!("reading {path}: {e}"))
}

/// The unit a register group's registers are read from. The charger groups
/// aren't polled.
fn group_unit(group: &str) -> Option<Unit> {
    match group {
        "PLANT_RUNNING_INFO_REGISTERS" | "PLANT_PARAMETER_REGISTERS" => Some(Unit::Plant),
        "INVERTER_RUNNING_INFO_REGISTERS" | "INVERTER_PARAMETER_REGISTERS" => Some(Unit::Inverter),
        _ => None,
    }
}

fn kind_of(rtype: &str) -> Option<Kind> {
    match rtype {
        "ro" => Some(Kind::Input),
        "rw" => Some(Kind::Holding),
        "wo" => None,
        other => panic!("unknown rtype {other:?} in regmap.json"),
    }
}

fn width(dtype: &str) -> Option<u32> {
    match dtype {
        "U16" | "S16" => Some(1),
        "U32" | "S32" => Some(2),
        "U64" => Some(4),
        "STRING" => None,
        other => panic!("unknown dtype {other:?} in regmap.json"),
    }
}

/// Checks every block against the register map and returns the registers
/// inside them.
fn decode_table(regmap: &Regmap) -> Vec<Register<'_>> {
    let mut registers = Vec::new();
    for (block, &(name, unit, start, count, kind, _)) in BLOCK_PLAN.iter().enumerate() {
        let end = start + count;
        let mut starts_on_field = false;
        let mut ends_on_field = false;
        // Every group is checked for boundaries, including the chargers',
        // which share the inverter's address space.
        for (group, fields) in &regmap.groups {
            for f in fields {
                let f_end = f.addr + f.count;
                let cuts = |boundary| f.addr < boundary && boundary < f_end;
                assert!(
                    !cuts(start) && !cuts(end),
                    "block {name} cuts through {} ({group})",
                    f.key
                );
                if group_unit(group) != Some(unit) {
                    continue;
                }
                starts_on_field |= f.addr == start;
                ends_on_field |= f_end == end;
                if f.addr >= start && f_end <= end {
                    assert!(
                        kind_of(&f.rtype) == Some(kind),
                        "block {name} holds {}, which is {} and can't be read with this block's function",
                        f.key,
                        f.rtype
                    );
                    let dtype = DTYPE_OVERRIDE
                        .iter()
                        .find(|(key, _)| *key == f.key)
                        .map_or(f.dtype.as_str(), |(_, dtype)| dtype);
                    if let Some(words) = width(dtype) {
                        assert_eq!(words, f.count, "{} is {dtype} but {} words", f.key, f.count);
                    }
                    registers.push(Register {
                        field: f,
                        unit,
                        dtype,
                        block,
                    });
                }
            }
        }
        assert!(starts_on_field, "block {name} doesn't start on a field");
        assert!(ends_on_field, "block {name} doesn't end on a field");
        assert!(count <= 125, "block {name} is longer than one Modbus read");
    }
    registers.sort_by_key(|r| (r.block, r.field.addr));
    let mut keys = BTreeSet::new();
    for r in &registers {
        assert!(keys.insert(&r.field.key), "duplicate key {}", r.field.key);
    }
    registers
}

fn unit_path(unit: Unit) -> &'static str {
    match unit {
        Unit::Plant => "UnitId::Plant",
        Unit::Inverter => "UnitId::Inverter",
    }
}

fn write_blocks(out: &mut String) {
    writeln!(
        out,
        "/// The block plan: every Modbus read the firmware makes. The old logger's\n\
         /// validated spans, unchanged.\n\
         pub const BLOCKS: [Block; {}] = [",
        BLOCK_PLAN.len()
    )
    .unwrap();
    for (name, unit, start, count, kind, schedule) in BLOCK_PLAN {
        let function = match kind {
            Kind::Input => "FunctionCode::ReadInputRegisters",
            Kind::Holding => "FunctionCode::ReadHoldingRegisters",
        };
        let schedule = match schedule {
            Schedule::Fast => "Schedule::Fast".to_owned(),
            Schedule::Every(period, offset) => {
                format!("Schedule::Every {{ period_s: {period}, offset_s: {offset} }}")
            }
            Schedule::OnConnect => "Schedule::OnConnect".to_owned(),
        };
        writeln!(
            out,
            "    Block {{ name: {name:?}, unit: {}, address: {start}, count: {count}, function: {function}, schedule: {schedule} }},",
            unit_path(unit)
        )
        .unwrap();
    }
    writeln!(out, "];\n").unwrap();
    writeln!(out, "/// Indexes into [`BLOCKS`].\npub mod block {{").unwrap();
    for (index, (name, ..)) in BLOCK_PLAN.iter().enumerate() {
        writeln!(
            out,
            "    /// `{name}`.\n    pub const {}: usize = {index};",
            name.to_ascii_uppercase()
        )
        .unwrap();
    }
    writeln!(out, "}}\n").unwrap();
}

fn dtype_path(dtype: &str) -> &'static str {
    match dtype {
        "U16" => "Dtype::U16",
        "S16" => "Dtype::S16",
        "U32" => "Dtype::U32",
        "S32" => "Dtype::S32",
        "U64" => "Dtype::U64",
        "STRING" => "Dtype::Text",
        other => panic!("unknown dtype {other:?}"),
    }
}

fn write_registers(out: &mut String, registers: &[Register<'_>]) {
    writeln!(
        out,
        "/// The decode table: every readable register inside a block, generated\n\
         /// from `regmap.json`, in block order.\n\
         pub const REGISTERS: [Register; {}] = [",
        registers.len()
    )
    .unwrap();
    for r in registers {
        let f = r.field;
        let offset = (f.addr - BLOCK_PLAN[r.block].2) * 2;
        writeln!(
            out,
            "    Register {{ key: {:?}, unit: {}, address: {}, count: {}, dtype: {}, gain: {}, block: {}, offset: {offset} }},",
            f.key,
            unit_path(r.unit),
            f.addr,
            f.count,
            dtype_path(r.dtype),
            f.gain,
            r.block,
        )
        .unwrap();
    }
    writeln!(out, "];\n").unwrap();
}

/// The same rule as `telemetry_spec::SensorId` (decision 7), repeated here
/// because a build script can't use the crate it builds for.
fn is_snake_case(id: &str) -> bool {
    id.split('_').all(|word| {
        !word.is_empty()
            && word
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
    }) && id.starts_with(|c: char| c.is_ascii_lowercase())
}

fn write_fields(out: &mut String, registers: &[Register<'_>], rows: &[FieldRow]) {
    let mut sensor_ids = BTreeSet::new();
    let mut keys = BTreeSet::new();
    writeln!(
        out,
        "/// The rename table: every published register field, generated from\n\
         /// `fields.toml`, in file order.\n\
         pub const FIELDS: [Field; {}] = [",
        rows.len()
    )
    .unwrap();
    for row in rows {
        let id = &row.sensor_id;
        assert!(is_snake_case(id), "{id} isn't lowercase snake_case");
        assert!(sensor_ids.insert(id), "{id} is listed twice");
        assert!(keys.insert(&row.key), "{} is published twice", row.key);
        let (index, register) = registers
            .iter()
            .enumerate()
            .find(|(_, r)| r.field.key == row.key)
            .unwrap_or_else(|| panic!("{id}: {} isn't a register inside a block", row.key));
        assert_eq!(
            register.field.addr, row.address,
            "{id}: {} is at {}, not {}",
            row.key, register.field.addr, row.address
        );

        let text = register.dtype == "STRING";
        let unit = register.field.unit.as_str();
        match row.factor {
            1 => assert!(
                !matches!(unit, "kW" | "kWh"),
                "{id}: {} is in {unit}, so it needs factor = 1000",
                row.key
            ),
            1000 => assert!(
                matches!(unit, "kW" | "kWh" | "") && (id.ends_with("_w") || id.ends_with("_wh")),
                "{id}: factor 1000 is only for kW and kWh, published as _w and _wh"
            ),
            other => panic!("{id}: factor {other} isn't 1 or 1000"),
        }

        let tier = match row.tier.as_str() {
            "fast" => "Tier::Fast",
            "state" => "Tier::State",
            "medium" => match row.mode.as_deref() {
                Some("mean") => "Tier::Medium(MediumMode::Mean)",
                Some("last") => "Tier::Medium(MediumMode::Last)",
                other => panic!("{id}: a medium field needs mode = mean or last, not {other:?}"),
            },
            "slow" => "Tier::Slow",
            "config" => "Tier::Config",
            "static" => "Tier::Static",
            other => panic!("{id}: unknown tier {other:?}"),
        };
        assert!(
            row.mode.is_none() || row.tier == "medium",
            "{id}: only medium fields have a mode"
        );
        assert!(
            !text || row.tier == "static",
            "{id}: text fields are only published with the static tier"
        );
        assert!(
            BLOCK_PLAN[register.block].5.is_fast()
                || !matches!(row.tier.as_str(), "fast" | "medium"),
            "{id}: fast and medium fields must come from a fast block"
        );

        let mut labels = String::new();
        if !row.value_labels.is_empty() {
            assert!(
                matches!(row.tier.as_str(), "state" | "config") && register.field.gain == 1,
                "{id}: only state and config integers have value labels"
            );
            let mut codes: Vec<(i64, &String)> = row
                .value_labels
                .iter()
                .map(|(code, label)| {
                    let code = code
                        .parse()
                        .unwrap_or_else(|_| panic!("{id}: label code {code:?} isn't an integer"));
                    (code, label)
                })
                .collect();
            codes.sort();
            for (code, label) in codes {
                write!(labels, "({code}, {label:?}), ").unwrap();
            }
        }
        writeln!(
            out,
            "    Field {{ sensor_id: {id:?}, register_index: {index}, factor: {}.0, tier: {tier}, map: {}, value_labels: &[{labels}] }},",
            row.factor,
            if text { "Map::States" } else { "Map::Readings" },
        )
        .unwrap();
    }
    writeln!(out, "];").unwrap();
}

impl Schedule {
    fn is_fast(self) -> bool {
        matches!(self, Self::Fast)
    }
}
