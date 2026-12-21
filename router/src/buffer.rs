//! The in-memory buffer between message handling and the database.
//!
//! Spec: router note, *Buffer and flush*.
//!
//! Rows wait here until the next flush. If the database is unreachable they
//! keep accumulating up to a memory cap, and then the oldest are dropped and
//! counted.
//!
//! Readings are held in fixed-size chunks. A chunk is one flush's worth of
//! rows, so each transaction has a predictable size, and because every chunk
//! is allocated at its full size up front, the bytes counted here are the
//! bytes actually allocated: a growing `Vec` could briefly hold twice the cap.

use std::collections::VecDeque;
use std::mem::size_of;
use std::sync::Arc;

use crate::series::SeriesEntry;

/// One numeric reading waiting to be stored.
#[derive(Clone, Debug)]
pub struct ReadingRow {
    /// The sample time, in milliseconds since the Unix epoch.
    pub time_ms: i64,
    /// The series it belongs to.
    pub series: Arc<SeriesEntry>,
    /// The value.
    pub value: f64,
}

/// One text value waiting to be stored.
#[derive(Clone, Debug)]
pub struct TextRow {
    /// The sample time, in milliseconds since the Unix epoch.
    pub time_ms: i64,
    /// The series it belongs to.
    pub series: Arc<SeriesEntry>,
    /// The value.
    pub value: String,
}

impl TextRow {
    fn bytes(&self) -> usize {
        size_of::<Self>() + self.value.len()
    }
}

/// The most text rows written in one flush.
const MAX_TEXTS_PER_BATCH: usize = 1_000;

/// One flush's worth of rows, taken out of the buffer.
#[derive(Debug, Default)]
pub struct Batch {
    /// Up to one chunk of readings.
    pub readings: Vec<ReadingRow>,
    /// Text values.
    pub texts: Vec<TextRow>,
    bytes: usize,
}

impl Batch {
    /// Whether there's nothing to write.
    pub fn is_empty(&self) -> bool {
        self.readings.is_empty() && self.texts.is_empty()
    }
}

/// Rows waiting for the database.
#[derive(Debug)]
pub struct Buffer {
    chunks: VecDeque<Vec<ReadingRow>>,
    texts: VecDeque<TextRow>,
    chunk_rows: usize,
    max_bytes: usize,
    /// Bytes held in `chunks` and `texts`.
    bytes: usize,
    /// Bytes held by a batch that's out being written.
    in_flight_bytes: usize,
    dropped: u64,
}

impl Buffer {
    /// A buffer that holds at most `max_bytes`, in chunks of at most
    /// `flush_max_rows` readings.
    pub fn new(max_bytes: usize, flush_max_rows: usize) -> Self {
        // With a very small cap, shrink the chunks so that dropping "the
        // oldest chunk" doesn't mean dropping everything.
        let rows_in_cap = max_bytes / size_of::<ReadingRow>();
        let chunk_rows = flush_max_rows.min(rows_in_cap / 4).max(1);
        Self {
            chunks: VecDeque::new(),
            texts: VecDeque::new(),
            chunk_rows,
            max_bytes,
            bytes: 0,
            in_flight_bytes: 0,
            dropped: 0,
        }
    }

    fn chunk_bytes(&self) -> usize {
        self.chunk_rows * size_of::<ReadingRow>()
    }

    /// Drops the oldest rows until `extra` more bytes fit under the cap.
    fn make_room(&mut self, extra: usize) {
        while self.bytes + self.in_flight_bytes + extra > self.max_bytes {
            if let Some(chunk) = self.chunks.pop_front() {
                self.bytes -= self.chunk_bytes();
                self.dropped += chunk.len() as u64;
            } else if let Some(text) = self.texts.pop_front() {
                self.bytes -= text.bytes();
                self.dropped += 1;
            } else {
                // Only a batch that's out being written is left, and that
                // can't be dropped from here.
                break;
            }
        }
    }

    /// Adds a reading. Returns `true` when that filled a chunk, which means a
    /// flush is due now instead of at the next interval.
    pub fn push_reading(&mut self, row: ReadingRow) -> bool {
        let needs_chunk = self
            .chunks
            .back()
            .is_none_or(|chunk| chunk.len() >= self.chunk_rows);
        if needs_chunk {
            let chunk_bytes = self.chunk_bytes();
            self.make_room(chunk_bytes);
            self.chunks.push_back(Vec::with_capacity(self.chunk_rows));
            self.bytes += chunk_bytes;
        }
        let chunk = self.chunks.back_mut().expect("a chunk was just ensured");
        chunk.push(row);
        chunk.len() >= self.chunk_rows
    }

    /// Adds a text value.
    pub fn push_text(&mut self, row: TextRow) {
        let bytes = row.bytes();
        self.make_room(bytes);
        self.bytes += bytes;
        self.texts.push_back(row);
    }

    /// Takes the oldest rows out to be written: one chunk of readings and up
    /// to 1,000 text values. `None` if the buffer is empty.
    ///
    /// The rows still count towards the cap until [`Buffer::batch_written`]
    /// or [`Buffer::return_batch`] is called.
    pub fn take_batch(&mut self) -> Option<Batch> {
        let mut batch = Batch::default();
        if let Some(chunk) = self.chunks.pop_front() {
            batch.bytes += self.chunk_bytes();
            batch.readings = chunk;
        }
        let texts = self.texts.len().min(MAX_TEXTS_PER_BATCH);
        batch.texts = self.texts.drain(..texts).collect();
        batch.bytes += batch.texts.iter().map(TextRow::bytes).sum::<usize>();

        if batch.is_empty() && batch.bytes == 0 {
            return None;
        }
        self.bytes -= batch.bytes;
        self.in_flight_bytes += batch.bytes;
        Some(batch)
    }

    /// The batch is in the database: forget it.
    pub fn batch_written(&mut self, batch: Batch) {
        self.in_flight_bytes -= batch.bytes;
    }

    /// The batch can never be written: forget it, and count `rows` of it as
    /// dropped.
    pub fn batch_abandoned(&mut self, batch: Batch, rows: u64) {
        self.in_flight_bytes -= batch.bytes;
        self.dropped += rows;
    }

    /// The write failed: put the batch back at the front, to be tried again.
    pub fn return_batch(&mut self, batch: Batch) {
        self.in_flight_bytes -= batch.bytes;
        self.bytes += batch.bytes;
        for text in batch.texts.into_iter().rev() {
            self.texts.push_front(text);
        }
        if batch.readings.capacity() > 0 {
            self.chunks.push_front(batch.readings);
        }
    }

    /// How many rows are waiting (not counting a batch that's out being
    /// written).
    pub fn len(&self) -> usize {
        self.chunks.iter().map(Vec::len).sum::<usize>() + self.texts.len()
    }

    /// Whether nothing is waiting.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Bytes held, including a batch that's out being written.
    pub fn bytes(&self) -> usize {
        self.bytes + self.in_flight_bytes
    }

    /// How many rows have been dropped at the cap since the last call.
    pub fn take_dropped(&mut self) -> u64 {
        std::mem::take(&mut self.dropped)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::series::{Kind, Registry};
    use telemetry_spec::{DeviceId, SensorId};

    const ROW: usize = size_of::<ReadingRow>();

    fn entry(kind: Kind) -> Arc<SeriesEntry> {
        Registry::default()
            .resolve(
                &DeviceId::new("sigen_inverter").unwrap(),
                &SensorId::new("pv_power_w").unwrap(),
                kind,
            )
            .unwrap()
    }

    fn reading(time_ms: i64) -> ReadingRow {
        ReadingRow {
            time_ms,
            series: entry(Kind::Numeric),
            value: time_ms as f64,
        }
    }

    fn text(time_ms: i64, value: &str) -> TextRow {
        TextRow {
            time_ms,
            series: entry(Kind::Text),
            value: value.to_owned(),
        }
    }

    fn times(batch: &Batch) -> Vec<i64> {
        batch.readings.iter().map(|row| row.time_ms).collect()
    }

    #[test]
    fn a_reading_row_is_24_bytes() {
        // The sizing in the notes (150MB holds days of inverter data) depends
        // on rows staying small.
        assert_eq!(ROW, 24);
    }

    #[test]
    fn rows_come_out_in_order_one_chunk_at_a_time() {
        let mut buffer = Buffer::new(1_000_000, 3);
        for t in 0..7 {
            buffer.push_reading(reading(t));
        }
        assert_eq!(buffer.len(), 7);

        let mut seen = Vec::new();
        let mut sizes = Vec::new();
        while let Some(batch) = buffer.take_batch() {
            sizes.push(batch.readings.len());
            seen.extend(times(&batch));
            buffer.batch_written(batch);
        }
        assert_eq!(seen, [0, 1, 2, 3, 4, 5, 6]);
        assert_eq!(sizes, [3, 3, 1], "no flush is bigger than the row limit");
        assert!(buffer.is_empty());
        assert_eq!(buffer.bytes(), 0);
    }

    #[test]
    fn push_says_when_a_chunk_fills() {
        let mut buffer = Buffer::new(1_000_000, 3);
        assert!(!buffer.push_reading(reading(0)));
        assert!(!buffer.push_reading(reading(1)));
        assert!(buffer.push_reading(reading(2)), "the third row fills it");
        assert!(!buffer.push_reading(reading(3)));
    }

    #[test]
    fn a_failed_write_goes_back_to_the_front() {
        let mut buffer = Buffer::new(1_000_000, 3);
        for t in 0..4 {
            buffer.push_reading(reading(t));
        }
        buffer.push_text(text(0, "V1"));
        let bytes_before = buffer.bytes();

        let batch = buffer.take_batch().unwrap();
        assert_eq!(times(&batch), [0, 1, 2]);
        assert_eq!(buffer.bytes(), bytes_before, "in flight still counts");
        // More arrives while the write is failing.
        buffer.push_reading(reading(4));
        buffer.return_batch(batch);

        let mut seen = Vec::new();
        let mut texts = 0;
        while let Some(batch) = buffer.take_batch() {
            seen.extend(times(&batch));
            texts += batch.texts.len();
            buffer.batch_written(batch);
        }
        assert_eq!(seen, [0, 1, 2, 3, 4], "nothing lost or reordered");
        assert_eq!(texts, 1);
        assert_eq!(buffer.bytes(), 0);
    }

    #[test]
    fn at_the_cap_the_oldest_rows_are_dropped_and_counted() {
        // Room for exactly 4 chunks of 2 rows.
        let mut buffer = Buffer::new(8 * ROW, 2);
        for t in 0..8 {
            buffer.push_reading(reading(t));
        }
        assert_eq!(buffer.take_dropped(), 0);
        assert_eq!(buffer.bytes(), 8 * ROW);

        // The ninth row needs a fifth chunk, so the oldest chunk goes.
        buffer.push_reading(reading(8));
        assert_eq!(buffer.take_dropped(), 2);
        assert_eq!(buffer.take_dropped(), 0, "the count resets once read");
        assert!(buffer.bytes() <= 8 * ROW, "never over the cap");

        let mut seen = Vec::new();
        while let Some(batch) = buffer.take_batch() {
            seen.extend(times(&batch));
            buffer.batch_written(batch);
        }
        assert_eq!(seen, [2, 3, 4, 5, 6, 7, 8], "the newest rows survive");
    }

    #[test]
    fn it_never_holds_more_than_the_cap_however_much_arrives() {
        let cap = 100 * ROW;
        let mut buffer = Buffer::new(cap, 5_000);
        for t in 0..10_000 {
            buffer.push_reading(reading(t));
            assert!(buffer.bytes() <= cap);
        }
        let dropped = buffer.take_dropped();
        assert_eq!(dropped as usize + buffer.len(), 10_000);
        assert!(buffer.len() >= 50, "most of the cap is in use");

        // What's left is the newest data.
        let mut last = None;
        while let Some(batch) = buffer.take_batch() {
            last = times(&batch).last().copied().or(last);
            buffer.batch_written(batch);
        }
        assert_eq!(last, Some(9_999));
    }

    #[test]
    fn a_batch_being_written_is_not_dropped() {
        // Room for 8 chunks of 2 rows.
        let mut buffer = Buffer::new(16 * ROW, 2);
        buffer.push_reading(reading(0));
        buffer.push_reading(reading(1));
        let in_flight = buffer.take_batch().unwrap();
        assert_eq!(times(&in_flight), [0, 1]);

        // Fill up behind it, well past the cap.
        for t in 2..30 {
            buffer.push_reading(reading(t));
            assert!(buffer.bytes() <= 16 * ROW);
        }
        // Rows were dropped, but only from what was waiting: the batch out
        // being written wasn't touched or counted.
        let dropped = buffer.take_dropped();
        assert!(dropped > 0);
        assert_eq!(dropped as usize + buffer.len(), 28);
        assert_eq!(times(&in_flight), [0, 1]);
        buffer.batch_written(in_flight);
    }

    #[test]
    fn text_values_are_buffered_and_counted_by_their_length() {
        let mut buffer = Buffer::new(1_000_000, 10);
        buffer.push_text(text(0, "V100R001C22SPC116"));
        assert_eq!(buffer.bytes(), size_of::<TextRow>() + 17);
        assert_eq!(buffer.len(), 1);

        let batch = buffer.take_batch().unwrap();
        assert!(batch.readings.is_empty());
        assert_eq!(batch.texts[0].value, "V100R001C22SPC116");
        buffer.batch_written(batch);
        assert_eq!(buffer.bytes(), 0);
        assert!(buffer.take_batch().is_none());
    }

    #[test]
    fn text_values_are_dropped_at_the_cap_too() {
        let one = size_of::<TextRow>() + 4;
        let mut buffer = Buffer::new(3 * one, 10);
        for t in 0..5 {
            buffer.push_text(text(t, "abcd"));
        }
        assert_eq!(buffer.take_dropped(), 2);
        let batch = buffer.take_batch().unwrap();
        let kept: Vec<i64> = batch.texts.iter().map(|row| row.time_ms).collect();
        assert_eq!(kept, [2, 3, 4]);
    }
}
