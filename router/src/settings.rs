//! Connection details and tuning values, all read from the environment.
//!
//! Nothing here is in the config file, because the repo is public and the
//! config file is committed: addresses and passwords live in `.env`.

use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};

use crate::config::parse_duration;
use crate::tls::TlsFiles;

/// The broker login and fixed client ID the router uses.
pub const MQTT_LOGIN: &str = "router";

/// The database role the router connects as.
pub const PG_ROLE: &str = "router";

/// Everything the router reads from the environment.
#[derive(Clone)]
pub struct Settings {
    /// `ROUTER_CONFIG`: the config file. Defaults to `router.toml`.
    pub config_path: PathBuf,

    /// `MQTT_HOST`.
    pub mqtt_host: String,
    /// `MQTT_PORT`. Defaults to 1883.
    pub mqtt_port: u16,
    /// `MQTT_CA_FILE`, `MQTT_CERT_FILE` and `MQTT_KEY_FILE`: TLS, with the
    /// router's client certificate, which is also its login.
    pub mqtt_tls: Option<TlsFiles>,
    /// `MQTT_ROUTER_PASSWORD`, or the contents of the file
    /// `MQTT_ROUTER_PASSWORD_FILE` names: a plain-text login, for a broker
    /// without TLS. Only one of this and `mqtt_tls` is used.
    pub mqtt_password: Option<String>,
    /// `ROUTER_MQTT_CLIENT_ID`. Defaults to `router`. It must stay the same
    /// from one run to the next, or the broker's queue for the persistent
    /// session is lost.
    pub mqtt_client_id: String,

    /// `PG_HOST`.
    pub pg_host: String,
    /// `PG_PORT`. Defaults to 5432.
    pub pg_port: u16,
    /// `PG_DATABASE`.
    pub pg_database: String,
    /// `PG_ROUTER_PASSWORD`, or the contents of the file `PG_ROUTER_PASSWORD_FILE`
    /// names.
    pub pg_password: String,

    /// `FIRMWARE_BASE_URL`: OTA commands are only forwarded if their URL is
    /// under this. Must end with `/`.
    pub firmware_base_url: String,

    /// `ROUTER_FLUSH_INTERVAL`. Defaults to 2s.
    pub flush_interval: Duration,
    /// `ROUTER_FLUSH_MAX_ROWS`: flush sooner once this many rows are waiting,
    /// and never write more than this in one transaction. Defaults to 5,000.
    pub flush_max_rows: usize,
    /// `ROUTER_BUFFER_MAX_BYTES`: how much to hold while the database is
    /// unreachable before dropping the oldest rows. Defaults to 150MB.
    pub buffer_max_bytes: usize,
    /// `ROUTER_HEALTH_INTERVAL`. Defaults to 15m.
    pub health_interval: Duration,
}

impl Settings {
    /// Reads the settings from the environment.
    pub fn from_env() -> Result<Self> {
        Self::from_lookup(|name| std::env::var(name).ok())
    }

    /// Reads the settings through `lookup`, which returns a variable's value
    /// if it's set. An empty value counts as not set.
    pub fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Result<Self> {
        let optional = |name: &str| lookup(name).filter(|value| !value.is_empty());
        let required = |name: &str| -> Result<String> {
            match optional(name) {
                Some(value) => Ok(value),
                None => bail!("{name} is not set"),
            }
        };
        let port = |name: &str, default: u16| -> Result<u16> {
            match optional(name) {
                Some(text) => text
                    .parse()
                    .with_context(|| format!("{name} `{text}` isn't a port number")),
                None => Ok(default),
            }
        };
        let duration = |name: &str, default: Duration| -> Result<Duration> {
            match optional(name) {
                Some(text) => parse_duration(&text).context(name.to_owned()),
                None => Ok(default),
            }
        };
        let count = |name: &str, default: usize| -> Result<usize> {
            match optional(name) {
                Some(text) => text
                    .parse()
                    .with_context(|| format!("{name} `{text}` isn't a whole number")),
                None => Ok(default),
            }
        };

        // `<NAME>_FILE`, if set, names a file holding the value (a Compose
        // secret), which keeps the password out of the environment.
        let secret = |name: &str| -> Result<String> {
            match optional(&format!("{name}_FILE")) {
                Some(path) => read_secret_file(&path).with_context(|| format!("{name}_FILE")),
                None => required(name),
            }
        };

        let mqtt_tls = match (
            optional("MQTT_CA_FILE"),
            optional("MQTT_CERT_FILE"),
            optional("MQTT_KEY_FILE"),
        ) {
            (None, None, None) => None,
            (Some(ca), Some(cert), Some(key)) => Some(TlsFiles {
                ca: ca.into(),
                cert: cert.into(),
                key: key.into(),
            }),
            _ => bail!("MQTT_CA_FILE, MQTT_CERT_FILE and MQTT_KEY_FILE go together"),
        };
        let mqtt_password = if mqtt_tls.is_some() {
            None
        } else {
            Some(secret("MQTT_ROUTER_PASSWORD").context("MQTT_CA_FILE is not set either")?)
        };

        let firmware_base_url = required("FIRMWARE_BASE_URL")?;
        ensure!(
            firmware_base_url.ends_with('/'),
            "FIRMWARE_BASE_URL must end with `/`, so that a URL can't merely start with it"
        );

        let settings = Self {
            config_path: optional("ROUTER_CONFIG")
                .unwrap_or_else(|| "router.toml".to_owned())
                .into(),
            mqtt_host: required("MQTT_HOST")?,
            mqtt_port: port("MQTT_PORT", 1883)?,
            mqtt_tls,
            mqtt_password,
            mqtt_client_id: optional("ROUTER_MQTT_CLIENT_ID")
                .unwrap_or_else(|| MQTT_LOGIN.to_owned()),
            pg_host: required("PG_HOST")?,
            pg_port: port("PG_PORT", 5432)?,
            pg_database: required("PG_DATABASE")?,
            pg_password: secret("PG_ROUTER_PASSWORD")?,
            firmware_base_url,
            flush_interval: duration("ROUTER_FLUSH_INTERVAL", Duration::from_secs(2))?,
            flush_max_rows: count("ROUTER_FLUSH_MAX_ROWS", 5_000)?,
            buffer_max_bytes: count("ROUTER_BUFFER_MAX_BYTES", 150 * 1024 * 1024)?,
            health_interval: duration("ROUTER_HEALTH_INTERVAL", Duration::from_secs(15 * 60))?,
        };
        ensure!(
            !settings.flush_interval.is_zero(),
            "ROUTER_FLUSH_INTERVAL must be more than zero"
        );
        ensure!(
            !settings.health_interval.is_zero(),
            "ROUTER_HEALTH_INTERVAL must be more than zero"
        );
        ensure!(
            settings.flush_max_rows > 0,
            "ROUTER_FLUSH_MAX_ROWS must be more than zero"
        );
        Ok(settings)
    }
}

/// Reads a secret from a file: its contents, less one trailing line break.
/// An empty file is an error.
pub fn read_secret_file(path: &str) -> Result<String> {
    let text = std::fs::read_to_string(path).with_context(|| format!("reading {path}"))?;
    let value = text
        .strip_suffix('\n')
        .map(|rest| rest.strip_suffix('\r').unwrap_or(rest))
        .unwrap_or(&text);
    ensure!(!value.is_empty(), "{path} is empty");
    Ok(value.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    const REQUIRED: &[(&str, &str)] = &[
        ("MQTT_HOST", "broker.example.invalid"),
        ("MQTT_ROUTER_PASSWORD", "mqtt-pw"),
        ("PG_HOST", "db.example.invalid"),
        ("PG_DATABASE", "telemetry"),
        ("PG_ROUTER_PASSWORD", "pg-pw"),
        (
            "FIRMWARE_BASE_URL",
            "http://hub.example.invalid:8080/firmware/",
        ),
    ];

    fn lookup(
        base: &'static [(&'static str, &'static str)],
        extra: &'static [(&'static str, &'static str)],
    ) -> impl Fn(&str) -> Option<String> {
        move |name| {
            extra
                .iter()
                .chain(base)
                .find(|(key, _)| *key == name)
                .map(|(_, value)| (*value).to_owned())
        }
    }

    fn error(extra: &'static [(&'static str, &'static str)]) -> String {
        format!(
            "{:#}",
            Settings::from_lookup(lookup(REQUIRED, extra))
                .err()
                .unwrap()
        )
    }

    #[test]
    fn defaults() {
        let settings = Settings::from_lookup(lookup(REQUIRED, &[])).unwrap();
        assert_eq!(settings.config_path, PathBuf::from("router.toml"));
        assert_eq!(settings.mqtt_port, 1883);
        assert_eq!(settings.mqtt_client_id, "router");
        assert_eq!(settings.pg_port, 5432);
        assert_eq!(settings.flush_interval, Duration::from_secs(2));
        assert_eq!(settings.flush_max_rows, 5_000);
        assert_eq!(settings.buffer_max_bytes, 150 * 1024 * 1024);
        assert_eq!(settings.health_interval, Duration::from_secs(900));
    }

    #[test]
    fn overrides() {
        let settings = Settings::from_lookup(lookup(
            REQUIRED,
            &[
                ("ROUTER_CONFIG", "/etc/router/router.toml"),
                ("MQTT_PORT", "11883"),
                ("PG_PORT", "15432"),
                ("ROUTER_MQTT_CLIENT_ID", "router-test"),
                ("ROUTER_FLUSH_INTERVAL", "500ms"),
                ("ROUTER_FLUSH_MAX_ROWS", "100"),
                ("ROUTER_BUFFER_MAX_BYTES", "4096"),
                ("ROUTER_HEALTH_INTERVAL", "2s"),
            ],
        ))
        .unwrap();
        assert_eq!(
            settings.config_path,
            PathBuf::from("/etc/router/router.toml")
        );
        assert_eq!(settings.mqtt_port, 11883);
        assert_eq!(settings.pg_port, 15432);
        assert_eq!(settings.mqtt_client_id, "router-test");
        assert_eq!(settings.flush_interval, Duration::from_millis(500));
        assert_eq!(settings.flush_max_rows, 100);
        assert_eq!(settings.buffer_max_bytes, 4096);
        assert_eq!(settings.health_interval, Duration::from_secs(2));
    }

    #[test]
    fn every_required_value_is_checked() {
        for (missing, _) in REQUIRED {
            let result = Settings::from_lookup(|name| {
                if name == *missing {
                    None
                } else {
                    lookup(REQUIRED, &[])(name)
                }
            });
            let message = format!("{:#}", result.err().unwrap());
            assert!(
                message.ends_with(&format!("{missing} is not set")),
                "{missing}: {message}"
            );
        }
    }

    #[test]
    fn tls_needs_all_three_files_and_replaces_the_password() {
        let settings = Settings::from_lookup(lookup(
            REQUIRED,
            &[
                ("MQTT_CA_FILE", "/tls/ca.pem"),
                ("MQTT_CERT_FILE", "/tls/router.pem"),
                ("MQTT_KEY_FILE", "/tls/router.key"),
            ],
        ))
        .unwrap();
        assert_eq!(
            settings.mqtt_tls,
            Some(TlsFiles {
                ca: "/tls/ca.pem".into(),
                cert: "/tls/router.pem".into(),
                key: "/tls/router.key".into(),
            })
        );
        assert_eq!(settings.mqtt_password, None);
        assert!(
            error(&[("MQTT_CA_FILE", "/tls/ca.pem")]).contains("go together"),
            "{}",
            error(&[("MQTT_CA_FILE", "/tls/ca.pem")])
        );
    }

    #[test]
    fn a_password_can_come_from_a_file() {
        let path = std::env::temp_dir().join(format!("router-secret-{}", std::process::id()));
        std::fs::write(&path, "pg-from-file\n").unwrap();
        let file = path.to_str().unwrap().to_owned();
        let settings = Settings::from_lookup(|name| {
            if name == "PG_ROUTER_PASSWORD_FILE" {
                Some(file.clone())
            } else {
                lookup(REQUIRED, &[])(name)
            }
        })
        .unwrap();
        assert_eq!(settings.pg_password, "pg-from-file");

        std::fs::write(&path, "").unwrap();
        let message = format!(
            "{:#}",
            Settings::from_lookup(|name| {
                if name == "PG_ROUTER_PASSWORD_FILE" {
                    Some(file.clone())
                } else {
                    lookup(REQUIRED, &[])(name)
                }
            })
            .err()
            .unwrap()
        );
        assert!(message.contains("PG_ROUTER_PASSWORD_FILE"), "{message}");
        assert!(message.contains("is empty"), "{message}");
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn the_firmware_url_must_end_with_a_slash() {
        let message = error(&[(
            "FIRMWARE_BASE_URL",
            "http://hub.example.invalid:8080/firmware",
        )]);
        assert!(message.contains("must end with `/`"), "{message}");
    }

    #[test]
    fn rejects_bad_numbers_and_durations() {
        assert!(error(&[("MQTT_PORT", "mqtt")]).contains("MQTT_PORT `mqtt`"));
        assert!(error(&[("PG_PORT", "99999")]).contains("PG_PORT `99999`"));
        assert!(error(&[("ROUTER_FLUSH_INTERVAL", "fast")]).contains("ROUTER_FLUSH_INTERVAL"));
        assert!(error(&[("ROUTER_FLUSH_INTERVAL", "0s")]).contains("more than zero"));
        assert!(error(&[("ROUTER_HEALTH_INTERVAL", "0s")]).contains("more than zero"));
        assert!(error(&[("ROUTER_FLUSH_MAX_ROWS", "0")]).contains("more than zero"));
        assert!(error(&[("ROUTER_BUFFER_MAX_BYTES", "lots")]).contains("ROUTER_BUFFER_MAX_BYTES"));
    }
}
