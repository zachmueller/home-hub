//! The running image's OTA state, and the board's `System`.
//!
//! `ota_state` is read from `otadata` at boot. Installing updates comes
//! next: until then `start_ota` refuses every command.

use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex};

use esp_idf_svc::hal::reset::ResetReason;
use esp_idf_svc::ota::EspOta;
use sigen_core::io::{OtaState, System};
use telemetry_spec::OtaCommand;

use crate::sys;

/// OTA state, for the engine's `System`.
#[derive(Clone)]
pub struct Ota {
    /// Held so nothing else can start an update.
    _ota: Arc<Mutex<EspOta>>,
    state: Arc<AtomicU8>,
}

fn encode(state: OtaState) -> u8 {
    match state {
        OtaState::Ok => 0,
        OtaState::PendingVerify => 1,
        OtaState::RolledBack => 2,
    }
}

fn decode(raw: u8) -> OtaState {
    match raw {
        1 => OtaState::PendingVerify,
        2 => OtaState::RolledBack,
        _ => OtaState::Ok,
    }
}

impl Ota {
    /// Reads the running image's state from `otadata`.
    ///
    /// - **Pending verify**: the image is new since the last update and
    ///   hasn't marked itself valid.
    /// - **Rolled back**: it's valid, and the other slot holds an image the
    ///   bootloader reverted (or one that failed to verify). That lasts until
    ///   the next update overwrites the other slot, so `ota_state` says the
    ///   last update was rolled back.
    /// - **Ok** otherwise, including the image written over USB, which the
    ///   bootloader marks valid on its first boot.
    pub fn open() -> anyhow::Result<Self> {
        let ota = EspOta::new()?;
        let slots = sys::ota_slots();
        let state = if slots.pending_verify {
            OtaState::PendingVerify
        } else if slots.other_invalid {
            OtaState::RolledBack
        } else {
            OtaState::Ok
        };
        log::info!("running from {}: {}", slots.running, state.as_str());
        Ok(Self {
            _ota: Arc::new(Mutex::new(ota)),
            state: Arc::new(AtomicU8::new(encode(state))),
        })
    }

    /// The running image's state.
    pub fn state(&self) -> OtaState {
        decode(self.state.load(Ordering::SeqCst))
    }

    fn start(&self, _command: &OtaCommand) -> Result<(), String> {
        Err("this firmware can't install updates yet".to_owned())
    }
}

/// The board, for the engine.
pub struct EspSystem {
    ota: Ota,
}

impl EspSystem {
    /// Reports `ota`'s state and starts its updates.
    pub fn new(ota: Ota) -> Self {
        Self { ota }
    }
}

impl System for EspSystem {
    fn free_heap_bytes(&self) -> u64 {
        sys::free_heap_bytes()
    }

    /// ESP-IDF's reason in snake case: `power_on`, `software`, `panic`,
    /// `task_watchdog`, `brownout` and so on.
    fn reset_reason(&self) -> String {
        snake_case(&format!("{:?}", ResetReason::get()))
    }

    fn ota_state(&self) -> OtaState {
        self.ota.state()
    }

    fn start_ota(&mut self, command: &OtaCommand) -> Result<(), String> {
        self.ota.start(command)
    }
}

/// `PowerOn` → `power_on`, `TaskWatchdog` → `task_watchdog`, and an
/// acronym stays one word: `USBPeripheral` → `usb_peripheral`, `JTAG` →
/// `jtag`.
fn snake_case(name: &str) -> String {
    let chars: Vec<char> = name.chars().collect();
    let mut out = String::with_capacity(name.len() + 4);
    for (i, &c) in chars.iter().enumerate() {
        if c.is_ascii_uppercase() && i > 0 {
            let after_lower = chars[i - 1].is_ascii_lowercase();
            let ends_acronym = chars[i - 1].is_ascii_uppercase()
                && chars.get(i + 1).is_some_and(char::is_ascii_lowercase);
            if after_lower || ends_acronym {
                out.push('_');
            }
        }
        out.push(c.to_ascii_lowercase());
    }
    out
}
