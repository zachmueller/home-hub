//! Where the fake's register blocks come from: a fixed image, or the
//! archive replayed against the clock.

use std::time::Instant;

use sigen_archive::Record;
use sigen_core::plan::{BLOCKS, block};
use sigen_core::testing::RegisterImage;

/// What a read of one block gets.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    /// These bytes.
    Data(Vec<u8>),
    /// No answer at all, as from a device that has stopped responding.
    Silence,
}

/// The register blocks the fake serves.
#[derive(Clone, Debug)]
pub enum Source {
    /// The same image every time.
    Fixed(RegisterImage),
    /// The archive, replayed.
    Replay(Replay),
}

impl Source {
    /// What a read of block `index` (into [`BLOCKS`]) gets now.
    pub fn answer(&self, index: usize, identity: &[u8], now: Instant) -> Answer {
        if index == block::IDENTITY {
            return Answer::Data(identity.to_vec());
        }
        match self {
            Self::Fixed(image) => Answer::Data(image.block(index).to_vec()),
            Self::Replay(replay) => replay.answer(index, now),
        }
    }

    /// Where the replay is, in archive host time, or `None` for a fixed
    /// image.
    pub fn archive_time_s(&self, now: Instant) -> Option<f64> {
        match self {
            Self::Fixed(_) => None,
            Self::Replay(replay) => Some(replay.archive_time_s(now)),
        }
    }
}

/// The archive's records replayed in real time, or faster.
///
/// Archive time runs from the first record's host time (or `start_s`) at
/// `speed` times real time, from when the replay was created. A read gets
/// each block as it was last read at or before that moment, so a slow block
/// keeps its last value between reads, as the device's registers do.
///
/// Where the archive has no data for that moment, the fake doesn't answer:
/// the old logger wrote empty records while the device wasn't answering,
/// and nothing at all while the logger itself was down. So the latest
/// record must have data and be at most `max_gap_s` old.
#[derive(Clone, Debug)]
pub struct Replay {
    records: Vec<Record>,
    /// For each block, the indexes of the records that have it.
    by_block: Vec<Vec<usize>>,
    start_s: f64,
    speed: f64,
    origin: Instant,
    looped: bool,
    max_gap_s: f64,
}

impl Replay {
    /// Replays `records` (oldest first) from `start_s` at `speed`. With
    /// `looped`, it starts again from the beginning after the last record.
    pub fn new(records: Vec<Record>, start_s: Option<f64>, speed: f64, looped: bool) -> Self {
        assert!(!records.is_empty(), "nothing to replay");
        assert!(speed > 0.0, "the speed must be positive");
        let mut by_block = vec![Vec::new(); BLOCKS.len()];
        for (i, record) in records.iter().enumerate() {
            for (index, list) in by_block.iter_mut().enumerate() {
                if record.block(index).is_some() {
                    list.push(i);
                }
            }
        }
        Self {
            start_s: start_s.unwrap_or(records[0].host_time_s),
            records,
            by_block,
            speed,
            origin: Instant::now(),
            looped,
            max_gap_s: 10.0,
        }
    }

    /// The first and last records' host times.
    pub fn span_s(&self) -> (f64, f64) {
        (
            self.records[0].host_time_s,
            self.records[self.records.len() - 1].host_time_s,
        )
    }

    /// Where the replay is, in archive host time.
    pub fn archive_time_s(&self, now: Instant) -> f64 {
        let elapsed = now.saturating_duration_since(self.origin).as_secs_f64();
        let t = self.start_s + elapsed * self.speed;
        let (first, last) = self.span_s();
        if self.looped && t > last {
            // A record's worth of slack, so the wrap doesn't repeat the last.
            let period = last - first + 2.0;
            first + (t - first) % period
        } else {
            t
        }
    }

    /// The index of the last record at or before `t`. Before the first
    /// record, the first one stands in, so a replay started a moment
    /// before it doesn't open with silence.
    fn latest(&self, t: f64) -> usize {
        let after = self.records.partition_point(|r| r.host_time_s <= t);
        after.saturating_sub(1)
    }

    fn answer(&self, index: usize, now: Instant) -> Answer {
        let t = self.archive_time_s(now);
        let latest = self.latest(t);
        let record = &self.records[latest];
        if !record.has_data() || t - record.host_time_s > self.max_gap_s {
            return Answer::Silence;
        }
        let list = &self.by_block[index];
        let reads = list.partition_point(|&i| i <= latest);
        match reads.checked_sub(1) {
            Some(i) => Answer::Data(self.records[list[i]].block(index).unwrap().to_vec()),
            // Never read so far in this replay: the device would still
            // answer, with whatever it holds. The first read will do.
            None => list.first().map_or(Answer::Silence, |&i| {
                Answer::Data(self.records[i].block(index).unwrap().to_vec())
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::time::Duration;

    use super::*;

    fn sunny() -> Vec<Record> {
        let dir =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../sigen-archive/tests/fixtures/sunny");
        let archive = sigen_archive::Archive::open(&dir).unwrap();
        let file = &archive.files()[0];
        file.read_all(&archive.manifest_for(file).unwrap()).unwrap()
    }

    /// The answer at `t_s` seconds into a 1x replay.
    fn at(replay: &Replay, index: usize, t_s: f64) -> Answer {
        replay.answer(index, replay.origin + Duration::from_secs_f64(t_s))
    }

    #[test]
    fn a_slow_block_keeps_its_last_value_between_reads() {
        let records = sunny();
        let replay = Replay::new(records.clone(), None, 1.0, false);
        let reads: Vec<&Record> = records
            .iter()
            .filter(|r| r.block(block::INV_BATTERY).is_some())
            .collect();
        assert!(reads.len() >= 5);
        let t0 = records[0].host_time_s;
        let (a, b) = (reads[1], reads[2]);
        let mid = (a.host_time_s + b.host_time_s) / 2.0 - t0;
        assert_eq!(
            at(&replay, block::INV_BATTERY, mid),
            Answer::Data(a.block(block::INV_BATTERY).unwrap().to_vec())
        );
        assert_eq!(
            at(&replay, block::INV_BATTERY, b.host_time_s - t0 + 0.1),
            Answer::Data(b.block(block::INV_BATTERY).unwrap().to_vec())
        );
        // Before its first read, the first read stands in.
        assert_eq!(
            at(&replay, block::INV_BATTERY, 0.0),
            Answer::Data(reads[0].block(block::INV_BATTERY).unwrap().to_vec())
        );
    }

    #[test]
    fn a_gap_in_the_archive_is_silence() {
        let mut records = sunny();
        // Take out a minute, as if the logger had been down.
        let t0 = records[0].host_time_s;
        records.retain(|r| r.host_time_s - t0 < 60.0 || r.host_time_s - t0 > 120.0);
        let replay = Replay::new(records, None, 1.0, false);
        assert!(matches!(
            at(&replay, block::PLANT_LIVE, 30.0),
            Answer::Data(_)
        ));
        assert_eq!(at(&replay, block::PLANT_LIVE, 90.0), Answer::Silence);
        assert!(matches!(
            at(&replay, block::PLANT_LIVE, 125.0),
            Answer::Data(_)
        ));
        // After the end, without looping: silence.
        assert_eq!(at(&replay, block::PLANT_LIVE, 3600.0), Answer::Silence);
        // Before the first record, the first one stands in.
        let early = Replay::new(sunny(), Some(t0 - 5.0), 1.0, false);
        assert!(matches!(
            at(&early, block::PLANT_LIVE, 0.0),
            Answer::Data(_)
        ));
    }

    #[test]
    fn a_looped_replay_starts_again() {
        let records = sunny();
        let replay = Replay::new(records.clone(), None, 1.0, true);
        let (first, last) = replay.span_s();
        let period = last - first + 2.0;
        let t = replay.archive_time_s(replay.origin + Duration::from_secs_f64(period + 5.0));
        assert!((t - (first + 5.0)).abs() < 1e-6, "{t}");
        assert!(matches!(
            at(&replay, block::PLANT_LIVE, period + 5.0),
            Answer::Data(_)
        ));
    }
}
