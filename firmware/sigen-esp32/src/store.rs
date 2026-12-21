//! NVS: the configured Modbus host, the saved inverter serial and the sample
//! rate, in the `sigen` namespace of the `nvs` partition.
//!
//! | Key | Type | What |
//! |---|---|---|
//! | `modbus_host` | string | The inverter's address. Overrides the build's `SIGEN_MODBUS_HOST`. |
//! | `serial` | string | The inverter's serial, saved after the first identity read. Rediscovery only adopts a host reporting it. |
//! | `sample_period` | u8 | Seconds between samples: 1 (1Hz, the default) or 2 (0.5Hz). |
//!
//! The firmware only ever writes `serial`. The other two are set by hand
//! (README.md says how), as the old logger's `config.json` was: rediscovery
//! never changes the configured host (note: *Resilience*).

use esp_idf_svc::nvs::{EspDefaultNvsPartition, EspNvs, NvsDefault};
use sigen_core::io::Store;
use sigen_core::plan::SampleRate;

const NAMESPACE: &str = "sigen";
const MODBUS_HOST: &str = "modbus_host";
const SERIAL: &str = "serial";
const SAMPLE_PERIOD: &str = "sample_period";

/// The firmware's NVS namespace.
pub struct NvsStore {
    nvs: EspNvs<NvsDefault>,
}

impl NvsStore {
    /// Opens the namespace, creating it if it's new.
    pub fn open(partition: EspDefaultNvsPartition) -> anyhow::Result<Self> {
        Ok(Self {
            nvs: EspNvs::new(partition, NAMESPACE, true)?,
        })
    }

    fn get_string(&self, key: &str) -> Option<String> {
        let mut buf = [0u8; 128];
        match self.nvs.get_str(key, &mut buf) {
            Ok(value) => value.map(str::to_owned).filter(|v| !v.is_empty()),
            Err(error) => {
                log::error!("couldn't read `{key}` from NVS: {error}");
                None
            }
        }
    }

    /// The configured Modbus host, if one was set by hand.
    pub fn modbus_host(&self) -> Option<String> {
        self.get_string(MODBUS_HOST)
    }

    /// The configured sample rate, if one was set. Anything but 1 or 2 is
    /// logged and ignored.
    pub fn sample_rate(&self) -> Option<SampleRate> {
        match self.nvs.get_u8(SAMPLE_PERIOD) {
            Ok(None) => None,
            Ok(Some(1)) => Some(SampleRate::OneHz),
            Ok(Some(2)) => Some(SampleRate::HalfHz),
            Ok(Some(other)) => {
                log::error!("ignoring `{SAMPLE_PERIOD}` = {other} in NVS: it must be 1 or 2");
                None
            }
            Err(error) => {
                log::error!("couldn't read `{SAMPLE_PERIOD}` from NVS: {error}");
                None
            }
        }
    }
}

impl Store for NvsStore {
    fn saved_serial(&self) -> Option<String> {
        self.get_string(SERIAL)
    }

    fn save_serial(&mut self, serial: &str) -> Result<(), String> {
        self.nvs.set_str(SERIAL, serial).map_err(|e| e.to_string())
    }
}
