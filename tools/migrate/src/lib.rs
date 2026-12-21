//! Applies the numbered SQL migrations in `db/`, and sets the database role
//! passwords.
//!
//! This is a separate step from the router on purpose. It runs with the
//! database owner's credentials, so the `router` role never needs the right to
//! change the schema.
//!
//! Each migration runs in its own transaction and is recorded in the
//! `schema_migrations` table, so running the tool again does nothing. A
//! migration that was edited after it was applied is an error, not something
//! to silently skip: write a new migration instead.

#![deny(missing_docs)]

use std::collections::BTreeMap;
use std::env;

use anyhow::{Context, Result, bail, ensure};
use tokio_postgres::{Client, NoTls};

/// One numbered SQL file from `db/`.
#[derive(Clone, Copy, Debug)]
pub struct Migration {
    /// The number the file name starts with. Migrations apply in this order.
    pub version: i32,
    /// The file name without `.sql`, for example `0001_tables`.
    pub name: &'static str,
    /// The file's contents.
    pub sql: &'static str,
}

macro_rules! migration {
    ($version:literal, $name:literal) => {
        Migration {
            version: $version,
            name: $name,
            sql: include_str!(concat!("../../../db/", $name, ".sql")),
        }
    };
}

/// Every migration, in order. The SQL is compiled into the binary, so the
/// tool needs no files at run time.
///
/// A test checks this list against the files in `db/`, so a new file that
/// isn't added here fails the build's tests.
pub const MIGRATIONS: &[Migration] = &[
    migration!(1, "0001_tables"),
    migration!(2, "0002_compression_and_retention"),
    migration!(3, "0003_continuous_aggregates"),
    migration!(4, "0004_roles"),
    migration!(5, "0005_router_reads_readings_1m"),
    migration!(6, "0006_compress_readings_1m"),
];

/// The roles whose passwords this tool manages. They're created by a
/// migration, without a password.
pub const MANAGED_ROLES: [&str; 2] = ["router", "analyst"];

/// An arbitrary constant that identifies this tool's advisory lock.
const LOCK_KEY: i64 = 0x0068_6f6d_6568_7562; // "homehub"

/// What a run did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    /// Names of the migrations applied by this run, in order.
    pub applied: Vec<&'static str>,
    /// How many were already in place.
    pub already_applied: usize,
}

/// Brings the database up to date, applying [`MIGRATIONS`].
pub async fn migrate(client: &mut Client) -> Result<Report> {
    apply(client, MIGRATIONS).await
}

/// Applies `migrations` that aren't recorded yet, in order.
///
/// Fails without changing anything if the database's record doesn't match:
/// a recorded migration this build doesn't know, one whose SQL has changed
/// since it was applied, or an unapplied one that comes before an applied one.
pub async fn apply(client: &mut Client, migrations: &[Migration]) -> Result<Report> {
    // One run at a time. The lock is tied to the session, so it's released if
    // the tool dies.
    client
        .execute("SELECT pg_advisory_lock($1)", &[&LOCK_KEY])
        .await
        .context("taking the migration lock")?;
    let result = apply_locked(client, migrations).await;
    client
        .execute("SELECT pg_advisory_unlock($1)", &[&LOCK_KEY])
        .await
        .context("releasing the migration lock")?;
    result
}

async fn apply_locked(client: &mut Client, migrations: &[Migration]) -> Result<Report> {
    client
        .batch_execute(
            "CREATE TABLE IF NOT EXISTS schema_migrations (
                 version     INTEGER     PRIMARY KEY,
                 name        TEXT        NOT NULL,
                 checksum    TEXT        NOT NULL,
                 applied_at  TIMESTAMPTZ NOT NULL DEFAULT now()
             )",
        )
        .await
        .context("creating schema_migrations")?;

    let recorded: BTreeMap<i32, (String, String)> = client
        .query("SELECT version, name, checksum FROM schema_migrations", &[])
        .await
        .context("reading schema_migrations")?
        .into_iter()
        .map(|row| (row.get(0), (row.get(1), row.get(2))))
        .collect();

    for version in recorded.keys() {
        ensure!(
            migrations.iter().any(|m| m.version == *version),
            "the database has migration {version}, which this build doesn't know. \
             Is this an old build?"
        );
    }

    // Check everything before changing anything.
    let mut pending = Vec::new();
    for migration in migrations {
        match recorded.get(&migration.version) {
            Some((name, checksum)) => {
                ensure!(
                    pending.is_empty(),
                    "migration {} is applied, but an earlier one isn't",
                    migration.name
                );
                ensure!(
                    name == migration.name,
                    "migration {} is recorded as `{name}`, but this build calls it `{}`",
                    migration.version,
                    migration.name
                );
                ensure!(
                    *checksum == checksum_of(client, migration.sql).await?,
                    "migration {} was edited after it was applied. \
                     Add a new migration instead of changing an old one",
                    migration.name
                );
            }
            None => pending.push(migration),
        }
    }

    let mut report = Report {
        applied: Vec::new(),
        already_applied: migrations.len() - pending.len(),
    };
    for migration in pending {
        let tx = client.transaction().await?;
        tx.batch_execute(migration.sql)
            .await
            .with_context(|| format!("applying {}", migration.name))?;
        tx.execute(
            "INSERT INTO schema_migrations (version, name, checksum)
             VALUES ($1, $2, md5($3::text))",
            &[&migration.version, &migration.name, &migration.sql],
        )
        .await
        .with_context(|| format!("recording {}", migration.name))?;
        tx.commit()
            .await
            .with_context(|| format!("committing {}", migration.name))?;
        report.applied.push(migration.name);
    }
    Ok(report)
}

/// The checksum Postgres records for a migration's SQL. Computed by the
/// server, so this crate needs no hashing dependency.
async fn checksum_of(client: &Client, sql: &str) -> Result<String> {
    let row = client
        .query_one("SELECT md5($1::text)", &[&sql])
        .await
        .context("computing a migration checksum")?;
    Ok(row.get(0))
}

/// Sets the password one of the [`MANAGED_ROLES`] logs in with.
///
/// The password is hashed here and only the SCRAM-SHA-256 verifier is sent,
/// so the password itself never appears in a statement or a server log.
pub async fn set_role_password(client: &Client, role: &str, password: &str) -> Result<()> {
    ensure!(
        MANAGED_ROLES.contains(&role),
        "`{role}` isn't a role this tool manages"
    );
    ensure!(!password.is_empty(), "the password for `{role}` is empty");

    let verifier = postgres_protocol::password::scram_sha_256(password.as_bytes());
    // ALTER ROLE takes no bind parameters. The role is one of two constants
    // checked above, and a verifier is base64 plus `$` and `:`, but check
    // anyway rather than trust that it can never hold a quote.
    ensure!(
        !verifier.contains('\''),
        "unexpected character in the password verifier"
    );
    client
        .batch_execute(&format!("ALTER ROLE {role} PASSWORD '{verifier}'"))
        .await
        .with_context(|| format!("setting the password for `{role}`"))?;
    Ok(())
}

/// Where the database is, and the credentials to use, all read from the
/// environment.
#[derive(Clone)]
pub struct Config {
    /// `PG_HOST`. Defaults to `127.0.0.1`.
    pub host: String,
    /// `PG_PORT`. Defaults to `5432`.
    pub port: u16,
    /// `PG_DATABASE`.
    pub database: String,
    /// `PG_OWNER_USER`: the role that owns the schema.
    pub owner_user: String,
    /// `PG_OWNER_PASSWORD`.
    pub owner_password: String,
    /// `PG_ROUTER_PASSWORD` and `PG_ANALYST_PASSWORD`, for whichever are set,
    /// keyed by role name.
    pub role_passwords: BTreeMap<&'static str, String>,
}

impl Config {
    /// Reads the configuration from the environment.
    pub fn from_env() -> Result<Self> {
        Self::from_lookup(|name| env::var(name).ok())
    }

    /// Reads the configuration through `lookup`, which returns a variable's
    /// value if it's set. An empty value counts as not set.
    pub fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Result<Self> {
        let optional = |name: &str| lookup(name).filter(|value| !value.is_empty());
        let required = |name: &str| -> Result<String> {
            match optional(name) {
                Some(value) => Ok(value),
                None => bail!("{name} is not set"),
            }
        };

        // `<NAME>_FILE`, if set, names a file holding the value (a Compose
        // secret), which keeps the password out of the environment.
        let secret = |name: &str| -> Result<Option<String>> {
            match optional(&format!("{name}_FILE")) {
                Some(path) => read_secret_file(&path)
                    .with_context(|| format!("{name}_FILE"))
                    .map(Some),
                None => Ok(optional(name)),
            }
        };

        let port = match optional("PG_PORT") {
            Some(port) => port
                .parse()
                .with_context(|| format!("PG_PORT `{port}` isn't a port number"))?,
            None => 5432,
        };
        let mut role_passwords = BTreeMap::new();
        for role in MANAGED_ROLES {
            let name = format!("PG_{}_PASSWORD", role.to_ascii_uppercase());
            if let Some(password) = secret(&name)? {
                role_passwords.insert(role, password);
            }
        }
        Ok(Self {
            host: optional("PG_HOST").unwrap_or_else(|| "127.0.0.1".to_owned()),
            port,
            database: required("PG_DATABASE")?,
            owner_user: required("PG_OWNER_USER")?,
            owner_password: secret("PG_OWNER_PASSWORD")?.context("PG_OWNER_PASSWORD is not set")?,
            role_passwords,
        })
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

/// Opens a connection, and drives it on a background task until the client is
/// dropped.
pub async fn connect(
    host: &str,
    port: u16,
    database: &str,
    user: &str,
    password: &str,
) -> Result<Client> {
    let (client, connection) = tokio_postgres::Config::new()
        .host(host)
        .port(port)
        .dbname(database)
        .user(user)
        .password(password)
        .application_name("migrate")
        .connect(NoTls)
        .await
        .with_context(|| format!("connecting to {database} on {host}:{port} as {user}"))?;
    tokio::spawn(async move {
        if let Err(error) = connection.await {
            eprintln!("database connection error: {error}");
        }
    });
    Ok(client)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_list_matches_the_files_in_db() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../db");
        let mut on_disk: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .filter(|name| name.ends_with(".sql"))
            .collect();
        on_disk.sort();

        let listed: Vec<String> = MIGRATIONS
            .iter()
            .map(|m| format!("{}.sql", m.name))
            .collect();
        assert_eq!(
            listed, on_disk,
            "MIGRATIONS and db/*.sql have drifted apart"
        );
    }

    #[test]
    fn versions_count_up_from_one_and_match_the_file_names() {
        for (index, migration) in MIGRATIONS.iter().enumerate() {
            assert_eq!(migration.version, index as i32 + 1);
            assert!(
                migration
                    .name
                    .starts_with(&format!("{:04}_", migration.version)),
                "{} should start with its version",
                migration.name
            );
            assert!(!migration.sql.trim().is_empty());
        }
    }

    fn lookup(vars: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> Option<String> {
        move |name| {
            vars.iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| (*value).to_owned())
        }
    }

    const MINIMAL: &[(&str, &str)] = &[
        ("PG_DATABASE", "telemetry"),
        ("PG_OWNER_USER", "postgres"),
        ("PG_OWNER_PASSWORD", "owner-pw"),
    ];

    #[test]
    fn config_defaults_to_loopback_and_the_standard_port() {
        let config = Config::from_lookup(lookup(MINIMAL)).unwrap();
        assert_eq!(config.host, "127.0.0.1");
        assert_eq!(config.port, 5432);
        assert_eq!(config.database, "telemetry");
        assert_eq!(config.owner_user, "postgres");
        assert_eq!(config.owner_password, "owner-pw");
        assert!(config.role_passwords.is_empty());
    }

    #[test]
    fn passwords_can_come_from_files() {
        let dir = std::env::temp_dir().join(format!("migrate-secrets-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let owner = dir.join("owner");
        let router = dir.join("router");
        let empty = dir.join("empty");
        std::fs::write(&owner, "owner-from-file\n").unwrap();
        std::fs::write(&router, "router-from-file\r\n").unwrap();
        std::fs::write(&empty, "\n").unwrap();
        let path = |p: &std::path::Path| p.to_str().unwrap().to_owned();
        let (owner, router, empty) = (path(&owner), path(&router), path(&empty));

        let vars = [
            ("PG_DATABASE", "telemetry".to_owned()),
            ("PG_OWNER_USER", "postgres".to_owned()),
            // The file wins over the plain variable.
            ("PG_OWNER_PASSWORD", "ignored".to_owned()),
            ("PG_OWNER_PASSWORD_FILE", owner),
            ("PG_ROUTER_PASSWORD_FILE", router),
        ];
        let config = Config::from_lookup(|name| {
            vars.iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| value.clone())
        })
        .unwrap();
        assert_eq!(config.owner_password, "owner-from-file");
        assert_eq!(config.role_passwords["router"], "router-from-file");

        let error = Config::from_lookup(|name| match name {
            "PG_DATABASE" => Some("telemetry".to_owned()),
            "PG_OWNER_USER" => Some("postgres".to_owned()),
            "PG_OWNER_PASSWORD_FILE" => Some(empty.clone()),
            _ => None,
        })
        .err()
        .unwrap();
        assert!(format!("{error:#}").contains("is empty"), "{error:#}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn config_reads_everything_that_is_set() {
        let config = Config::from_lookup(lookup(&[
            ("PG_HOST", "db.example.invalid"),
            ("PG_PORT", "15432"),
            ("PG_DATABASE", "telemetry"),
            ("PG_OWNER_USER", "postgres"),
            ("PG_OWNER_PASSWORD", "owner-pw"),
            ("PG_ROUTER_PASSWORD", "router-pw"),
            ("PG_ANALYST_PASSWORD", "analyst-pw"),
        ]))
        .unwrap();
        assert_eq!(config.host, "db.example.invalid");
        assert_eq!(config.port, 15432);
        assert_eq!(
            config.role_passwords,
            BTreeMap::from([
                ("router", "router-pw".to_owned()),
                ("analyst", "analyst-pw".to_owned())
            ])
        );
    }

    #[test]
    fn config_needs_the_database_and_the_owner() {
        for missing in ["PG_DATABASE", "PG_OWNER_USER", "PG_OWNER_PASSWORD"] {
            let error = Config::from_lookup(|name| {
                if name == missing {
                    None
                } else {
                    lookup(MINIMAL)(name)
                }
            })
            .err()
            .unwrap()
            .to_string();
            assert_eq!(error, format!("{missing} is not set"));
        }
    }

    #[test]
    fn config_treats_an_empty_value_as_not_set() {
        let error = Config::from_lookup(lookup(&[
            ("PG_DATABASE", "telemetry"),
            ("PG_OWNER_USER", "postgres"),
            ("PG_OWNER_PASSWORD", ""),
        ]))
        .err()
        .unwrap()
        .to_string();
        assert_eq!(error, "PG_OWNER_PASSWORD is not set");

        let config = Config::from_lookup(lookup(&[
            ("PG_DATABASE", "telemetry"),
            ("PG_OWNER_USER", "postgres"),
            ("PG_OWNER_PASSWORD", "owner-pw"),
            ("PG_ROUTER_PASSWORD", ""),
        ]))
        .unwrap();
        assert!(config.role_passwords.is_empty());
    }

    #[test]
    fn config_rejects_a_bad_port() {
        let error = Config::from_lookup(lookup(&[
            ("PG_PORT", "not-a-port"),
            ("PG_DATABASE", "telemetry"),
            ("PG_OWNER_USER", "postgres"),
            ("PG_OWNER_PASSWORD", "owner-pw"),
        ]))
        .err()
        .unwrap()
        .to_string();
        assert!(error.contains("PG_PORT `not-a-port`"), "{error}");
    }

    #[test]
    fn no_migration_contains_a_password() {
        // Passwords come from the environment at run time (see
        // `set_role_password`), never from the SQL.
        for migration in MIGRATIONS {
            let sql = migration.sql.to_ascii_uppercase();
            assert!(
                !sql.contains("PASSWORD '"),
                "{} sets a password in SQL",
                migration.name
            );
        }
    }
}
