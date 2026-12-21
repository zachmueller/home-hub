//! Commands sent to devices.
//!
//! Spec: *Topic layout* (the `ha/<device_id>/set` and `cmd/<device_id>/…`
//! rows), and *Commands* in the router note.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::id::DeviceId;
use crate::topic::{CommandPath, Topic};

/// A command for a device, as carried on `ha/<device_id>/set`.
///
/// On the wire it's an object with one key naming the command:
/// `{"ota": {"url": …, "sha256": …, "version": …}}`. OTA is the only command
/// in V1.
///
/// Parsing is strict, because a command makes a device act: an object with no
/// key, more than one key, an unknown key, or unknown fields inside is
/// rejected.
///
/// Spec: *Commands* in the router note.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Command {
    /// Update the device's firmware.
    Ota(OtaCommand),
}

impl Command {
    /// Parses a command payload.
    pub fn from_json(bytes: &[u8]) -> Result<Self, CommandError> {
        serde_json::from_slice(bytes).map_err(|e| CommandError(e.to_string()))
    }

    /// The JSON to publish.
    pub fn to_json(&self) -> String {
        // The enum holds only strings, so serialising can't fail.
        serde_json::to_string(self).expect("a Command always serialises")
    }

    /// The last level of the `cmd/<device_id>/…` topic this command is
    /// forwarded on, for example `ota`.
    pub fn name(&self) -> &'static str {
        match self {
            Self::Ota(_) => "ota",
        }
    }

    /// The topic this command is forwarded to the device on.
    pub fn topic(&self, device_id: DeviceId) -> Topic {
        Topic::Command {
            device_id,
            path: CommandPath::new(self.name()).expect("command names are valid paths"),
        }
    }
}

/// A command payload that couldn't be parsed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandError(String);

impl fmt::Display for CommandError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "bad command: {}", self.0)
    }
}

impl std::error::Error for CommandError {}

/// An over-the-air firmware update.
///
/// This type only checks the shape: that the three fields are present and the
/// hash is well-formed. Whether the URL points at the hub's firmware server is
/// checked by whoever acts on it (the router before forwarding, and the device
/// before downloading), because that needs the configured server address.
///
/// Spec: *Commands* in the router note.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OtaCommand {
    /// Where to download the image from.
    pub url: String,
    /// The image's SHA-256, which the device checks before switching to it.
    pub sha256: Sha256Hex,
    /// The firmware version the image contains.
    pub version: String,
}

/// Checks that an OTA image URL points at the hub's firmware server.
///
/// `base` is the firmware server's address and folder, ending with `/`: the
/// router's `FIRMWARE_BASE_URL`, or the narrower folder a device is configured
/// with. The URL must be that prefix followed by a plain relative path to a
/// `.bin` file: letters, digits, `.`, `_`, `-` and `/` only, with no empty,
/// `.` or `..` segments. So nothing that could change the host or climb out of
/// the folder gets through: no `@`, `?`, `#`, `%`, `\` or `:`.
///
/// The router checks before forwarding and the device checks again before
/// downloading, so both use this one function.
///
/// Spec: *Commands* in the router note, and *OTA firmware server* in the hub
/// note.
pub fn check_ota_url(url: &str, base: &str) -> Result<(), OtaUrlError> {
    let refuse = |why: String| Err(OtaUrlError(why));
    if !base.ends_with('/') {
        return refuse("the firmware base URL doesn't end with `/`".to_owned());
    }
    let Some(path) = url.strip_prefix(base) else {
        return refuse("the URL isn't on the hub's firmware server".to_owned());
    };
    if !path.ends_with(".bin") {
        return refuse("the URL doesn't name a .bin image".to_owned());
    }
    if let Some(bad) = path
        .chars()
        .find(|ch| !(ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-' | '/')))
    {
        return refuse(format!("the URL's path has {bad:?}, which isn't allowed"));
    }
    if path
        .split('/')
        .any(|segment| segment.is_empty() || segment == "." || segment == "..")
    {
        return refuse("the URL's path has an empty, `.` or `..` segment".to_owned());
    }
    Ok(())
}

/// Why [`check_ota_url`] refused a URL. `Display` gives the reason.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OtaUrlError(String);

impl fmt::Display for OtaUrlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for OtaUrlError {}

/// A SHA-256 digest as 64 hexadecimal digits.
///
/// Upper- and lowercase digits are both accepted, and the value is held in
/// lowercase, which is what `sha256sum` prints.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Sha256Hex(String);

impl Sha256Hex {
    /// Validates `value` and wraps it, lowercased.
    pub fn new(value: impl Into<String>) -> Result<Self, Sha256Error> {
        let mut value = value.into();
        if value.len() != 64 || !value.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(Sha256Error);
        }
        value.make_ascii_lowercase();
        Ok(Self(value))
    }

    /// The digest as 64 lowercase hex digits.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Sha256Hex {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for Sha256Hex {
    type Err = Sha256Error;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::new(s)
    }
}

impl TryFrom<String> for Sha256Hex {
    type Error = Sha256Error;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::new(value)
    }
}

impl From<Sha256Hex> for String {
    fn from(value: Sha256Hex) -> Self {
        value.0
    }
}

/// A string that isn't 64 hexadecimal digits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sha256Error;

impl fmt::Display for Sha256Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "a SHA-256 must be exactly 64 hexadecimal digits")
    }
}

impl std::error::Error for Sha256Error {}

#[cfg(test)]
mod tests {
    use super::*;

    // SHA-256 of the empty string.
    const DIGEST: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

    fn ota_json(sha256: &str) -> String {
        format!(
            r#"{{"ota":{{"url":"http://hub.example.invalid/firmware/sigen-esp32/1.2.3.bin","sha256":"{sha256}","version":"1.2.3"}}}}"#
        )
    }

    fn ota() -> Command {
        Command::Ota(OtaCommand {
            url: "http://hub.example.invalid/firmware/sigen-esp32/1.2.3.bin".to_owned(),
            sha256: Sha256Hex::new(DIGEST).unwrap(),
            version: "1.2.3".to_owned(),
        })
    }

    #[test]
    fn ota_round_trips_in_the_spec_shape() {
        let json = ota_json(DIGEST);
        assert_eq!(Command::from_json(json.as_bytes()).unwrap(), ota());
        assert_eq!(ota().to_json(), json);
    }

    #[test]
    fn ota_is_forwarded_on_the_ota_topic() {
        let device = DeviceId::new("sigen_inverter").unwrap();
        assert_eq!(ota().name(), "ota");
        assert_eq!(ota().topic(device).to_string(), "cmd/sigen_inverter/ota");
    }

    #[test]
    fn sha256_accepts_either_case_and_stores_lowercase() {
        let upper = DIGEST.to_ascii_uppercase();
        assert_eq!(Sha256Hex::new(upper).unwrap().as_str(), DIGEST);
        assert_eq!(DIGEST.parse::<Sha256Hex>().unwrap().to_string(), DIGEST);
    }

    #[test]
    fn sha256_rejects_anything_that_is_not_64_hex_digits() {
        let too_short = &DIGEST[..63];
        let too_long = format!("{DIGEST}0");
        let not_hex = format!("{}g", &DIGEST[..63]);
        let padded = format!(" {}", &DIGEST[..63]);
        let prefixed = format!("0x{}", &DIGEST[..62]);
        // 64 bytes, but not 64 ASCII digits.
        let multibyte = format!("{}é", &DIGEST[..62]);
        for bad in [
            "",
            too_short,
            too_long.as_str(),
            not_hex.as_str(),
            padded.as_str(),
            prefixed.as_str(),
            multibyte.as_str(),
        ] {
            assert_eq!(Sha256Hex::new(bad), Err(Sha256Error), "{bad:?}");
        }
    }

    #[test]
    fn a_command_with_a_bad_sha256_is_rejected() {
        let err = Command::from_json(ota_json("abc123").as_bytes()).unwrap_err();
        assert!(err.to_string().contains("64 hexadecimal digits"), "{err}");
    }

    const BASE: &str = "http://hub.example.invalid:8080/firmware/";

    #[test]
    fn accepts_images_on_the_firmware_server() {
        for path in [
            "sigen-esp32/0.3.1.bin",
            "sigen-esp32/1.0.0-rc.1.bin",
            "a.bin",
            "heat_pump/v2/0.1.0.bin",
        ] {
            let url = format!("{BASE}{path}");
            assert_eq!(check_ota_url(&url, BASE), Ok(()), "{url}");
        }
    }

    #[test]
    fn rejects_other_hosts() {
        for url in [
            "http://evil.example.invalid/firmware/sigen-esp32/0.3.1.bin",
            "http://hub.example.invalid:8081/firmware/sigen-esp32/0.3.1.bin",
            "https://hub.example.invalid:8080/firmware/sigen-esp32/0.3.1.bin",
            "http://hub.example.invalid:8080/other/sigen-esp32/0.3.1.bin",
            // The right text, but not at the start.
            "http://evil.example.invalid/?http://hub.example.invalid:8080/firmware/a.bin",
            "",
        ] {
            let err = check_ota_url(url, BASE).unwrap_err();
            assert_eq!(
                err.to_string(),
                "the URL isn't on the hub's firmware server"
            );
        }
    }

    #[test]
    fn rejects_paths_that_could_leave_the_firmware_folder_or_change_the_host() {
        for path in [
            "../secret.bin",
            "sigen-esp32/../../etc/passwd.bin",
            "./a.bin",
            "sigen-esp32//0.3.1.bin",
            "/a.bin",
            "%2e%2e/a.bin",
            "a.bin?x=1",
            "a.bin#frag",
            "x@evil.example.invalid/a.bin",
            "a\\b.bin",
            "a b.bin",
            "http://evil.example.invalid/a.bin",
            "é.bin",
        ] {
            let url = format!("{BASE}{path}");
            assert!(check_ota_url(&url, BASE).is_err(), "{url}");
        }
    }

    #[test]
    fn rejects_anything_that_is_not_a_bin_image() {
        for path in [
            "",
            "sigen-esp32/",
            "sigen-esp32/0.3.1.bin.sha256",
            "a.txt",
            "bin",
        ] {
            let url = format!("{BASE}{path}");
            assert!(check_ota_url(&url, BASE).is_err(), "{url}");
        }
    }

    #[test]
    fn a_base_without_a_trailing_slash_is_refused() {
        // Otherwise `…/firmware-evil/a.bin` would pass a prefix check.
        let base = "http://hub.example.invalid:8080/firmware";
        assert!(check_ota_url("http://hub.example.invalid:8080/firmware/a.bin", base).is_err());
    }

    #[test]
    fn a_device_folder_base_refuses_other_devices_images() {
        let base = "http://hub.example.invalid:8080/firmware/sigen-esp32/";
        assert!(check_ota_url(&format!("{base}0.3.1.bin"), base).is_ok());
        let other = "http://hub.example.invalid:8080/firmware/heat_pump/0.1.0.bin";
        assert!(check_ota_url(other, base).is_err());
    }

    #[test]
    fn rejects_commands_that_are_not_exactly_the_spec_shape() {
        let url = r#""url":"http://hub.example.invalid/firmware/a.bin""#;
        let sha = format!(r#""sha256":"{DIGEST}""#);
        let version = r#""version":"1.2.3""#;
        for bad in [
            String::new(),
            "not json".to_owned(),
            "{}".to_owned(),
            "[]".to_owned(),
            "\"ota\"".to_owned(),
            // An unknown command.
            format!(r#"{{"reboot":{{{url},{sha},{version}}}}}"#),
            // Two commands in one message.
            format!(r#"{{"ota":{{{url},{sha},{version}}},"reboot":{{}}}}"#),
            // A missing field.
            format!(r#"{{"ota":{{{sha},{version}}}}}"#),
            format!(r#"{{"ota":{{{url},{version}}}}}"#),
            format!(r#"{{"ota":{{{url},{sha}}}}}"#),
            // A field of the wrong type.
            format!(r#"{{"ota":{{{url},{sha},"version":123}}}}"#),
            // An unknown field.
            format!(r#"{{"ota":{{{url},{sha},{version},"force":true}}}}"#),
            // Not wrapped in the command name.
            format!(r#"{{{url},{sha},{version}}}"#),
        ] {
            assert!(Command::from_json(bad.as_bytes()).is_err(), "{bad}");
        }
    }
}
