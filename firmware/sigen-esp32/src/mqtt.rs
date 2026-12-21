//! The MQTT client: `esp-mqtt`, wrapped so that a publish either reaches the
//! broker or fails, as `sigen-sim`'s does (decision 41).
//!
//! - **A publish fails while disconnected** rather than queueing (decision
//!   36), so the ring buffer is the only place telemetry waits. `esp-mqtt`
//!   would otherwise put the message in its outbox, so the wrapper tracks
//!   the connection itself from the client's events, and
//!   `CONFIG_MQTT_SKIP_PUBLISH_IF_DISCONNECTED` makes `esp-mqtt` refuse too.
//! - **A publish succeeds only once the broker has acked it.** It waits up to
//!   [`ACK_TIMEOUT`] for the `PUBACK` (`MQTT_EVENT_PUBLISHED`). One that
//!   doesn't get it in time is reported as failed, so the engine puts it in
//!   the ring buffer and replays it. A message the broker did get but whose
//!   ack was lost is stored twice, and the unique index drops the second.
//! - **A small outbox**: [`OUTBOX_BYTES`], and `esp-mqtt` drops anything
//!   unacked after 10s (`sdkconfig.defaults`), so it never holds a backlog
//!   the ring buffer also holds. Until then `esp-mqtt` retransmits an
//!   unacked message about every second, and sends what's queued after a
//!   reconnect, so a message whose publish failed here can still reach the
//!   broker as well as being replayed from the ring buffer. The unique
//!   index drops the duplicates.
//! - **QoS 1, a clean session, and a Last Will** of `offline`, retained, on
//!   `telemetry/sigen_inverter/availability`. The session is clean, so the
//!   main loop subscribes to the command topics again after every connect,
//!   as `sigen-sim` does.
//! - **Incoming messages keep their retain flag** (see
//!   [`crate::sys::on_mqtt_data`]), so the engine can drop retained commands.
//! - **TLS, with a client certificate** (decision 58): `mqtts://` to the
//!   hub's reserved IP, which the broker's certificate names, trusting only
//!   the hub's CA, compiled in. The device's certificate and key come from
//!   NVS, and the certificate's common name, `sigen_inverter`, is the login.
//!   There's no password. Certificate dates aren't checked (decision 57), so
//!   it connects at boot, before SNTP has synced, as it always did.
//! - **The client ID is the device ID**, `sigen_inverter`.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use esp_idf_svc::mqtt::client::{
    EspMqttClient, EventPayload, LwtConfiguration, MqttClientConfiguration, QoS,
};
use esp_idf_svc::tls::X509;
use sigen_core::engine::Engine;
use sigen_core::io::{Mqtt, PublishError};
use telemetry_spec::{DeviceId, Topic};

use crate::EspBoard;
use crate::config::Build;
use crate::store::Credential;
use crate::sys::{self, Incoming};

/// How long a publish waits for the broker's ack.
pub const ACK_TIMEOUT: Duration = Duration::from_secs(2);

/// `esp-mqtt`'s timeout on each socket write (and read).
pub const NETWORK_TIMEOUT: Duration = Duration::from_secs(2);

/// The longest a publish can block the main loop: waiting for the client's
/// task to let go of its lock, then the write, then the wait for the ack.
///
/// One pass of the client's task can resend a queued message, retransmit an
/// unacked one and send a ping, each up to the network timeout. Over TLS it
/// can also block on a read: a receive that finds part of a TLS record
/// waits for the rest, up to the network timeout, where plain TCP returned
/// at once. The TLS handshake doesn't count: it's in the connect pass, when
/// the connection flag is down, so nothing in the main loop waits for the
/// lock then (decision 64).
pub fn worst_publish() -> Duration {
    NETWORK_TIMEOUT * 4 + NETWORK_TIMEOUT + ACK_TIMEOUT
}

/// The most the client's outbox holds, in bytes: a few messages.
pub const OUTBOX_BYTES: usize = 16 * 1024;

/// What the client tells the main loop.
#[derive(Debug)]
pub enum MqttEvent {
    /// Connected. The main loop must subscribe again.
    Connected,
    /// The connection was lost.
    Disconnected,
    /// A message arrived on a subscription.
    Message(Incoming),
}

/// What the client's task tells a waiting publish.
#[derive(Debug)]
enum Ack {
    Acked(u32),
    Lost,
}

/// The engine's MQTT client.
pub struct EspMqtt {
    client: Rc<RefCell<EspMqttClient<'static>>>,
    connected: Arc<AtomicBool>,
    acks: Receiver<Ack>,
}

/// The main loop's handle on the same client, for what the engine doesn't
/// do: subscribing after each connect, and saying `offline` before a
/// planned reboot.
pub struct MqttControl {
    client: Rc<RefCell<EspMqttClient<'static>>>,
    connected: Arc<AtomicBool>,
}

impl EspMqtt {
    /// Starts the client. Events go to `events`. It connects in the
    /// background, and keeps reconnecting every few seconds after a loss.
    ///
    /// `esp-mqtt` keeps pointers to the certificates rather than copying
    /// them, so they live as long as the firmware. With no credential (a
    /// board that hasn't been provisioned) it still starts, and the broker
    /// refuses every attempt, so the firmware runs as it does while the
    /// broker is down.
    pub fn start(
        build: &Build,
        credential: Option<&'static Credential>,
        events: Sender<MqttEvent>,
    ) -> anyhow::Result<(Self, MqttControl)> {
        let device = sigen_core::DEVICE_ID;
        let availability = availability_topic();
        let will = Engine::<EspBoard>::last_will_payload();
        let conf = MqttClientConfiguration {
            client_id: Some(device),
            // The certificate is the login.
            username: None,
            password: None,
            server_certificate: Some(X509::pem_until_nul(build.mqtt_ca)),
            client_certificate: credential.map(|c| X509::pem_until_nul(&c.cert)),
            private_key: credential.map(|c| X509::pem_until_nul(&c.key)),
            // The broker's certificate must name the host connected to.
            skip_cert_common_name_check: false,
            keep_alive_interval: Some(Duration::from_secs(15)),
            reconnect_timeout: Some(Duration::from_secs(5)),
            network_timeout: NETWORK_TIMEOUT,
            lwt: Some(LwtConfiguration {
                topic: &availability,
                payload: will.as_bytes(),
                qos: QoS::AtLeastOnce,
                retain: true,
            }),
            disable_clean_session: false,
            buffer_size: 2048,
            out_buffer_size: 2048,
            outbox_limit: Some(OUTBOX_BYTES),
            task_stack: 6144,
            ..Default::default()
        };
        let connected = Arc::new(AtomicBool::new(false));
        let (ack_tx, acks) = mpsc::channel();
        let flag = Arc::clone(&connected);
        let lifecycle = events.clone();
        let client = EspMqttClient::new_cb(&build.mqtt_url, &conf, move |event| {
            match event.payload() {
                EventPayload::Connected(_) => {
                    flag.store(true, Ordering::SeqCst);
                    log::info!("MQTT connected");
                    let _ = lifecycle.send(MqttEvent::Connected);
                }
                EventPayload::Disconnected => {
                    if flag.swap(false, Ordering::SeqCst) {
                        log::warn!("MQTT connection lost");
                        let _ = lifecycle.send(MqttEvent::Disconnected);
                    }
                    let _ = ack_tx.send(Ack::Lost);
                }
                EventPayload::Published(id) => {
                    let _ = ack_tx.send(Ack::Acked(id));
                }
                EventPayload::Error(error) => log::debug!("MQTT: {error}"),
                // Messages come through `sys::on_mqtt_data`, which keeps
                // their retain flag.
                _ => {}
            }
        })?;
        // Before any subscription, so no message can be missed.
        sys::on_mqtt_data(
            &client,
            Box::new(move |message| {
                let _ = events.send(MqttEvent::Message(message));
            }),
        )?;
        let client = Rc::new(RefCell::new(client));
        let control = MqttControl {
            client: Rc::clone(&client),
            connected: Arc::clone(&connected),
        };
        Ok((
            Self {
                client,
                connected,
                acks,
            },
            control,
        ))
    }

    fn is_connected(&self) -> bool {
        self.connected.load(Ordering::SeqCst)
    }
}

impl Mqtt for EspMqtt {
    fn publish(&mut self, topic: &str, payload: &[u8], retain: bool) -> Result<(), PublishError> {
        if !self.is_connected() {
            return Err(PublishError("not connected".to_owned()));
        }
        // Forget what earlier publishes left behind.
        while self.acks.try_recv().is_ok() {}
        // `publish` writes to the socket now. (`enqueue` would leave it to the
        // client's task, which can take up to a second to get to it.)
        let id = self
            .client
            .borrow_mut()
            .publish(topic, QoS::AtLeastOnce, retain, payload)
            .map_err(|e| PublishError(e.to_string()))?;
        wait_for_ack(&self.acks, id)
    }
}

fn wait_for_ack(acks: &Receiver<Ack>, id: u32) -> Result<(), PublishError> {
    let deadline = Instant::now() + ACK_TIMEOUT;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        match acks.recv_timeout(left) {
            Ok(Ack::Acked(acked)) if acked == id => return Ok(()),
            Ok(Ack::Acked(_)) => {}
            Ok(Ack::Lost) => return Err(PublishError("the connection was lost".to_owned())),
            Err(RecvTimeoutError::Timeout) => {
                return Err(PublishError("no ack from the broker".to_owned()));
            }
            Err(RecvTimeoutError::Disconnected) => {
                return Err(PublishError("the MQTT client has stopped".to_owned()));
            }
        }
    }
}

impl MqttControl {
    /// Whether the client is connected right now.
    pub fn is_connected(&self) -> bool {
        self.connected.load(Ordering::SeqCst)
    }

    /// Subscribes to the device's command topics, at QoS 1. Returns whether
    /// the subscribe went out, so the caller can try again if it didn't. (A
    /// broker that refuses it isn't noticed: the ACL allows it.)
    pub fn subscribe_commands(&self) -> bool {
        let filter = Engine::<EspBoard>::command_filter();
        match self
            .client
            .borrow_mut()
            .subscribe(&filter, QoS::AtLeastOnce)
        {
            Ok(_) => true,
            Err(error) => {
                log::warn!("couldn't subscribe to {filter}, will try again: {error}");
                false
            }
        }
    }

    /// Publishes `offline` (retained) before a planned reboot, so Home
    /// Assistant shows the device as unavailable straight away rather than
    /// when the broker notices the connection has gone. Best effort: it
    /// doesn't wait for the ack.
    pub fn say_offline(&self) {
        if !self.connected.load(Ordering::SeqCst) {
            return;
        }
        let topic = availability_topic();
        let will = Engine::<EspBoard>::last_will_payload();
        let result =
            self.client
                .borrow_mut()
                .publish(&topic, QoS::AtLeastOnce, true, will.as_bytes());
        if let Err(error) = result {
            log::info!("couldn't say offline before rebooting: {error}");
        }
    }
}

/// `telemetry/sigen_inverter/availability`.
fn availability_topic() -> String {
    let device = DeviceId::new(sigen_core::DEVICE_ID).expect("a valid device ID");
    Topic::TelemetryAvailability(device).to_string()
}
