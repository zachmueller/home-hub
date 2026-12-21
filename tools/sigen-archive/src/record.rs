//! Records: one tick's raw blocks, with the host time they were read at.

use std::io::{self, Read};
use std::ops::Range;

use anyhow::{Result, bail};
use sigen_core::plan::BLOCKS;
use sigen_core::publish::Sample;

use crate::manifest::{HEADER_LEN, Manifest};

/// One record: what one tick of the old logger read.
#[derive(Clone, Debug, PartialEq)]
pub struct Record {
    /// The Pi's clock when the tick started, in Unix seconds.
    pub host_time_s: f64,
    /// Which manifest blocks are present, one bit each.
    pub mask: u16,
    /// The tick's read time, in ms (capped at 65535).
    pub latency_ms: u16,
    payload: Vec<u8>,
    /// Where each block (by index into [`BLOCKS`]) sits in `payload`.
    spans: [Option<Range<usize>>; BLOCKS.len()],
}

impl Record {
    /// Builds a record from blocks indexed like [`BLOCKS`]. For tests and
    /// fixtures: the archive's own records come from [`Records`].
    pub fn new(
        manifest: &Manifest,
        host_time_s: f64,
        latency_ms: u16,
        blocks: &[Option<&[u8]>; BLOCKS.len()],
    ) -> Self {
        let mut mask = 0;
        let mut payload = Vec::new();
        for index in 0..manifest.block_count() {
            if let Some(bytes) = blocks[manifest.core_index(index)] {
                assert_eq!(
                    bytes.len(),
                    manifest.size(index),
                    "a block of the wrong size"
                );
                mask |= 1 << index;
                payload.extend_from_slice(bytes);
            }
        }
        Self::from_parts(manifest, host_time_s, mask, latency_ms, payload)
            .expect("the sizes were checked")
    }

    fn from_parts(
        manifest: &Manifest,
        host_time_s: f64,
        mask: u16,
        latency_ms: u16,
        payload: Vec<u8>,
    ) -> Result<Self> {
        if mask & !manifest.known_mask() != 0 {
            bail!("mask {mask:#x} names blocks this plan doesn't have");
        }
        let mut spans: [Option<Range<usize>>; BLOCKS.len()] = Default::default();
        let mut offset = 0;
        for index in 0..manifest.block_count() {
            if mask >> index & 1 == 1 {
                let size = manifest.size(index);
                spans[manifest.core_index(index)] = Some(offset..offset + size);
                offset += size;
            }
        }
        if offset != payload.len() {
            bail!(
                "mask {mask:#x} needs {offset} payload bytes, and the record has {}",
                payload.len()
            );
        }
        Ok(Self {
            host_time_s,
            mask,
            latency_ms,
            payload,
            spans,
        })
    }

    /// The host time in Unix milliseconds, rounded to the nearest.
    pub fn ts_ms(&self) -> i64 {
        (self.host_time_s * 1000.0).round() as i64
    }

    /// Block `index` (into [`BLOCKS`]), if it was read this tick.
    pub fn block(&self, index: usize) -> Option<&[u8]> {
        self.spans[index].clone().map(|span| &self.payload[span])
    }

    /// Whether any block was read. An outage probe that got no answer is
    /// written as a record with none.
    pub fn has_data(&self) -> bool {
        self.mask != 0
    }

    /// The record as a [`Sample`] for the [`sigen_core::publish::Publisher`],
    /// at its host time.
    pub fn sample(&self) -> Sample<'_> {
        let mut sample = Sample::new(self.ts_ms());
        for (index, block) in sample.blocks.iter_mut().enumerate() {
            *block = self.block(index);
        }
        sample
    }

    /// The record's bytes as stored: the header, then the payload.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(HEADER_LEN + self.payload.len());
        out.extend_from_slice(&self.host_time_s.to_be_bytes());
        out.extend_from_slice(&self.mask.to_be_bytes());
        out.extend_from_slice(&self.latency_ms.to_be_bytes());
        out.extend_from_slice(&self.payload);
        out
    }
}

/// The records in one file, in order.
///
/// A record cut short at the end of the file (the logger was killed while
/// writing it) ends the iteration, as in `decode.py`, and is reported by
/// [`Records::torn`]. A gzip or read error is an error.
pub struct Records<R> {
    reader: R,
    manifest: Manifest,
    torn: bool,
    done: bool,
}

impl<R: Read> Records<R> {
    /// Reads records from `reader` (already decompressed).
    pub fn new(reader: R, manifest: &Manifest) -> Self {
        Self {
            reader,
            manifest: manifest.clone(),
            torn: false,
            done: false,
        }
    }

    /// Whether the file ended in the middle of a record.
    pub fn torn(&self) -> bool {
        self.torn
    }

    /// Reads up to `buf.len()` bytes, stopping only at the end of the file.
    fn fill(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let mut filled = 0;
        while filled < buf.len() {
            match self.reader.read(&mut buf[filled..]) {
                Ok(0) => break,
                Ok(n) => filled += n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        Ok(filled)
    }

    fn next_record(&mut self) -> Result<Option<Record>> {
        let mut header = [0; HEADER_LEN];
        let got = self.fill(&mut header)?;
        if got < HEADER_LEN {
            self.torn = got > 0;
            return Ok(None);
        }
        let host_time_s = f64::from_be_bytes(header[0..8].try_into().unwrap());
        let mask = u16::from_be_bytes([header[8], header[9]]);
        let latency_ms = u16::from_be_bytes([header[10], header[11]]);
        if mask & !self.manifest.known_mask() != 0 {
            bail!("mask {mask:#x} names blocks this plan doesn't have");
        }
        let need: usize = (0..self.manifest.block_count())
            .filter(|i| mask >> i & 1 == 1)
            .map(|i| self.manifest.size(i))
            .sum();
        let mut payload = vec![0; need];
        if self.fill(&mut payload)? < need {
            self.torn = true;
            return Ok(None);
        }
        Record::from_parts(&self.manifest, host_time_s, mask, latency_ms, payload).map(Some)
    }
}

impl<R: Read> Iterator for Records<R> {
    type Item = Result<Record>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.done {
            return None;
        }
        let next = self.next_record().transpose();
        if !matches!(next, Some(Ok(_))) {
            self.done = true;
        }
        next
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::tests::example;
    use sigen_core::fields::{Value, by_sensor_id};
    use sigen_core::plan::block;
    use sigen_core::testing::RegisterImage;

    fn manifest() -> Manifest {
        Manifest::parse(&example().to_string()).unwrap()
    }

    fn fast(image: &RegisterImage) -> [Option<&[u8]>; BLOCKS.len()] {
        let mut blocks = [None; BLOCKS.len()];
        for index in [block::PLANT_LIVE, block::PLANT_ENERGY, block::INV_AC_DC] {
            blocks[index] = Some(image.block(index));
        }
        blocks
    }

    #[test]
    fn records_round_trip_and_decode_with_sigen_core() {
        let manifest = manifest();
        let mut image = RegisterImage::new();
        image.set("pv_power_w", 3412.0).set("battery_soc_pct", 78.5);
        let mut blocks = fast(&image);
        blocks[block::PLANT_CONFIG] = Some(image.block(block::PLANT_CONFIG));
        let a = Record::new(&manifest, 1_797_644_400.25, 87, &blocks);
        let b = Record::new(&manifest, 1_797_644_402.5, 12_526, &[None; BLOCKS.len()]);
        assert_eq!(a.mask, 0b10_0111);
        let mut bytes = a.encode();
        bytes.extend(b.encode());

        let records: Vec<Record> = Records::new(&bytes[..], &manifest)
            .collect::<Result<_>>()
            .unwrap();
        assert_eq!(records, [a.clone(), b]);
        assert_eq!(records[0].ts_ms(), 1_797_644_400_250);
        assert!(!records[1].has_data());
        let pv = by_sensor_id("pv_power_w").unwrap();
        assert_eq!(
            pv.value(records[0].block(block::PLANT_LIVE).unwrap()),
            Some(Value::Number(3412.0))
        );
        assert_eq!(records[0].block(block::INV_BATTERY), None);
        assert!(records[0].sample().blocks[block::PLANT_CONFIG].is_some());
    }

    #[test]
    fn a_torn_last_record_ends_the_file() {
        let manifest = manifest();
        let image = RegisterImage::new();
        let a = Record::new(&manifest, 1.0, 1, &fast(&image));
        let mut bytes = a.encode();
        bytes.extend(&a.encode()[..100]);
        let mut records = Records::new(&bytes[..], &manifest);
        assert_eq!(records.next().unwrap().unwrap(), a);
        assert!(records.next().is_none());
        assert!(records.torn());

        // A torn header too.
        let mut bytes = a.encode();
        bytes.extend([0; 5]);
        let mut records = Records::new(&bytes[..], &manifest);
        assert_eq!(records.by_ref().count(), 1);
        assert!(records.torn());
    }

    #[test]
    fn an_unknown_block_bit_is_an_error() {
        let manifest = manifest();
        let mut bytes = 1.0f64.to_be_bytes().to_vec();
        bytes.extend(0b100_0000u16.to_be_bytes());
        bytes.extend(0u16.to_be_bytes());
        let mut records = Records::new(&bytes[..], &manifest);
        assert!(records.next().unwrap().is_err());
        assert!(records.next().is_none());
    }
}
