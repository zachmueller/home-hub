//! A register image: what each block would read, built from published
//! values. For tests, and for fakes that stand in for the inverter.

use crate::fields::{Field, by_sensor_id};
use crate::plan::{BLOCKS, UnitIds};
use crate::regmap::{Dtype, Register};

/// The bytes each block would read, all zeros to start with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RegisterImage {
    blocks: Vec<Vec<u8>>,
}

impl Default for RegisterImage {
    fn default() -> Self {
        Self {
            blocks: BLOCKS.iter().map(|b| vec![0; b.len_bytes()]).collect(),
        }
    }
}

impl RegisterImage {
    /// All zeros, which decodes as zero for every number and no value for
    /// every text field.
    pub fn new() -> Self {
        Self::default()
    }

    /// The bytes block `index` reads.
    pub fn block(&self, index: usize) -> &[u8] {
        &self.blocks[index]
    }

    /// The block a read of `count` registers at `address` from `unit`
    /// (with `function`) would be, if any. A fake answers anything else with
    /// exception 2, as the device does for a misaligned span.
    pub fn find_block(
        &self,
        units: UnitIds,
        unit: u8,
        function: u8,
        address: u16,
        count: u16,
    ) -> Option<&[u8]> {
        BLOCKS
            .iter()
            .position(|b| {
                units.get(b.unit) == unit
                    && b.function.code() == function
                    && b.address == address
                    && b.count == count
            })
            .map(|index| self.block(index))
    }

    fn field(sensor_id: &str) -> &'static Field {
        by_sensor_id(sensor_id).unwrap_or_else(|| panic!("no field {sensor_id}"))
    }

    fn bytes_mut(&mut self, register: &Register) -> &mut [u8] {
        let start = usize::from(register.offset);
        &mut self.blocks[register.block][start..start + usize::from(register.count) * 2]
    }

    /// Sets a field to `value`, in published units (so W, not kW).
    pub fn set(&mut self, sensor_id: &str, value: f64) -> &mut Self {
        let field = Self::field(sensor_id);
        let register = field.register();
        let raw = (value * f64::from(register.gain) / field.factor).round() as i128;
        self.set_raw(sensor_id, raw)
    }

    /// Sets a field's raw register value, before the gain.
    pub fn set_raw(&mut self, sensor_id: &str, raw: i128) -> &mut Self {
        let register = Self::field(sensor_id).register();
        let bytes = self.bytes_mut(register);
        let width = bytes.len();
        let be = (raw as u128).to_be_bytes();
        match register.dtype {
            Dtype::Text => panic!("{sensor_id} is text"),
            _ => bytes.copy_from_slice(&be[16 - width..]),
        }
        self
    }

    /// Sets a field to the "no value" marker (all ones).
    pub fn set_no_value(&mut self, sensor_id: &str) -> &mut Self {
        let register = Self::field(sensor_id).register();
        assert!(
            !matches!(register.dtype, Dtype::S16 | Dtype::S32),
            "a signed all-ones is -1, a reading"
        );
        self.bytes_mut(register).fill(0xFF);
        self
    }

    /// Sets a text field, NUL-padded.
    pub fn set_text(&mut self, sensor_id: &str, text: &str) -> &mut Self {
        let register = Self::field(sensor_id).register();
        assert_eq!(register.dtype, Dtype::Text, "{sensor_id} isn't text");
        let bytes = self.bytes_mut(register);
        assert!(text.len() <= bytes.len(), "{text:?} is too long");
        bytes.fill(0);
        bytes[..text.len()].copy_from_slice(text.as_bytes());
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fields::Value;
    use crate::plan::block;

    fn value(image: &RegisterImage, sensor_id: &str) -> Option<Value> {
        let field = by_sensor_id(sensor_id).unwrap();
        field.value(image.block(field.register().block))
    }

    #[test]
    fn values_set_in_published_units_decode_back() {
        let mut image = RegisterImage::new();
        image
            .set("pv_power_w", 3412.0)
            .set("grid_power_w", -220.0)
            .set("battery_soc_pct", 78.5)
            .set("pv_energy_total_wh", 12_345_670.0)
            .set("power_factor", -0.998)
            .set_text("serial_number", "TEST0000000001");
        assert_eq!(value(&image, "pv_power_w"), Some(Value::Number(3412.0)));
        assert_eq!(value(&image, "grid_power_w"), Some(Value::Number(-220.0)));
        assert_eq!(value(&image, "battery_soc_pct"), Some(Value::Number(78.5)));
        assert_eq!(
            value(&image, "pv_energy_total_wh"),
            Some(Value::Number(12_345_670.0))
        );
        assert_eq!(value(&image, "power_factor"), Some(Value::Number(-0.998)));
        assert_eq!(
            value(&image, "serial_number"),
            Some(Value::Text("TEST0000000001".to_owned()))
        );
        image.set_no_value("battery_soc_pct");
        assert_eq!(value(&image, "battery_soc_pct"), None);
    }

    #[test]
    fn only_the_planned_spans_are_found() {
        let image = RegisterImage::new();
        let units = UnitIds::default();
        assert_eq!(
            image.find_block(units, 247, 4, 30000, 124).unwrap().len(),
            248
        );
        assert!(image.find_block(units, 247, 4, 30000, 123).is_none());
        assert!(image.find_block(units, 1, 4, 30000, 124).is_none());
        assert!(image.find_block(units, 247, 3, 30000, 124).is_none());
        assert_eq!(
            image.find_block(units, 247, 3, 40029, 40).unwrap(),
            image.block(block::PLANT_CONFIG)
        );
    }
}
