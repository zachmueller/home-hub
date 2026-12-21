//! The home hub's ingestion and routing service.
//!
//! It takes every device message from Mosquitto, stores it in TimescaleDB,
//! and passes an allowlisted, throttled subset on to Home Assistant.
//!
//! Spec: the router design note ("Telemetry ingestion and routing service").
//! The MQTT contract is `docs/spec.md`, implemented by `telemetry-spec`.

pub mod app;
pub mod buffer;
pub mod commands;
pub mod config;
pub mod db;
pub mod discovery;
pub mod ha;
pub mod health;
pub mod ingest;
pub mod rejected;
pub mod series;
pub mod settings;
pub mod state;
pub mod tls;
pub mod writer;
