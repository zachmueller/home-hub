//! The tables `build.rs` generates from `data/regmap.json` and
//! `data/fields.toml`. Re-exported from [`crate::plan`], [`crate::regmap`]
//! and [`crate::fields`].

use crate::fields::{Field, Map, MediumMode, Tier};
use crate::modbus::FunctionCode;
use crate::plan::{Block, Schedule, UnitId};
use crate::regmap::{Dtype, Register};

include!(concat!(env!("OUT_DIR"), "/tables.rs"));
