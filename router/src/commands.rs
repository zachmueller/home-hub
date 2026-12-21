//! Command checks.
//!
//! Spec: router note, *Commands*; hub note, *OTA firmware server*.

use std::collections::VecDeque;

/// How long the router remembers a command it forwarded, while waiting to
/// see it come back on its own `cmd/#` subscription.
const FORWARD_MEMORY_MS: i64 = 60_000;

/// Checks that an OTA image URL points at the hub's firmware server.
///
/// `base` is `FIRMWARE_BASE_URL`, which ends with `/`. The URL must be that
/// prefix followed by a plain relative path to a `.bin` file: letters,
/// digits, `.`, `_`, `-` and `/` only, with no empty, `.` or `..` segments.
/// So nothing that could change the host or climb out of the firmware
/// folder gets through: no `@`, `?`, `#`, `%`, `\` or `:`.
pub fn check_ota_url(url: &str, base: &str) -> Result<(), String> {
    if !base.ends_with('/') {
        return Err("the firmware base URL doesn't end with `/`".to_owned());
    }
    let Some(path) = url.strip_prefix(base) else {
        return Err("the URL isn't on the hub's firmware server".to_owned());
    };
    if !path.ends_with(".bin") {
        return Err("the URL doesn't name a .bin image".to_owned());
    }
    if let Some(bad) = path
        .chars()
        .find(|ch| !(ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-' | '/')))
    {
        return Err(format!("the URL's path has {bad:?}, which isn't allowed"));
    }
    if path
        .split('/')
        .any(|segment| segment.is_empty() || segment == "." || segment == "..")
    {
        return Err("the URL's path has an empty, `.` or `..` segment".to_owned());
    }
    Ok(())
}

/// Commands the router has just forwarded.
///
/// The router subscribes to `cmd/#` to log what direct devices are sent, so
/// it also receives its own forwards for guarded devices. Those are already
/// logged as `forwarded`, and this is how they're told apart from a command
/// someone else put on a guarded device's topic.
#[derive(Debug, Default)]
pub struct ForwardedCommands {
    recent: VecDeque<(String, Vec<u8>, i64)>,
}

impl ForwardedCommands {
    /// Notes a command the router is forwarding now.
    pub fn remember(&mut self, topic: &str, payload: &[u8], now_ms: i64) {
        self.forget_old(now_ms);
        self.recent
            .push_back((topic.to_owned(), payload.to_vec(), now_ms));
    }

    /// Whether a command seen on `cmd/#` is one the router forwarded. Each
    /// forward matches once.
    pub fn take(&mut self, topic: &str, payload: &[u8], now_ms: i64) -> bool {
        self.forget_old(now_ms);
        let found = self
            .recent
            .iter()
            .position(|(t, p, _)| t == topic && p == payload);
        match found {
            Some(index) => {
                self.recent.remove(index);
                true
            }
            None => false,
        }
    }

    fn forget_old(&mut self, now_ms: i64) {
        while let Some((_, _, at)) = self.recent.front()
            && now_ms - at > FORWARD_MEMORY_MS
        {
            self.recent.pop_front();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
            assert!(check_ota_url(url, BASE).is_err(), "{url}");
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
    fn a_forwarded_command_is_recognised_once() {
        let mut forwarded = ForwardedCommands::default();
        forwarded.remember("cmd/sigen_inverter/ota", b"{}", 1_000);

        assert!(!forwarded.take("cmd/sigen_inverter/ota", b"other", 1_100));
        assert!(!forwarded.take("cmd/hp_living_room/ota", b"{}", 1_100));
        assert!(forwarded.take("cmd/sigen_inverter/ota", b"{}", 1_100));
        // A second copy wasn't forwarded by the router.
        assert!(!forwarded.take("cmd/sigen_inverter/ota", b"{}", 1_200));
    }

    #[test]
    fn a_forward_is_forgotten_after_a_minute() {
        let mut forwarded = ForwardedCommands::default();
        forwarded.remember("cmd/sigen_inverter/ota", b"{}", 1_000);
        assert!(!forwarded.take("cmd/sigen_inverter/ota", b"{}", 62_000));
    }
}
