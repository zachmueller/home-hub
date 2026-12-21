//! The MQTT client: `rumqttc`, wrapped so that a publish either reaches
//! the broker or fails.
//!
//! Decision 36: `Mqtt::publish` must fail rather than queue while the
//! client is disconnected, so that the ring buffer is the only place
//! telemetry waits. `rumqttc` queues while disconnected, and with a clean
//! session it drops what it was holding when it reconnects. So here a
//! publish waits for the broker's `PUBACK`, and anything that doesn't get
//! one in time is reported as failed and goes into the ring buffer. A
//! message the broker did get but whose ack was lost is published twice,
//! which the store's unique index absorbs.
//!
//! Like the firmware, it connects over TLS, trusts only the hub's CA, and
//! logs in with its client certificate, whose common name is
//! `sigen_inverter` (decision 58). There's no password.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Once};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, ensure};
use rumqttc::{
    Client, ConnectReturnCode, Event, LastWill, MqttOptions, Outgoing, Packet, QoS,
    TlsConfiguration, Transport,
};
use rustls_pki_types::pem::PemObject;
use rustls_pki_types::{CertificateDer, PrivateKeyDer};
use sigen_core::engine::Engine;
use sigen_core::io::{Mqtt, PublishError};
use telemetry_spec::{DeviceId, Topic};

use crate::SimBoard;

/// How long a publish waits for the broker's ack.
pub const ACK_TIMEOUT: Duration = Duration::from_secs(2);

/// What the client tells the main loop.
#[derive(Debug)]
pub enum MqttEvent {
    /// Connected, and subscribed to the command topics.
    Connected,
    /// The connection was lost.
    Disconnected,
    /// A message arrived on the command subscription.
    Message {
        /// Its topic.
        topic: String,
        /// Its payload.
        payload: Vec<u8>,
        /// Whether the broker sent it as a retained message.
        retained: bool,
    },
}

/// What the event thread tells a waiting publish.
#[derive(Debug)]
enum Ack {
    Sent(u16),
    Acked(u16),
    Lost,
}

/// Where the broker is and how to log in.
#[derive(Clone, Debug)]
pub struct MqttConfig {
    /// The broker's host. It's checked against the broker's certificate.
    pub host: String,
    /// Its port.
    pub port: u16,
    /// The client ID: the device ID. The login itself is the certificate's
    /// common name.
    pub client_id: String,
    /// The CA and the device's certificate and key. `None` is plain TCP with
    /// no login, which only a test that needs no broker uses.
    pub tls: Option<TlsFiles>,
}

/// The three files a TLS client needs, all PEM.
#[derive(Clone, Debug)]
pub struct TlsFiles {
    /// The CA to trust.
    pub ca: PathBuf,
    /// The device's certificate.
    pub cert: PathBuf,
    /// Its private key.
    pub key: PathBuf,
}

impl TlsFiles {
    /// `rumqttc`'s transport, with each file read and checked now.
    fn transport(&self) -> anyhow::Result<Transport> {
        static PROVIDER: Once = Once::new();
        PROVIDER.call_once(|| {
            let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        });
        let read = |path: &Path| {
            std::fs::read(path).with_context(|| format!("reading {}", path.display()))
        };
        let ca = read(&self.ca)?;
        ensure!(
            CertificateDer::pem_slice_iter(&ca).any(|c| c.is_ok()),
            "{} holds no certificate",
            self.ca.display()
        );
        let cert = read(&self.cert)?;
        ensure!(
            CertificateDer::pem_slice_iter(&cert).any(|c| c.is_ok()),
            "{} holds no certificate",
            self.cert.display()
        );
        let key = read(&self.key)?;
        PrivateKeyDer::from_pem_slice(&key)
            .with_context(|| format!("{} holds no private key", self.key.display()))?;
        Ok(Transport::Tls(TlsConfiguration::Simple {
            ca,
            alpn: None,
            client_auth: Some((cert, key)),
        }))
    }
}

/// The engine's MQTT client.
pub struct SimMqtt {
    client: Client,
    connected: Arc<AtomicBool>,
    acks: Receiver<Ack>,
}

impl SimMqtt {
    /// Starts the client and its event thread. Events go to `events`. The
    /// Last Will is `offline`, retained, on the device's availability topic.
    /// Fails only if a TLS file can't be read.
    pub fn start(config: &MqttConfig, events: Sender<MqttEvent>) -> anyhow::Result<Self> {
        let device = DeviceId::new(sigen_core::DEVICE_ID).expect("a valid device ID");
        let availability = Topic::TelemetryAvailability(device).to_string();
        let mut options = MqttOptions::new(&config.client_id, &config.host, config.port);
        if let Some(tls) = &config.tls {
            options.set_transport(tls.transport()?);
        }
        options
            .set_keep_alive(Duration::from_secs(15))
            .set_clean_session(true)
            // A small outbox, so the ring buffer holds the backlog.
            .set_inflight(4)
            .set_last_will(LastWill::new(
                availability,
                Engine::<SimBoard>::last_will_payload(),
                QoS::AtLeastOnce,
                true,
            ));
        let (client, mut connection) = Client::new(options, 4);
        let connected = Arc::new(AtomicBool::new(false));
        let (ack_tx, acks) = mpsc::channel();
        let flag = Arc::clone(&connected);
        let subscriber = client.clone();
        let filter = Engine::<SimBoard>::command_filter();
        thread::Builder::new()
            .name("mqtt".to_owned())
            .spawn(move || {
                let mut backoff = Duration::from_secs(1);
                for event in connection.iter() {
                    match event {
                        Ok(Event::Incoming(Packet::ConnAck(ack))) => {
                            if ack.code != ConnectReturnCode::Success {
                                log::warn!("the broker refused the connection: {:?}", ack.code);
                                continue;
                            }
                            backoff = Duration::from_secs(1);
                            if let Err(error) = subscriber.try_subscribe(&filter, QoS::AtLeastOnce)
                            {
                                log::warn!("couldn't subscribe to {filter}: {error}");
                            }
                            flag.store(true, Ordering::SeqCst);
                            log::info!("MQTT connected");
                            let _ = events.send(MqttEvent::Connected);
                        }
                        Ok(Event::Incoming(Packet::Publish(publish))) => {
                            let _ = events.send(MqttEvent::Message {
                                topic: publish.topic,
                                payload: publish.payload.to_vec(),
                                retained: publish.retain,
                            });
                        }
                        Ok(Event::Incoming(Packet::PubAck(ack))) => {
                            let _ = ack_tx.send(Ack::Acked(ack.pkid));
                        }
                        Ok(Event::Outgoing(Outgoing::Publish(pkid))) => {
                            let _ = ack_tx.send(Ack::Sent(pkid));
                        }
                        Ok(_) => {}
                        Err(error) => {
                            if flag.swap(false, Ordering::SeqCst) {
                                log::warn!("MQTT connection lost: {error}");
                                let _ = events.send(MqttEvent::Disconnected);
                            } else {
                                log::debug!("MQTT still not connected: {error}");
                            }
                            let _ = ack_tx.send(Ack::Lost);
                            thread::sleep(backoff);
                            backoff = (backoff * 2).min(Duration::from_secs(10));
                        }
                    }
                }
            })
            .expect("a thread");
        Ok(Self {
            client,
            connected,
            acks,
        })
    }

    /// Whether the client is connected right now.
    pub fn is_connected(&self) -> bool {
        self.connected.load(Ordering::SeqCst)
    }
}

impl Mqtt for SimMqtt {
    fn publish(&mut self, topic: &str, payload: &[u8], retain: bool) -> Result<(), PublishError> {
        if !self.is_connected() {
            return Err(PublishError("not connected".to_owned()));
        }
        // Forget what earlier publishes left behind.
        while self.acks.try_recv().is_ok() {}
        self.client
            .try_publish(topic, QoS::AtLeastOnce, retain, payload.to_vec())
            .map_err(|e| PublishError(e.to_string()))?;
        let deadline = Instant::now() + ACK_TIMEOUT;
        let mut pkid = None;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.acks.recv_timeout(left) {
                Ok(Ack::Sent(id)) if pkid.is_none() => pkid = Some(id),
                Ok(Ack::Acked(id)) if Some(id) == pkid => return Ok(()),
                Ok(Ack::Lost) => return Err(PublishError("the connection was lost".to_owned())),
                Ok(_) => {}
                Err(RecvTimeoutError::Timeout) => {
                    return Err(PublishError("no ack from the broker".to_owned()));
                }
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(PublishError("the MQTT thread has stopped".to_owned()));
                }
            }
        }
    }
}
