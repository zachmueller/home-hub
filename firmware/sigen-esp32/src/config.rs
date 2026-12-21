//! The build-time config, and the settings read from NVS at boot.
//!
//! The broker's address, the hub's CA certificate and the firmware server's
//! folder are compiled in from the environment (`.env.example` says how).
//! None of them is secret, but they're this house's, and the repo is public,
//! so none is ever committed, and the firmware never logs them. A build
//! without them gets placeholders that can't connect to anything, which is
//! what CI and `make firmware-build` on a bare checkout produce.
//!
//! The device's credential, its client certificate and key, is not in the
//! image: it's in encrypted NVS, put there through the provisioning mailbox
//! (`src/provision.rs`, decision 58). So an image on the LAN gives away
//! nothing that logs in.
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
/// The broker's TLS port.
const MQTT_PORT: &str = build_env!("SIGEN_MQTT_PORT", "8883");
/// The hub's CA certificate (PEM, ending with a NUL), from
/// `SIGEN_MQTT_CA_FILE` by `build.rs`, or `CHANGE_ME` if that wasn't set.
const MQTT_CA: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/mqtt_ca.pem"));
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
    /// `mqtts://host:port`. The host is checked against the broker's
    /// certificate, so it must be in its SAN: the hub's reserved IP.
    pub mqtt_url: String,
    /// The CA the broker's certificate must chain to, PEM with a NUL.
    pub mqtt_ca: &'static [u8],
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
            mqtt_url: format!("mqtts://{MQTT_HOST}:{MQTT_PORT}"),
            mqtt_ca: MQTT_CA,
            firmware_folder_url: format!("{base}{slash}{DEVICE_FOLDER}"),
            modbus_host: MODBUS_HOST,
            sntp_server: SNTP_SERVER,
        }
    }

    /// The names of the values that are still placeholders, so the boot log
    /// can say this build can't work, without showing any value.
    pub fn placeholders() -> Vec<&'static str> {
        [
            ("SIGEN_MQTT_HOST", MQTT_HOST.as_bytes()),
            ("SIGEN_MQTT_CA_FILE", MQTT_CA),
            ("FIRMWARE_BASE_URL", FIRMWARE_BASE_URL.as_bytes()),
            ("SIGEN_MODBUS_HOST", MODBUS_HOST.as_bytes()),
        ]
        .into_iter()
        .filter(|(_, value)| value.windows(UNSET.len()).any(|w| w == UNSET.as_bytes()))
        .map(|(name, _)| name)
        .collect()
    }
}
