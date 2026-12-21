//! The build-time config, and the settings read from NVS at boot.
//!
//! The broker's address, the firmware server's folder and this device's MQTT
//! password are compiled in from the environment (`.env.example` says how,
//! with `op run` for the password). The repo is public, so none of them is
//! ever committed, and the firmware never logs them. A build without them
//! gets placeholders that can't connect to anything, which is what CI and
//! `make firmware-build` on a bare checkout produce.
//!
//! The inverter's address is a build-time default too, and NVS overrides it
//! (`src/store.rs`), as does the sample rate.

/// A value from the build environment, or `placeholder` if it wasn't set.
macro_rules! build_env {
    ($name:literal, $placeholder:literal) => {
        match option_env!($name) {
            Some(value) => value,
            None => $placeholder,
        }
    };
}

/// The value every placeholder is recognised by, as in `.env.example`.
const UNSET: &str = "CHANGE_ME";

/// The broker's host: the hub.
const MQTT_HOST: &str = build_env!("SIGEN_MQTT_HOST", "CHANGE_ME");
/// The broker's port.
const MQTT_PORT: &str = build_env!("SIGEN_MQTT_PORT", "1883");
/// This device's MQTT password (`op://Smart Home Hub/mqtt-sigen_inverter/password`).
const MQTT_PASSWORD: &str = build_env!("SIGEN_MQTT_PASSWORD", "CHANGE_ME");
/// The firmware server's base, ending with `/firmware/`: the router's
/// `FIRMWARE_BASE_URL`.
const FIRMWARE_BASE_URL: &str = build_env!("FIRMWARE_BASE_URL", "http://CHANGE_ME/firmware/");
/// The inverter's address, unless NVS has one.
const MODBUS_HOST: &str = build_env!("SIGEN_MODBUS_HOST", "CHANGE_ME");
/// The SNTP server.
const SNTP_SERVER: &str = build_env!("SIGEN_SNTP_SERVER", "pool.ntp.org");

/// This device's folder under the firmware server's base: its device type,
/// which is the crate's name (hub note: `firmware/<device_type>/`).
const DEVICE_FOLDER: &str = concat!(env!("CARGO_PKG_NAME"), "/");

/// The running firmware's version, published as `firmware_version`. It's
/// also the version in the image's header, which an OTA update checks.
pub const FIRMWARE_VERSION: &str = env!("CARGO_PKG_VERSION");

/// The build-time config.
pub struct Build {
    /// `mqtt://host:port`.
    pub mqtt_url: String,
    /// The password.
    pub mqtt_password: &'static str,
    /// This device's folder on the firmware server, ending with `/`. The
    /// router checks commands against the base, and the device against this
    /// narrower folder (decision 30).
    pub firmware_folder_url: String,
    /// The inverter's address if NVS hasn't one.
    pub modbus_host: &'static str,
    /// The SNTP server.
    pub sntp_server: &'static str,
}

impl Build {
    /// The values compiled in.
    pub fn get() -> Self {
        let base = FIRMWARE_BASE_URL;
        let slash = if base.ends_with('/') { "" } else { "/" };
        Self {
            mqtt_url: format!("mqtt://{MQTT_HOST}:{MQTT_PORT}"),
            mqtt_password: MQTT_PASSWORD,
            firmware_folder_url: format!("{base}{slash}{DEVICE_FOLDER}"),
            modbus_host: MODBUS_HOST,
            sntp_server: SNTP_SERVER,
        }
    }

    /// The names of the values that are still placeholders, so the boot log
    /// can say this build can't work, without showing any value.
    pub fn placeholders() -> Vec<&'static str> {
        [
            ("SIGEN_MQTT_HOST", MQTT_HOST),
            ("SIGEN_MQTT_PASSWORD", MQTT_PASSWORD),
            ("FIRMWARE_BASE_URL", FIRMWARE_BASE_URL),
            ("SIGEN_MODBUS_HOST", MODBUS_HOST),
        ]
        .into_iter()
        .filter(|(_, value)| value.contains(UNSET))
        .map(|(name, _)| name)
        .collect()
    }
}
