//! `device-provision`: writes and reads provisioning records (see the
//! library's docs for the format).
//!
//! ```text
//! device-provision write <out> [--cert FILE --key FILE] [--modbus-host HOST] [--sample-period 1|2]
//! device-provision show <file>
//! ```
//!
//! `write` makes the 4KB sector that `espflash write-bin` puts at the start
//! of the device's `spare` partition. It's written private to you (0600),
//! since it holds the device's key. `show` lists the keys a record sets and
//! their lengths, never their values.

use std::fs;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::process::ExitCode;

use device_provision::{Key, Record};

fn main() -> ExitCode {
    match run(std::env::args().skip(1).collect()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("device-provision: {message}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: Vec<String>) -> Result<(), String> {
    let usage = "usage: device-provision write <out> [--cert FILE --key FILE] \
                 [--modbus-host HOST] [--sample-period 1|2] | show <file>";
    let mut args = args.into_iter();
    match args.next().as_deref() {
        Some("write") => {
            let out = args.next().ok_or(usage)?;
            let mut record = Record::new();
            while let Some(flag) = args.next() {
                let value = args.next().ok_or_else(|| format!("{flag} needs a value"))?;
                let (key, value) = match flag.as_str() {
                    "--cert" => (Key::TlsCert, read(&value)?),
                    "--key" => (Key::TlsKey, read(&value)?),
                    "--modbus-host" => (Key::ModbusHost, value.into_bytes()),
                    "--sample-period" => (Key::SamplePeriod, value.into_bytes()),
                    _ => return Err(format!("unknown option {flag}. {usage}")),
                };
                record.set(key, value).map_err(|e| e.to_string())?;
            }
            let sector = record.encode().map_err(|e| e.to_string())?;
            let mut file = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&out)
                .map_err(|e| format!("creating {out}: {e}"))?;
            file.write_all(&sector)
                .map_err(|e| format!("writing {out}: {e}"))?;
            eprintln!(
                "device-provision: wrote {out}, setting {}",
                record.keys().map(Key::name).collect::<Vec<_>>().join(", ")
            );
            Ok(())
        }
        Some("show") => {
            let path = args.next().ok_or(usage)?;
            let sector = fs::read(&path).map_err(|e| format!("reading {path}: {e}"))?;
            match Record::decode(&sector).map_err(|e| e.to_string())? {
                None => println!("no record"),
                Some(record) => {
                    for key in record.keys() {
                        let len = record.get(key).map_or(0, <[u8]>::len);
                        println!("{} ({len} bytes)", key.name());
                    }
                }
            }
            Ok(())
        }
        _ => Err(usage.to_owned()),
    }
}

fn read(path: &str) -> Result<Vec<u8>, String> {
    fs::read(path).map_err(|e| format!("reading {path}: {e}"))
}
