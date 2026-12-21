//! The home hub's ingestion and routing service.
//!
//! It takes every device message from Mosquitto, stores it in TimescaleDB,
//! and passes an allowlisted, throttled subset on to Home Assistant.
//!
//! Spec: the router design note ("Telemetry ingestion and routing service").
//! The MQTT contract is `docs/spec.md`, implemented by `telemetry-spec`.

pub mod config;
pub mod settings;
