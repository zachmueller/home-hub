//! `migrate`: bring the telemetry database's schema up to date.
//!
//! Reads everything from the environment (see `.env.example`):
//!
//! - `PG_HOST`, `PG_PORT`, `PG_DATABASE`: where the database is
//! - `PG_OWNER_USER`, `PG_OWNER_PASSWORD`: the role that owns the schema
//! - `PG_ROUTER_PASSWORD`, `PG_ANALYST_PASSWORD`: set as those roles' passwords
//!
//! Each password can instead come from a file named by the same variable with
//! `_FILE` on the end (`PG_OWNER_PASSWORD_FILE`, say), which is how the Pi's
//! Compose file passes them, as secrets.
//!
//! Safe to run again at any time: migrations already applied are skipped.

use anyhow::Result;
use migrate::{Config, MANAGED_ROLES, connect, migrate, set_role_password};

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let config = Config::from_env()?;
    let mut client = connect(
        &config.host,
        config.port,
        &config.database,
        &config.owner_user,
        &config.owner_password,
    )
    .await?;

    let report = migrate(&mut client).await?;
    for name in &report.applied {
        println!("applied {name}");
    }
    if report.applied.is_empty() {
        println!(
            "schema is up to date ({} migrations already applied)",
            report.already_applied
        );
    }

    for role in MANAGED_ROLES {
        match config.role_passwords.get(role) {
            Some(password) => {
                set_role_password(&client, role, password).await?;
                println!("set the password for `{role}`");
            }
            None => println!(
                "PG_{}_PASSWORD is not set: left `{role}`'s password alone",
                role.to_ascii_uppercase()
            ),
        }
    }
    Ok(())
}
