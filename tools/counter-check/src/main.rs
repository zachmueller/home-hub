//! `counter-check`: at the cutover, do the ESP32's first lifetime energy
//! counters carry on from the old logger's last ones?
//!
//! ```text
//! counter-check --old FILE [--max-power-w W] [--device-id ID]
//! counter-check --print-fields
//! ```
//!
//! - `--old`: what `decode.py --last` printed, run with `TZ=UTC` and
//!   `--fields` set to `--print-fields`'s output (`docs/cutover.md` has the
//!   command). `-` reads it from stdin.
//! - `--max-power-w`: the fastest any counter could have risen across the
//!   gap, as a mean rate (default 20000).
//! - `--device-id`: default `sigen_inverter`.
//! - `--print-fields`: prints the six counters' old register keys, for
//!   `decode.py --fields`, and exits.
//!
//! The database comes from the environment, and it reads as `analyst`:
//!
//! - `PG_HOST`, `PG_PORT` (default 5432) and `PG_DATABASE` (default
//!   `telemetry`)
//! - `PG_ANALYST_PASSWORD` (`op run` can fill it in from 1Password)
//! - `PG_CA_FILE`: the hub's `ca.pem`. The connection is TLS, and the
//!   server's certificate must be from this CA and name `PG_HOST`, as
//!   `sslmode=verify-full` does. Without it, only a database on this
//!   machine is allowed, over plain TCP (the dev stack).
//!
//! It exits 0 if every check passes, 1 if one fails, and 2 if it couldn't
//! check.

use std::io::Read;
use std::net::IpAddr;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use anyhow::{Context, Result, bail, ensure};
use counter_check::{
    DEFAULT_MAX_POWER_W, NewReading, check, counters, format_utc, parse_last, render,
};
use rustls_pki_types::CertificateDer;
use rustls_pki_types::pem::PemObject;
use tokio_postgres::Client;

struct Args {
    old: String,
    max_power_w: f64,
    device_id: String,
}

fn parse_args(raw: Vec<String>) -> Result<Option<Args>> {
    let mut old = None;
    let mut max_power_w = DEFAULT_MAX_POWER_W;
    let mut device_id = sigen_core::DEVICE_ID.to_owned();
    let mut iter = raw.into_iter();
    while let Some(flag) = iter.next() {
        let mut value = || iter.next().with_context(|| format!("{flag} needs a value"));
        match flag.as_str() {
            "--old" => old = Some(value()?),
            "--max-power-w" => {
                max_power_w = value()?.parse().context("--max-power-w")?;
                ensure!(max_power_w > 0.0, "--max-power-w must be above 0");
            }
            "--device-id" => device_id = value()?,
            "--print-fields" => {
                println!("{}", counter_check::decode_py_fields());
                return Ok(None);
            }
            "-h" | "--help" => {
                eprintln!("{}", usage());
                return Ok(None);
            }
            other => bail!("unknown argument {other}\n{}", usage()),
        }
    }
    let old = old.with_context(|| format!("--old is required\n{}", usage()))?;
    Ok(Some(Args {
        old,
        max_power_w,
        device_id,
    }))
}

fn usage() -> &'static str {
    "usage: counter-check --old FILE|- [--max-power-w W] [--device-id ID]\n       \
     counter-check --print-fields"
}

fn read_old(path: &str) -> Result<String> {
    if path == "-" {
        let mut text = String::new();
        std::io::stdin()
            .read_to_string(&mut text)
            .context("reading stdin")?;
        Ok(text)
    } else {
        std::fs::read_to_string(path).with_context(|| format!("reading {path}"))
    }
}

fn env(name: &str) -> Result<String> {
    std::env::var(name).with_context(|| format!("{name} is not set"))
}

fn optional(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

fn is_loopback(host: &str) -> bool {
    host == "localhost" || host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

async fn connect() -> Result<Client> {
    let host = env("PG_HOST")?;
    let port: u16 = optional("PG_PORT")
        .map_or(Ok(5432), |p| p.parse())
        .context("PG_PORT")?;
    let database = optional("PG_DATABASE").unwrap_or_else(|| "telemetry".to_owned());
    let mut config = tokio_postgres::Config::new();
    config
        .host(&host)
        .port(port)
        .dbname(&database)
        .user("analyst")
        .password(env("PG_ANALYST_PASSWORD")?)
        .application_name("counter-check");
    let what = || format!("connecting to {database} on {host}:{port} as analyst");

    match optional("PG_CA_FILE") {
        Some(ca) => {
            config.ssl_mode(tokio_postgres::config::SslMode::Require);
            let tls = tokio_postgres_rustls::MakeRustlsConnect::new(tls_config(ca.into())?);
            let (client, connection) = config.connect(tls).await.with_context(what)?;
            drive(connection);
            Ok(client)
        }
        None => {
            ensure!(
                is_loopback(&host),
                "PG_CA_FILE is not set: a database on another machine is only reached over \
                 verified TLS (set PG_CA_FILE to the hub's ca.pem)"
            );
            let (client, connection) = config
                .connect(tokio_postgres::NoTls)
                .await
                .with_context(what)?;
            drive(connection);
            Ok(client)
        }
    }
}

/// Drives a connection on a background task until its client is dropped.
fn drive<C>(connection: C)
where
    C: Future<Output = Result<(), tokio_postgres::Error>> + Send + 'static,
{
    tokio::spawn(async move {
        if let Err(error) = connection.await {
            eprintln!("counter-check: database connection error: {error}");
        }
    });
}

/// Trusts only the hub's CA. rustls checks the certificate names the host
/// connected to, which is `verify-full`.
fn tls_config(ca: PathBuf) -> Result<rustls::ClientConfig> {
    let mut roots = rustls::RootCertStore::empty();
    let pem = std::fs::read(&ca).with_context(|| format!("reading {}", ca.display()))?;
    for cert in CertificateDer::pem_slice_iter(&pem) {
        let cert = cert.with_context(|| format!("{} isn't PEM", ca.display()))?;
        roots
            .add(cert)
            .with_context(|| format!("{} holds a certificate rustls can't use", ca.display()))?;
    }
    ensure!(!roots.is_empty(), "{} holds no certificate", ca.display());
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    Ok(rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .context("rustls's default TLS versions")?
        .with_root_certificates(roots)
        .with_no_client_auth())
}

/// Each counter's first reading after the old record at `old_s`.
///
/// `decode.py` prints the record's time cut to the second, so the record
/// itself was up to a second later. Readings from before `old_s + 1` are
/// left out, so an imported copy of the old logger's last row is never
/// taken for the ESP32's.
async fn first_readings(client: &Client, device_id: &str, old_s: i64) -> Result<Vec<NewReading>> {
    let sensors: Vec<String> = counters().iter().map(|f| f.sensor_id.to_owned()).collect();
    let rows = client
        .query(
            "SELECT DISTINCT ON (sensor_id) \
                    sensor_id, extract(epoch FROM time)::float8, value \
             FROM readings \
             WHERE device_id = $1 AND sensor_id = ANY($2) AND time >= to_timestamp($3::float8) \
             ORDER BY sensor_id, time",
            &[&device_id, &sensors, &(old_s as f64 + 1.0)],
        )
        .await
        .context("reading the first counters")?;
    Ok(rows
        .iter()
        .map(|row| NewReading {
            sensor_id: row.get(0),
            time_s: row.get(1),
            wh: row.get(2),
        })
        .collect())
}

async fn run(args: Args) -> Result<bool> {
    let old = parse_last(&read_old(&args.old)?)?;
    let now_s = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .context("the clock")?
        .as_secs() as i64;
    ensure!(
        old.time_s <= now_s + 60,
        "the old logger's last record, {}, is in the future. Was decode.py run with TZ=UTC?",
        format_utc(old.time_s as f64)
    );
    if old.not_answering {
        println!(
            "The inverter had stopped answering the old logger before it stopped, so the gap \
             starts at its last good sample."
        );
    }

    let client = connect().await?;
    let new = first_readings(&client, &args.device_id, old.time_s).await?;
    if new.is_empty() {
        println!(
            "No readings from {} after {} yet. Slow fields are published once a minute, so wait \
             a minute after the ESP32 comes online. If it has been longer, check decode.py ran \
             with TZ=UTC.\n",
            args.device_id,
            format_utc(old.time_s as f64)
        );
    }
    let report = check(&old, &new, args.max_power_w);
    print!("{}", render(&report));
    Ok(report.ok())
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let args = match parse_args(std::env::args().skip(1).collect()) {
        Ok(Some(args)) => args,
        Ok(None) => return ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("counter-check: {error:#}");
            return ExitCode::from(2);
        }
    };
    match run(args).await {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(error) => {
            eprintln!("counter-check: {error:#}");
            ExitCode::from(2)
        }
    }
}
