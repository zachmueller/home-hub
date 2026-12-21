//! The generated `acl_file`, enforced by a real Mosquitto.
//!
//! This is the access rules table from the hub design note, checked row by
//! row: for every login, what it can publish and what it receives.
//!
//! The broker is built the way the Pi's is: `make-certs` (with a test CA
//! whose key stays in the scratch folder) issues the broker's certificate
//! and one client certificate per login, `prepare-data-dir` installs them
//! and the generated ACL, and the Pi's own `mosquitto.conf` is used. So
//! every client connects over TLS, and logs in with its certificate.
//!
//! Needs Docker, so it's ignored by default. Run it with `make test-acl`.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use router::config::Config;
use router::tls::{TlsFiles, install_crypto_provider};
use rumqttc::{
    AsyncClient, ConnectionError, Event, MqttOptions, Packet, QoS, TlsConfiguration, Transport,
};

const CONFIG: &str = r#"
[[device]]
id = "sigen_inverter"
class = "guarded"

[[device]]
id = "hp_living_room"
class = "direct"
"#;

const IMAGE: &str = "eclipse-mosquitto:2.0.23";

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap()
}

fn run(command: &mut Command) -> String {
    let output = command.output().expect("running a command");
    assert!(
        output.status.success(),
        "{command:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

fn docker(args: &[&str]) -> String {
    run(Command::new("docker").args(args))
}

/// A broker set up like the Pi's, removed when dropped.
struct Broker {
    container: String,
    data_dir: String,
    scratch: PathBuf,
    port: u16,
}

impl Broker {
    fn start() -> Self {
        let nonce = format!(
            "{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let scratch = std::env::temp_dir().join(format!("home-hub-acl-{nonce}"));
        fs::create_dir_all(&scratch).unwrap();

        // The router's config, and the acl_file generated from it.
        let config_path = scratch.join("router.toml");
        fs::write(&config_path, CONFIG).unwrap();
        let acl_path = scratch.join("acl_file");
        fs::write(
            &acl_path,
            acl_gen::generate(&Config::parse(CONFIG).unwrap()),
        )
        .unwrap();

        // The certificates, made by the real script.
        let make_certs = |args: &[&str]| {
            run(Command::new(root().join("deploy/scripts/make-certs"))
                .args(args)
                .current_dir(&scratch)
                .env("ACL_GEN", env!("CARGO_BIN_EXE_acl-gen"))
                .env("OP", "/nonexistent/op"));
        };
        make_certs(&["ca", "ca"]);
        // A certificate that was issued, then revoked.
        make_certs(&["client", "ca", "revoked", "sigen_inverter", "router.toml"]);
        make_certs(&["revoke", "ca", "revoked/sigen_inverter.pem"]);
        // What the Pi gets, then a certificate for every other login.
        make_certs(&["hub", "ca", "tls", "router.toml", "--ip", "127.0.0.1"]);
        for login in ["admin", "sigen_inverter", "hp_living_room"] {
            make_certs(&["client", "ca", "tls", login, "router.toml"]);
        }
        // A CA nobody trusts, and a certificate from it with a real login.
        make_certs(&["ca", "other-ca"]);
        make_certs(&[
            "client",
            "other-ca",
            "other",
            "sigen_inverter",
            "router.toml",
        ]);

        // The data folder, on the machine Docker runs on, set up by the real
        // script.
        let data_dir = format!("/tmp/home-hub-acl-{nonce}");
        run(Command::new(root().join("deploy/scripts/prepare-data-dir"))
            .arg(&data_dir)
            .arg(scratch.join("tls"))
            .arg(&acl_path));

        // The Pi's mosquitto.conf is copied in, so this works whether or not
        // Docker can see the repo's folder.
        let container = docker(&[
            "create",
            "--publish",
            "127.0.0.1::8883",
            "--volume",
            &format!("{data_dir}/mosquitto/acl_file:/mosquitto/config/acl_file:ro"),
            "--volume",
            &format!("{data_dir}/tls/mosquitto:/mosquitto/certs:ro"),
            IMAGE,
        ]);
        let conf = root().join("deploy/mosquitto/mosquitto.conf");
        docker(&[
            "cp",
            conf.to_str().unwrap(),
            &format!("{container}:/mosquitto/config/mosquitto.conf"),
        ]);
        docker(&["start", &container]);
        let mapping = docker(&["port", &container, "8883/tcp"]);
        let port = mapping
            .lines()
            .next()
            .and_then(|line| line.rsplit(':').next())
            .and_then(|port| port.parse().ok())
            .unwrap_or_else(|| panic!("can't read the port from {mapping:?}"));

        Self {
            container,
            data_dir,
            scratch,
            port,
        }
    }

    /// The CA, and a login's certificate and key, from `folder`.
    fn files(&self, folder: &str, login: &str) -> TlsFiles {
        TlsFiles {
            ca: self.scratch.join("tls/ca.pem"),
            cert: self.scratch.join(format!("{folder}/{login}.pem")),
            key: self.scratch.join(format!("{folder}/{login}.key")),
        }
    }

    /// A login's own transport: the hub's CA and its certificate.
    fn login(&self, login: &str) -> Transport {
        self.files("tls", login).transport().unwrap()
    }

    fn warnings(&self) -> Vec<String> {
        let output = Command::new("docker")
            .args(["logs", &self.container])
            .output()
            .unwrap();
        let logs = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        logs.lines()
            .filter(|line| line.to_lowercase().contains("warning"))
            .map(str::to_owned)
            .collect()
    }
}

impl Drop for Broker {
    fn drop(&mut self) {
        let _ = Command::new("docker")
            .args(["rm", "--force", "--volumes", &self.container])
            .output();
        let _ = Command::new("docker")
            .args([
                "run",
                "--rm",
                "--network",
                "none",
                "--volume",
                "/tmp:/parent",
                IMAGE,
                "rm",
                "-rf",
                &format!("/parent/{}", self.data_dir.trim_start_matches("/tmp/")),
            ])
            .output();
        let _ = fs::remove_dir_all(&self.scratch);
    }
}

/// A logged-in client that records every message it receives.
struct Client {
    client: AsyncClient,
    received: Arc<Mutex<BTreeSet<String>>>,
}

impl Client {
    /// Connects to the broker on 127.0.0.1 through `transport`, and
    /// subscribes to everything. What arrives is then down to the broker's
    /// access rules. Gives up at the first error.
    async fn connect(port: u16, name: &str, transport: Transport) -> Result<Self, String> {
        let mut options = MqttOptions::new(format!("test-{name}"), "127.0.0.1", port);
        options
            .set_transport(transport)
            .set_keep_alive(Duration::from_secs(5));
        let (client, mut eventloop) = AsyncClient::new(options, 100);
        client.subscribe("#", QoS::AtLeastOnce).await.unwrap();

        let received = Arc::new(Mutex::new(BTreeSet::new()));
        let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
        let seen = Arc::clone(&received);
        tokio::spawn(async move {
            let mut ready_tx = Some(ready_tx);
            loop {
                match eventloop.poll().await {
                    Ok(Event::Incoming(Packet::SubAck(_))) => {
                        if let Some(tx) = ready_tx.take() {
                            let _ = tx.send(Ok(()));
                        }
                    }
                    Ok(Event::Incoming(Packet::Publish(publish))) => {
                        seen.lock().unwrap().insert(format!(
                            "{} {}",
                            publish.topic,
                            String::from_utf8_lossy(&publish.payload)
                        ));
                    }
                    Ok(_) => {}
                    Err(error) => {
                        if let Some(tx) = ready_tx.take() {
                            let _ = tx.send(Err(match error {
                                ConnectionError::ConnectionRefused(code) => format!("{code:?}"),
                                other => other.to_string(),
                            }));
                            break;
                        }
                        tokio::time::sleep(Duration::from_millis(100)).await;
                    }
                }
            }
        });
        match tokio::time::timeout(Duration::from_secs(15), ready_rx).await {
            Ok(Ok(Ok(()))) => Ok(Self { client, received }),
            Ok(Ok(Err(refused))) => Err(refused),
            _ => Err("timed out".to_owned()),
        }
    }

    async fn publish(&self, topic: &str, payload: &str) {
        self.client
            .publish(topic, QoS::AtLeastOnce, false, payload)
            .await
            .unwrap();
    }

    fn received(&self) -> BTreeSet<String> {
        self.received.lock().unwrap().clone()
    }
}

/// What each login tries to publish, and whether the table allows it.
const WRITES: &[(&str, &str, bool)] = &[
    // A device: only under telemetry/<its own id>/.
    ("sigen_inverter", "telemetry/sigen_inverter/state", true),
    (
        "sigen_inverter",
        "telemetry/sigen_inverter/availability",
        true,
    ),
    ("sigen_inverter", "telemetry/hp_living_room/state", false),
    ("sigen_inverter", "telemetry/hub/state", false),
    ("sigen_inverter", "ha/sigen_inverter/state", false),
    ("sigen_inverter", "ha/sigen_inverter/set", false),
    (
        "sigen_inverter",
        "homeassistant/sensor/sigen_inverter/x/config",
        false,
    ),
    ("sigen_inverter", "cmd/sigen_inverter/ota", false),
    ("sigen_inverter", "cmd/hp_living_room/set_mode", false),
    ("hp_living_room", "telemetry/hp_living_room/state", true),
    ("hp_living_room", "telemetry/sigen_inverter/state", false),
    // The router: ha/#, homeassistant/#, telemetry/hub/#, and the cmd/ topic
    // of guarded devices only.
    ("router", "ha/sigen_inverter/state", true),
    ("router", "ha/sigen_inverter/availability", true),
    (
        "router",
        "homeassistant/sensor/sigen_inverter/x/config",
        true,
    ),
    ("router", "telemetry/hub/state", true),
    ("router", "telemetry/hub/availability", true),
    ("router", "cmd/sigen_inverter/ota", true),
    ("router", "cmd/hp_living_room/set_mode", false),
    ("router", "telemetry/sigen_inverter/state", false),
    // Home Assistant: the set topic of guarded devices, and the cmd/ topic
    // of direct ones.
    ("homeassistant", "ha/sigen_inverter/set", true),
    ("homeassistant", "cmd/hp_living_room/set_mode", true),
    ("homeassistant", "cmd/sigen_inverter/ota", false),
    ("homeassistant", "ha/hp_living_room/set", false),
    ("homeassistant", "ha/sigen_inverter/state", false),
    (
        "homeassistant",
        "homeassistant/sensor/sigen_inverter/x/config",
        false,
    ),
    ("homeassistant", "telemetry/sigen_inverter/state", false),
    ("homeassistant", "telemetry/hub/state", false),
    // Admin: anything.
    ("admin", "telemetry/sigen_inverter/state", true),
    ("admin", "cmd/sigen_inverter/ota", true),
    ("admin", "anything/at/all", true),
];

/// Topics `admin` publishes to, and which logins the table lets read each.
const READS: &[(&str, &[&str])] = &[
    ("telemetry/sigen_inverter/state", &["router"]),
    ("telemetry/hp_living_room/availability", &["router"]),
    ("telemetry/hub/state", &["router"]),
    ("ha/sigen_inverter/state", &["homeassistant"]),
    ("ha/sigen_inverter/availability", &["homeassistant"]),
    ("ha/sigen_inverter/set", &["router", "homeassistant"]),
    (
        "homeassistant/sensor/sigen_inverter/x/config",
        &["router", "homeassistant"],
    ),
    ("cmd/sigen_inverter/ota", &["router", "sigen_inverter"]),
    ("cmd/hp_living_room/set_mode", &["router", "hp_living_room"]),
    ("somewhere/else", &[]),
];

const LOGINS: [&str; 5] = [
    "router",
    "homeassistant",
    "admin",
    "sigen_inverter",
    "hp_living_room",
];

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Docker: run with `make test-acl`"]
async fn the_generated_acl_enforces_the_access_table() {
    let broker = Broker::start();

    // Connect every login with its own certificate, retrying while the
    // broker starts.
    let mut clients = Vec::new();
    for login in LOGINS {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        let client = loop {
            match Client::connect(broker.port, login, broker.login(login)).await {
                Ok(client) => break client,
                Err(error) if tokio::time::Instant::now() > deadline => {
                    panic!("{login} couldn't log in: {error}")
                }
                Err(_) => tokio::time::sleep(Duration::from_millis(300)).await,
            }
        };
        clients.push((login, client));
    }
    let client = |login: &str| &clients.iter().find(|(l, _)| *l == login).unwrap().1;

    // Who can't get in at all.
    install_crypto_provider();
    let ca = fs::read(broker.scratch.join("tls/ca.pem")).unwrap();
    let refusals = [
        (
            "a client with no certificate",
            Transport::Tls(TlsConfiguration::Simple {
                ca: ca.clone(),
                alpn: None,
                client_auth: None,
            }),
        ),
        (
            "a certificate from another CA, for a real login",
            broker.files("other", "sigen_inverter").transport().unwrap(),
        ),
        (
            "a revoked certificate",
            broker
                .files("revoked", "sigen_inverter")
                .transport()
                .unwrap(),
        ),
        ("plain MQTT on the TLS port", Transport::Tcp),
        (
            "a client that doesn't trust the broker's CA",
            TlsFiles {
                ca: broker.scratch.join("other-ca/ca.pem"),
                ..broker.files("tls", "sigen_inverter")
            }
            .transport()
            .unwrap(),
        ),
    ];
    for (what, transport) in refusals {
        let outcome = Client::connect(broker.port, "refused", transport).await;
        assert!(outcome.is_err(), "{what} was let in");
    }

    // Writes: each login publishes, and admin (who reads everything) says
    // what got through.
    for (login, topic, _) in WRITES {
        client(login)
            .publish(topic, &format!("write-by-{login}"))
            .await;
    }
    // Reads: admin publishes, and each login says what it received.
    for (topic, _) in READS {
        client("admin").publish(topic, "read-test").await;
    }
    tokio::time::sleep(Duration::from_secs(2)).await;

    let seen_by_admin = client("admin").received();
    let mut wrong = Vec::new();
    for (login, topic, allowed) in WRITES {
        let got_through = seen_by_admin.contains(&format!("{topic} write-by-{login}"));
        if got_through != *allowed {
            wrong.push(format!(
                "{login} publishing to {topic}: expected {}, but it was {}",
                if *allowed { "allowed" } else { "denied" },
                if got_through { "allowed" } else { "denied" },
            ));
        }
    }
    for (topic, readers) in READS {
        for login in LOGINS {
            let expected = login == "admin" || readers.contains(&login);
            let received = client(login)
                .received()
                .contains(&format!("{topic} read-test"));
            if received != expected {
                wrong.push(format!(
                    "{login} reading {topic}: expected {}, but it {}",
                    if expected { "to receive it" } else { "not to" },
                    if received { "did" } else { "didn't" },
                ));
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "the broker and the access table disagree:\n{}",
        wrong.join("\n")
    );

    // A device sees nothing but its own commands, whatever else was sent.
    for device in ["sigen_inverter", "hp_living_room"] {
        for message in client(device).received() {
            assert!(
                message.starts_with(&format!("cmd/{device}/")),
                "{device} received {message}"
            );
        }
    }

    // Set up this way, Mosquitto has no complaints about its files.
    assert_eq!(broker.warnings(), Vec::<String>::new());
}
