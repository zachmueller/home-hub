//! The firmware's main loop, as a state machine the device's loop drives.
//!
//! The ESP32 app calls [`Engine::step`] in its main loop, sleeps for the
//! time it returns, feeds the watchdog, and passes MQTT events in with
//! [`Engine::on_mqtt_connected`], [`Engine::on_mqtt_disconnected`] and
//! [`Engine::on_message`]. Everything else happens in here:
//!
//! - **The SNTP gate.** Nothing is polled until the clock reports a sync, so
//!   no payload can carry a time from before it.
//! - **Ticks** are one second apart on the monotonic clock. If the loop
//!   falls more than 5s behind, the schedule moves on rather than firing
//!   every missed tick back to back (the old logger's `max_lag_s`).
//! - **Each tick** reads the blocks due (at most 4 requests), through the
//!   link's degraded mode and rediscovery, decides what to publish with the
//!   [`Publisher`], adds the health readings once a minute and the static
//!   values when they're due, and sends one message.
//! - **Sending.** While the broker is reachable, a message is published at
//!   once. Otherwise it goes in the ring buffer. After reconnecting, live
//!   messages still go first, and the backlog is replayed oldest first at a
//!   limited rate (20 a second by default), each keeping its own `ts`.
//!
//! Note: *Firmware* and *Resilience*.

use telemetry_spec::{Availability, DeviceId, OtaCommand, Topic, topic};

use crate::buffer::RingBuffer;
use crate::command::{self, Verdict};
use crate::health::{Health, Snapshot};
use crate::io::{Clock, Mqtt, OtaState, Scanner, Store, System};
use crate::link::{Link, Mode, Read, Timings};
use crate::message::Message;
use crate::modbus::{Endpoint, ReadRequest, Transport};
use crate::plan::{BLOCKS, SampleRate, UnitIds, block};
use crate::publish::{Publisher, Sample};
use crate::rediscover::{identity_request, serial_of};
use crate::sensors::{Extra, SensorIndex};

/// The most Modbus requests in one tick. FINDINGS says latency degrades
/// faster than linearly past about 3.
pub const MAX_REQUESTS_PER_TICK: usize = 4;

/// How often to check the clock while waiting for SNTP.
const SNTP_WAIT_MS: u64 = 100;

/// The implementations of the [`crate::io`] traits a board provides.
pub trait Board {
    /// The clock.
    type Clock: Clock;
    /// The Modbus socket.
    type Transport: Transport;
    /// The network sweep for rediscovery.
    type Scanner: Scanner;
    /// The MQTT client.
    type Mqtt: Mqtt;
    /// NVS.
    type Store: Store;
    /// The board itself.
    type System: System;
    /// The ring buffer's storage (PSRAM on the ESP32).
    type Buffer: AsRef<[u8]> + AsMut<[u8]>;
}

/// One of each.
pub struct Parts<B: Board> {
    /// The clock.
    pub clock: B::Clock,
    /// The Modbus socket.
    pub transport: B::Transport,
    /// The network sweep.
    pub scanner: B::Scanner,
    /// The MQTT client.
    pub mqtt: B::Mqtt,
    /// NVS.
    pub store: B::Store,
    /// The board.
    pub system: B::System,
    /// The ring buffer's storage.
    pub buffer: B::Buffer,
}

/// The firmware's settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    /// The inverter's configured address (NVS).
    pub modbus: Endpoint,
    /// The Modbus unit IDs.
    pub units: UnitIds,
    /// 1Hz or 0.5Hz (NVS).
    pub sample_rate: SampleRate,
    /// This device's folder on the firmware server, ending with `/`. OTA
    /// commands for anything else are refused.
    pub firmware_base_url: String,
    /// The running firmware's version, published as `firmware_version`.
    pub firmware_version: String,
    /// How many buffered messages to replay a second.
    pub replay_per_s: u32,
    /// How far behind the schedule may fall before it moves on.
    pub max_lag_ms: u64,
    /// The resilience timings.
    pub timings: Timings,
}

impl Config {
    /// The note's defaults for everything else.
    pub fn new(
        modbus: Endpoint,
        firmware_base_url: impl Into<String>,
        firmware_version: impl Into<String>,
    ) -> Self {
        Self {
            modbus,
            units: UnitIds::default(),
            sample_rate: SampleRate::OneHz,
            firmware_base_url: firmware_base_url.into(),
            firmware_version: firmware_version.into(),
            replay_per_s: 20,
            max_lag_ms: 5_000,
            timings: Timings::default(),
        }
    }
}

/// The tick schedule.
#[derive(Clone, Copy, Debug)]
struct Ticker {
    t0_ms: u64,
    next: u64,
}

impl Ticker {
    fn due_at(&self) -> u64 {
        self.t0_ms + self.next * 1000
    }

    /// Takes the next tick at `now_ms`. If it's more than `max_lag_ms`
    /// late, the schedule moves to start from now: the missed ticks are
    /// gone, and firing them back to back would only hammer the device.
    fn take(&mut self, now_ms: u64, max_lag_ms: u64) -> u64 {
        let late = now_ms.saturating_sub(self.due_at());
        if late > max_lag_ms {
            log::info!(
                "{}s behind schedule: moving on rather than catching up",
                late / 1000
            );
            self.t0_ms += late;
        }
        self.next += 1;
        self.next - 1
    }
}

/// What happened to a command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CommandOutcome {
    /// It wasn't a command topic for this device.
    NotForThisDevice,
    /// An empty payload, which clears a retained message: nothing to do.
    Ignored,
    /// Refused, with the reason.
    Rejected(String),
    /// The OTA update was started.
    OtaStarted(OtaCommand),
    /// The OTA update failed to start, with the reason.
    OtaFailed(String),
}

/// How the engine is doing, for the firmware's own checks (such as when to
/// mark a new image valid).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Status {
    /// The clock has synced and polling has started.
    pub polling: bool,
    /// When data last arrived from the inverter, on the monotonic clock.
    /// `None` if it never has.
    pub last_data_ms: Option<u64>,
    /// In degraded mode.
    pub degraded: bool,
    /// The MQTT client is connected, as far as the engine has been told.
    pub mqtt_connected: bool,
    /// Messages published live or replayed since boot, including ones with
    /// only the firmware's own values: use `last_data_ms` to tell whether
    /// the inverter is answering.
    pub published: u64,
    /// Messages waiting in the ring buffer.
    pub buffered: usize,
}

/// The firmware's logic. See the module docs.
pub struct Engine<B: Board> {
    config: Config,
    clock: B::Clock,
    transport: B::Transport,
    scanner: B::Scanner,
    mqtt: B::Mqtt,
    store: B::Store,
    system: B::System,
    buffer: RingBuffer<B::Buffer>,
    link: Link,
    publisher: Publisher,
    health: Health,
    ticker: Option<Ticker>,
    mqtt_connected: bool,
    availability_due: bool,
    static_due: bool,
    reset_reason: Option<String>,
    ota_state: Option<OtaState>,
    next_replay_ms: u64,
    published: u64,
    state_topic: String,
    availability_topic: String,
    waiting_logged: bool,
}

impl<B: Board> Engine<B> {
    /// Ready to start: call [`Engine::step`] in a loop.
    pub fn new(config: Config, parts: Parts<B>) -> Self {
        let device = DeviceId::new(crate::DEVICE_ID).expect("a valid device ID");
        let reset_reason = parts.system.reset_reason();
        Self {
            link: Link::new(config.modbus.clone(), config.timings),
            publisher: Publisher::new(config.sample_rate),
            health: Health::new(),
            clock: parts.clock,
            transport: parts.transport,
            scanner: parts.scanner,
            mqtt: parts.mqtt,
            store: parts.store,
            system: parts.system,
            buffer: RingBuffer::new(parts.buffer),
            ticker: None,
            mqtt_connected: false,
            availability_due: false,
            static_due: true,
            reset_reason: Some(reset_reason),
            ota_state: None,
            next_replay_ms: 0,
            published: 0,
            state_topic: Topic::TelemetryState(device.clone()).to_string(),
            availability_topic: Topic::TelemetryAvailability(device).to_string(),
            waiting_logged: false,
            config,
        }
    }

    /// The topic for the MQTT Last Will, which is `offline`, retained.
    pub fn availability_topic(&self) -> &str {
        &self.availability_topic
    }

    /// The Last Will's payload.
    pub fn last_will_payload() -> &'static str {
        Availability::LAST_WILL.as_str()
    }

    /// The topic filter to subscribe to for commands.
    pub fn command_filter() -> String {
        let device = DeviceId::new(crate::DEVICE_ID).expect("a valid device ID");
        topic::filter::device_commands(&device)
    }

    /// How it's doing.
    pub fn status(&self) -> Status {
        Status {
            polling: self.ticker.is_some(),
            last_data_ms: self.link.last_data_ms(),
            degraded: self.link.is_degraded(),
            mqtt_connected: self.mqtt_connected,
            published: self.published,
            buffered: self.buffer.len(),
        }
    }

    /// Runs whatever is due, and returns how many milliseconds until it
    /// next has something to do.
    pub fn step(&mut self) -> u64 {
        self.publish_availability();
        let now = self.clock.monotonic_ms();
        if self.clock.wall_ms().is_none() {
            if !self.waiting_logged {
                log::info!("waiting for the first SNTP sync before polling");
                self.waiting_logged = true;
            }
            return SNTP_WAIT_MS;
        }
        let ticker = self.ticker.get_or_insert(Ticker {
            t0_ms: now,
            next: 0,
        });
        if now >= ticker.due_at() {
            let tick = ticker.take(now, self.config.max_lag_ms);
            self.run_tick(tick);
        }
        self.replay();

        let now = self.clock.monotonic_ms();
        let mut wait = self.ticker.unwrap().due_at().saturating_sub(now);
        if self.mqtt_connected && !self.buffer.is_empty() {
            wait = wait.min(self.next_replay_ms.saturating_sub(now));
        }
        wait
    }

    /// The MQTT client has connected (or reconnected): publish `online`,
    /// send the static values again, and start replaying the backlog.
    pub fn on_mqtt_connected(&mut self) {
        self.mqtt_connected = true;
        self.availability_due = true;
        self.static_due = true;
        self.next_replay_ms = self.clock.monotonic_ms();
        self.publish_availability();
    }

    /// The MQTT client has lost its connection: buffer until it's back.
    pub fn on_mqtt_disconnected(&mut self) {
        self.mqtt_connected = false;
    }

    /// A message arrived on the command subscription.
    pub fn on_message(&mut self, topic: &str, payload: &[u8], retained: bool) -> CommandOutcome {
        let verdict = command::check(
            crate::DEVICE_ID,
            topic,
            payload,
            retained,
            &self.config.firmware_base_url,
        );
        match verdict {
            Verdict::NotForThisDevice => CommandOutcome::NotForThisDevice,
            Verdict::Empty => CommandOutcome::Ignored,
            Verdict::Rejected(reason) => {
                log::warn!("refused a command on {topic}: {reason}");
                CommandOutcome::Rejected(reason)
            }
            Verdict::Ota(ota) => {
                log::warn!("starting an OTA update to {} from {}", ota.version, ota.url);
                match self.system.start_ota(&ota) {
                    Ok(()) => CommandOutcome::OtaStarted(ota),
                    Err(reason) => {
                        log::error!("the OTA update didn't start: {reason}");
                        CommandOutcome::OtaFailed(reason)
                    }
                }
            }
        }
    }

    fn publish_availability(&mut self) {
        if !(self.availability_due && self.mqtt_connected) {
            return;
        }
        let online = Availability::Online.as_str().as_bytes();
        match self.mqtt.publish(&self.availability_topic, online, true) {
            Ok(()) => self.availability_due = false,
            Err(error) => log::info!("couldn't publish availability yet: {error}"),
        }
    }

    fn request(&self, index: usize) -> ReadRequest {
        let block = BLOCKS[index];
        ReadRequest {
            unit: self.config.units.get(block.unit),
            function: block.function,
            address: block.address,
            count: block.count,
        }
    }

    fn run_tick(&mut self, tick: u64) {
        let start = self.clock.monotonic_ms();
        self.link.start_tick(start, &mut self.transport);
        let rate = self.config.sample_rate;
        let due: Vec<usize> = (0..BLOCKS.len())
            .filter(|&i| BLOCKS[i].is_due(tick, rate))
            .collect();
        let scheduled = !due.is_empty();
        let mode = self.link.mode(tick);
        let reads = match mode {
            Mode::Normal => &due[..],
            Mode::Probe => &due[..due.len().min(1)],
            Mode::Skip => &[][..],
        };
        if mode == Mode::Probe && self.link.rediscovery_due(start) {
            let saved = self.store.saved_serial();
            self.link.rediscover(
                &mut self.transport,
                &self.clock,
                &mut self.scanner,
                saved.as_deref(),
                self.config.units,
            );
        }

        // The sample time is when the reads start.
        let Some(ts) = self.clock.wall_ms() else {
            return;
        };
        let read_start = self.clock.monotonic_ms();
        let mut data: [Option<Vec<u8>>; BLOCKS.len()] = Default::default();
        let mut requests = 0;
        for &index in reads {
            requests += 1;
            let request = self.request(index);
            match self.link.read(&mut self.transport, &self.clock, &request) {
                Read::Data(bytes) => data[index] = Some(bytes),
                Read::Refused(_) => {}
                Read::Down => break,
            }
        }
        if mode == Mode::Normal
            && self.link.is_connected()
            && self.link.identity_pending()
            && requests < MAX_REQUESTS_PER_TICK
        {
            let request = identity_request(self.config.units);
            match self.link.read(&mut self.transport, &self.clock, &request) {
                Read::Data(bytes) => {
                    self.link.identity_read();
                    self.save_serial(&bytes);
                    data[block::IDENTITY] = Some(bytes);
                }
                // Refused: asking again on this connection won't help, and
                // would add a fourth request to every tick.
                Read::Refused(_) => self.link.identity_read(),
                Read::Down => {}
            }
        }
        let end = self.clock.monotonic_ms();
        let got_data = data.iter().any(Option::is_some);
        self.link.end_tick(end, scheduled, got_data);
        self.health
            .record_tick(scheduled, got_data.then_some(end - read_start));

        let send_static = std::mem::take(&mut self.static_due) || data[block::IDENTITY].is_some();
        let sample = Sample {
            ts_ms: ts,
            blocks: data.each_ref().map(|d| d.as_deref()),
        };
        let mut message = Message::new(ts);
        for (index, value) in self.publisher.sample(&sample, send_static) {
            message.entries.push((SensorIndex::field(index), value));
        }
        self.add_own_values(&mut message, send_static);
        if self.health.due(ts) {
            let snapshot = Snapshot {
                counters: self.link.take_counters(),
                buffer_samples: self.buffer.len(),
                buffer_dropped_total: self.buffer.dropped(),
                uptime_s: self.clock.monotonic_ms() / 1000,
                free_heap_bytes: self.system.free_heap_bytes(),
            };
            self.health.report(&mut message, snapshot);
        }
        if !message.is_empty() {
            self.send(&message);
        }
    }

    /// Saves the serial from the first identity read that has one.
    fn save_serial(&mut self, identity: &[u8]) {
        if self.store.saved_serial().is_some() {
            return;
        }
        if let Some(serial) = serial_of(identity) {
            match self.store.save_serial(&serial) {
                Ok(()) => log::info!("saved the inverter's serial for rediscovery"),
                Err(error) => log::error!("couldn't save the inverter's serial: {error}"),
            }
        }
    }

    /// The values that come from the firmware, not the inverter.
    fn add_own_values(&mut self, message: &mut Message, send_static: bool) {
        let ota = self.system.ota_state();
        if send_static || self.ota_state != Some(ota) {
            message.text(Extra::OtaState.index(), ota.as_str());
            self.ota_state = Some(ota);
        }
        if self.link.take_host_changed() || send_static {
            message.text(Extra::ModbusHost.index(), self.link.endpoint().to_string());
        }
        if send_static {
            message.text(
                Extra::FirmwareVersion.index(),
                self.config.firmware_version.clone(),
            );
            if let Some(reason) = self.reset_reason.take() {
                message.text(Extra::ResetReason.index(), reason);
            }
        }
    }

    /// Publishes live, or buffers if the broker isn't reachable.
    fn send(&mut self, message: &Message) {
        if self.mqtt_connected {
            let json = match message.to_json() {
                Ok(json) => json,
                Err(error) => {
                    log::error!("dropping a message that can't be encoded: {error}");
                    return;
                }
            };
            match self.mqtt.publish(&self.state_topic, json.as_bytes(), false) {
                Ok(()) => {
                    self.published += 1;
                    return;
                }
                Err(error) => log::info!("buffering: {error}"),
            }
        }
        let dropped = self.buffer.push(&message.encode());
        if dropped > 0 {
            log::debug!("the buffer is full: overwrote {dropped} old messages");
        }
    }

    /// Replays one buffered message, if one is due.
    fn replay(&mut self) {
        let now = self.clock.monotonic_ms();
        if !self.mqtt_connected || now < self.next_replay_ms {
            return;
        }
        let Some(record) = self.buffer.peek_oldest() else {
            return;
        };
        let json = Message::decode(&record)
            .map_err(|e| e.to_string())
            .and_then(|message| message.to_json());
        let json = match json {
            Ok(json) => json,
            Err(error) => {
                log::error!("dropping a buffered message: {error}");
                self.buffer.pop_oldest();
                return;
            }
        };
        let interval = 1000 / u64::from(self.config.replay_per_s.max(1));
        match self.mqtt.publish(&self.state_topic, json.as_bytes(), false) {
            Ok(()) => {
                self.buffer.pop_oldest();
                self.published += 1;
                self.next_replay_ms = now + interval;
            }
            // Try again in a second, without losing it.
            Err(_) => self.next_replay_ms = now + 1000,
        }
    }
}
