//! The provisioning record: how a device's credential and settings get into
//! its encrypted NVS (decision 58, `docs/security.md`).
//!
//! NVS is encrypted with a key only the chip knows, so the Mac can't write
//! it. Instead the Mac writes this record, over USB with `espflash
//! write-bin`, into the first sector of the device's `spare` partition (the
//! "mailbox"). On its next boot the firmware reads the record, copies each
//! value into NVS, reads them back, and erases the sector, so the plaintext
//! is in flash only until then.
//!
//! # Format (version 1)
//!
//! | Offset | Size | What |
//! |---|---|---|
//! | 0 | 8 | [`MAGIC`]: `HHPROV`, a zero byte, and the version (1) |
//! | 8 | 4 | `n`, the length of the entries, little-endian |
//! | 12 | `n` | The entries, one after another |
//! | 12 + `n` | 4 | CRC-32 (IEEE) of bytes 8 to 12 + `n`, little-endian |
//!
//! The rest of the sector is `0xFF`, as erased flash is. An entry is a key
//! length (1 byte), the key (ASCII), a value length (2 bytes,
//! little-endian) and the value. A sector that doesn't start with the magic
//! holds no record: an erased one is all `0xFF`.
//!
//! No I/O and no dependencies, so it builds for the ESP32 unchanged and is
//! tested here.

use std::fmt;

/// The mailbox is one flash sector.
pub const SECTOR: usize = 4096;

/// The record's first 8 bytes, which end with the format's version.
pub const MAGIC: [u8; 8] = *b"HHPROV\x00\x01";

/// What a record can set. Each is also an NVS key (at most 15 characters)
/// in the firmware's namespace.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Key {
    /// The device's client certificate (PEM), whose common name is its MQTT
    /// login.
    TlsCert,
    /// Its private key (PEM).
    TlsKey,
    /// The inverter's Modbus address, overriding the build's default.
    ModbusHost,
    /// Seconds between samples: `1` or `2`.
    SamplePeriod,
}

impl Key {
    /// Every key, in the order a record holds them.
    pub const ALL: [Key; 4] = [
        Key::TlsCert,
        Key::TlsKey,
        Key::ModbusHost,
        Key::SamplePeriod,
    ];

    /// Its name, in the record and in NVS.
    pub fn name(self) -> &'static str {
        match self {
            Key::TlsCert => "tls_cert",
            Key::TlsKey => "tls_key",
            Key::ModbusHost => "modbus_host",
            Key::SamplePeriod => "sample_period",
        }
    }

    /// The key with this name.
    pub fn from_name(name: &str) -> Option<Key> {
        Key::ALL.into_iter().find(|key| key.name() == name)
    }

    /// Checks a value for this key.
    fn check(self, value: &[u8]) -> Result<(), Error> {
        let bad = |why: &'static str| Err(Error::BadValue(self, why));
        match self {
            Key::TlsCert => pem(value, "CERTIFICATE").or_else(bad),
            Key::TlsKey => pem(value, "PRIVATE KEY").or_else(bad),
            Key::ModbusHost => {
                // The firmware reads it into a 128-byte buffer, with its NUL.
                if value.is_empty() || value.len() > 127 {
                    return bad("must be 1 to 127 characters");
                }
                if !value
                    .iter()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b':'))
                {
                    return bad("must be a host name or an IP address");
                }
                Ok(())
            }
            Key::SamplePeriod => match value {
                b"1" | b"2" => Ok(()),
                _ => bad("must be 1 or 2"),
            },
        }
    }
}

/// A PEM block of this kind ("PRIVATE KEY" also matches "EC PRIVATE KEY"),
/// all ASCII, and with no NUL (the firmware adds the NUL mbedTLS wants).
fn pem(value: &[u8], kind: &str) -> Result<(), &'static str> {
    let text = std::str::from_utf8(value).map_err(|_| "isn't text")?;
    if !text.is_ascii() || text.contains('\0') {
        return Err("must be ASCII, with no NUL");
    }
    let begins = text
        .lines()
        .any(|line| line.starts_with("-----BEGIN ") && line.ends_with(&format!("{kind}-----")));
    if !begins || !text.contains("-----END ") {
        return Err("isn't a PEM block of the right kind");
    }
    Ok(())
}

/// What went wrong with a record.
#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    /// The magic is there but the version isn't one this code reads.
    UnknownVersion(u8),
    /// The lengths don't fit the sector, or an entry runs past the end.
    Truncated,
    /// The checksum doesn't match: a partial write, or not a record.
    BadChecksum,
    /// An entry's key isn't one this code knows.
    UnknownKey(String),
    /// A key appears twice.
    Duplicate(Key),
    /// A value fails its check.
    BadValue(Key, &'static str),
    /// A record must set something.
    Empty,
    /// The record doesn't fit in a sector.
    TooBig(usize),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::UnknownVersion(v) => write!(
                f,
                "a provisioning record of version {v}, which this firmware can't read"
            ),
            Error::Truncated => write!(f, "the provisioning record is cut short"),
            Error::BadChecksum => write!(f, "the provisioning record's checksum doesn't match"),
            Error::UnknownKey(key) => write!(
                f,
                "the provisioning record sets `{key}`, which isn't a known key"
            ),
            Error::Duplicate(key) => {
                write!(f, "the provisioning record sets `{}` twice", key.name())
            }
            Error::BadValue(key, why) => {
                write!(f, "the provisioning record's `{}` {why}", key.name())
            }
            Error::Empty => write!(f, "the provisioning record sets nothing"),
            Error::TooBig(n) => write!(
                f,
                "the provisioning record is {n} bytes, more than a {SECTOR}-byte sector"
            ),
        }
    }
}

impl std::error::Error for Error {}

/// A record: each key at most once, in [`Key::ALL`]'s order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Record {
    entries: Vec<(Key, Vec<u8>)>,
}

impl Record {
    /// An empty record.
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets a key, checking its value.
    pub fn set(&mut self, key: Key, value: impl Into<Vec<u8>>) -> Result<(), Error> {
        let value = value.into();
        key.check(&value)?;
        if self.get(key).is_some() {
            return Err(Error::Duplicate(key));
        }
        self.entries.push((key, value));
        self.entries.sort_by_key(|(key, _)| *key);
        Ok(())
    }

    /// A key's value, if the record sets it.
    pub fn get(&self, key: Key) -> Option<&[u8]> {
        self.entries
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, value)| value.as_slice())
    }

    /// The keys the record sets, in order.
    pub fn keys(&self) -> impl Iterator<Item = Key> + '_ {
        self.entries.iter().map(|(key, _)| *key)
    }

    /// The whole sector to write: the record, then `0xFF` to the end.
    pub fn encode(&self) -> Result<Vec<u8>, Error> {
        if self.entries.is_empty() {
            return Err(Error::Empty);
        }
        // A certificate is only any use with its key.
        if self.get(Key::TlsCert).is_some() != self.get(Key::TlsKey).is_some() {
            return Err(Error::BadValue(Key::TlsKey, "and `tls_cert` go together"));
        }
        let mut body = Vec::new();
        for (key, value) in &self.entries {
            let name = key.name().as_bytes();
            body.push(name.len() as u8);
            body.extend_from_slice(name);
            let len = u16::try_from(value.len()).map_err(|_| Error::TooBig(value.len()))?;
            body.extend_from_slice(&len.to_le_bytes());
            body.extend_from_slice(value);
        }
        let total = MAGIC.len() + 4 + body.len() + 4;
        if total > SECTOR {
            return Err(Error::TooBig(total));
        }
        let mut sector = Vec::with_capacity(SECTOR);
        sector.extend_from_slice(&MAGIC);
        let len = (body.len() as u32).to_le_bytes();
        sector.extend_from_slice(&len);
        sector.extend_from_slice(&body);
        let crc = crc32(&sector[MAGIC.len()..]);
        sector.extend_from_slice(&crc.to_le_bytes());
        sector.resize(SECTOR, 0xFF);
        Ok(sector)
    }

    /// Reads a sector. `Ok(None)` if it holds no record (it doesn't start
    /// with the magic, as an erased sector doesn't).
    pub fn decode(sector: &[u8]) -> Result<Option<Record>, Error> {
        if sector.len() < MAGIC.len() || sector[..MAGIC.len() - 1] != MAGIC[..MAGIC.len() - 1] {
            return Ok(None);
        }
        let version = sector[MAGIC.len() - 1];
        if version != MAGIC[MAGIC.len() - 1] {
            return Err(Error::UnknownVersion(version));
        }
        let rest = &sector[MAGIC.len()..];
        let len = read_u32(rest, 0).ok_or(Error::Truncated)? as usize;
        let body = rest.get(4..4 + len).ok_or(Error::Truncated)?;
        let crc = read_u32(rest, 4 + len).ok_or(Error::Truncated)?;
        if crc32(&rest[..4 + len]) != crc {
            return Err(Error::BadChecksum);
        }
        let mut record = Record::new();
        let mut at = 0;
        while at < body.len() {
            let key_len = usize::from(body[at]);
            let name = body.get(at + 1..at + 1 + key_len).ok_or(Error::Truncated)?;
            at += 1 + key_len;
            let name = String::from_utf8_lossy(name).into_owned();
            let key = Key::from_name(&name).ok_or(Error::UnknownKey(name))?;
            let value_len = body
                .get(at..at + 2)
                .map(|b| usize::from(u16::from_le_bytes([b[0], b[1]])))
                .ok_or(Error::Truncated)?;
            let value = body
                .get(at + 2..at + 2 + value_len)
                .ok_or(Error::Truncated)?;
            at += 2 + value_len;
            record.set(key, value)?;
        }
        if record.entries.is_empty() {
            return Err(Error::Empty);
        }
        Ok(Some(record))
    }
}

fn read_u32(bytes: &[u8], at: usize) -> Option<u32> {
    let b = bytes.get(at..at + 4)?;
    Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

/// CRC-32 (IEEE 802.3, reflected, as zlib's), bit by bit: the record is at
/// most 4KB and read once per boot.
pub fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

#[cfg(test)]
mod tests {
    use super::*;

    const CERT: &str = "-----BEGIN CERTIFICATE-----\nMIIB\n-----END CERTIFICATE-----\n";
    const KEY: &str = "-----BEGIN PRIVATE KEY-----\nMIGH\n-----END PRIVATE KEY-----\n";

    fn full() -> Record {
        let mut record = Record::new();
        record.set(Key::SamplePeriod, "2").unwrap();
        record.set(Key::TlsKey, KEY).unwrap();
        record.set(Key::TlsCert, CERT).unwrap();
        record.set(Key::ModbusHost, "192.0.2.15").unwrap();
        record
    }

    #[test]
    fn the_crc_is_zlibs() {
        // The standard check value.
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(crc32(b""), 0);
    }

    #[test]
    fn a_record_round_trips_through_a_sector() {
        let record = full();
        let sector = record.encode().unwrap();
        assert_eq!(sector.len(), SECTOR);
        assert_eq!(&sector[..8], &MAGIC);
        assert!(sector[sector.len() - 16..].iter().all(|&b| b == 0xFF));
        let decoded = Record::decode(&sector).unwrap().unwrap();
        assert_eq!(decoded, record);
        assert_eq!(
            decoded.keys().collect::<Vec<_>>(),
            vec![
                Key::TlsCert,
                Key::TlsKey,
                Key::ModbusHost,
                Key::SamplePeriod
            ]
        );
        assert_eq!(decoded.get(Key::TlsCert), Some(CERT.as_bytes()));
    }

    #[test]
    fn an_erased_sector_holds_no_record() {
        assert_eq!(Record::decode(&[0xFF; SECTOR]), Ok(None));
        assert_eq!(Record::decode(&[0x00; SECTOR]), Ok(None));
        assert_eq!(Record::decode(&[]), Ok(None));
    }

    #[test]
    fn damage_is_caught() {
        let sector = full().encode().unwrap();
        // Any flipped byte inside the record.
        let end =
            MAGIC.len() + 4 + (u32::from_le_bytes(sector[8..12].try_into().unwrap()) as usize) + 4;
        for at in 8..end {
            let mut bad = sector.clone();
            bad[at] ^= 0x01;
            assert!(
                Record::decode(&bad).is_err(),
                "a flip at {at} went unnoticed"
            );
        }
        // A write that stopped part way.
        let mut cut = sector.clone();
        for byte in &mut cut[100..] {
            *byte = 0xFF;
        }
        assert!(Record::decode(&cut).is_err());
        // Another version.
        let mut v2 = sector.clone();
        v2[7] = 2;
        assert_eq!(Record::decode(&v2), Err(Error::UnknownVersion(2)));
    }

    #[test]
    fn values_are_checked() {
        let mut record = Record::new();
        assert!(
            record.set(Key::TlsCert, KEY).is_err(),
            "a key isn't a certificate"
        );
        assert!(
            record.set(Key::TlsKey, CERT).is_err(),
            "a certificate isn't a key"
        );
        assert!(record.set(Key::TlsCert, "CERT\0").is_err());
        assert!(record.set(Key::SamplePeriod, "3").is_err());
        assert!(record.set(Key::ModbusHost, "").is_err());
        assert!(record.set(Key::ModbusHost, "a host").is_err());
        assert!(record.set(Key::ModbusHost, "x".repeat(128)).is_err());
        assert!(
            record
                .set(
                    Key::TlsKey,
                    "-----BEGIN EC PRIVATE KEY-----\nAA\n-----END EC PRIVATE KEY-----\n"
                )
                .is_ok()
        );
        assert_eq!(
            record.set(Key::TlsKey, KEY),
            Err(Error::Duplicate(Key::TlsKey))
        );
        // A key without its certificate is no use.
        assert!(record.encode().is_err());
        assert_eq!(Record::new().encode(), Err(Error::Empty));
    }

    #[test]
    fn a_record_must_fit_a_sector() {
        let mut record = Record::new();
        let big = format!(
            "-----BEGIN CERTIFICATE-----\n{}\n-----END CERTIFICATE-----\n",
            "A".repeat(SECTOR)
        );
        record.set(Key::TlsCert, big).unwrap();
        record.set(Key::TlsKey, KEY).unwrap();
        assert!(matches!(record.encode(), Err(Error::TooBig(_))));
    }

    #[test]
    fn the_keys_fit_nvs() {
        for key in Key::ALL {
            assert!(key.name().len() <= 15, "{} is too long for NVS", key.name());
            assert_eq!(Key::from_name(key.name()), Some(key));
        }
    }
}
