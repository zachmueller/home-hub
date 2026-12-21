//! The rate limit on the dead-letter table.
//!
//! Spec: router note, *Rejected messages*.
//!
//! At most 10 rejected messages per device per minute are stored, so a broken
//! device publishing junk at 1Hz can't flood the table. The rest are only
//! counted.

use std::collections::HashMap;

/// How many rejected messages per device are stored in one minute.
pub const STORED_PER_MINUTE: u32 = 10;

const MINUTE_MS: i64 = 60_000;

/// Decides which rejected messages are stored.
#[derive(Debug, Default)]
pub struct RateLimiter {
    /// Per device: the minute being counted, and how many were stored in it.
    windows: HashMap<String, (i64, u32)>,
}

impl RateLimiter {
    /// Whether to store a rejected message from `device` arriving at
    /// `now_ms`. Messages whose topic gave no device share one allowance.
    pub fn allow(&mut self, device: Option<&str>, now_ms: i64) -> bool {
        let minute = now_ms.div_euclid(MINUTE_MS);
        // Devices come and go, so don't keep their counters for ever.
        if self.windows.len() > 1_000 {
            self.windows.retain(|_, (counted, _)| *counted == minute);
        }
        let window = self
            .windows
            .entry(device.unwrap_or("").to_owned())
            .or_insert((minute, 0));
        if window.0 != minute {
            *window = (minute, 0);
        }
        if window.1 < STORED_PER_MINUTE {
            window.1 += 1;
            true
        } else {
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ten_a_minute_per_device() {
        let mut limiter = RateLimiter::default();
        let allowed = (0..25)
            .filter(|i| limiter.allow(Some("sigen_inverter"), 1_000 * i))
            .count();
        assert_eq!(allowed, 10);
    }

    #[test]
    fn the_allowance_comes_back_the_next_minute() {
        let mut limiter = RateLimiter::default();
        for _ in 0..20 {
            limiter.allow(Some("sigen_inverter"), 59_000);
        }
        assert!(!limiter.allow(Some("sigen_inverter"), 59_999));
        assert!(limiter.allow(Some("sigen_inverter"), 60_000));
    }

    #[test]
    fn each_device_has_its_own_allowance() {
        let mut limiter = RateLimiter::default();
        for _ in 0..20 {
            limiter.allow(Some("sigen_inverter"), 0);
        }
        assert!(limiter.allow(Some("hp_living_room"), 0));
        // So do messages whose topic couldn't be parsed.
        let unparsed = (0..20).filter(|_| limiter.allow(None, 0)).count();
        assert_eq!(unparsed, 10);
    }

    #[test]
    fn old_counters_are_forgotten() {
        let mut limiter = RateLimiter::default();
        for i in 0..2_000 {
            limiter.allow(Some(&format!("device_{i}")), 0);
        }
        limiter.allow(Some("sigen_inverter"), 10 * MINUTE_MS);
        assert!(limiter.windows.len() < 1_000);
    }
}
