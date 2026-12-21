//! Runs the inverter firmware's logic on a desktop.
//!
//! `sigen_core::engine::Engine` is the whole of the firmware's logic. This
//! crate gives it a [`Board`] of real implementations: the host's clocks,
//! TCP sockets for Modbus, `rumqttc` for MQTT, a file for NVS and a
//! `Vec` for the ring buffer. Then [`Sim::run`] drives it the way the
//! ESP32's main loop will: call `step()`, wait for the time it returns,
//! and pass MQTT events in.
//!
//! It's the end-to-end bench test's firmware: `fake-modbus` stands in for
//! the inverter, and it publishes to the dev Mosquitto as
//! `sigen_inverter`.
//!
//! **It never talks to the real inverter.** Every Modbus endpoint, the
//! configured one and rediscovery's list, must be a loopback address, and
//! the transport refuses anything else. Rediscovery's "sweep" returns the
//! configured list and scans nothing.

pub mod board;
pub mod mqtt;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::Result;
use sigen_core::engine::{Board, CommandOutcome, Config, Engine, Parts, Status};
use sigen_core::modbus::Endpoint;
use sigen_core::plan::SampleRate;

pub use board::{FileStore, FixedScanner, SimClock, SimSystem, TcpTransport, loopback};
pub use mqtt::{MqttConfig, MqttEvent, SimMqtt, TlsFiles};

/// The desktop's board.
pub struct SimBoard;

impl Board for SimBoard {
    type Clock = SimClock;
    type Transport = TcpTransport;
    type Scanner = FixedScanner;
    type Mqtt = SimMqtt;
    type Store = FileStore;
    type System = SimSystem;
    type Buffer = Vec<u8>;
}

/// The simulator's settings.
#[derive(Clone, Debug)]
pub struct SimConfig {
    /// The "inverter": a `fake-modbus` on loopback.
    pub modbus: Endpoint,
    /// What rediscovery finds, all loopback.
    pub scan: Vec<Endpoint>,
    /// 1Hz or 0.5Hz.
    pub sample_rate: SampleRate,
    /// The broker.
    pub mqtt: MqttConfig,
    /// The "NVS" file.
    pub state_file: PathBuf,
    /// The ring buffer's size.
    pub buffer_bytes: usize,
    /// How long until the clock reports a "SNTP" sync.
    pub sntp_delay: Duration,
    /// The device's folder on the firmware server, ending with `/`.
    pub firmware_base_url: String,
}

/// The firmware, running.
pub struct Sim {
    engine: Engine<SimBoard>,
    events: Receiver<MqttEvent>,
    status: Arc<Mutex<Status>>,
}

impl Sim {
    /// Checks the config, connects to nothing yet, and starts the MQTT
    /// client.
    pub fn new(config: &SimConfig) -> Result<Self> {
        loopback(&config.modbus)?;
        let scanner = FixedScanner::new(config.scan.clone())?;
        let (tx, events) = mpsc::channel();
        let mqtt = SimMqtt::start(&config.mqtt, tx)?;
        let mut core = Config::new(
            config.modbus.clone(),
            config.firmware_base_url.clone(),
            format!("sim-{}", env!("CARGO_PKG_VERSION")),
        );
        core.sample_rate = config.sample_rate;
        let parts = Parts::<SimBoard> {
            clock: SimClock::new(config.sntp_delay),
            transport: TcpTransport::default(),
            scanner,
            mqtt,
            store: FileStore::new(config.state_file.clone()),
            system: SimSystem,
            buffer: vec![0; config.buffer_bytes],
        };
        let engine = Engine::new(core, parts);
        Ok(Self {
            status: Arc::new(Mutex::new(engine.status())),
            engine,
            events,
        })
    }

    /// How the engine is doing.
    pub fn status(&self) -> Status {
        self.engine.status()
    }

    /// The engine's status, kept up to date by [`Sim::run`], for another
    /// thread to watch.
    pub fn status_handle(&self) -> Arc<Mutex<Status>> {
        Arc::clone(&self.status)
    }

    /// Runs until `stop` is set, checking it at least every 100ms.
    pub fn run(&mut self, stop: &AtomicBool) {
        while !stop.load(Ordering::Relaxed) {
            let wait = self.engine.step().min(100);
            if let Ok(mut status) = self.status.lock() {
                *status = self.engine.status();
            }
            match self.events.recv_timeout(Duration::from_millis(wait)) {
                Ok(event) => {
                    self.handle(event);
                    while let Ok(event) = self.events.try_recv() {
                        self.handle(event);
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
    }

    fn handle(&mut self, event: MqttEvent) {
        match event {
            MqttEvent::Connected => self.engine.on_mqtt_connected(),
            MqttEvent::Disconnected => self.engine.on_mqtt_disconnected(),
            MqttEvent::Message {
                topic,
                payload,
                retained,
            } => match self.engine.on_message(&topic, &payload, retained) {
                CommandOutcome::NotForThisDevice | CommandOutcome::Ignored => {}
                outcome => log::info!("command on {topic}: {outcome:?}"),
            },
        }
    }
}
