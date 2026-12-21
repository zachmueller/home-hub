//! In-process fakes for every trait in [`crate::io`], and a register image
//! to build what the inverter would answer. For tests, here and in the
//! tools.
//!
//! The fake network only accepts `127.0.0.1`, so a test can't reach a real
//! device by mistake.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::io;
use std::rc::Rc;

use telemetry_spec::OtaCommand;

use crate::engine::Board;
use crate::fields::{Field, by_sensor_id};
use crate::io::{Clock, Mqtt, OtaState, PublishError, Scanner, Store, System};
use crate::modbus::{Endpoint, Transport};
use crate::plan::{BLOCKS, UnitIds};
use crate::regmap::{Dtype, Register};

/// The bytes each block would read, all zeros to start with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RegisterImage {
    blocks: Vec<Vec<u8>>,
    refused: Vec<bool>,
}

impl Default for RegisterImage {
    fn default() -> Self {
        Self {
            blocks: BLOCKS.iter().map(|b| vec![0; b.len_bytes()]).collect(),
            refused: vec![false; BLOCKS.len()],
        }
    }
}

impl RegisterImage {
    /// All zeros, which decodes as zero for every number and no value for
    /// every text field.
    pub fn new() -> Self {
        Self::default()
    }

    /// Every register reads as its own address (the low 16 bits), as in
    /// the old logger's offline fake. A field read from the wrong offset
    /// then shows up as a wrong number, not a plausible one.
    pub fn address_pattern() -> Self {
        let mut image = Self::new();
        for (index, block) in BLOCKS.iter().enumerate() {
            let bytes = image.block_mut(index);
            let (registers, _) = bytes.as_chunks_mut::<2>();
            for (i, register) in registers.iter_mut().enumerate() {
                *register = (block.address + i as u16).to_be_bytes();
            }
        }
        image
    }

    /// The bytes block `index` reads.
    pub fn block(&self, index: usize) -> &[u8] {
        &self.blocks[index]
    }

    /// The bytes block `index` reads, to change.
    pub fn block_mut(&mut self, index: usize) -> &mut [u8] {
        &mut self.blocks[index]
    }

    /// The block a read of `count` registers at `address` from `unit`
    /// (with `function`) would be, if any. A fake answers anything else with
    /// exception 2, as the device does for a misaligned span.
    pub fn find_block(
        &self,
        units: UnitIds,
        unit: u8,
        function: u8,
        address: u16,
        count: u16,
    ) -> Option<&[u8]> {
        BLOCKS
            .iter()
            .position(|b| {
                units.get(b.unit) == unit
                    && b.function.code() == function
                    && b.address == address
                    && b.count == count
            })
            .filter(|&index| !self.refused[index])
            .map(|index| self.block(index))
    }

    /// Makes a fake answer the identity block with an exception.
    pub fn refuse_identity(&mut self) -> &mut Self {
        self.refused[crate::plan::block::IDENTITY] = true;
        self
    }

    fn field(sensor_id: &str) -> &'static Field {
        by_sensor_id(sensor_id).unwrap_or_else(|| panic!("no field {sensor_id}"))
    }

    fn bytes_mut(&mut self, register: &Register) -> &mut [u8] {
        let start = usize::from(register.offset);
        &mut self.blocks[register.block][start..start + usize::from(register.count) * 2]
    }

    /// Sets a field to `value`, in published units (so W, not kW).
    pub fn set(&mut self, sensor_id: &str, value: f64) -> &mut Self {
        let field = Self::field(sensor_id);
        let register = field.register();
        let raw = (value * f64::from(register.gain) / field.factor).round() as i128;
        self.set_raw(sensor_id, raw)
    }

    /// Sets a field's raw register value, before the gain.
    pub fn set_raw(&mut self, sensor_id: &str, raw: i128) -> &mut Self {
        let register = Self::field(sensor_id).register();
        let bytes = self.bytes_mut(register);
        let width = bytes.len();
        let be = (raw as u128).to_be_bytes();
        match register.dtype {
            Dtype::Text => panic!("{sensor_id} is text"),
            _ => bytes.copy_from_slice(&be[16 - width..]),
        }
        self
    }

    /// Sets a field to the "no value" marker (all ones).
    pub fn set_no_value(&mut self, sensor_id: &str) -> &mut Self {
        let register = Self::field(sensor_id).register();
        assert!(
            !matches!(register.dtype, Dtype::S16 | Dtype::S32),
            "a signed all-ones is -1, a reading"
        );
        self.bytes_mut(register).fill(0xFF);
        self
    }

    /// Sets a text field, NUL-padded.
    pub fn set_text(&mut self, sensor_id: &str, text: &str) -> &mut Self {
        let register = Self::field(sensor_id).register();
        assert_eq!(register.dtype, Dtype::Text, "{sensor_id} isn't text");
        let bytes = self.bytes_mut(register);
        assert!(text.len() <= bytes.len(), "{text:?} is too long");
        bytes.fill(0);
        bytes[..text.len()].copy_from_slice(text.as_bytes());
        self
    }
}

/// 2026-12-19T01:40:00.000Z: the wall time a synced [`FakeClock`] reads at
/// monotonic 0. On a minute boundary.
pub const FAKE_EPOCH_MS: i64 = 1_797_644_400_000;

/// A fake inverter's address: loopback, on port `15000 + n`.
pub fn fake_endpoint(n: u16) -> Endpoint {
    Endpoint {
        host: "127.0.0.1".to_owned(),
        port: 15000 + n,
    }
}

/// A clock that only moves when told to. Clones share the same time.
#[derive(Clone, Debug)]
pub struct FakeClock {
    now_ms: Rc<Cell<u64>>,
    synced: Rc<Cell<bool>>,
}

impl FakeClock {
    /// At monotonic 0, with SNTP not yet synced.
    pub fn unsynced() -> Self {
        Self {
            now_ms: Rc::new(Cell::new(0)),
            synced: Rc::new(Cell::new(false)),
        }
    }

    /// At monotonic 0, synced: the wall time is [`FAKE_EPOCH_MS`] plus the
    /// monotonic time.
    pub fn synced() -> Self {
        let clock = Self::unsynced();
        clock.sync();
        clock
    }

    /// The first SNTP sync.
    pub fn sync(&self) {
        self.synced.set(true);
    }

    /// Sets the monotonic time. It can't go backwards.
    pub fn set(&self, ms: u64) {
        assert!(
            ms >= self.now_ms.get(),
            "the monotonic clock went backwards"
        );
        self.now_ms.set(ms);
    }

    /// Moves it on by `ms`.
    pub fn advance(&self, ms: u64) {
        self.now_ms.set(self.now_ms.get() + ms);
    }
}

impl Clock for FakeClock {
    fn monotonic_ms(&self) -> u64 {
        self.now_ms.get()
    }

    fn wall_ms(&self) -> Option<i64> {
        self.synced
            .get()
            .then(|| FAKE_EPOCH_MS + self.now_ms.get() as i64)
    }
}

/// How a fake inverter behaves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Health {
    Up,
    /// Refuses connections, and breaks the open one.
    Down,
    /// Accepts nothing and answers nothing: every connect and read waits
    /// out its timeout.
    Stalled,
}

/// A fake inverter: a register image, a read latency and a state.
#[derive(Clone, Debug)]
pub struct FakeDevice {
    /// What it answers.
    pub image: RegisterImage,
    latency_ms: u64,
    first_read_ms: Option<u64>,
    health: Health,
    drop_next: bool,
}

impl FakeDevice {
    /// Up, answering instantly.
    pub fn new(image: RegisterImage) -> Self {
        Self {
            image,
            latency_ms: 0,
            first_read_ms: None,
            health: Health::Up,
            drop_next: false,
        }
    }

    /// Each read takes `ms`.
    pub fn latency(mut self, ms: u64) -> Self {
        self.latency_ms = ms;
        self
    }

    /// The first read on each connection takes `ms` instead.
    pub fn first_read_ms(mut self, ms: u64) -> Self {
        self.first_read_ms = Some(ms);
        self
    }
}

/// A request a fake inverter received.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    /// Where it went.
    pub endpoint: Endpoint,
    /// The unit ID.
    pub unit: u8,
    /// The function code.
    pub function: u8,
    /// The first register.
    pub address: u16,
    /// How many registers.
    pub count: u16,
    /// The monotonic time it arrived.
    pub at_ms: u64,
}

#[derive(Debug)]
struct Network {
    clock: FakeClock,
    units: UnitIds,
    devices: HashMap<Endpoint, FakeDevice>,
    open: Option<(Endpoint, u32, bool)>,
    pending: VecDeque<u8>,
    connects: Vec<(Endpoint, u64)>,
    requests: Vec<Request>,
}

/// A network of fake inverters, and a [`Transport`] onto it. Clones share
/// the same network.
#[derive(Clone, Debug)]
pub struct FakeNetwork(Rc<RefCell<Network>>);

impl FakeNetwork {
    /// No devices, with the default unit IDs. Reads move `clock` on by the
    /// device's latency, and timeouts by the timeout.
    pub fn new(clock: &FakeClock) -> Self {
        Self(Rc::new(RefCell::new(Network {
            clock: clock.clone(),
            units: UnitIds::default(),
            devices: HashMap::new(),
            open: None,
            pending: VecDeque::new(),
            connects: Vec::new(),
            requests: Vec::new(),
        })))
    }

    /// Adds (or replaces) a device. Its host must be `127.0.0.1`.
    pub fn add(&mut self, endpoint: Endpoint, device: FakeDevice) {
        assert_eq!(endpoint.host, "127.0.0.1", "fakes are on loopback only");
        self.0.borrow_mut().devices.insert(endpoint, device);
    }

    /// The device at [`fake_endpoint`]`(n)`, to change how it behaves.
    pub fn device(&self, n: u16) -> DeviceHandle {
        DeviceHandle {
            net: self.clone(),
            endpoint: fake_endpoint(n),
        }
    }

    /// Every connect attempt, with its monotonic time.
    pub fn connect_attempts(&self) -> Vec<(Endpoint, u64)> {
        self.0.borrow().connects.clone()
    }

    /// Every request received.
    pub fn requests(&self) -> Vec<Request> {
        self.0.borrow().requests.clone()
    }

    /// Whether a connection is open.
    pub fn is_open(&self) -> bool {
        self.0.borrow().open.is_some()
    }
}

/// One device on a [`FakeNetwork`].
pub struct DeviceHandle {
    net: FakeNetwork,
    endpoint: Endpoint,
}

impl DeviceHandle {
    fn with<R>(&self, f: impl FnOnce(&mut FakeDevice) -> R) -> R {
        let mut net = self.net.0.borrow_mut();
        f(net.devices.get_mut(&self.endpoint).expect("no such device"))
    }

    /// Refuses connections, and breaks the open one.
    pub fn go_down(&self) {
        self.with(|d| d.health = Health::Down);
    }

    /// Stops answering anything: connects and reads time out.
    pub fn stall(&self) {
        self.with(|d| d.health = Health::Stalled);
    }

    /// Back to normal.
    pub fn come_up(&self) {
        self.with(|d| d.health = Health::Up);
    }

    /// Drops the open connection at the next request, as a device that
    /// closed it would.
    pub fn drop_connection(&self) {
        self.with(|d| d.drop_next = true);
    }

    /// Changes its register image.
    pub fn update(&self, f: impl FnOnce(&mut RegisterImage)) {
        self.with(|d| f(&mut d.image));
    }
}

impl Transport for FakeNetwork {
    fn connect(&mut self, endpoint: &Endpoint, timeout_ms: u32) -> io::Result<()> {
        assert_eq!(
            endpoint.host, "127.0.0.1",
            "tests must never leave loopback"
        );
        let mut net = self.0.borrow_mut();
        net.open = None;
        net.pending.clear();
        let now = net.clock.monotonic_ms();
        net.connects.push((endpoint.clone(), now));
        match net.devices.get(endpoint).map(|d| d.health) {
            Some(Health::Up) => {
                net.open = Some((endpoint.clone(), timeout_ms, true));
                Ok(())
            }
            Some(Health::Stalled) => {
                net.clock.advance(u64::from(timeout_ms));
                Err(io::Error::from(io::ErrorKind::TimedOut))
            }
            Some(Health::Down) | None => Err(io::Error::from(io::ErrorKind::ConnectionRefused)),
        }
    }

    fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
        let mut guard = self.0.borrow_mut();
        let net = &mut *guard;
        let Some((endpoint, _, first)) = net.open.clone() else {
            return Err(io::Error::from(io::ErrorKind::NotConnected));
        };
        let device = net.devices.get_mut(&endpoint).unwrap();
        if device.drop_next || device.health == Health::Down {
            device.drop_next = false;
            net.open = None;
            return Err(io::Error::from(io::ErrorKind::ConnectionReset));
        }
        assert_eq!(bytes.len(), 12, "only read requests are sent");
        let tid = [bytes[0], bytes[1]];
        let unit = bytes[6];
        let function = bytes[7];
        let address = u16::from_be_bytes([bytes[8], bytes[9]]);
        let count = u16::from_be_bytes([bytes[10], bytes[11]]);
        net.requests.push(Request {
            endpoint: endpoint.clone(),
            unit,
            function,
            address,
            count,
            at_ms: net.clock.monotonic_ms(),
        });
        if device.health == Health::Stalled {
            return Ok(());
        }
        let pdu = match device
            .image
            .find_block(net.units, unit, function, address, count)
        {
            Some(data) => {
                let mut pdu = vec![function, data.len() as u8];
                pdu.extend_from_slice(data);
                pdu
            }
            // What the device answers for a misaligned span.
            None => vec![function | 0x80, 2],
        };
        let latency = if first {
            device.first_read_ms.unwrap_or(device.latency_ms)
        } else {
            device.latency_ms
        };
        net.clock.advance(latency);
        if let Some(open) = net.open.as_mut() {
            open.2 = false;
        }
        net.pending.extend(tid);
        net.pending.extend([0, 0]);
        net.pending.extend((pdu.len() as u16 + 1).to_be_bytes());
        net.pending.push_back(unit);
        net.pending.extend(pdu);
        Ok(())
    }

    fn read_exact(&mut self, buf: &mut [u8]) -> io::Result<()> {
        let mut net = self.0.borrow_mut();
        let Some((_, timeout_ms, _)) = net.open else {
            return Err(io::Error::from(io::ErrorKind::NotConnected));
        };
        if net.pending.len() < buf.len() {
            net.clock.advance(u64::from(timeout_ms));
            return Err(io::Error::from(io::ErrorKind::TimedOut));
        }
        for b in buf {
            *b = net.pending.pop_front().unwrap();
        }
        Ok(())
    }

    fn close(&mut self) {
        let mut net = self.0.borrow_mut();
        net.open = None;
        net.pending.clear();
    }
}

/// A scanner that finds a fixed list. Clones share it.
#[derive(Clone, Debug)]
pub struct FakeScanner {
    found: Rc<RefCell<Vec<Endpoint>>>,
    scans: Rc<Cell<usize>>,
}

impl FakeScanner {
    /// Finds `found` every time.
    pub fn new(found: Vec<Endpoint>) -> Self {
        for endpoint in &found {
            assert_eq!(endpoint.host, "127.0.0.1", "fakes are on loopback only");
        }
        Self {
            found: Rc::new(RefCell::new(found)),
            scans: Rc::new(Cell::new(0)),
        }
    }

    /// Finds `found` from now on.
    pub fn set(&self, found: Vec<Endpoint>) {
        for endpoint in &found {
            assert_eq!(endpoint.host, "127.0.0.1", "fakes are on loopback only");
        }
        *self.found.borrow_mut() = found;
    }

    /// How many sweeps it's done.
    pub fn scans(&self) -> usize {
        self.scans.get()
    }
}

impl Scanner for FakeScanner {
    fn scan(&mut self, _port: u16) -> Vec<Endpoint> {
        self.scans.set(self.scans.get() + 1);
        self.found.borrow().clone()
    }
}

/// A store in memory. Clones share it.
#[derive(Clone, Debug, Default)]
pub struct FakeStore {
    serial: Rc<RefCell<Option<String>>>,
}

impl FakeStore {
    /// With `serial` already saved.
    pub fn with_serial(serial: &str) -> Self {
        let store = Self::default();
        *store.serial.borrow_mut() = Some(serial.to_owned());
        store
    }
}

impl Store for FakeStore {
    fn saved_serial(&self) -> Option<String> {
        self.serial.borrow().clone()
    }

    fn save_serial(&mut self, serial: &str) -> Result<(), String> {
        *self.serial.borrow_mut() = Some(serial.to_owned());
        Ok(())
    }
}

/// One message a [`FakeMqtt`] was given.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Published {
    /// Its topic.
    pub topic: String,
    /// Its payload, as text.
    pub payload: String,
    /// Whether it was retained.
    pub retain: bool,
}

/// An MQTT client that records what it publishes, and fails while
/// disconnected. Clones share it.
#[derive(Clone, Debug, Default)]
pub struct FakeMqtt {
    connected: Rc<Cell<bool>>,
    published: Rc<RefCell<Vec<Published>>>,
}

impl FakeMqtt {
    /// Sets whether it's connected. The engine still needs telling.
    pub fn set_connected(&self, connected: bool) {
        self.connected.set(connected);
    }

    /// Takes everything published so far.
    pub fn take(&self) -> Vec<Published> {
        std::mem::take(&mut self.published.borrow_mut())
    }
}

impl Mqtt for FakeMqtt {
    fn publish(&mut self, topic: &str, payload: &[u8], retain: bool) -> Result<(), PublishError> {
        if !self.connected.get() {
            return Err(PublishError("not connected".to_owned()));
        }
        self.published.borrow_mut().push(Published {
            topic: topic.to_owned(),
            payload: String::from_utf8(payload.to_vec()).unwrap(),
            retain,
        });
        Ok(())
    }
}

/// The board's state. Clones share it.
#[derive(Clone, Debug)]
pub struct FakeSystem {
    ota_state: Rc<Cell<OtaState>>,
    started: Rc<RefCell<Vec<OtaCommand>>>,
}

impl Default for FakeSystem {
    fn default() -> Self {
        Self {
            ota_state: Rc::new(Cell::new(OtaState::Ok)),
            started: Rc::default(),
        }
    }
}

impl FakeSystem {
    /// Sets the OTA state it reports.
    pub fn set_ota_state(&self, state: OtaState) {
        self.ota_state.set(state);
    }

    /// The OTA updates it was asked to start.
    pub fn ota_started(&self) -> Vec<OtaCommand> {
        self.started.borrow().clone()
    }
}

impl System for FakeSystem {
    fn free_heap_bytes(&self) -> u64 {
        200_000
    }

    fn reset_reason(&self) -> String {
        "power_on".to_owned()
    }

    fn ota_state(&self) -> OtaState {
        self.ota_state.get()
    }

    fn start_ota(&mut self, command: &OtaCommand) -> Result<(), String> {
        self.started.borrow_mut().push(command.clone());
        Ok(())
    }
}

/// A [`Board`] made of the fakes in this module, with a `Vec` for the ring
/// buffer.
pub struct FakeBoard;

impl Board for FakeBoard {
    type Clock = FakeClock;
    type Transport = FakeNetwork;
    type Scanner = FakeScanner;
    type Mqtt = FakeMqtt;
    type Store = FakeStore;
    type System = FakeSystem;
    type Buffer = Vec<u8>;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fields::Value;
    use crate::plan::block;

    fn value(image: &RegisterImage, sensor_id: &str) -> Option<Value> {
        let field = by_sensor_id(sensor_id).unwrap();
        field.value(image.block(field.register().block))
    }

    #[test]
    fn values_set_in_published_units_decode_back() {
        let mut image = RegisterImage::new();
        image
            .set("pv_power_w", 3412.0)
            .set("grid_power_w", -220.0)
            .set("battery_soc_pct", 78.5)
            .set("pv_energy_total_wh", 12_345_670.0)
            .set("power_factor", -0.998)
            .set_text("serial_number", "TEST0000000001");
        assert_eq!(value(&image, "pv_power_w"), Some(Value::Number(3412.0)));
        assert_eq!(value(&image, "grid_power_w"), Some(Value::Number(-220.0)));
        assert_eq!(value(&image, "battery_soc_pct"), Some(Value::Number(78.5)));
        assert_eq!(
            value(&image, "pv_energy_total_wh"),
            Some(Value::Number(12_345_670.0))
        );
        assert_eq!(value(&image, "power_factor"), Some(Value::Number(-0.998)));
        assert_eq!(
            value(&image, "serial_number"),
            Some(Value::Text("TEST0000000001".to_owned()))
        );
        image.set_no_value("battery_soc_pct");
        assert_eq!(value(&image, "battery_soc_pct"), None);
    }

    #[test]
    fn the_address_pattern_reads_each_register_as_its_address() {
        let image = RegisterImage::address_pattern();
        let soc = by_sensor_id("battery_soc_pct").unwrap();
        // plant_ess_soc is register 30014, gain 10.
        assert_eq!(
            value(&image, "battery_soc_pct"),
            Some(Value::Number(3001.4))
        );
        assert_eq!(soc.register().address, 30014);
        let config = image.block(block::PLANT_CONFIG);
        assert_eq!(&config[..2], &40029u16.to_be_bytes());
    }

    #[test]
    fn only_the_planned_spans_are_found() {
        let image = RegisterImage::new();
        let units = UnitIds::default();
        assert_eq!(
            image.find_block(units, 247, 4, 30000, 124).unwrap().len(),
            248
        );
        assert!(image.find_block(units, 247, 4, 30000, 123).is_none());
        assert!(image.find_block(units, 1, 4, 30000, 124).is_none());
        assert!(image.find_block(units, 247, 3, 30000, 124).is_none());
        assert_eq!(
            image.find_block(units, 247, 3, 40029, 40).unwrap(),
            image.block(block::PLANT_CONFIG)
        );
    }
}
