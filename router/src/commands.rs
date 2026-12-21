//! Command bookkeeping. The OTA URL check itself is
//! [`telemetry_spec::check_ota_url`], which the devices share.
//!
//! Spec: router note, *Commands*.

use std::collections::VecDeque;

/// How long the router remembers a command it forwarded, while waiting to
/// see it come back on its own `cmd/#` subscription.
const FORWARD_MEMORY_MS: i64 = 60_000;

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
