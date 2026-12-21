//! The Modbus connection's state machines: reconnect backoff, degraded
//! mode, rediscovery and the hourly recycle.
//!
//! - **Reconnect backoff.** A dropped connection is reopened at once. Each
//!   failed connect then doubles the wait before the next, from 1s to 30s,
//!   counted from when the attempt started. In degraded mode the probe
//!   schedule limits the attempts instead, so a probe is never refused by
//!   the backoff.
//! - **Degraded mode** (old `log.py`, FINDINGS 6). After 5s with no data,
//!   only one block is read, on every 30th tick, instead of every block on
//!   every tick. That stops a dead host turning into a tight retry loop at a
//!   full socket timeout per attempt. The first data ends it.
//! - **Rediscovery** (FINDINGS 43). After 120s with no data, at most every
//!   10 minutes and only on a probe tick, sweep the /24 for port 502 and
//!   adopt the fastest host whose serial matches the saved one. No saved
//!   serial means no adoption. The adopted address lasts until reboot.
//! - **The hourly recycle** (old `recycle_s`). The connection is closed
//!   once it's an hour old, so the reconnect path runs during normal
//!   operation. Only an open connection is recycled (FINDINGS 42).
//!
//! The health counters separate the reconnects nothing asked for from the
//! ones a recycle or a rediscovery caused.
//!
//! Note: *Resilience*.

use crate::io::{Clock, Scanner};
use crate::modbus::{Client, Endpoint, ReadError, ReadRequest, Transport};
use crate::plan::UnitIds;
use crate::rediscover;

/// The resilience timings. The defaults are the note's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Timings {
    /// The socket timeout, for connects, reads and writes.
    pub socket_timeout_ms: u32,
    /// How long with no data before degraded mode.
    pub degrade_after_ms: u64,
    /// In degraded mode, probe on every this-many ticks.
    pub probe_every_ticks: u64,
    /// How long with no data before rediscovery.
    pub rediscover_after_ms: u64,
    /// The least time between two rediscovery sweeps.
    pub rediscover_every_ms: u64,
    /// The connection's age at which it's recycled. 0 turns recycling off.
    pub recycle_after_ms: u64,
    /// The first wait after a failed connect.
    pub backoff_initial_ms: u64,
    /// The longest wait between connects.
    pub backoff_max_ms: u64,
}

impl Default for Timings {
    fn default() -> Self {
        Self {
            socket_timeout_ms: 2_000,
            degrade_after_ms: 5_000,
            probe_every_ticks: 30,
            rediscover_after_ms: 120_000,
            rediscover_every_ms: 600_000,
            recycle_after_ms: 3_600_000,
            backoff_initial_ms: 1_000,
            backoff_max_ms: 30_000,
        }
    }
}

/// Exponential backoff between connection attempts. The firmware can use it
/// for MQTT too.
#[derive(Clone, Debug)]
pub struct Backoff {
    initial_ms: u64,
    max_ms: u64,
    next_ms: u64,
    not_before_ms: Option<u64>,
}

impl Backoff {
    /// Ready at once, then `initial_ms` after the first failure, doubling up
    /// to `max_ms`.
    pub fn new(initial_ms: u64, max_ms: u64) -> Self {
        Self {
            initial_ms,
            max_ms,
            next_ms: initial_ms,
            not_before_ms: None,
        }
    }

    /// Whether an attempt may be made at `now_ms`.
    pub fn ready(&self, now_ms: u64) -> bool {
        self.not_before_ms.is_none_or(|t| now_ms >= t)
    }

    /// When the next attempt may be made, if it has to wait.
    pub fn not_before_ms(&self) -> Option<u64> {
        self.not_before_ms
    }

    /// An attempt that started at `started_ms` failed.
    pub fn failed(&mut self, started_ms: u64) {
        self.not_before_ms = Some(started_ms + self.next_ms);
        self.next_ms = (self.next_ms * 2).min(self.max_ms);
    }

    /// An attempt succeeded: the next failure starts from the beginning.
    pub fn succeeded(&mut self) {
        self.next_ms = self.initial_ms;
        self.not_before_ms = None;
    }
}

/// What a tick does with the blocks due on it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Read them all.
    Normal,
    /// Degraded, and a probe tick: read only the first.
    Probe,
    /// Degraded, and not a probe tick: read nothing.
    Skip,
}

/// What [`Link::read`] got.
#[derive(Debug)]
pub enum Read {
    /// The block's bytes.
    Data(Vec<u8>),
    /// The device answered with an exception. The connection is fine, so
    /// the tick goes on.
    Refused(u8),
    /// There's no connection, and none could be made: skip the rest of the
    /// tick.
    Down,
}

/// Counters for the health readings, over the interval since they were
/// last taken.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counters {
    /// Connects that weren't the first, a recycle's or a rediscovery's.
    pub reconnects: u32,
    /// Scheduled recycles.
    pub recycles: u32,
    /// Addresses adopted by rediscovery.
    pub rediscoveries: u32,
}

/// The Modbus connection and everything that decides when to use it.
#[derive(Debug)]
pub struct Link {
    client: Client,
    timings: Timings,
    backoff: Backoff,
    /// When data last arrived, or when polling started: what the degrade
    /// and rediscovery timers count from.
    dead_since_ms: Option<u64>,
    /// When data last arrived. `None` until it first does.
    last_data_ms: Option<u64>,
    degraded: bool,
    last_scan_ms: Option<u64>,
    identity_pending: bool,
    ever_connected: bool,
    expect_reconnect: bool,
    connected_this_tick: bool,
    host_changed: bool,
    counters: Counters,
}

impl Link {
    /// A link to the configured `endpoint`, not yet connected.
    pub fn new(endpoint: Endpoint, timings: Timings) -> Self {
        Self {
            client: Client::new(endpoint, timings.socket_timeout_ms),
            backoff: Backoff::new(timings.backoff_initial_ms, timings.backoff_max_ms),
            timings,
            dead_since_ms: None,
            last_data_ms: None,
            degraded: false,
            last_scan_ms: None,
            identity_pending: false,
            ever_connected: false,
            expect_reconnect: false,
            connected_this_tick: false,
            host_changed: false,
            counters: Counters::default(),
        }
    }

    /// Where it's polling.
    pub fn endpoint(&self) -> &Endpoint {
        self.client.endpoint()
    }

    /// Whether a connection is open.
    pub fn is_connected(&self) -> bool {
        self.client.is_connected()
    }

    /// Whether it's in degraded mode.
    pub fn is_degraded(&self) -> bool {
        self.degraded
    }

    /// When data last arrived from the inverter, or `None` if it never has.
    pub fn last_data_ms(&self) -> Option<u64> {
        self.last_data_ms
    }

    /// Whether the identity block is waiting to be read: after every
    /// connect.
    pub fn identity_pending(&self) -> bool {
        self.identity_pending
    }

    /// The identity block has been read on this connection.
    pub fn identity_read(&mut self) {
        self.identity_pending = false;
    }

    /// Takes the counters, starting a new interval.
    pub fn take_counters(&mut self) -> Counters {
        std::mem::take(&mut self.counters)
    }

    /// Whether rediscovery has changed the address since this was last
    /// asked.
    pub fn take_host_changed(&mut self) -> bool {
        std::mem::take(&mut self.host_changed)
    }

    /// Call at the start of each tick. Recycles a connection that's an hour
    /// old.
    pub fn start_tick(&mut self, now_ms: u64, transport: &mut impl Transport) {
        self.dead_since_ms.get_or_insert(now_ms);
        self.connected_this_tick = false;
        let recycle = self.timings.recycle_after_ms;
        // No connection, nothing to recycle (FINDINGS 42).
        if let Some(age) = self.client.connection_age_ms(now_ms)
            && recycle > 0
            && age >= recycle
        {
            log::info!(
                "closing the Modbus connection at {}s old, as scheduled",
                age / 1000
            );
            self.client.close(transport);
            self.counters.recycles += 1;
            self.expect_reconnect = true;
        }
    }

    /// What `tick` does with its blocks.
    pub fn mode(&self, tick: u64) -> Mode {
        if !self.degraded {
            Mode::Normal
        } else if tick.is_multiple_of(self.timings.probe_every_ticks) {
            Mode::Probe
        } else {
            Mode::Skip
        }
    }

    fn try_connect(&mut self, transport: &mut impl Transport, clock: &impl Clock) -> bool {
        let now = clock.monotonic_ms();
        // A probe is already limited to one every 30 ticks. Letting the
        // backoff refuse one too would only skip probes whose tick ran a
        // few milliseconds early relative to the last.
        if !self.degraded && !self.backoff.ready(now) {
            return false;
        }
        match self.client.connect(transport, now) {
            Ok(()) => {
                self.backoff.succeeded();
                self.identity_pending = true;
                self.connected_this_tick = true;
                if self.ever_connected && !self.expect_reconnect {
                    self.counters.reconnects += 1;
                }
                self.ever_connected = true;
                self.expect_reconnect = false;
                log::info!("Modbus connected to {}", self.client.endpoint());
                true
            }
            Err(error) => {
                self.backoff.failed(now);
                log::info!(
                    "Modbus connect to {} failed: {error}",
                    self.client.endpoint()
                );
                false
            }
        }
    }

    /// Reads one block, connecting first if need be.
    ///
    /// If a connection that was open before this tick fails, the device may
    /// simply have dropped it, so the read is tried once more on a new one.
    /// A connection made this tick isn't retried: the device is down.
    pub fn read(
        &mut self,
        transport: &mut impl Transport,
        clock: &impl Clock,
        request: &ReadRequest,
    ) -> Read {
        for attempt in 0..2 {
            if !self.client.is_connected() && !self.try_connect(transport, clock) {
                return Read::Down;
            }
            let stale_ok = !self.connected_this_tick;
            match self.client.read(transport, request) {
                Ok(bytes) => return Read::Data(bytes),
                Err(ReadError::Exception(code)) => {
                    log::debug!("block at {} refused: exception {code}", request.address);
                    return Read::Refused(code);
                }
                Err(error) => {
                    log::info!("Modbus read at {} failed: {error}", request.address);
                    if attempt > 0 || !stale_ok {
                        return Read::Down;
                    }
                }
            }
        }
        Read::Down
    }

    /// Call at the end of each tick. `scheduled` is whether any block was
    /// due (even if degraded mode skipped it), and `got_data` whether any
    /// read returned data.
    pub fn end_tick(&mut self, now_ms: u64, scheduled: bool, got_data: bool) {
        if got_data {
            if self.degraded {
                let dead_s = self.dead_since_ms.map_or(0, |t| now_ms.saturating_sub(t)) / 1000;
                log::warn!("the inverter is answering again after {dead_s}s");
            }
            self.degraded = false;
            self.dead_since_ms = Some(now_ms);
            self.last_data_ms = Some(now_ms);
        } else if scheduled && !self.degraded {
            let since = self.dead_since_ms.unwrap_or(now_ms);
            if now_ms.saturating_sub(since) >= self.timings.degrade_after_ms {
                self.degraded = true;
                log::warn!(
                    "no data from the inverter for {}s: probing one block every {} ticks",
                    (now_ms - since) / 1000,
                    self.timings.probe_every_ticks
                );
            }
        }
    }

    /// Whether a rediscovery sweep is due: degraded for long enough, and
    /// none in the last 10 minutes.
    pub fn rediscovery_due(&self, now_ms: u64) -> bool {
        let dead_for = self.dead_since_ms.map_or(0, |t| now_ms.saturating_sub(t));
        self.degraded
            && dead_for >= self.timings.rediscover_after_ms
            && self
                .last_scan_ms
                .is_none_or(|t| now_ms.saturating_sub(t) >= self.timings.rediscover_every_ms)
    }

    /// Sweeps for the inverter and adopts the fastest host with the saved
    /// serial, if it isn't the one already being polled. Returns the host
    /// adopted, if any.
    ///
    /// With no saved serial nothing is swept, since nothing could be
    /// adopted, but the attempt still counts for the 10-minute limit.
    pub fn rediscover(
        &mut self,
        transport: &mut impl Transport,
        clock: &impl Clock,
        scanner: &mut impl Scanner,
        saved_serial: Option<&str>,
        units: UnitIds,
    ) -> Option<Endpoint> {
        self.last_scan_ms = Some(clock.monotonic_ms());
        let Some(serial) = saved_serial else {
            log::warn!("no inverter serial is saved, so rediscovery can't adopt a host");
            return None;
        };
        log::warn!("no data from the inverter for a while: searching the network for it");
        self.client.close(transport);
        let candidates = scanner.scan(self.client.endpoint().port);
        let matches = rediscover::find(
            &candidates,
            transport,
            clock,
            serial,
            units,
            self.timings.socket_timeout_ms,
        );
        let best = matches.first()?;
        if best.endpoint == *self.client.endpoint() {
            log::warn!(
                "the inverter is still at {}, but isn't answering reads",
                best.endpoint
            );
            return None;
        }
        let others: Vec<String> = matches[1..]
            .iter()
            .map(|m| format!("{} at {} ms", m.endpoint, m.median_ms))
            .collect();
        log::warn!(
            "the inverter moved from {} to {} ({} ms){}",
            self.client.endpoint(),
            best.endpoint,
            best.median_ms,
            if others.is_empty() {
                String::new()
            } else {
                format!("; also answering on {}", others.join(", "))
            }
        );
        self.client.set_endpoint(transport, best.endpoint.clone());
        self.backoff.succeeded();
        self.expect_reconnect = true;
        self.host_changed = true;
        self.counters.rediscoveries += 1;
        Some(best.endpoint.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::modbus::FunctionCode;
    use crate::testing::{
        FakeClock, FakeDevice, FakeNetwork, FakeScanner, RegisterImage, fake_endpoint,
    };

    const LIVE: ReadRequest = ReadRequest {
        unit: 247,
        function: FunctionCode::ReadInputRegisters,
        address: 30000,
        count: 124,
    };

    fn setup() -> (FakeClock, FakeNetwork, Link) {
        let clock = FakeClock::synced();
        let mut net = FakeNetwork::new(&clock);
        net.add(fake_endpoint(1), FakeDevice::new(RegisterImage::new()));
        let link = Link::new(fake_endpoint(1), Timings::default());
        (clock, net, link)
    }

    /// One tick of reading `LIVE`, a second long.
    fn tick(link: &mut Link, clock: &FakeClock, net: &mut FakeNetwork, n: u64) -> Option<bool> {
        // Tick n is due at n seconds, or as soon as a slow one before it ends.
        let start = (n * 1000).max(clock.monotonic_ms());
        clock.set(start);
        link.start_tick(start, net);
        let got = match link.mode(n) {
            Mode::Skip => None,
            _ => Some(matches!(link.read(net, clock, &LIVE), Read::Data(_))),
        };
        link.end_tick(clock.monotonic_ms(), true, got == Some(true));
        got
    }

    #[test]
    fn backoff_doubles_from_the_attempt_and_resets_on_success() {
        let mut b = Backoff::new(1000, 30_000);
        assert!(b.ready(0));
        let mut waits = Vec::new();
        let mut t = 0;
        for _ in 0..7 {
            b.failed(t);
            let next = b.not_before_ms().unwrap();
            waits.push(next - t);
            assert!(!b.ready(next - 1));
            t = next;
        }
        assert_eq!(waits, [1000, 2000, 4000, 8000, 16_000, 30_000, 30_000]);
        b.succeeded();
        assert!(b.ready(t));
        b.failed(t);
        assert_eq!(b.not_before_ms(), Some(t + 1000));
    }

    #[test]
    fn connects_on_the_first_read_and_asks_for_the_identity_block() {
        let (clock, mut net, mut link) = setup();
        assert_eq!(tick(&mut link, &clock, &mut net, 0), Some(true));
        assert!(link.identity_pending());
        link.identity_read();
        assert!(!link.identity_pending());
        assert_eq!(link.take_counters(), Counters::default());
    }

    #[test]
    fn a_dropped_connection_is_reopened_within_the_tick_and_counted() {
        let (clock, mut net, mut link) = setup();
        tick(&mut link, &clock, &mut net, 0);
        net.device(1).drop_connection();
        assert_eq!(tick(&mut link, &clock, &mut net, 1), Some(true));
        assert_eq!(link.take_counters().reconnects, 1);
        assert!(link.identity_pending());
    }

    #[test]
    fn degrades_after_5s_without_data_then_probes_every_30_ticks() {
        let (clock, mut net, mut link) = setup();
        tick(&mut link, &clock, &mut net, 0);
        net.device(1).go_down();
        let mut attempted = Vec::new();
        for n in 1..100 {
            if tick(&mut link, &clock, &mut net, n).is_some() {
                attempted.push(n);
            }
            if n == 4 {
                assert!(!link.is_degraded());
            }
        }
        assert!(link.is_degraded());
        // Ticks 1-5 try, with backoff limiting the connects within them.
        // Then only the probes.
        assert_eq!(attempted, [1, 2, 3, 4, 5, 30, 60, 90]);
        let connects = net.connect_attempts().len();
        // 1 at boot, then ticks 1, 2, 4 (backoff 1s, 2s) and the 3 probes.
        assert_eq!(connects, 1 + 3 + 3, "{:?}", net.connect_attempts());

        net.device(1).come_up();
        assert_eq!(tick(&mut link, &clock, &mut net, 100), None);
        assert_eq!(tick(&mut link, &clock, &mut net, 120), Some(true));
        assert!(!link.is_degraded());
        assert_eq!(link.mode(121), Mode::Normal);
    }

    #[test]
    fn a_probe_a_little_early_is_not_refused_by_the_backoff() {
        let (clock, mut net, mut link) = setup();
        link.start_tick(0, &mut net);
        link.read(&mut net, &clock, &LIVE);
        net.device(1).go_down();
        // Probes that start 5ms, then 3ms, after their due time, as a real
        // loop's sleep granularity would, long enough for the backoff to cap.
        let mut tried = 0;
        for k in 1..=40u64 {
            let start = k * 30_000 + if k % 2 == 0 { 3 } else { 5 };
            clock.set(start);
            link.start_tick(start, &mut net);
            link.end_tick(start, true, false);
            if link.mode(k * 30) == Mode::Probe {
                let before = net.connect_attempts().len();
                link.read(&mut net, &clock, &LIVE);
                tried += usize::from(net.connect_attempts().len() > before);
            }
        }
        // Every probe connects. Under the backoff alone, about half of them
        // were refused once it reached its 30s cap.
        assert_eq!(tried, 40);
    }

    #[test]
    fn last_data_is_none_until_data_arrives() {
        let (clock, mut net, mut link) = setup();
        net.device(1).go_down();
        for n in 0..10 {
            tick(&mut link, &clock, &mut net, n);
        }
        assert!(link.is_degraded());
        assert_eq!(link.last_data_ms(), None);
        net.device(1).come_up();
        tick(&mut link, &clock, &mut net, 30);
        assert_eq!(link.last_data_ms(), Some(30_000));
    }

    #[test]
    fn a_dead_host_costs_one_timeout_per_probe() {
        let (clock, mut net, mut link) = setup();
        tick(&mut link, &clock, &mut net, 0);
        net.device(1).stall();
        for n in 1..=90 {
            tick(&mut link, &clock, &mut net, n);
        }
        // Each probe connects once and waits out one socket timeout.
        let probe_connects = net
            .connect_attempts()
            .iter()
            .filter(|(_, at)| *at > 10_000)
            .count();
        assert_eq!(probe_connects, 3);
    }

    #[test]
    fn the_hourly_recycle_closes_only_an_open_connection() {
        let (clock, mut net, mut link) = setup();
        link.start_tick(0, &mut net);
        link.read(&mut net, &clock, &LIVE);
        link.start_tick(3_599_999, &mut net);
        assert!(link.is_connected());
        link.start_tick(3_600_000, &mut net);
        assert!(!link.is_connected());
        // The reconnect that follows isn't unexpected.
        clock.set(3_600_000);
        link.read(&mut net, &clock, &LIVE);
        let counters = link.take_counters();
        assert_eq!((counters.recycles, counters.reconnects), (1, 0));

        // With the device gone there's no connection, so there's no recycle,
        // however long since the last one (FINDINGS 42).
        net.device(1).go_down();
        net.device(1).drop_connection();
        clock.set(3_601_000);
        link.start_tick(3_601_000, &mut net);
        link.read(&mut net, &clock, &LIVE);
        assert!(!link.is_connected());
        link.start_tick(9_000_000, &mut net);
        assert_eq!(link.take_counters().recycles, 0);
    }

    #[test]
    fn an_exception_is_not_a_dead_connection() {
        let (clock, mut net, mut link) = setup();
        let misaligned = ReadRequest { count: 123, ..LIVE };
        link.start_tick(0, &mut net);
        assert!(matches!(
            link.read(&mut net, &clock, &misaligned),
            Read::Refused(2)
        ));
        assert!(link.is_connected());
    }

    #[test]
    fn rediscovery_is_due_after_120s_and_then_every_10_minutes() {
        let (clock, mut net, mut link) = setup();
        let mut scanner = FakeScanner::new(vec![]);
        tick(&mut link, &clock, &mut net, 0);
        net.device(1).go_down();
        let mut scans = Vec::new();
        for n in 1..1500 {
            clock.set((n * 1000).max(clock.monotonic_ms()));
            let now = clock.monotonic_ms();
            if link.mode(n) == Mode::Probe && link.rediscovery_due(now) {
                link.rediscover(
                    &mut net,
                    &clock,
                    &mut scanner,
                    Some("TEST0000000001"),
                    UnitIds::default(),
                );
                scans.push(n);
            }
            tick(&mut link, &clock, &mut net, n);
        }
        // The first probe tick 120s after the last data, then 10 minutes on.
        assert_eq!(scans, [120, 720, 1320]);
    }

    #[test]
    fn rediscovery_adopts_a_matching_host_and_counts_it() {
        let (clock, mut net, mut link) = setup();
        tick(&mut link, &clock, &mut net, 0);
        let mut image = RegisterImage::new();
        image.set_text("serial_number", "TEST0000000001");
        net.device(1).go_down();
        net.add(fake_endpoint(2), FakeDevice::new(image.clone()).latency(70));
        net.add(fake_endpoint(3), FakeDevice::new(image).latency(19));
        let mut scanner = FakeScanner::new(vec![fake_endpoint(2), fake_endpoint(3)]);
        let adopted = link.rediscover(
            &mut net,
            &clock,
            &mut scanner,
            Some("TEST0000000001"),
            UnitIds::default(),
        );
        assert_eq!(adopted, Some(fake_endpoint(3)));
        assert_eq!(link.endpoint(), &fake_endpoint(3));
        assert!(link.take_host_changed());
        assert!(!link.take_host_changed());

        // The connect to the new host isn't an unexpected reconnect.
        link.start_tick(clock.monotonic_ms(), &mut net);
        assert!(matches!(link.read(&mut net, &clock, &LIVE), Read::Data(_)));
        let counters = link.take_counters();
        assert_eq!((counters.rediscoveries, counters.reconnects), (1, 0));
    }

    #[test]
    fn without_a_saved_serial_nothing_is_swept_or_adopted() {
        let (clock, mut net, mut link) = setup();
        let mut scanner = FakeScanner::new(vec![fake_endpoint(2)]);
        let adopted = link.rediscover(&mut net, &clock, &mut scanner, None, UnitIds::default());
        assert_eq!(adopted, None);
        assert_eq!(scanner.scans(), 0);
        assert_eq!(link.endpoint(), &fake_endpoint(1));
    }

    #[test]
    fn finding_the_same_host_changes_nothing() {
        let (clock, mut net, mut link) = setup();
        let mut image = RegisterImage::new();
        image.set_text("serial_number", "TEST0000000001");
        net.add(fake_endpoint(1), FakeDevice::new(image));
        let mut scanner = FakeScanner::new(vec![fake_endpoint(1)]);
        let adopted = link.rediscover(
            &mut net,
            &clock,
            &mut scanner,
            Some("TEST0000000001"),
            UnitIds::default(),
        );
        assert_eq!(adopted, None);
        assert!(!link.take_host_changed());
        assert_eq!(link.take_counters().rediscoveries, 0);
    }
}
