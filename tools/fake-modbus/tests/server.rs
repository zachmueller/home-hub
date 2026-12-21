//! The fake over real sockets on loopback, read with `sigen-core`'s own
//! Modbus client.

use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::Path;
use std::time::{Duration, Instant};

use fake_modbus::{Config, Control, Replay, Server, Source, fake_identity};
use sigen_archive::Archive;
use sigen_core::fields::{Value, by_sensor_id};
use sigen_core::modbus::{Client, Endpoint, FunctionCode, ReadError, ReadRequest, Transport};
use sigen_core::plan::{BLOCKS, UnitIds, block};
use sigen_core::rediscover::{identity_request, serial_of};
use sigen_core::testing::RegisterImage;

/// A blocking TCP transport, as `sigen-sim` has.
#[derive(Default)]
struct Tcp(Option<TcpStream>);

impl Transport for Tcp {
    fn connect(&mut self, endpoint: &Endpoint, timeout_ms: u32) -> io::Result<()> {
        let addr: SocketAddr = format!("{}:{}", endpoint.host, endpoint.port)
            .parse()
            .unwrap();
        assert!(addr.ip().is_loopback());
        let timeout = Duration::from_millis(u64::from(timeout_ms));
        let stream = TcpStream::connect_timeout(&addr, timeout)?;
        stream.set_read_timeout(Some(timeout))?;
        stream.set_write_timeout(Some(timeout))?;
        self.0 = Some(stream);
        Ok(())
    }
    fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.0
            .as_mut()
            .ok_or(io::ErrorKind::NotConnected)?
            .write_all(bytes)
    }
    fn read_exact(&mut self, buf: &mut [u8]) -> io::Result<()> {
        self.0
            .as_mut()
            .ok_or(io::ErrorKind::NotConnected)?
            .read_exact(buf)
    }
    fn close(&mut self) {
        self.0 = None;
    }
}

fn start(source: Source) -> (Endpoint, Control) {
    let config = Config {
        source,
        identity: fake_identity().block_bytes().unwrap(),
        units: UnitIds::default(),
    };
    let server = Server::bind("127.0.0.1:0".parse().unwrap(), config).unwrap();
    let endpoint = Endpoint {
        host: "127.0.0.1".to_owned(),
        port: server.local_addr().port(),
    };
    (endpoint, server.spawn())
}

fn request(index: usize) -> ReadRequest {
    let b = BLOCKS[index];
    ReadRequest {
        unit: UnitIds::default().get(b.unit),
        function: b.function,
        address: b.address,
        count: b.count,
    }
}

fn connect(endpoint: &Endpoint, timeout_ms: u32) -> (Client, Tcp) {
    let mut client = Client::new(endpoint.clone(), timeout_ms);
    let mut tcp = Tcp::default();
    client.connect(&mut tcp, 0).unwrap();
    (client, tcp)
}

fn number(sensor_id: &str, bytes: &[u8]) -> Option<f64> {
    match by_sensor_id(sensor_id).unwrap().value(bytes) {
        Some(Value::Number(n)) => Some(n),
        _ => None,
    }
}

#[test]
fn a_fixed_image_answers_every_planned_block() {
    let mut image = RegisterImage::address_pattern();
    image.set("pv_power_w", 3412.0).set("battery_soc_pct", 78.5);
    let (endpoint, control) = start(Source::Fixed(image.clone()));
    let (mut client, mut tcp) = connect(&endpoint, 1000);
    for (index, _) in BLOCKS.iter().enumerate() {
        let bytes = client.read(&mut tcp, &request(index)).unwrap();
        if index == block::IDENTITY {
            assert_eq!(serial_of(&bytes).as_deref(), Some("TEST0000000001"));
        } else {
            assert_eq!(bytes, image.block(index), "{}", BLOCKS[index].name);
        }
    }
    let live = client.read(&mut tcp, &request(block::PLANT_LIVE)).unwrap();
    assert_eq!(number("pv_power_w", &live), Some(3412.0));
    assert_eq!(number("battery_soc_pct", &live), Some(78.5));
    assert_eq!(control.connections(), 1);
    assert_eq!(control.answered(), BLOCKS.len() as u64 + 1);
}

#[test]
fn a_misaligned_span_gets_exception_2() {
    let (endpoint, _) = start(Source::Fixed(RegisterImage::new()));
    let (mut client, mut tcp) = connect(&endpoint, 1000);
    let mut misaligned = request(block::PLANT_LIVE);
    misaligned.count -= 1;
    let mut wrong_unit = request(block::PLANT_LIVE);
    wrong_unit.unit = 1;
    let mut wrong_function = request(block::PLANT_LIVE);
    wrong_function.function = FunctionCode::ReadHoldingRegisters;
    for bad in [misaligned, wrong_unit, wrong_function] {
        assert!(matches!(
            client.read(&mut tcp, &bad),
            Err(ReadError::Exception(2))
        ));
    }
    // An exception leaves the connection usable, as on the device.
    assert!(client.read(&mut tcp, &request(block::PLANT_LIVE)).is_ok());
}

#[test]
fn a_write_gets_exception_1() {
    // sigen-core can't build a write, so this is a hand-made frame:
    // write single register (function 6) 40000 = 1.
    let (endpoint, control) = start(Source::Fixed(RegisterImage::new()));
    let mut stream = TcpStream::connect((endpoint.host.as_str(), endpoint.port)).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    stream
        .write_all(&[0, 7, 0, 0, 0, 6, 247, 6, 0x9C, 0x40, 0, 1])
        .unwrap();
    let mut answer = [0; 9];
    stream.read_exact(&mut answer).unwrap();
    assert_eq!(answer, [0, 7, 0, 0, 0, 3, 247, 0x86, 1]);
    assert_eq!(control.answered(), 1);
}

#[test]
fn a_stalled_fake_answers_nothing_until_it_resumes() {
    let (endpoint, control) = start(Source::Fixed(RegisterImage::new()));
    control.stall();
    let (mut client, mut tcp) = connect(&endpoint, 300);
    let started = Instant::now();
    let error = client
        .read(&mut tcp, &request(block::PLANT_LIVE))
        .unwrap_err();
    assert!(matches!(error, ReadError::Io(_)), "{error}");
    assert!(started.elapsed() >= Duration::from_millis(250));
    // The client closed the connection after the timeout.
    assert!(!client.is_connected());
    control.resume();
    client.connect(&mut tcp, 0).unwrap();
    assert!(client.read(&mut tcp, &request(block::PLANT_LIVE)).is_ok());
}

#[test]
fn a_delay_slows_every_answer() {
    let (endpoint, control) = start(Source::Fixed(RegisterImage::new()));
    control.delay(200);
    let (mut client, mut tcp) = connect(&endpoint, 1000);
    let started = Instant::now();
    client.read(&mut tcp, &request(block::PLANT_LIVE)).unwrap();
    assert!(started.elapsed() >= Duration::from_millis(200));
    control.delay(0);
    let started = Instant::now();
    client.read(&mut tcp, &request(block::PLANT_LIVE)).unwrap();
    assert!(started.elapsed() < Duration::from_millis(150));
}

#[test]
fn all_ones_decodes_as_no_value() {
    let mut image = RegisterImage::new();
    image.set("battery_soc_pct", 50.0);
    let (endpoint, control) = start(Source::Fixed(image));
    control.all_ones(true);
    let (mut client, mut tcp) = connect(&endpoint, 1000);
    let live = client.read(&mut tcp, &request(block::PLANT_LIVE)).unwrap();
    assert!(live.iter().all(|&b| b == 0xFF));
    assert_eq!(number("battery_soc_pct", &live), None);
    control.all_ones(false);
    let live = client.read(&mut tcp, &request(block::PLANT_LIVE)).unwrap();
    assert_eq!(number("battery_soc_pct", &live), Some(50.0));
}

#[test]
fn dropping_closes_the_connection_and_a_new_one_works() {
    let (endpoint, control) = start(Source::Fixed(RegisterImage::new()));
    let (mut client, mut tcp) = connect(&endpoint, 1000);
    client.read(&mut tcp, &request(block::PLANT_LIVE)).unwrap();
    assert_eq!(control.drop_connections(), 1);
    assert!(client.read(&mut tcp, &request(block::PLANT_LIVE)).is_err());
    client.connect(&mut tcp, 0).unwrap();
    assert!(client.read(&mut tcp, &request(block::PLANT_LIVE)).is_ok());
    assert_eq!(control.connections(), 2);
}

#[test]
fn the_control_protocol_sets_the_faults() {
    let (_, control) = start(Source::Fixed(RegisterImage::new()));
    assert!(control.command("stall").contains("stalled=true"));
    assert!(control.command("delay 250").contains("delay_ms=250"));
    assert!(control.command("all-ones on").contains("all_ones=true"));
    assert!(control.command("resume").contains("stalled=false"));
    assert_eq!(control.command("drop"), "ok: dropped 0");
    assert!(control.command("delay soon").starts_with("error"));
    assert!(control.command("write 40000").starts_with("error"));
}

fn fixture_records(name: &str) -> Vec<sigen_archive::Record> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../sigen-archive/tests/fixtures")
        .join(name);
    let archive = Archive::open(&dir).unwrap();
    let file = &archive.files()[0];
    file.read_all(&archive.manifest_for(file).unwrap()).unwrap()
}

#[test]
fn a_replay_follows_the_archive_clock() {
    let records = fixture_records("sunny");
    let pv = |r: &sigen_archive::Record| number("pv_power_w", r.block(block::PLANT_LIVE).unwrap());
    // At 60x, a second of real time is a minute of archive time.
    let (endpoint, _) = start(Source::Replay(Replay::new(
        records.clone(),
        None,
        60.0,
        false,
    )));
    let replay = Replay::new(records.clone(), None, 60.0, false);
    let (mut client, mut tcp) = connect(&endpoint, 1000);
    let mut seen = Vec::new();
    for _ in 0..4 {
        let live = client.read(&mut tcp, &request(block::PLANT_LIVE)).unwrap();
        seen.push(number("pv_power_w", &live).unwrap());
        std::thread::sleep(Duration::from_millis(500));
    }
    // Every value served is one the archive holds, and they move on.
    let archived: Vec<f64> = records
        .iter()
        .filter(|r| r.block(block::PLANT_LIVE).is_some())
        .map(|r| pv(r).unwrap())
        .collect();
    for value in &seen {
        assert!(archived.contains(value), "{value} isn't in the archive");
    }
    assert!(seen.windows(2).any(|w| w[0] != w[1]), "{seen:?}");
    let (first, last) = replay.span_s();
    assert!(last - first > 300.0);
    // The identity is the fake one, not the archive's.
    let identity = client
        .read(&mut tcp, &identity_request(UnitIds::default()))
        .unwrap();
    assert_eq!(serial_of(&identity).as_deref(), Some("TEST0000000001"));
}

#[test]
fn a_replay_is_silent_where_the_device_was() {
    let records = fixture_records("outage");
    let first_empty = records.iter().find(|r| !r.has_data()).unwrap().host_time_s;
    let (endpoint, _) = start(Source::Replay(Replay::new(
        records,
        Some(first_empty + 1.0),
        1.0,
        false,
    )));
    let (mut client, mut tcp) = connect(&endpoint, 300);
    assert!(matches!(
        client.read(&mut tcp, &request(block::PLANT_LIVE)),
        Err(ReadError::Io(_))
    ));
}
