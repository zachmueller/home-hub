//! The Sigenergy inverter logger's ESP32-S3 firmware.
//!
//! All of the logic is `sigen_core::engine::Engine`, which is tested on the
//! desktop. This crate is the board under it, the ESP32 version of
//! `tools/sigen-sim`:
//!
//! | `sigen-core` trait | Here |
//! |---|---|
//! | `Clock` | [`board::EspClock`]: `Instant`, and SNTP's first sync |
//! | `Transport` | [`board::TcpTransport`]: a socket with timeouts and `TCP_NODELAY` |
//! | `Scanner` | [`scanner::SubnetScanner`]: the device's own /24, port 502 |
//! | `Mqtt` | [`mqtt::EspMqtt`]: `esp-mqtt`, failing while disconnected, done at the `PUBACK` |
//! | `Store` | [`store::NvsStore`]: NVS |
//! | `System` | [`ota::EspSystem`]: heap, reset reason, OTA |
//! | `Board::Buffer` | [`sys::PsramBuffer`]: about 6MB of PSRAM |
//!
//! [`run`] drives it the way decision 36 says: call `step()`, wait for the
//! time it returns (or an MQTT event), pass the events in, and feed the task
//! watchdog, from this loop and nowhere else. It also does the two things
//! that are the board's, not the engine's: deciding when a new OTA image is
//! valid (decision 49) and rebooting into a downloaded one.

mod board;
mod config;
mod mqtt;
mod net;
mod ota;
mod provision;
mod scanner;
mod store;
mod sys;

use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::Context;
use esp_idf_svc::eventloop::EspSystemEventLoop;
use esp_idf_svc::hal::cpu::Core;
use esp_idf_svc::hal::peripherals::Peripherals;
use esp_idf_svc::hal::reset;
use esp_idf_svc::hal::task::watchdog::{TWDTConfig, TWDTDriver};
use esp_idf_svc::nvs::EspDefaultNvsPartition;
use sigen_core::engine::{Board, CommandOutcome, Config, Engine, Parts};
use sigen_core::io::OtaState;
use sigen_core::link::Timings;
use sigen_core::modbus::Endpoint;
use sigen_core::validate::{ImageCheck, Rule, Verdict};

use crate::board::{EspClock, TcpTransport};
use crate::config::{Build, FIRMWARE_VERSION};
use crate::mqtt::{EspMqtt, MqttEvent};
use crate::ota::{EspSystem, Ota};
use crate::scanner::{OwnAddress, SubnetScanner};
use crate::store::NvsStore;
use crate::sys::PsramBuffer;

/// The image's header names this crate and its version, which an OTA update
/// checks before it installs an image.
// The macro tests ESP-IDF settings that `embuild` passes to rustc as `cfg`s
// without declaring them.
#[allow(unexpected_cfgs)]
mod app_desc {
    esp_idf_svc::sys::esp_app_desc!();
}

/// The ring buffer's size: about 6MB of the 8MB PSRAM, about 16 hours at
/// 1Hz (note: *Resilience*).
const BUFFER_BYTES: usize = 6 * 1024 * 1024;

/// The task watchdog's timeout. It must outlast the slowest pass of the main
/// loop that isn't stuck, which is a rediscovery sweep: see
/// [`slowest_pass`]. A stuck loop resets the board after this long.
const WATCHDOG: Duration = Duration::from_secs(300);

/// The longest the main loop waits between passes.
const MAX_WAIT_MS: u64 = 1000;

/// The board's implementations of `sigen-core`'s traits.
pub struct EspBoard;

impl Board for EspBoard {
    type Clock = EspClock;
    type Transport = TcpTransport;
    type Scanner = SubnetScanner;
    type Mqtt = EspMqtt;
    type Store = NvsStore;
    type System = EspSystem;
    type Buffer = PsramBuffer;
}

/// The slowest pass of the main loop that isn't stuck, every step at its
/// worst (decision 53):
///
/// - a probe tick that runs a whole rediscovery ([`scanner::worst_case`]),
/// - then its probe: a connect and a request, and the same again on the
///   retry,
/// - then three publishes (availability, live and a replay), each waiting
///   for the MQTT client's task to let go of its lock, then writing, then
///   waiting for the ack ([`mqtt::worst_publish`]),
/// - and a subscribe after a connect, which waits for the lock and writes.
fn slowest_pass(timings: &Timings) -> Duration {
    let socket = Duration::from_millis(u64::from(timings.socket_timeout_ms));
    let probe = socket * (2 * (1 + scanner::SOCKET_OPS_PER_REQUEST));
    let publish = mqtt::worst_publish();
    scanner::worst_case(socket) + probe + publish * 3 + (publish - mqtt::ACK_TIMEOUT)
}

fn main() {
    esp_idf_svc::sys::link_patches();
    esp_idf_svc::log::EspLogger::initialize_default();
    log::info!("sigen-esp32 {FIRMWARE_VERSION} starting");
    if let Err(error) = run() {
        // Start-up failed (a missing peripheral, say). Wait, so a fault
        // can't become a tight reboot loop, then try again. A pending image
        // rolls back on this reset.
        log::error!("start-up failed: {error:#}. Restarting in 10s");
        thread::sleep(Duration::from_secs(10));
        reset::restart();
    }
}

fn run() -> anyhow::Result<()> {
    let placeholders = Build::placeholders();
    if !placeholders.is_empty() {
        log::error!(
            "built with placeholders for {}: this image can't reach the hub or the inverter",
            placeholders.join(", ")
        );
    }
    let build = Build::get();
    // The engine's monotonic clock, which the image check shares.
    let boot = Instant::now();
    let peripherals = Peripherals::take()?;
    let sysloop = EspSystemEventLoop::take()?;

    // The watchdog first, so a hang anywhere from here on resets the board.
    let timings = Timings::default();
    let slowest = slowest_pass(&timings);
    if slowest >= WATCHDOG {
        log::error!(
            "the watchdog's {}s is shorter than the slowest pass ({}s)",
            WATCHDOG.as_secs(),
            slowest.as_secs()
        );
    }
    let mut twdt = TWDTDriver::new(
        peripherals.twdt,
        &TWDTConfig {
            duration: WATCHDOG,
            panic_on_trigger: true,
            subscribed_idle_tasks: Core::Core0 | Core::Core1,
        },
    )?;
    let mut watchdog = twdt.watch_current_task()?;

    // NVS is encrypted (sdkconfig.defaults). On a board's very first boot,
    // opening it burns the HMAC key into eFuse key block 5 (decision 58).
    let mut store = NvsStore::open(EspDefaultNvsPartition::take()?)?;
    // A provisioning record in the mailbox goes into NVS before anything
    // reads it, so new settings apply from this boot.
    provision::apply(&mut store);
    // Read once, and kept: `esp-mqtt` holds on to the pointers.
    let credential: Option<&'static store::Credential> = store.credential().map(|c| &*Box::leak(Box::new(c)));
    if credential.is_none() {
        log::error!("no client certificate in NVS, so MQTT can't log in: provision the board (README.md)");
    }
    let eth = net::start(peripherals.spi2, peripherals.pins, sysloop)?;
    let own_address = OwnAddress::default();
    let clock = EspClock::start(build.sntp_server, boot)?;
    let ota = Ota::open()?;
    let (events_tx, events) = mpsc::channel();
    let (mqtt, control) = EspMqtt::start(&build, credential, events_tx)?;
    let buffer = PsramBuffer::new(BUFFER_BYTES).context("no room in PSRAM for the ring buffer")?;

    let modbus_host = store.modbus_host();
    if modbus_host.is_some() {
        log::info!("using the Modbus host saved in NVS");
    }
    let mut config = Config::new(
        Endpoint::new(modbus_host.unwrap_or_else(|| build.modbus_host.to_owned())),
        build.firmware_folder_url,
        FIRMWARE_VERSION,
    );
    config.timings = timings;
    if let Some(rate) = store.sample_rate() {
        config.sample_rate = rate;
    }
    log::info!("sampling every {}s", config.sample_rate.period_s());
    let parts = Parts::<EspBoard> {
        clock,
        transport: TcpTransport::default(),
        scanner: SubnetScanner::new(own_address.clone()),
        mqtt,
        store,
        system: EspSystem::new(ota.clone()),
        buffer,
    };
    let mut engine = Engine::new(config, parts);
    let mut image_check =
        (ota.state() == OtaState::PendingVerify).then(|| ImageCheck::new(Rule::default()));
    if image_check.is_some() {
        log::warn!("this image is new: it's valid once it has worked for 5 minutes");
    }

    // The session is clean, so the command topics are subscribed again after
    // every connect, until a subscribe goes out.
    let mut subscribe_due = false;

    loop {
        if let Err(error) = watchdog.feed() {
            log::error!("couldn't feed the watchdog: {error}");
        }
        if subscribe_due && control.is_connected() {
            subscribe_due = !control.subscribe_commands();
        }
        own_address.set(net::own_address(&eth));
        let wait = engine.step();

        if let Some(check) = image_check.as_mut() {
            let now = boot.elapsed().as_millis() as u64;
            match check.check(now, &engine.status()) {
                Verdict::Wait => {}
                Verdict::MarkValid => {
                    if ota.mark_valid() {
                        image_check = None;
                    }
                }
                Verdict::RollBack => {
                    control.say_offline();
                    thread::sleep(Duration::from_millis(500));
                    // Only returns if there's nothing to roll back to. Then
                    // this image carries on, pending, and the next reset
                    // decides.
                    ota.roll_back();
                    image_check = None;
                }
            }
        }
        if ota.reboot_requested() {
            control.say_offline();
            thread::sleep(Duration::from_millis(500));
            reset::restart();
        }

        match events.recv_timeout(Duration::from_millis(wait.min(MAX_WAIT_MS))) {
            Ok(event) => {
                handle(&mut engine, &mut subscribe_due, event);
                while let Ok(event) = events.try_recv() {
                    handle(&mut engine, &mut subscribe_due, event);
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                anyhow::bail!("the MQTT client's event channel closed")
            }
        }
    }
}

fn handle(engine: &mut Engine<EspBoard>, subscribe_due: &mut bool, event: MqttEvent) {
    match event {
        MqttEvent::Connected => {
            *subscribe_due = true;
            engine.on_mqtt_connected();
        }
        MqttEvent::Disconnected => engine.on_mqtt_disconnected(),
        MqttEvent::Message(message) => {
            // The engine logs refusals and failures itself.
            let outcome = engine.on_message(&message.topic, &message.payload, message.retained);
            if let CommandOutcome::OtaStarted(command) = outcome {
                log::warn!("downloading version {} in the background", command.version);
            }
        }
    }
}
