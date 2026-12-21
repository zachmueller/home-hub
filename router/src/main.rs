//! `router`: the home hub's ingestion and routing service.
//!
//! Reads its routing config from the file named by `ROUTER_CONFIG`, and
//! everything else from the environment (see `.env.example`). Stops cleanly
//! on SIGTERM or Ctrl-C, flushing what it has buffered.

use anyhow::Result;
use router::config::Config;
use router::settings::Settings;
use tokio_util::sync::CancellationToken;
use tracing::info;

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let settings = Settings::from_env()?;
    let config = Config::load(&settings.config_path)?;

    let shutdown = CancellationToken::new();
    tokio::spawn(stop_on_signal(shutdown.clone()));

    router::app::run(settings, config, shutdown).await
}

async fn stop_on_signal(shutdown: CancellationToken) {
    use tokio::signal::unix::{SignalKind, signal};
    let mut terminate = signal(SignalKind::terminate()).expect("installing the SIGTERM handler");
    tokio::select! {
        _ = terminate.recv() => info!("SIGTERM: shutting down"),
        _ = tokio::signal::ctrl_c() => info!("interrupted: shutting down"),
    }
    shutdown.cancel();
}
