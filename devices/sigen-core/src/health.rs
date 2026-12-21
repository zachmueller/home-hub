//! The firmware's health readings, published every 60s so Home Assistant
//! can alert on them.
//!
//! - `modbus_latency_p50_ms` and `_p95_ms` are over ticks that returned
//!   data only. A probe's timeout isn't device latency, and a handful of
//!   them would swamp the figures (FINDINGS 7). With no data in the
//!   interval they're left out, not published as zero.
//! - `modbus_dead_ticks` counts ticks that had blocks due but got no data,
//!   including the ones degraded mode skipped. During an outage at 1Hz it's
//!   60 a minute.
//! - `modbus_reconnects`, `modbus_recycles`, `modbus_rediscoveries` and
//!   `buffer_samples_dropped` are counts over the interval.
//! - `buffer_samples` is how many messages are waiting now.
//!
//! Note: *Resilience* ("Device health").

use crate::link::Counters;
use crate::message::Message;
use crate::publish::MINUTE_MS;
use crate::sensors::Extra;

/// The nearest-rank percentile of `sorted`, as the old `lib.py`'s `pct`
/// computes it, so the two quote the same figure for the same data.
pub fn percentile(sorted: &[u64], p: f64) -> Option<u64> {
    if sorted.is_empty() {
        return None;
    }
    let index = ((sorted.len() as f64 * p) as usize).min(sorted.len() - 1);
    Some(sorted[index])
}

/// Everything else the health readings need, from outside the Modbus loop.
#[derive(Clone, Copy, Debug)]
pub struct Snapshot {
    /// The link's counters for the interval.
    pub counters: Counters,
    /// Messages waiting in the ring buffer.
    pub buffer_samples: usize,
    /// The ring buffer's total drops since boot.
    pub buffer_dropped_total: u64,
    /// Seconds since boot.
    pub uptime_s: u64,
    /// Free heap, in bytes.
    pub free_heap_bytes: u64,
}

/// The interval's tick statistics.
#[derive(Clone, Debug, Default)]
pub struct Health {
    latencies: Vec<u64>,
    dead_ticks: u32,
    minute: Option<i64>,
    dropped_reported: u64,
}

impl Health {
    /// Nothing recorded yet.
    pub fn new() -> Self {
        Self::default()
    }

    /// Records one tick. `scheduled` is whether it had blocks due, and
    /// `latency_ms` is its read time if it got data.
    pub fn record_tick(&mut self, scheduled: bool, latency_ms: Option<u64>) {
        match latency_ms {
            Some(ms) => self.latencies.push(ms),
            None if scheduled => self.dead_ticks += 1,
            None => {}
        }
    }

    /// Whether the readings are due with a message at `ts_ms`: the first
    /// tick of each UTC minute, after the first.
    pub fn due(&mut self, ts_ms: i64) -> bool {
        let minute = ts_ms.div_euclid(MINUTE_MS);
        match self.minute.replace(minute) {
            Some(previous) => previous != minute,
            None => false,
        }
    }

    /// Adds the readings to `message` and starts a new interval.
    pub fn report(&mut self, message: &mut Message, snapshot: Snapshot) {
        self.latencies.sort_unstable();
        let mut put = |extra: Extra, value: f64| message.number(extra.index(), value);
        if let Some(p50) = percentile(&self.latencies, 0.5) {
            put(Extra::ModbusLatencyP50Ms, p50 as f64);
        }
        if let Some(p95) = percentile(&self.latencies, 0.95) {
            put(Extra::ModbusLatencyP95Ms, p95 as f64);
        }
        put(Extra::ModbusDeadTicks, f64::from(self.dead_ticks));
        put(
            Extra::ModbusReconnects,
            f64::from(snapshot.counters.reconnects),
        );
        put(Extra::ModbusRecycles, f64::from(snapshot.counters.recycles));
        put(
            Extra::ModbusRediscoveries,
            f64::from(snapshot.counters.rediscoveries),
        );
        put(Extra::BufferSamples, snapshot.buffer_samples as f64);
        put(
            Extra::BufferSamplesDropped,
            (snapshot.buffer_dropped_total - self.dropped_reported) as f64,
        );
        put(Extra::UptimeS, snapshot.uptime_s as f64);
        put(Extra::FreeHeapBytes, snapshot.free_heap_bytes as f64);
        self.dropped_reported = snapshot.buffer_dropped_total;
        self.latencies.clear();
        self.dead_ticks = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fields::Value;

    fn snapshot() -> Snapshot {
        Snapshot {
            counters: Counters {
                reconnects: 2,
                recycles: 1,
                rediscoveries: 0,
            },
            buffer_samples: 7,
            buffer_dropped_total: 0,
            uptime_s: 3600,
            free_heap_bytes: 123_456,
        }
    }

    fn get(m: &Message, extra: Extra) -> Option<f64> {
        match m.get(extra.index()) {
            Some(Value::Number(n)) => Some(*n),
            _ => None,
        }
    }

    #[test]
    fn percentiles_are_nearest_rank_like_lib_py() {
        let v: Vec<u64> = (1..=20).collect();
        // int(20 * 0.95) = 19, the last.
        assert_eq!(percentile(&v, 0.95), Some(20));
        // int(20 * 0.5) = 10, the upper middle.
        assert_eq!(percentile(&v, 0.5), Some(11));
        assert_eq!(percentile(&[5], 0.95), Some(5));
        assert_eq!(percentile(&[], 0.5), None);
    }

    #[test]
    fn latency_is_over_ticks_with_data_only() {
        let mut h = Health::new();
        for ms in [19, 21, 18, 20, 250] {
            h.record_tick(true, Some(ms));
        }
        // Three dead ticks, at a full timeout each: not latency.
        for _ in 0..3 {
            h.record_tick(true, None);
        }
        // An idle tick at 0.5Hz is neither.
        h.record_tick(false, None);
        let mut m = Message::new(0);
        h.report(&mut m, snapshot());
        assert_eq!(get(&m, Extra::ModbusLatencyP50Ms), Some(20.0));
        assert_eq!(get(&m, Extra::ModbusLatencyP95Ms), Some(250.0));
        assert_eq!(get(&m, Extra::ModbusDeadTicks), Some(3.0));
        assert_eq!(get(&m, Extra::ModbusReconnects), Some(2.0));
        assert_eq!(get(&m, Extra::ModbusRecycles), Some(1.0));
        assert_eq!(get(&m, Extra::BufferSamples), Some(7.0));
        assert_eq!(get(&m, Extra::UptimeS), Some(3600.0));
        assert_eq!(get(&m, Extra::FreeHeapBytes), Some(123_456.0));
    }

    #[test]
    fn an_interval_with_no_data_has_no_latency() {
        let mut h = Health::new();
        for _ in 0..60 {
            h.record_tick(true, None);
        }
        let mut m = Message::new(0);
        h.report(&mut m, snapshot());
        assert_eq!(get(&m, Extra::ModbusLatencyP50Ms), None);
        assert_eq!(get(&m, Extra::ModbusLatencyP95Ms), None);
        assert_eq!(get(&m, Extra::ModbusDeadTicks), Some(60.0));
    }

    #[test]
    fn each_report_starts_a_new_interval() {
        let mut h = Health::new();
        h.record_tick(true, None);
        let mut s = snapshot();
        s.buffer_dropped_total = 10;
        h.report(&mut Message::new(0), s);
        s.buffer_dropped_total = 14;
        let mut m = Message::new(0);
        h.report(&mut m, s);
        assert_eq!(get(&m, Extra::ModbusDeadTicks), Some(0.0));
        assert_eq!(get(&m, Extra::BufferSamplesDropped), Some(4.0));
    }

    #[test]
    fn due_on_the_first_tick_of_each_minute_after_the_first() {
        let mut h = Health::new();
        let t0 = 1_797_644_400_000;
        assert!(!h.due(t0 + 500));
        assert!(!h.due(t0 + 59_999));
        assert!(h.due(t0 + 60_000));
        assert!(!h.due(t0 + 61_000));
        assert!(h.due(t0 + 120_400));
    }
}
