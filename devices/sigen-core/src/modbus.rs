//! A minimal, read-only Modbus TCP client.
//!
//! Note: *Firmware* ("a minimal read-only Modbus TCP client").

/// The only two Modbus functions this crate knows: both are reads, so
/// nothing can write to the inverter by construction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FunctionCode {
    /// FC3, for holding (`rw`) registers.
    ReadHoldingRegisters = 3,
    /// FC4, for input (`ro`) registers.
    ReadInputRegisters = 4,
}

impl FunctionCode {
    /// The function code byte.
    pub fn code(self) -> u8 {
        self as u8
    }
}
