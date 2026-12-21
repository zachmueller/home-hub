//! `fake-modbus`: a fake Sigenergy inverter on loopback.
//!
//! ```text
//! fake-modbus replay --archive DIR --start UTC [--hours N] [--speed X] [--loop] [options]
//! fake-modbus fixed [--zeros] [--set SENSOR=VALUE]... [options]
//!
//! options:
//!   --bind ADDR       where to listen (default 127.0.0.1:15020)
//!   --control ADDR    the control port (default: the next port up, on loopback), or `off`
//!   --serial TEXT     the serial number to report (default TEST0000000001)
//!   --identity-from-manifest
//!                     report the archive manifest's real identity instead
//! ```
//!
//! `replay` serves the archive from START (UTC, `2026-10-17T23:00:00Z`) for
//! N hours (default 24) at X times real time (default 1). `fixed` serves
//! every register as its own address, as the old repo's offline fake did,
//! or all zeros, with any fields given by `--set` in published units.
//!
//! The control port takes one command per line: `stall`, `resume`,
//! `delay <ms>`, `all-ones on|off`, `drop` and `status`. For example
//! `echo stall | nc 127.0.0.1 15021`.

use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpListener};
use std::path::PathBuf;
use std::process::ExitCode;
use std::thread;

use anyhow::{Context, Result, bail};
use fake_modbus::{Config, Control, DEFAULT_PORT, Replay, Server, Source, fake_identity};
use sigen_archive::{Archive, parse_utc};
use sigen_core::plan::UnitIds;
use sigen_core::testing::RegisterImage;

const USAGE: &str =
    "usage: fake-modbus replay --archive DIR --start UTC [--hours N] [--speed X] [--loop] [options]
       fake-modbus fixed [--zeros] [--set SENSOR=VALUE]... [options]
options: --bind ADDR, --control ADDR|off, --serial TEXT, --identity-from-manifest";

#[derive(Debug, Default)]
struct Args {
    mode: String,
    archive: Option<PathBuf>,
    start: Option<String>,
    hours: Option<f64>,
    speed: Option<f64>,
    looped: bool,
    zeros: bool,
    set: Vec<(String, f64)>,
    bind: Option<SocketAddr>,
    control: Option<String>,
    serial: Option<String>,
    identity_from_manifest: bool,
}

fn parse_args(raw: Vec<String>) -> Result<Args> {
    let mut iter = raw.into_iter();
    let mut args = Args {
        mode: iter.next().unwrap_or_default(),
        ..Args::default()
    };
    if !matches!(args.mode.as_str(), "replay" | "fixed") {
        bail!("{USAGE}");
    }
    while let Some(flag) = iter.next() {
        let mut value = || iter.next().with_context(|| format!("{flag} needs a value"));
        match flag.as_str() {
            "--archive" => args.archive = Some(value()?.into()),
            "--start" => args.start = Some(value()?),
            "--hours" => args.hours = Some(value()?.parse().context("--hours")?),
            "--speed" => args.speed = Some(value()?.parse().context("--speed")?),
            "--loop" => args.looped = true,
            "--zeros" => args.zeros = true,
            "--set" => {
                let pair = value()?;
                let (k, v) = pair.split_once('=').context("--set takes SENSOR=VALUE")?;
                args.set
                    .push((k.to_owned(), v.parse().context("--set value")?));
            }
            "--bind" => args.bind = Some(value()?.parse().context("--bind takes HOST:PORT")?),
            "--control" => args.control = Some(value()?),
            "--serial" => args.serial = Some(value()?),
            "--identity-from-manifest" => args.identity_from_manifest = true,
            _ => bail!("unknown option {flag}\n{USAGE}"),
        }
    }
    Ok(args)
}

fn main() -> ExitCode {
    match run(parse_args(std::env::args().skip(1).collect())) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("fake-modbus: {error:#}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: Result<Args>) -> Result<()> {
    let args = args?;
    let mut identity = fake_identity();
    let source = match args.mode.as_str() {
        "replay" => {
            let dir = args.archive.as_deref().context("replay needs --archive")?;
            let start = parse_utc(args.start.as_deref().context("replay needs --start")?)? as f64;
            let end = start + args.hours.unwrap_or(24.0) * 3600.0;
            let archive = Archive::open(dir)?;
            let records = archive.records_between(start, end)?;
            if records.is_empty() {
                bail!("the archive has no records in that range");
            }
            if args.identity_from_manifest {
                let (_, manifest) = archive.files_between(start, end)?.remove(0);
                if manifest.identity.is_empty() {
                    bail!("that day's manifest has no identity (the logger couldn't read it)");
                }
                identity = manifest.identity;
            }
            eprintln!(
                "fake-modbus: replaying {} records from {} at {}x{}",
                records.len(),
                args.start.as_deref().unwrap_or_default(),
                args.speed.unwrap_or(1.0),
                if args.looped { ", looping" } else { "" }
            );
            Source::Replay(Replay::new(
                records,
                Some(start),
                args.speed.unwrap_or(1.0),
                args.looped,
            ))
        }
        _ => {
            let mut image = if args.zeros {
                RegisterImage::new()
            } else {
                RegisterImage::address_pattern()
            };
            for (sensor_id, value) in &args.set {
                if sigen_core::fields::by_sensor_id(sensor_id).is_none() {
                    bail!("no published field {sensor_id}");
                }
                image.set(sensor_id, *value);
            }
            eprintln!(
                "fake-modbus: serving a fixed image ({})",
                if args.zeros {
                    "zeros"
                } else {
                    "each register reads as its address"
                }
            );
            Source::Fixed(image)
        }
    };
    if let Some(serial) = args.serial {
        identity.serial = Some(serial);
    }

    let bind = args
        .bind
        .unwrap_or_else(|| SocketAddr::from(([127, 0, 0, 1], DEFAULT_PORT)));
    if !bind.ip().is_loopback() {
        eprintln!("fake-modbus: warning: listening on {bind}, which isn't loopback");
    }
    let config = Config {
        source,
        identity: identity.block_bytes().context("an empty identity")?,
        units: UnitIds::default(),
    };
    let server = Server::bind(bind, config)?;
    let control = server.control();
    eprintln!(
        "fake-modbus: listening on {} as serial {}",
        server.local_addr(),
        identity.serial.as_deref().unwrap_or("(none)")
    );
    match args.control.as_deref() {
        Some("off") => {}
        other => {
            let addr: SocketAddr = match other {
                Some(addr) => addr.parse().context("--control takes HOST:PORT or off")?,
                None => SocketAddr::from(([127, 0, 0, 1], server.local_addr().port() + 1)),
            };
            serve_control(addr, control)?;
        }
    }
    server.run();
    Ok(())
}

/// Answers control commands, one per line, on a background thread.
fn serve_control(addr: SocketAddr, control: Control) -> Result<()> {
    let listener = TcpListener::bind(addr).with_context(|| format!("control port {addr}"))?;
    eprintln!("fake-modbus: control port on {addr}");
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let control = control.clone();
            thread::spawn(move || {
                let Ok(mut out) = stream.try_clone() else {
                    return;
                };
                for line in BufReader::new(stream).lines() {
                    let Ok(line) = line else { break };
                    let reply = control.command(&line);
                    eprintln!("fake-modbus: control: {line} -> {reply}");
                    if writeln!(out, "{reply}").is_err() {
                        break;
                    }
                }
            });
        }
    });
    Ok(())
}
