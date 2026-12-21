//! The payload's `ts` field.
//!
//! Spec: *Timestamps*.

use std::fmt;
use std::str::FromStr;

use serde::de::{self, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use time::{Date, Month, OffsetDateTime, PrimitiveDateTime, Time, UtcOffset};

/// Why a value can't be a [`Timestamp`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TimestampError {
    /// The text isn't exactly `YYYY-MM-DDTHH:MM:SS.mmmZ`.
    BadFormat,
    /// The text has the right shape but names a date or time that doesn't
    /// exist, for example month 13 or 30 February.
    OutOfRange,
    /// The instant falls outside years 0000 to 9999, which the four-digit year
    /// can't express.
    YearOutOfRange,
}

impl fmt::Display for TimestampError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BadFormat => write!(f, "not in the form YYYY-MM-DDTHH:MM:SS.mmmZ"),
            Self::OutOfRange => write!(f, "not a real date or time"),
            Self::YearOutOfRange => write!(f, "outside years 0000 to 9999"),
        }
    }
}

impl std::error::Error for TimestampError {}

/// When a reading was taken: a UTC instant with millisecond resolution.
///
/// On the wire it is always exactly `YYYY-MM-DDTHH:MM:SS.mmmZ`, for example
/// `2026-12-19T01:40:00.000Z`. Parsing accepts only that form: no other
/// offset, no missing or extra fraction digits, no lowercase `t` or `z`.
///
/// This is the sample time from the device's SNTP-synced clock, not the send
/// time, so buffered readings replayed later keep the right time.
///
/// Spec: *Timestamps*.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Timestamp(OffsetDateTime);

impl Timestamp {
    /// Converts `t` to UTC and truncates it to whole milliseconds.
    pub fn new(t: OffsetDateTime) -> Result<Self, TimestampError> {
        let utc = t
            .checked_to_offset(UtcOffset::UTC)
            .ok_or(TimestampError::YearOutOfRange)?;
        if !(0..=9999).contains(&utc.year()) {
            return Err(TimestampError::YearOutOfRange);
        }
        let whole_millis = u32::from(utc.millisecond()) * 1_000_000;
        let truncated = utc
            .replace_nanosecond(whole_millis)
            .map_err(|_| TimestampError::OutOfRange)?;
        Ok(Self(truncated))
    }

    /// Builds a timestamp from milliseconds since the Unix epoch.
    pub fn from_unix_millis(millis: i64) -> Result<Self, TimestampError> {
        let t = OffsetDateTime::from_unix_timestamp_nanos(i128::from(millis) * 1_000_000)
            .map_err(|_| TimestampError::YearOutOfRange)?;
        Self::new(t)
    }

    /// Milliseconds since the Unix epoch.
    pub fn unix_millis(self) -> i64 {
        // Years 0000 to 9999 are about ±2.5e14 ms from the epoch, well inside
        // an i64.
        (self.0.unix_timestamp_nanos() / 1_000_000) as i64
    }

    /// The instant as a [`time::OffsetDateTime`] in UTC.
    pub fn as_offset_date_time(self) -> OffsetDateTime {
        self.0
    }
}

impl TryFrom<OffsetDateTime> for Timestamp {
    type Error = TimestampError;

    fn try_from(t: OffsetDateTime) -> Result<Self, Self::Error> {
        Self::new(t)
    }
}

impl From<Timestamp> for OffsetDateTime {
    fn from(ts: Timestamp) -> Self {
        ts.0
    }
}

impl fmt::Display for Timestamp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let t = self.0;
        write!(
            f,
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
            t.year(),
            u8::from(t.month()),
            t.day(),
            t.hour(),
            t.minute(),
            t.second(),
            t.millisecond(),
        )
    }
}

/// Reads a fixed-width run of ASCII digits.
fn digits(bytes: &[u8]) -> Result<u32, TimestampError> {
    bytes.iter().try_fold(0u32, |acc, b| {
        if b.is_ascii_digit() {
            Ok(acc * 10 + u32::from(b - b'0'))
        } else {
            Err(TimestampError::BadFormat)
        }
    })
}

impl FromStr for Timestamp {
    type Err = TimestampError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        // YYYY-MM-DDTHH:MM:SS.mmmZ
        // 0123456789012345678901234
        let b = s.as_bytes();
        if b.len() != 24 {
            return Err(TimestampError::BadFormat);
        }
        let separators = [
            (4, b'-'),
            (7, b'-'),
            (10, b'T'),
            (13, b':'),
            (16, b':'),
            (19, b'.'),
            (23, b'Z'),
        ];
        if separators.iter().any(|&(index, byte)| b[index] != byte) {
            return Err(TimestampError::BadFormat);
        }

        let year = digits(&b[0..4])?;
        let month = digits(&b[5..7])?;
        let day = digits(&b[8..10])?;
        let hour = digits(&b[11..13])?;
        let minute = digits(&b[14..16])?;
        let second = digits(&b[17..19])?;
        let millis = digits(&b[20..23])?;

        // Every group is at most four digits, so these narrowing casts can't
        // truncate.
        let month = Month::try_from(month as u8).map_err(|_| TimestampError::OutOfRange)?;
        let date = Date::from_calendar_date(year as i32, month, day as u8)
            .map_err(|_| TimestampError::OutOfRange)?;
        let time = Time::from_hms_milli(hour as u8, minute as u8, second as u8, millis as u16)
            .map_err(|_| TimestampError::OutOfRange)?;
        Ok(Self(PrimitiveDateTime::new(date, time).assume_utc()))
    }
}

impl Serialize for Timestamp {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Timestamp {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct TimestampVisitor;

        impl Visitor<'_> for TimestampVisitor {
            type Value = Timestamp;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a UTC timestamp like 2026-12-19T01:40:00.000Z")
            }

            fn visit_str<E: de::Error>(self, v: &str) -> Result<Timestamp, E> {
                v.parse().map_err(E::custom)
            }
        }

        deserializer.deserialize_str(TimestampVisitor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXAMPLE: &str = "2026-12-19T01:40:00.000Z";

    #[test]
    fn the_spec_example_round_trips_exactly() {
        let ts: Timestamp = EXAMPLE.parse().unwrap();
        assert_eq!(ts.to_string(), EXAMPLE);
    }

    #[test]
    fn milliseconds_are_kept() {
        let text = "2026-12-19T01:40:00.123Z";
        let ts: Timestamp = text.parse().unwrap();
        assert_eq!(ts.to_string(), text);
        assert_eq!(ts.as_offset_date_time().millisecond(), 123);
    }

    #[test]
    fn unix_millis_round_trip() {
        let ts: Timestamp = EXAMPLE.parse().unwrap();
        assert_eq!(ts.unix_millis(), 1_797_644_400_000);
        assert_eq!(Timestamp::from_unix_millis(ts.unix_millis()).unwrap(), ts);
        assert_eq!(
            Timestamp::from_unix_millis(0).unwrap().to_string(),
            "1970-01-01T00:00:00.000Z"
        );
    }

    #[test]
    fn new_converts_to_utc_and_truncates_to_millis() {
        let local = PrimitiveDateTime::new(
            Date::from_calendar_date(2026, Month::December, 19).unwrap(),
            Time::from_hms_nano(14, 40, 0, 123_999_999).unwrap(),
        )
        .assume_offset(UtcOffset::from_hms(13, 0, 0).unwrap());
        let ts = Timestamp::new(local).unwrap();
        assert_eq!(ts.to_string(), "2026-12-19T01:40:00.123Z");
    }

    #[test]
    fn truncation_before_the_epoch_goes_to_the_earlier_millisecond() {
        let just_before = OffsetDateTime::from_unix_timestamp_nanos(-1).unwrap();
        let ts = Timestamp::new(just_before).unwrap();
        assert_eq!(ts.to_string(), "1969-12-31T23:59:59.999Z");
        assert_eq!(ts.unix_millis(), -1);
    }

    #[test]
    fn rejects_anything_but_the_exact_form() {
        for bad in [
            "",
            "2026-12-19T01:40:00Z",          // no fraction
            "2026-12-19T01:40:00.0Z",        // too few fraction digits
            "2026-12-19T01:40:00.000000Z",   // too many fraction digits
            "2026-12-19T01:40:00.000+00:00", // an offset, even a zero one
            "2026-12-19T14:40:00.000+13:00", // local time
            "2026-12-19T01:40:00.000",       // no zone
            "2026-12-19 01:40:00.000Z",      // space, not T
            "2026-12-19t01:40:00.000z",      // lowercase
            "2026-12-19T01:40:00,000Z",      // comma
            " 2026-12-19T01:40:00.000Z",     // padding
            "2026-12-19T01:40:00.000Z ",
            "2026-12-19T01:40:0a.000Z", // not digits
            "+026-12-19T01:40:00.000Z", // a sign where a digit belongs
            "1797644400000",            // epoch millis
        ] {
            assert_eq!(
                bad.parse::<Timestamp>(),
                Err(TimestampError::BadFormat),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn rejects_dates_and_times_that_do_not_exist() {
        for bad in [
            "2026-13-19T01:40:00.000Z",
            "2026-00-19T01:40:00.000Z",
            "2026-02-30T01:40:00.000Z",
            "2026-12-19T24:00:00.000Z",
            "2026-12-19T01:60:00.000Z",
            "2026-12-19T01:40:60.000Z", // no leap seconds
        ] {
            assert_eq!(
                bad.parse::<Timestamp>(),
                Err(TimestampError::OutOfRange),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn rejects_years_the_format_cannot_express() {
        let far_future = 253_402_300_800_000; // 10000-01-01T00:00:00Z
        assert_eq!(
            Timestamp::from_unix_millis(far_future),
            Err(TimestampError::YearOutOfRange)
        );
        assert!(Timestamp::from_unix_millis(far_future - 1).is_ok());
        assert_eq!(
            Timestamp::from_unix_millis(i64::MAX),
            Err(TimestampError::YearOutOfRange)
        );
    }

    #[test]
    fn serde_uses_the_wire_form() {
        let ts: Timestamp = EXAMPLE.parse().unwrap();
        let json = serde_json::to_string(&ts).unwrap();
        assert_eq!(json, format!("\"{EXAMPLE}\""));
        assert_eq!(serde_json::from_str::<Timestamp>(&json).unwrap(), ts);
        assert!(serde_json::from_str::<Timestamp>("\"2026-12-19T01:40:00Z\"").is_err());
        assert!(serde_json::from_str::<Timestamp>("1797644400000").is_err());
    }

    #[test]
    fn ordering_follows_time() {
        let earlier: Timestamp = "2026-12-19T01:40:00.000Z".parse().unwrap();
        let later: Timestamp = "2026-12-19T01:40:00.001Z".parse().unwrap();
        assert!(earlier < later);
    }
}
