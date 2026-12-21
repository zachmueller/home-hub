//! `sigen-sim`: the inverter firmware's logic, on this machine.
//!
//! ```text
//! sigen-sim [--modbus HOST:PORT] [--scan HOST:PORT,...] [--rate 1|0.5]
//!           [--mqtt HOST:PORT] [--state FILE] [--buffer-kb N] [--sntp-delay-s N]
//! ```
//!
//! - `--modbus`: the fake inverter (default `127.0.0.1:15020`, where
//!   `fake-modbus` listens). It must be loopback.
//! - `--scan`: what rediscovery finds instead of sweeping a network
//!   (default: just `--modbus`). All loopback.
//! - `--mqtt`: the broker (default `MQTT_HOST`:`MQTT_PORT` from the
//!   environment, which `make sim` takes from `.env`). It connects over TLS,
//!   trusting `MQTT_CA_FILE`, and logs in as `sigen_inverter` with the
//!   client certificate in `MQTT_DEVICE_CERT_FILE` and
//!   `MQTT_DEVICE_KEY_FILE` (from `make dev-certs`).
//! - `--state`: the "NVS" file holding the saved serial (default
//!   `../data/sigen-sim/state.json`, next to the repo).
//! - `--buffer-kb`: the ring buffer (default 6144, as on the ESP32).
//! - `--sntp-delay-s`: hold the clock's "SNTP sync" back this long
//!   (default 0).
//!
//! `RUST_LOG` sets the log level (default `info`).

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use sigen_core::modbus::Endpoint;
use sigen_core::plan::SampleRate;
use sigen_sim::{MqttConfig, Sim, SimConfig, TlsFiles};

fn endpoint(text: &str) -> Result<Endpoint> {
    let (host, port) = text
        .rsplit_once(':')
        .with_context(|| format!("{text}: expected HOST:PORT"))?;
    Ok(Endpoint {
        host: host.trim_matches(['[', ']']).to_owned(),
        port: port
            .parse()
            .with_context(|| format!("{text}: a bad port"))?,
    })
}

fn env(name: &str) -> Result<String> {
    std::env::var(name).with_context(|| format!("{name} isn't set (run it with `make sim`)"))
}

fn config(args: Vec<String>) -> Result<SimConfig> {
    let mut modbus = endpoint("127.0.0.1:15020")?;
    let mut scan = None;
    let mut rate = SampleRate::OneHz;
    let mut mqtt = None;
    let mut state = PathBuf::from(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../data/sigen-sim/state.json"
    ));
    let mut buffer_kb = 6144;
    let mut sntp_delay_s = 0.0;
    let mut iter = args.into_iter();
    while let Some(flag) = iter.next() {
        let mut value = || iter.next().with_context(|| format!("{flag} needs a value"));
        match flag.as_str() {
            "--modbus" => modbus = endpoint(&value()?)?,
            "--scan" => {
                scan = Some(
                    value()?
                        .split(',')
                        .map(endpoint)
                        .collect::<Result<Vec<_>>>()?,
                );
            }
            "--rate" => {
                rate = match value()?.as_str() {
                    "1" => SampleRate::OneHz,
                    "0.5" => SampleRate::HalfHz,
                    other => bail!("--rate is 1 or 0.5, not {other}"),
                }
            }
            "--mqtt" => mqtt = Some(endpoint(&value()?)?),
            "--state" => state = value()?.into(),
            "--buffer-kb" => buffer_kb = value()?.parse().context("--buffer-kb")?,
            "--sntp-delay-s" => sntp_delay_s = value()?.parse().context("--sntp-delay-s")?,
            _ => bail!("unknown option {flag}: see the doc comment in tools/sigen-sim/src/main.rs"),
        }
    }
    let mqtt = match mqtt {
        Some(endpoint) => endpoint,
        None => Endpoint {
            host: env("MQTT_HOST")?,
            port: env("MQTT_PORT")?.parse().context("MQTT_PORT")?,
        },
    };
    // The device's own folder on the firmware server (decision 30).
    let base = std::env::var("FIRMWARE_BASE_URL")
        .unwrap_or_else(|_| "http://hub.example.invalid:8080/firmware/".to_owned());
    Ok(SimConfig {
        scan: scan.unwrap_or_else(|| vec![modbus.clone()]),
        modbus,
        sample_rate: rate,
        mqtt: MqttConfig {
            host: mqtt.host,
            port: mqtt.port,
            client_id: sigen_core::DEVICE_ID.to_owned(),
            tls: Some(TlsFiles {
                ca: env("MQTT_CA_FILE")?.into(),
                cert: env("MQTT_DEVICE_CERT_FILE")?.into(),
                key: env("MQTT_DEVICE_KEY_FILE")?.into(),
            }),
        },
        state_file: state,
        buffer_bytes: buffer_kb * 1024,
        sntp_delay: Duration::from_secs_f64(sntp_delay_s),
        firmware_base_url: format!("{base}sigen-esp32/"),
    })
}

fn main() -> ExitCode {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let result = config(std::env::args().skip(1).collect()).and_then(|config| {
        log::info!(
            "polling {} at {:?}, publishing to {}:{} as {}",
            config.modbus,
            config.sample_rate,
            config.mqtt.host,
            config.mqtt.port,
            config.mqtt.client_id
        );
        let mut sim = Sim::new(&config)?;
        sim.run(&AtomicBool::new(false));
        Ok(())
    });
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("sigen-sim: {error:#}");
            ExitCode::FAILURE
        }
    }
}
