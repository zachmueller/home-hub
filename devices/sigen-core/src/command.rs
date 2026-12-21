//! Commands from the router, on `cmd/sigen_inverter/…`.
//!
//! OTA is the only one. A command is acted on only if it isn't retained
//! (a stray retained command mustn't replay on every reconnect), parses as
//! the spec's wrapped `{"ota": {…}}`, arrived on the topic named after it,
//! and points at the firmware server's folder for this device. The router
//! checks the same before forwarding, and the device doesn't take its word
//! for it.
//!
//! Note: *Firmware* ("OTA: triggered by a command"); spec: *Topic layout*.

use std::str::FromStr;

use telemetry_spec::{Command, OtaCommand, Topic, check_ota_url};

/// What [`check`] made of a message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// Not a command topic for this device.
    NotForThisDevice,
    /// An empty payload: how a retained message is cleared. Nothing to do.
    Empty,
    /// Refused, with the reason.
    Rejected(String),
    /// Passed every check.
    Ota(OtaCommand),
}

/// Checks a message that arrived on the device's command subscription.
/// `firmware_base_url` is this device's folder on the firmware server,
/// ending with `/`.
pub fn check(
    device_id: &str,
    topic: &str,
    payload: &[u8],
    retained: bool,
    firmware_base_url: &str,
) -> Verdict {
    let path = match Topic::from_str(topic) {
        Ok(Topic::Command {
            device_id: to,
            path,
        }) if to.as_str() == device_id => path,
        _ => return Verdict::NotForThisDevice,
    };
    if payload.is_empty() {
        return Verdict::Empty;
    }
    if retained {
        return Verdict::Rejected("the command was retained".to_owned());
    }
    let command = match Command::from_json(payload) {
        Ok(command) => command,
        Err(error) => return Verdict::Rejected(error.to_string()),
    };
    if command.name() != path.as_str() {
        return Verdict::Rejected(format!(
            "a `{}` command on the `{path}` topic",
            command.name()
        ));
    }
    let Command::Ota(ota) = command;
    match check_ota_url(&ota.url, firmware_base_url) {
        Ok(()) => Verdict::Ota(ota),
        Err(error) => Verdict::Rejected(error.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: &str = "http://hub.example.invalid:8080/firmware/sigen-esp32/";
    const DIGEST: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

    fn ota(url: &str) -> Vec<u8> {
        format!(r#"{{"ota":{{"url":"{url}","sha256":"{DIGEST}","version":"0.2.0"}}}}"#).into_bytes()
    }

    fn run(topic: &str, payload: &[u8], retained: bool) -> Verdict {
        check("sigen_inverter", topic, payload, retained, BASE)
    }

    #[test]
    fn accepts_an_ota_for_this_devices_folder() {
        let url = format!("{BASE}0.2.0.bin");
        match run("cmd/sigen_inverter/ota", &ota(&url), false) {
            Verdict::Ota(command) => {
                assert_eq!(command.url, url);
                assert_eq!(command.version, "0.2.0");
                assert_eq!(command.sha256.as_str(), DIGEST);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn drops_a_retained_command() {
        let url = format!("{BASE}0.2.0.bin");
        assert_eq!(
            run("cmd/sigen_inverter/ota", &ota(&url), true),
            Verdict::Rejected("the command was retained".to_owned())
        );
    }

    #[test]
    fn refuses_urls_off_the_firmware_server() {
        for url in [
            "http://evil.example.invalid/firmware/sigen-esp32/0.2.0.bin",
            "http://hub.example.invalid:8080/firmware/heat_pump/0.2.0.bin",
            "http://hub.example.invalid:8080/firmware/sigen-esp32/../x.bin",
        ] {
            assert!(
                matches!(
                    run("cmd/sigen_inverter/ota", &ota(url), false),
                    Verdict::Rejected(_)
                ),
                "{url}"
            );
        }
    }

    #[test]
    fn refuses_anything_but_the_spec_shape() {
        let url = format!("{BASE}0.2.0.bin");
        let unwrapped = format!(r#"{{"url":"{url}","sha256":"{DIGEST}","version":"0.2.0"}}"#);
        for payload in [b"not json".to_vec(), b"{}".to_vec(), unwrapped.into_bytes()] {
            assert!(matches!(
                run("cmd/sigen_inverter/ota", &payload, false),
                Verdict::Rejected(_)
            ));
        }
        // The right command on the wrong topic.
        assert!(matches!(
            run("cmd/sigen_inverter/reboot", &ota(&url), false),
            Verdict::Rejected(_)
        ));
    }

    #[test]
    fn ignores_other_topics_and_empty_payloads() {
        let url = format!("{BASE}0.2.0.bin");
        assert_eq!(
            run("cmd/hp_living_room/ota", &ota(&url), false),
            Verdict::NotForThisDevice
        );
        assert_eq!(
            run("telemetry/sigen_inverter/state", b"{}", false),
            Verdict::NotForThisDevice
        );
        assert_eq!(run("cmd/sigen_inverter/ota", b"", true), Verdict::Empty);
    }
}
