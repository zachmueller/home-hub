//! The state shared between message handling and the database writer.

use std::collections::VecDeque;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use tokio::sync::Notify;

use crate::buffer::Buffer;
use crate::config::DeviceClass;
use crate::series::Registry;

/// Counts for the health metrics. Each is a total since it was last read.
///
/// Spec: router note, *Database health metrics*.
#[derive(Debug, Default)]
pub struct Counters {
    /// Rows the unique index turned away: copied to staging, not inserted.
    pub duplicates_dropped: AtomicU64,
    /// Messages that couldn't be ingested, in whole or in part, whether or
    /// not the rate limit let them into `rejected_messages`.
    pub messages_rejected: AtomicU64,
    /// Messages whose `ts` was too far ahead of their arrival: a clock fault.
    pub messages_future_ts: AtomicU64,
}

impl Counters {
    /// Adds to a counter.
    pub fn add(counter: &AtomicU64, n: u64) {
        counter.fetch_add(n, Ordering::Relaxed);
    }

    /// Reads a counter and resets it to zero.
    pub fn take(counter: &AtomicU64) -> u64 {
        counter.swap(0, Ordering::Relaxed)
    }
}

/// A row for the `rejected_messages` dead-letter table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RejectedRow {
    /// When the router received the message, in Unix milliseconds.
    pub time_ms: i64,
    /// The device, from the topic. `None` if the topic couldn't be parsed.
    pub device_id: Option<String>,
    /// The topic it arrived on.
    pub topic: String,
    /// A short code, such as `malformed` or `kind_mismatch`.
    pub reason: String,
    /// What exactly was wrong.
    pub detail: Option<String>,
    /// The raw bytes.
    pub payload: Vec<u8>,
}

/// What the router did with a command: `commands.outcome`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Validated and published to the device's `cmd/` topic.
    Forwarded,
    /// Refused, with a reason.
    Rejected,
    /// Seen on a `cmd/` topic, where the router only listens.
    Observed,
}

impl Outcome {
    /// The value stored in the `commands.outcome` column.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Forwarded => "forwarded",
            Self::Rejected => "rejected",
            Self::Observed => "observed",
        }
    }
}

/// A row for the `commands` log.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandRow {
    /// When the router received the command, in Unix milliseconds.
    pub time_ms: i64,
    /// The device it was for.
    pub device_id: String,
    /// The topic it arrived on.
    pub topic: String,
    /// The payload, as text.
    pub payload: String,
    /// The device's class.
    pub class: DeviceClass,
    /// What the router did with it.
    pub outcome: Outcome,
    /// Why it was rejected, or a note on an unusual observation.
    pub reason: Option<String>,
}

/// The most rejected-message rows held while the database is away. Past
/// this they're only logged, as the router note says.
const MAX_QUEUED_REJECTED: usize = 1_000;

/// The most command rows held while the database is away. Commands are rare
/// and their log is kept for ever, so this is generous.
const MAX_QUEUED_COMMANDS: usize = 10_000;

/// Rows for the two operational tables, waiting for the database.
#[derive(Debug, Default)]
pub struct Ops {
    /// For `rejected_messages`.
    pub rejected: VecDeque<RejectedRow>,
    /// For `commands`.
    pub commands: VecDeque<CommandRow>,
}

impl Ops {
    /// Queues a rejected message. Returns `false` if the queue is full and
    /// the row was not kept.
    pub fn push_rejected(&mut self, row: RejectedRow) -> bool {
        if self.rejected.len() >= MAX_QUEUED_REJECTED {
            return false;
        }
        self.rejected.push_back(row);
        true
    }

    /// Queues a command log row. Returns `false` if the queue is full and
    /// the row was not kept.
    pub fn push_command(&mut self, row: CommandRow) -> bool {
        if self.commands.len() >= MAX_QUEUED_COMMANDS {
            return false;
        }
        self.commands.push_back(row);
        true
    }
}

/// Everything message handling and the database writer both touch.
///
/// The locks are plain mutexes held only for a few pushes or pops, never
/// across an `await`. Where two are held at once, `registry` is taken before
/// `buffer`.
#[derive(Debug)]
pub struct Shared {
    /// Readings and text values waiting to be stored.
    pub buffer: Mutex<Buffer>,
    /// Every series seen so far.
    pub registry: Mutex<Registry>,
    /// Rows for `rejected_messages` and `commands`.
    pub ops: Mutex<Ops>,
    /// The health counters.
    pub counters: Counters,
    /// Signalled when a chunk of the buffer fills, so the writer flushes
    /// without waiting for its interval.
    pub flush_now: Notify,
}

impl Shared {
    /// Empty state, with a buffer of the given size.
    pub fn new(buffer_max_bytes: usize, flush_max_rows: usize) -> Self {
        Self {
            buffer: Mutex::new(Buffer::new(buffer_max_bytes, flush_max_rows)),
            registry: Mutex::new(Registry::default()),
            ops: Mutex::new(Ops::default()),
            counters: Counters::default(),
            flush_now: Notify::new(),
        }
    }
}

/// Locks a mutex, carrying on if another thread panicked while holding it.
/// Every critical section here leaves the data consistent between
/// statements, so the contents are still good.
pub fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}
