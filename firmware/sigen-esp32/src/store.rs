//! NVS: the device's credential, the configured Modbus host, the saved
//! inverter serial and the sample rate, in the `sigen` namespace of the
//! `nvs` partition. The partition is encrypted with keys derived from an
//! HMAC key in eFuse key block 5 (`sdkconfig.defaults`, decision 58), so a
//! raw read of the flash shows none of it.
//!
//! | Key | Type | What |
//! |---|---|---|
//! | `tls_cert` | blob | The device's client certificate (PEM): its MQTT login. |
//! | `tls_key` | blob | Its private key (PEM). |
//! | `modbus_host` | string | The inverter's address. Overrides the build's `SIGEN_MODBUS_HOST`. |
//! | `serial` | string | The inverter's serial, saved after the first identity read. Rediscovery only adopts a host reporting it. |
//! | `sample_period` | u8 | Seconds between samples: 1 (1Hz, the default) or 2 (0.5Hz). |
//!
//! The firmware writes `serial` itself. The rest arrive in a provisioning
//! record through the flash mailbox (`src/provision.rs`), as the old
//! logger's `config.json` was set by hand: rediscovery never changes the
//! configured host (note: *Resilience*).

use device_provision::{Key, Record};
use esp_idf_svc::nvs::{EspDefaultNvsPartition, EspNvs, NvsDefault};
use sigen_core::io::Store;
use sigen_core::plan::SampleRate;

const NAMESPACE: &str = "sigen";
const SERIAL: &str = "serial";

/// The device's client certificate and key, each PEM with a NUL on the end,
/// as mbedTLS wants them.
pub struct Credential {
    /// The certificate.
    pub cert: Vec<u8>,
    /// The key.
    pub key: Vec<u8>,
}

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

    fn get_blob(&self, key: &str) -> Option<Vec<u8>> {
        let len = match self.nvs.blob_len(key) {
            Ok(Some(len)) => len,
            Ok(None) => return None,
            Err(error) => {
                log::error!("couldn't read `{key}` from NVS: {error}");
                return None;
            }
        };
        let mut buf = vec![0u8; len];
        match self.nvs.get_blob(key, &mut buf) {
            Ok(Some(value)) => Some(value.to_vec()),
            Ok(None) => None,
            Err(error) => {
                log::error!("couldn't read `{key}` from NVS: {error}");
                None
            }
        }
    }

    /// The device's credential, if it has been provisioned. Never logged.
    pub fn credential(&self) -> Option<Credential> {
        let with_nul = |mut pem: Vec<u8>| {
            pem.push(0);
            pem
        };
        match (
            self.get_blob(Key::TlsCert.name()),
            self.get_blob(Key::TlsKey.name()),
        ) {
            (Some(cert), Some(key)) => Some(Credential {
                cert: with_nul(cert),
                key: with_nul(key),
            }),
            (None, None) => None,
            _ => {
                log::error!("NVS has half a credential: provision the board again");
                None
            }
        }
    }

    /// Writes every value a provisioning record sets, and reads each one
    /// back. Returns an error naming the first that fails, never its value.
    pub fn apply(&mut self, record: &Record) -> Result<(), String> {
        for key in record.keys() {
            let value = record.get(key).unwrap_or_default();
            let name = key.name();
            let written = match key {
                Key::TlsCert | Key::TlsKey => self
                    .nvs
                    .set_blob(name, value)
                    .map(|()| self.get_blob(name).as_deref() == Some(value)),
                Key::ModbusHost => {
                    let host = std::str::from_utf8(value).map_err(|_| format!("`{name}` isn't text"))?;
                    self.nvs
                        .set_str(name, host)
                        .map(|()| self.get_string(name).as_deref() == Some(host))
                }
                Key::SamplePeriod => {
                    let period = match value {
                        b"1" => 1,
                        b"2" => 2,
                        _ => return Err(format!("`{name}` isn't 1 or 2")),
                    };
                    self.nvs
                        .set_u8(name, period)
                        .map(|()| matches!(self.nvs.get_u8(name), Ok(Some(p)) if p == period))
                }
            };
            match written {
                Ok(true) => {}
                Ok(false) => return Err(format!("`{name}` read back differently")),
                Err(error) => return Err(format!("couldn't write `{name}`: {error}")),
            }
        }
        Ok(())
    }

    /// The configured Modbus host, if one was provisioned.
    pub fn modbus_host(&self) -> Option<String> {
        self.get_string(Key::ModbusHost.name())
    }

    /// The configured sample rate, if one was set. Anything but 1 or 2 is
    /// logged and ignored.
    pub fn sample_rate(&self) -> Option<SampleRate> {
        const SAMPLE_PERIOD: &str = "sample_period";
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
