//! The Modbus block plan: which blocks are read, from which unit, and when.
//!
//! The spans are the old logger's, generated into [`BLOCKS`] by `build.rs`.
//!
//! Note: *Modbus block plan*.

use std::fmt::Write as _;

use crate::modbus::FunctionCode;

pub use crate::tables::{BLOCKS, block};

/// Which of the inverter's two Modbus units a block is read from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnitId {
    /// The plant (the whole system). Unit 247 on the reference install.
    Plant,
    /// The inverter itself. Unit 1 on the reference install.
    Inverter,
}

/// The Modbus unit numbers for [`UnitId`]. Part of the device's config.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UnitIds {
    /// The plant's unit number.
    pub plant: u8,
    /// The inverter's unit number.
    pub inverter: u8,
}

impl Default for UnitIds {
    /// 247 and 1, the old logger's defaults.
    fn default() -> Self {
        Self {
            plant: 247,
            inverter: 1,
        }
    }
}

impl UnitIds {
    /// The unit number for `unit`.
    pub fn get(self, unit: UnitId) -> u8 {
        match unit {
            UnitId::Plant => self.plant,
            UnitId::Inverter => self.inverter,
        }
    }
}

/// When a block is read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Schedule {
    /// Every sample: every tick at 1Hz, every other tick at 0.5Hz.
    Fast,
    /// On the ticks where `tick % period_s == offset_s`. Ticks are one
    /// second apart whatever the sample rate.
    Every {
        /// How often, in seconds.
        period_s: u32,
        /// Which tick within the period.
        offset_s: u32,
    },
    /// After each Modbus connect (so at boot and after every reconnect), on
    /// the first tick with room for it.
    OnConnect,
}

/// One block read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Block {
    /// The old logger's label for it, such as `plant_live`.
    pub name: &'static str,
    /// The unit it's read from.
    pub unit: UnitId,
    /// The first register.
    pub address: u16,
    /// How many registers.
    pub count: u16,
    /// FC3 for holding registers, FC4 for input registers.
    pub function: FunctionCode,
    /// When it's read.
    pub schedule: Schedule,
}

impl Block {
    /// Whether it's due on `tick` at this sample rate. `OnConnect` blocks
    /// are never due by the clock.
    pub fn is_due(&self, tick: u64, rate: SampleRate) -> bool {
        match self.schedule {
            Schedule::Fast => tick.is_multiple_of(rate.period_s()),
            Schedule::Every { period_s, offset_s } => {
                tick % u64::from(period_s) == u64::from(offset_s % period_s)
            }
            Schedule::OnConnect => false,
        }
    }

    /// The number of bytes a successful read returns.
    pub fn len_bytes(&self) -> usize {
        usize::from(self.count) * 2
    }
}

/// How often the fast blocks are read. A config value (NVS), defaulting to
/// 1Hz, so it can drop to 0.5Hz without a reflash.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SampleRate {
    /// Every second.
    #[default]
    OneHz,
    /// Every two seconds, the old logger's rate.
    HalfHz,
}

impl SampleRate {
    /// Seconds between samples.
    pub fn period_s(self) -> u64 {
        match self {
            Self::OneHz => 1,
            Self::HalfHz => 2,
        }
    }
}

/// The old logger's text form of the block plan, from which its
/// `plan_hash` is the first 8 hex digits of the SHA-1. The archive's
/// manifests and file names carry that hash, so this is how the archive
/// tools (WP6) check that a file was captured with this plan.
///
/// The format is frozen: it must match `log.py`'s `plan_hash` exactly.
pub fn plan_spec(units: UnitIds, rate: SampleRate) -> String {
    let mut spec = String::new();
    for block in BLOCKS.iter() {
        let (period, offset) = match block.schedule {
            Schedule::Fast => (rate.period_s(), 0),
            Schedule::Every { period_s, offset_s } => (u64::from(period_s), u64::from(offset_s)),
            // The old logger read the identity block outside the plan.
            Schedule::OnConnect => continue,
        };
        if !spec.is_empty() {
            spec.push(';');
        }
        write!(
            spec,
            "{}:{}+{}:fc{}:{period}@{offset}",
            units.get(block.unit),
            block.address,
            block.count,
            block.function.code(),
        )
        .unwrap();
    }
    spec
}

#[cfg(test)]
mod tests {
    use super::*;

    fn due(tick: u64, rate: SampleRate) -> Vec<&'static str> {
        BLOCKS
            .iter()
            .filter(|b| b.is_due(tick, rate))
            .map(|b| b.name)
            .collect()
    }

    #[test]
    fn block_plan_matches_the_old_logger() {
        // log.py build_tiers() and identity_block(), as tuples of
        // (label, unit, addr, count, fc, period_s, offset_s), with the fast
        // period left as a variable.
        type Row = (&'static str, u8, u16, u16, u8, Option<(u32, u32)>);
        let expected: [Row; 6] = [
            ("plant_live", 247, 30000, 124, 4, None),
            ("plant_energy", 247, 30200, 87, 4, None),
            ("inv_ac_dc", 1, 31000, 106, 4, None),
            ("inv_battery", 1, 30540, 84, 4, Some((60, 11))),
            ("inv_pv_energy", 1, 31509, 4, 4, Some((60, 41))),
            ("plant_config", 247, 40029, 40, 3, Some((300, 21))),
        ];
        let units = UnitIds::default();
        for (block, (name, unit, address, count, function, every)) in BLOCKS.iter().zip(expected) {
            assert_eq!(block.name, name);
            assert_eq!(units.get(block.unit), unit, "{name}");
            assert_eq!(block.address, address, "{name}");
            assert_eq!(block.count, count, "{name}");
            assert_eq!(block.function.code(), function, "{name}");
            let schedule = match every {
                None => Schedule::Fast,
                Some((period_s, offset_s)) => Schedule::Every { period_s, offset_s },
            };
            assert_eq!(block.schedule, schedule, "{name}");
        }
        let identity = BLOCKS[block::IDENTITY];
        assert_eq!(
            (units.get(identity.unit), identity.address, identity.count),
            (1, 30500, 40)
        );
        assert_eq!(identity.function, FunctionCode::ReadInputRegisters);
        assert_eq!(identity.schedule, Schedule::OnConnect);
        assert_eq!(BLOCKS.len(), 7);

        // The fingerprint, computed with log.py's plan_hash. 0.5Hz is what
        // the archive was captured at.
        let hash = |rate| {
            let spec = plan_spec(units, rate);
            sha1_smol::Sha1::from(spec).digest().to_string()[..8].to_owned()
        };
        assert_eq!(hash(SampleRate::HalfHz), "08c047b8");
        assert_eq!(hash(SampleRate::OneHz), "92297987");
        assert_eq!(
            plan_spec(units, SampleRate::HalfHz),
            "247:30000+124:fc4:2@0;247:30200+87:fc4:2@0;1:31000+106:fc4:2@0;\
             1:30540+84:fc4:60@11;1:31509+4:fc4:60@41;247:40029+40:fc3:300@21"
        );
    }

    #[test]
    fn at_1hz_every_tick_reads_the_three_fast_blocks_together() {
        for tick in 0..600 {
            let due = due(tick, SampleRate::OneHz);
            assert_eq!(
                due[..3],
                ["plant_live", "plant_energy", "inv_ac_dc"],
                "{tick}"
            );
        }
    }

    #[test]
    fn slow_blocks_land_on_their_offsets() {
        let rate = SampleRate::OneHz;
        assert_eq!(due(11, rate)[3..], ["inv_battery"]);
        assert_eq!(due(71, rate)[3..], ["inv_battery"]);
        assert_eq!(due(41, rate)[3..], ["inv_pv_energy"]);
        assert_eq!(due(21, rate)[3..], ["plant_config"]);
        assert_eq!(due(321, rate)[3..], ["plant_config"]);
        // 81 is 21 mod 60 but not mod 300.
        assert!(due(81, rate)[3..].is_empty());
        assert!(due(0, rate)[3..].is_empty());
    }

    #[test]
    fn no_tick_has_more_than_four_requests() {
        // 300s is the plan's whole cycle. Check two of them.
        for rate in [SampleRate::OneHz, SampleRate::HalfHz] {
            for tick in 0..600 {
                assert!(due(tick, rate).len() <= 4, "{rate:?} tick {tick}");
            }
        }
    }

    #[test]
    fn at_half_hz_the_fast_blocks_skip_odd_ticks_and_the_slow_blocks_have_them() {
        let rate = SampleRate::HalfHz;
        assert_eq!(due(0, rate), ["plant_live", "plant_energy", "inv_ac_dc"]);
        assert!(due(1, rate).is_empty());
        // The old logger's odd offsets put the slow blocks on ticks of their own.
        assert_eq!(due(11, rate), ["inv_battery"]);
        assert_eq!(due(41, rate), ["inv_pv_energy"]);
        assert_eq!(due(21, rate), ["plant_config"]);
    }
}
