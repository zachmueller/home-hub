//! When a new firmware image has proved itself, so the firmware can mark it
//! valid and the bootloader stops offering to roll it back.
//!
//! After an OTA update the new image boots "pending verify". The note says
//! it marks itself valid only after Modbus reads succeed, MQTT connects and
//! about 5 minutes of telemetry has been published. [`ImageCheck`] turns
//! that into a rule over [`Engine::status`](crate::engine::Engine::status),
//! checked on every pass of the main loop:
//!
//! - **Healthy, right now,** means polling has started, MQTT is connected,
//!   data arrived from the inverter in the last [`Rule::fresh_ms`], and a
//!   message was published live in the last [`Rule::fresh_ms`]. Data
//!   matters as well as messages, because the published count includes
//!   messages with only the firmware's own values (decision 36).
//! - **Valid** once it has been healthy without a break for
//!   [`Rule::healthy_for_ms`] (5 minutes). Any unhealthy check starts the
//!   5 minutes again.
//! - **Roll back** if it still isn't valid [`Rule::give_up_after_ms`] after
//!   boot. The bootloader only reverts an image on the next reset, so an
//!   image that runs but never gets healthy (one that can't reach the
//!   broker, say) would otherwise stay, with no way to send it another
//!   update. Decision 56 in `docs/decisions.md` has the trade-off.
//!
//! Note: *Firmware* ("Rollback").

use crate::engine::Status;

/// The rule's timings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rule {
    /// How long it must stay healthy without a break.
    pub healthy_for_ms: u64,
    /// How recent the last data and the last publish must be.
    pub fresh_ms: u64,
    /// How long after boot to give up and roll back. `None` never does.
    pub give_up_after_ms: Option<u64>,
}

impl Default for Rule {
    /// 5 minutes healthy, data and publishes no more than 10s old, and give
    /// up after 30 minutes.
    fn default() -> Self {
        Self {
            healthy_for_ms: 5 * 60_000,
            fresh_ms: 10_000,
            give_up_after_ms: Some(30 * 60_000),
        }
    }
}

/// What to do with the running image.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// Not proved yet: check again later.
    Wait,
    /// Proved: mark it valid. Every later check says the same.
    MarkValid,
    /// Out of time: mark it invalid and reboot into the previous image.
    RollBack,
}

/// Watches the engine's status after an update. See the module docs.
#[derive(Clone, Debug)]
pub struct ImageCheck {
    rule: Rule,
    healthy_since_ms: Option<u64>,
    last_published: u64,
    last_publish_ms: Option<u64>,
    valid: bool,
}

impl ImageCheck {
    /// Starts watching, with the monotonic clock counting from boot.
    pub fn new(rule: Rule) -> Self {
        Self {
            rule,
            healthy_since_ms: None,
            last_published: 0,
            last_publish_ms: None,
            valid: false,
        }
    }

    /// Checks the status at `now_ms` on the monotonic clock.
    pub fn check(&mut self, now_ms: u64, status: &Status) -> Verdict {
        if self.valid {
            return Verdict::MarkValid;
        }
        if status.published > self.last_published {
            self.last_published = status.published;
            self.last_publish_ms = Some(now_ms);
        }
        let fresh =
            |t: Option<u64>| t.is_some_and(|t| now_ms.saturating_sub(t) <= self.rule.fresh_ms);
        let healthy = status.polling
            && status.mqtt_connected
            && fresh(status.last_data_ms)
            && fresh(self.last_publish_ms);
        if !healthy {
            if self.healthy_since_ms.take().is_some() {
                log::info!("the new image's 5 healthy minutes start again");
            }
            let out_of_time = self
                .rule
                .give_up_after_ms
                .is_some_and(|limit| now_ms >= limit);
            return if out_of_time {
                Verdict::RollBack
            } else {
                Verdict::Wait
            };
        }
        let since = *self.healthy_since_ms.get_or_insert(now_ms);
        if now_ms - since >= self.rule.healthy_for_ms {
            self.valid = true;
            return Verdict::MarkValid;
        }
        Verdict::Wait
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECOND: u64 = 1000;
    const MINUTE: u64 = 60 * SECOND;

    /// A firmware that's working: polling, connected, and each second's
    /// data published.
    fn working(now_ms: u64, published: u64) -> Status {
        Status {
            polling: true,
            last_data_ms: Some(now_ms),
            degraded: false,
            mqtt_connected: true,
            published,
            buffered: 0,
        }
    }

    /// Runs `check` once a second from `from` to `to` (exclusive), with
    /// `status` deciding each second's status, and returns the verdicts.
    fn run(
        check: &mut ImageCheck,
        from: u64,
        to: u64,
        published: &mut u64,
        status: impl Fn(u64, u64) -> Status,
    ) -> Vec<(u64, Verdict)> {
        let mut verdicts = Vec::new();
        let mut now = from;
        while now < to {
            let s = status(now, *published);
            *published = s.published;
            verdicts.push((now, check.check(now, &s)));
            now += SECOND;
        }
        verdicts
    }

    fn first_valid(verdicts: &[(u64, Verdict)]) -> Option<u64> {
        verdicts
            .iter()
            .find(|(_, v)| *v == Verdict::MarkValid)
            .map(|(t, _)| *t)
    }

    #[test]
    fn valid_after_five_healthy_minutes() {
        let mut check = ImageCheck::new(Rule::default());
        let mut published = 0;
        let verdicts = run(
            &mut check,
            20 * SECOND,
            10 * MINUTE,
            &mut published,
            |now, p| working(now, p + 1),
        );
        // Healthy from 20s, so valid at 5:20, and from then on.
        assert_eq!(first_valid(&verdicts), Some(20 * SECOND + 5 * MINUTE));
        assert!(
            verdicts
                .iter()
                .filter(|(t, _)| *t >= 20 * SECOND + 5 * MINUTE)
                .all(|(_, v)| *v == Verdict::MarkValid)
        );
    }

    #[test]
    fn messages_without_inverter_data_dont_count() {
        // Health readings keep going out, but the inverter isn't answering.
        let mut check = ImageCheck::new(Rule::default());
        let mut published = 0;
        let verdicts = run(&mut check, 0, 20 * MINUTE, &mut published, |now, p| {
            Status {
                last_data_ms: Some(5 * SECOND),
                ..working(now, p + 1)
            }
        });
        assert_eq!(first_valid(&verdicts), None);
    }

    #[test]
    fn data_that_isnt_published_doesnt_count() {
        // Connected as far as the engine knows, but every publish fails, so
        // everything goes into the ring buffer.
        let mut check = ImageCheck::new(Rule::default());
        let mut published = 0;
        let verdicts = run(&mut check, 0, 20 * MINUTE, &mut published, |now, _| {
            Status {
                buffered: (now / SECOND) as usize,
                ..working(now, 0)
            }
        });
        assert_eq!(first_valid(&verdicts), None);
    }

    #[test]
    fn a_broker_outage_starts_the_five_minutes_again() {
        let mut check = ImageCheck::new(Rule::default());
        let mut published = 0;
        let up = |now, p| working(now, p + 1);
        let down = |now, p| Status {
            mqtt_connected: false,
            ..working(now, p)
        };
        let before = run(&mut check, 0, 4 * MINUTE, &mut published, up);
        assert_eq!(first_valid(&before), None);
        run(
            &mut check,
            4 * MINUTE,
            4 * MINUTE + 30 * SECOND,
            &mut published,
            down,
        );
        let after = run(
            &mut check,
            4 * MINUTE + 30 * SECOND,
            15 * MINUTE,
            &mut published,
            up,
        );
        assert_eq!(first_valid(&after), Some(9 * MINUTE + 30 * SECOND));
    }

    #[test]
    fn degraded_mode_starts_the_five_minutes_again() {
        // Degraded mode starts 5s after the last data; 10s without data is
        // already unhealthy.
        let mut check = ImageCheck::new(Rule::default());
        let mut published = 0;
        let verdicts = run(&mut check, 0, 15 * MINUTE, &mut published, |now, p| {
            let gap = (3 * MINUTE..3 * MINUTE + 20 * SECOND).contains(&now);
            Status {
                last_data_ms: Some(if gap { 3 * MINUTE } else { now }),
                ..working(now, p + 1)
            }
        });
        // Unhealthy from 3:11 (more than 10s since 3:00) to 3:19, healthy
        // again at 3:20.
        assert_eq!(first_valid(&verdicts), Some(8 * MINUTE + 20 * SECOND));
    }

    #[test]
    fn a_slower_sample_rate_still_counts() {
        // At 0.5Hz a message goes out every other second.
        let mut check = ImageCheck::new(Rule::default());
        let mut published = 0;
        let verdicts = run(&mut check, 0, 10 * MINUTE, &mut published, |now, p| {
            let tick = (now / SECOND).is_multiple_of(2);
            Status {
                last_data_ms: Some(now - now % (2 * SECOND)),
                ..working(now, p + u64::from(tick))
            }
        });
        assert_eq!(first_valid(&verdicts), Some(5 * MINUTE));
    }

    #[test]
    fn before_sntp_nothing_is_healthy() {
        let mut check = ImageCheck::new(Rule::default());
        let status = Status {
            polling: false,
            last_data_ms: None,
            ..working(0, 0)
        };
        assert_eq!(check.check(MINUTE, &status), Verdict::Wait);
    }

    #[test]
    fn rolls_back_when_it_never_gets_healthy() {
        let mut check = ImageCheck::new(Rule::default());
        let mut published = 0;
        let never = |now, p| Status {
            mqtt_connected: false,
            ..working(now, p)
        };
        let verdicts = run(&mut check, 0, 31 * MINUTE, &mut published, never);
        let first_rollback = verdicts
            .iter()
            .find(|(_, v)| *v == Verdict::RollBack)
            .map(|(t, _)| *t);
        assert_eq!(first_rollback, Some(30 * MINUTE));
    }

    #[test]
    fn healthy_at_the_deadline_keeps_going() {
        // A streak that started before the deadline isn't cut short by it.
        let mut check = ImageCheck::new(Rule::default());
        let mut published = 0;
        run(&mut check, 0, 27 * MINUTE, &mut published, |now, p| {
            Status {
                mqtt_connected: false,
                ..working(now, p)
            }
        });
        let verdicts = run(
            &mut check,
            27 * MINUTE,
            35 * MINUTE,
            &mut published,
            |now, p| working(now, p + 1),
        );
        assert!(verdicts.iter().all(|(_, v)| *v != Verdict::RollBack));
        assert_eq!(first_valid(&verdicts), Some(32 * MINUTE));
    }

    #[test]
    fn never_gives_up_without_a_deadline() {
        let rule = Rule {
            give_up_after_ms: None,
            ..Rule::default()
        };
        let mut check = ImageCheck::new(rule);
        let status = Status {
            mqtt_connected: false,
            ..working(0, 0)
        };
        assert_eq!(check.check(24 * 60 * MINUTE, &status), Verdict::Wait);
    }
}
