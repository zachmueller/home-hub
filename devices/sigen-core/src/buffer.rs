//! A fixed-capacity ring of variable-length records, for messages waiting
//! while the broker is unreachable.
//!
//! The storage is given to it, so the firmware can put it in PSRAM (about
//! 6MB, which holds about 16 hours of 1Hz samples). When a record doesn't
//! fit, the oldest records are overwritten and counted as dropped.
//!
//! Each record is a 2-byte little-endian length and then its bytes,
//! wrapping round the end of the storage.
//!
//! Note: *Resilience* ("a ring buffer in PSRAM").

/// The bytes a record's length takes.
const HEADER: usize = 2;

/// The largest record: its length must fit the 2-byte header.
pub const MAX_RECORD: usize = u16::MAX as usize;

/// A ring of records over `S`, which is any byte slice it can own: a
/// `Vec<u8>` in tests, and a PSRAM allocation on the ESP32.
pub struct RingBuffer<S> {
    storage: S,
    /// Where the oldest record starts.
    head: usize,
    /// Bytes in use, headers included.
    used: usize,
    records: usize,
    dropped: u64,
}

impl<S: AsRef<[u8]> + AsMut<[u8]>> RingBuffer<S> {
    /// An empty ring over `storage`, which it overwrites.
    pub fn new(storage: S) -> Self {
        Self {
            storage,
            head: 0,
            used: 0,
            records: 0,
            dropped: 0,
        }
    }

    /// The storage's size in bytes.
    pub fn capacity(&self) -> usize {
        self.storage.as_ref().len()
    }

    /// How many records it holds.
    pub fn len(&self) -> usize {
        self.records
    }

    /// Whether it holds none.
    pub fn is_empty(&self) -> bool {
        self.records == 0
    }

    /// Bytes in use, headers included.
    pub fn bytes_used(&self) -> usize {
        self.used
    }

    /// How many records have been dropped since it was made: overwritten to
    /// make room, or too big to hold at all.
    pub fn dropped(&self) -> u64 {
        self.dropped
    }

    /// Adds a record as the newest, overwriting the oldest until it fits.
    /// Returns how many records were dropped.
    pub fn push(&mut self, record: &[u8]) -> usize {
        let needed = HEADER + record.len();
        if record.len() > MAX_RECORD || needed > self.capacity() {
            self.dropped += 1;
            return 1;
        }
        let mut dropped = 0;
        while self.capacity() - self.used < needed {
            self.pop_oldest();
            dropped += 1;
        }
        self.dropped += dropped as u64;
        let tail = (self.head + self.used) % self.capacity();
        self.write_at(tail, &(record.len() as u16).to_le_bytes());
        self.write_at((tail + HEADER) % self.capacity(), record);
        self.used += needed;
        self.records += 1;
        dropped
    }

    /// The oldest record, without removing it.
    pub fn peek_oldest(&self) -> Option<Vec<u8>> {
        if self.is_empty() {
            return None;
        }
        let len = self.record_len(self.head);
        let mut out = vec![0; len];
        self.read_at((self.head + HEADER) % self.capacity(), &mut out);
        Some(out)
    }

    /// Removes and returns the oldest record.
    pub fn pop_oldest(&mut self) -> Option<Vec<u8>> {
        let record = self.peek_oldest()?;
        let size = HEADER + record.len();
        self.head = (self.head + size) % self.capacity();
        self.used -= size;
        self.records -= 1;
        if self.records == 0 {
            self.head = 0;
        }
        Some(record)
    }

    fn record_len(&self, at: usize) -> usize {
        let mut header = [0; HEADER];
        self.read_at(at, &mut header);
        usize::from(u16::from_le_bytes(header))
    }

    fn write_at(&mut self, at: usize, bytes: &[u8]) {
        let storage = self.storage.as_mut();
        let first = bytes.len().min(storage.len() - at);
        storage[at..at + first].copy_from_slice(&bytes[..first]);
        storage[..bytes.len() - first].copy_from_slice(&bytes[first..]);
    }

    fn read_at(&self, at: usize, out: &mut [u8]) {
        let storage = self.storage.as_ref();
        let first = out.len().min(storage.len() - at);
        out[..first].copy_from_slice(&storage[at..at + first]);
        let rest = out.len() - first;
        out[first..].copy_from_slice(&storage[..rest]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ring(capacity: usize) -> RingBuffer<Vec<u8>> {
        RingBuffer::new(vec![0; capacity])
    }

    fn record(n: u8, len: usize) -> Vec<u8> {
        vec![n; len]
    }

    #[test]
    fn records_come_out_oldest_first() {
        let mut r = ring(100);
        for n in 0..5 {
            assert_eq!(r.push(&record(n, 3)), 0);
        }
        assert_eq!(r.len(), 5);
        assert_eq!(r.bytes_used(), 25);
        for n in 0..5 {
            assert_eq!(r.peek_oldest(), Some(record(n, 3)));
            assert_eq!(r.pop_oldest(), Some(record(n, 3)));
        }
        assert!(r.is_empty());
        assert_eq!(r.pop_oldest(), None);
    }

    #[test]
    fn when_full_the_oldest_are_overwritten_and_counted() {
        // Room for four 8-byte records (10 bytes each with the header).
        let mut r = ring(40);
        for n in 0..4 {
            assert_eq!(r.push(&record(n, 8)), 0);
        }
        assert_eq!(r.push(&record(4, 8)), 1);
        assert_eq!(r.dropped(), 1);
        // A bigger one needs two to go.
        assert_eq!(r.push(&record(5, 17)), 2);
        assert_eq!(r.dropped(), 3);
        let mut out = Vec::new();
        while let Some(rec) = r.pop_oldest() {
            out.push(rec[0]);
        }
        assert_eq!(out, [3, 4, 5]);
    }

    #[test]
    fn records_wrap_round_the_end_intact() {
        let mut r = ring(23);
        let mut next = 0u8;
        let mut expected = std::collections::VecDeque::new();
        // Lengths that don't divide the capacity, so headers and bodies land
        // across the end in every position.
        for round in 0..200 {
            let len = 1 + (round * 7) % 9;
            let rec: Vec<u8> = (0..len).map(|i| next.wrapping_add(i as u8)).collect();
            next = next.wrapping_add(31);
            let dropped = r.push(&rec);
            for _ in 0..dropped {
                expected.pop_front();
            }
            expected.push_back(rec);
            if round % 3 == 0 {
                assert_eq!(r.pop_oldest(), expected.pop_front());
            }
            assert_eq!(r.len(), expected.len());
        }
        while let Some(rec) = r.pop_oldest() {
            assert_eq!(Some(rec), expected.pop_front());
        }
    }

    #[test]
    fn a_record_bigger_than_the_ring_is_dropped_alone() {
        let mut r = ring(10);
        r.push(&record(1, 3));
        assert_eq!(r.push(&record(2, 9)), 1);
        assert_eq!(r.dropped(), 1);
        assert_eq!(r.pop_oldest(), Some(record(1, 3)));
    }

    #[test]
    fn an_empty_record_is_kept() {
        let mut r = ring(10);
        r.push(&[]);
        assert_eq!(r.len(), 1);
        assert_eq!(r.pop_oldest(), Some(Vec::new()));
    }
}
