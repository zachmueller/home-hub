//! The decode table and its quirks.
//!
//! [`REGISTERS`] is generated from `regmap.json` by `build.rs`. The rules
//! here are the old `lib.py`'s (FINDINGS "Device quirks"):
//!
//! - `gain` is a divisor: `value = raw / gain`.
//! - Unsigned all-ones (`0xFFFF`, `0xFFFFFFFF`, and the same for U64) is
//!   Sigenergy's "no value" marker, so it's dropped.
//! - Signed `-1` is a legal reading, so it's kept. Unused signed channels
//!   report it too (quirk 8), which is why the phantom strings simply aren't
//!   in the rename table.
//! - Signed maximum (`0x7FFF`, `0x7FFFFFFF`) is also treated as "no value",
//!   as `lib.py`'s `is_sentinel` does.
//! - `inverter_power_factor` (31023) is S16, not U16 as the map says.
//!   `build.rs` applies that override.
//! - U64 counters become `f64`, which is exact to about 9×10¹⁵.
//!
//! Note: *Firmware*.

use crate::plan::{BLOCKS, Block, UnitId};
pub use crate::tables::REGISTERS;

/// A register's data type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dtype {
    /// Unsigned 16-bit.
    U16,
    /// Signed 16-bit.
    S16,
    /// Unsigned 32-bit, big-endian across two registers.
    U32,
    /// Signed 32-bit.
    S32,
    /// Unsigned 64-bit, big-endian across four registers.
    U64,
    /// ASCII text, padded with NULs.
    Text,
}

/// One entry in the decode table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Register {
    /// The register map's key, such as `plant_ess_soc`.
    pub key: &'static str,
    /// The unit it's read from.
    pub unit: UnitId,
    /// Its address.
    pub address: u16,
    /// How many 16-bit registers it spans.
    pub count: u16,
    /// Its type, after the overrides.
    pub dtype: Dtype,
    /// The divisor: `value = raw / gain`.
    pub gain: u32,
    /// The index of the block it's read in, in [`BLOCKS`].
    pub block: usize,
    /// Where its bytes start in that block's response.
    pub offset: u16,
}

/// A register's raw value, before the gain.
#[derive(Clone, Debug, PartialEq)]
pub enum Raw {
    /// An unsigned integer.
    Unsigned(u64),
    /// A signed integer.
    Signed(i64),
    /// Text, with its NUL padding and surrounding whitespace removed.
    Text(String),
}

impl Register {
    /// The block it's read in.
    pub fn block(&self) -> &'static Block {
        &BLOCKS[self.block]
    }

    /// Its bytes within a response for its block, or `None` if the response
    /// is too short to hold them.
    pub fn bytes<'a>(&self, block_bytes: &'a [u8]) -> Option<&'a [u8]> {
        let start = usize::from(self.offset);
        block_bytes.get(start..start + usize::from(self.count) * 2)
    }

    /// Its raw value from a response for its block, or `None` if it's the
    /// "no value" marker (or the response is too short).
    pub fn raw(&self, block_bytes: &[u8]) -> Option<Raw> {
        let bytes = self.bytes(block_bytes)?;
        let unsigned = || bytes.iter().fold(0u64, |acc, &b| (acc << 8) | u64::from(b));
        let raw = match self.dtype {
            Dtype::U16 => Raw::Unsigned(unsigned()),
            Dtype::U32 => Raw::Unsigned(unsigned()),
            Dtype::U64 => Raw::Unsigned(unsigned()),
            Dtype::S16 => Raw::Signed(i64::from(unsigned() as u16 as i16)),
            Dtype::S32 => Raw::Signed(i64::from(unsigned() as u32 as i32)),
            Dtype::Text => {
                let text = decode_text(bytes);
                return (!text.is_empty()).then_some(Raw::Text(text));
            }
        };
        (!is_no_value(self.dtype, &raw)).then_some(raw)
    }
}

/// Whether `raw` is Sigenergy's "no value" marker for `dtype`.
///
/// Unsigned all-ones and signed maximum are, as in `lib.py`'s
/// `is_sentinel`. Signed `-1` isn't: it's a legal reading for many fields.
pub fn is_no_value(dtype: Dtype, raw: &Raw) -> bool {
    match (dtype, raw) {
        (Dtype::U16, Raw::Unsigned(v)) => *v == u64::from(u16::MAX),
        (Dtype::U32, Raw::Unsigned(v)) => *v == u64::from(u32::MAX),
        (Dtype::U64, Raw::Unsigned(v)) => *v == u64::MAX,
        (Dtype::S16, Raw::Signed(v)) => *v == i64::from(i16::MAX),
        (Dtype::S32, Raw::Signed(v)) => *v == i64::from(i32::MAX),
        _ => false,
    }
}

/// Text as `lib.py` decodes it: ASCII, with each other byte replaced by
/// U+FFFD, trailing NULs removed, then surrounding whitespace removed.
fn decode_text(bytes: &[u8]) -> String {
    let text: String = bytes
        .iter()
        .map(|&b| {
            if b.is_ascii() {
                char::from(b)
            } else {
                '\u{FFFD}'
            }
        })
        .collect();
    // Python's str.strip() also counts the ASCII separators 0x1C-0x1F as
    // whitespace, which Rust's char::is_whitespace doesn't.
    text.trim_end_matches('\0')
        .trim_matches(|c: char| c.is_whitespace() || ('\x1c'..='\x1f').contains(&c))
        .to_owned()
}

/// Finds a register in the decode table by its key.
pub fn by_key(key: &str) -> Option<&'static Register> {
    REGISTERS.iter().find(|r| r.key == key)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::block;

    /// A response for `register`'s block with `bytes` at its place and
    /// zeros elsewhere.
    fn response(register: &Register, bytes: &[u8]) -> Vec<u8> {
        let mut out = vec![0; register.block().len_bytes()];
        let start = usize::from(register.offset);
        out[start..start + bytes.len()].copy_from_slice(bytes);
        out
    }

    fn raw(key: &str, bytes: &[u8]) -> Option<Raw> {
        let register = by_key(key).unwrap();
        register.raw(&response(register, bytes))
    }

    #[test]
    fn registers_sit_at_their_address_in_their_block() {
        let soc = by_key("plant_ess_soc").unwrap();
        assert_eq!(soc.block, block::PLANT_LIVE);
        assert_eq!(soc.offset, (30014 - 30000) * 2);
        assert_eq!((soc.dtype, soc.gain, soc.count), (Dtype::U16, 10, 1));
        let pv1 = by_key("inverter_pv1_voltage").unwrap();
        assert_eq!(pv1.block, block::INV_AC_DC);
        assert_eq!(pv1.offset, (31027 - 31000) * 2);
        let limit = by_key("plant_ess_max_charging_limit").unwrap();
        assert_eq!(limit.block, block::PLANT_CONFIG);
    }

    #[test]
    fn every_register_fits_inside_its_block() {
        for r in REGISTERS.iter() {
            let block = r.block();
            assert_eq!(r.unit, block.unit, "{}", r.key);
            assert!(r.address >= block.address, "{}", r.key);
            assert!(
                r.address + r.count <= block.address + block.count,
                "{}",
                r.key
            );
            assert_eq!(r.offset, (r.address - block.address) * 2, "{}", r.key);
        }
    }

    #[test]
    fn write_only_registers_are_not_in_the_table() {
        // plant_start_stop (40000) is `wo`, and outside every block anyway.
        assert!(by_key("plant_start_stop").is_none());
        assert!(
            REGISTERS
                .iter()
                .all(|r| r.address < 40000 || r.block == block::PLANT_CONFIG)
        );
    }

    #[test]
    fn unsigned_all_ones_is_no_value() {
        assert_eq!(raw("plant_ess_soc", &[0xFF, 0xFF]), None);
        assert_eq!(
            raw("plant_ess_max_charging_limit", &[0xFF, 0xFF, 0xFF, 0xFF]),
            None
        );
        assert_eq!(raw("plant_accumulated_pv_energy", &[0xFF; 8]), None);
        // One less is a value.
        assert_eq!(
            raw("plant_ess_soc", &[0xFF, 0xFE]),
            Some(Raw::Unsigned(0xFFFE))
        );
    }

    #[test]
    fn signed_minus_one_is_a_reading() {
        assert_eq!(
            raw("inverter_pv1_voltage", &[0xFF, 0xFF]),
            Some(Raw::Signed(-1))
        );
        assert_eq!(
            raw("plant_ess_power", &[0xFF, 0xFF, 0xFF, 0xFF]),
            Some(Raw::Signed(-1))
        );
        assert_eq!(
            raw("plant_ess_power", &[0xFF, 0xFF, 0xFC, 0x18]),
            Some(Raw::Signed(-1000))
        );
    }

    #[test]
    fn signed_maximum_is_no_value_as_in_lib_py() {
        assert_eq!(raw("inverter_pv1_voltage", &[0x7F, 0xFF]), None);
        assert_eq!(raw("plant_ess_power", &[0x7F, 0xFF, 0xFF, 0xFF]), None);
        assert_eq!(
            raw("inverter_pv1_voltage", &[0x7F, 0xFE]),
            Some(Raw::Signed(0x7FFE))
        );
    }

    #[test]
    fn power_factor_is_signed_despite_the_map() {
        let pf = by_key("inverter_power_factor").unwrap();
        assert_eq!(pf.dtype, Dtype::S16);
        assert_eq!(pf.gain, 1000);
        // 64538 as U16 is -998 as S16: a power factor of -0.998.
        assert_eq!(
            raw("inverter_power_factor", &64538u16.to_be_bytes()),
            Some(Raw::Signed(-998))
        );
    }

    #[test]
    fn u64_counters_are_read_big_endian_across_four_registers() {
        let bytes = 0x0000_0001_0000_0002u64.to_be_bytes();
        assert_eq!(
            raw("plant_accumulated_grid_import_energy", &bytes),
            Some(Raw::Unsigned(0x0000_0001_0000_0002))
        );
    }

    #[test]
    fn text_is_trimmed_like_lib_py() {
        let model = by_key("inverter_model_type").unwrap();
        assert_eq!(model.dtype, Dtype::Text);
        let mut bytes = b"  SigenStor EC  ".to_vec();
        bytes.resize(30, 0);
        assert_eq!(
            raw("inverter_model_type", &bytes),
            Some(Raw::Text("SigenStor EC".to_owned()))
        );
        assert_eq!(
            raw("inverter_model_type", b"AB\xC3\x00"),
            Some(Raw::Text("AB\u{FFFD}".to_owned()))
        );
        // All NULs is no value.
        assert_eq!(raw("inverter_model_type", &[0; 30]), None);
    }

    #[test]
    fn a_short_response_has_no_value() {
        let soc = by_key("plant_ess_soc").unwrap();
        assert_eq!(soc.raw(&[0; 4]), None);
    }
}
