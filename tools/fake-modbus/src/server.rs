//! The Modbus TCP server, and the faults it can be told to inject.

use std::io::{self, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use sigen_core::plan::{BLOCKS, UnitIds};

use crate::source::{Answer, Source};

/// Modbus exception 1: the function isn't supported. Every function but
/// the two reads gets it.
pub const ILLEGAL_FUNCTION: u8 = 1;
/// Modbus exception 2: what the device answers for a span that doesn't
/// start and end on its register boundaries.
pub const ILLEGAL_DATA_ADDRESS: u8 = 2;

/// The faults to inject. All off to start with.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Faults {
    /// Accept connections and requests, but answer nothing, as a hung
    /// device does.
    pub stalled: bool,
    /// Wait this long before each answer.
    pub delay_ms: u64,
    /// Answer every register with all ones, Sigenergy's "no value".
    pub all_ones: bool,
}

#[derive(Debug, Default)]
struct State {
    faults: Faults,
    open: Vec<(u64, TcpStream)>,
}

/// Counts of what the server has done, for tests and the status command.
#[derive(Debug, Default)]
struct Counters {
    connections: AtomicU64,
    requests: AtomicU64,
    answered: AtomicU64,
}

/// A handle to a running server, to change its faults. Clones share it.
#[derive(Clone, Debug)]
pub struct Control {
    state: Arc<Mutex<State>>,
    counters: Arc<Counters>,
}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl Control {
    /// The faults in force.
    pub fn faults(&self) -> Faults {
        lock(&self.state).faults
    }

    /// Stops answering anything, until [`Control::resume`].
    pub fn stall(&self) {
        lock(&self.state).faults.stalled = true;
    }

    /// Answers again.
    pub fn resume(&self) {
        lock(&self.state).faults.stalled = false;
    }

    /// Waits `ms` before each answer (0 for none).
    pub fn delay(&self, ms: u64) {
        lock(&self.state).faults.delay_ms = ms;
    }

    /// Answers every register with all ones, or stops doing so.
    pub fn all_ones(&self, on: bool) {
        lock(&self.state).faults.all_ones = on;
    }

    /// Closes every open connection now. New ones are accepted as usual.
    pub fn drop_connections(&self) -> usize {
        let mut state = lock(&self.state);
        for (_, stream) in &state.open {
            let _ = stream.shutdown(Shutdown::Both);
        }
        let n = state.open.len();
        state.open.clear();
        n
    }

    /// Connections accepted since the start.
    pub fn connections(&self) -> u64 {
        self.counters.connections.load(Ordering::Relaxed)
    }

    /// Requests received since the start, answered or not.
    pub fn requests(&self) -> u64 {
        self.counters.requests.load(Ordering::Relaxed)
    }

    /// Requests answered since the start, including exceptions.
    pub fn answered(&self) -> u64 {
        self.counters.answered.load(Ordering::Relaxed)
    }

    /// Runs one line of the control protocol, returning the reply:
    /// `stall`, `resume`, `delay <ms>`, `all-ones on|off`, `drop`, `status`.
    pub fn command(&self, line: &str) -> String {
        let words: Vec<&str> = line.split_whitespace().collect();
        match words.as_slice() {
            ["stall"] => self.stall(),
            ["resume"] => self.resume(),
            ["delay", ms] => match ms.parse() {
                Ok(ms) => self.delay(ms),
                Err(_) => return "error: delay takes milliseconds".to_owned(),
            },
            ["all-ones", "on"] => self.all_ones(true),
            ["all-ones", "off"] => self.all_ones(false),
            ["drop"] => return format!("ok: dropped {}", self.drop_connections()),
            ["status"] => {}
            _ => {
                return "error: commands are stall, resume, delay <ms>, all-ones on|off, drop, status"
                    .to_owned();
            }
        }
        let f = self.faults();
        format!(
            "ok: stalled={} delay_ms={} all_ones={} connections={} requests={} answered={}",
            f.stalled,
            f.delay_ms,
            f.all_ones,
            self.connections(),
            self.requests(),
            self.answered()
        )
    }
}

/// What the server answers with.
#[derive(Clone, Debug)]
pub struct Config {
    /// The register blocks.
    pub source: Source,
    /// The identity block's bytes.
    pub identity: Vec<u8>,
    /// The unit IDs it answers as.
    pub units: UnitIds,
}

/// A fake inverter listening on a socket.
pub struct Server {
    listener: TcpListener,
    config: Arc<Config>,
    control: Control,
}

impl Server {
    /// Listens on `addr`. Use `127.0.0.1:0` for any free port.
    pub fn bind(addr: SocketAddr, config: Config) -> Result<Self> {
        let listener = TcpListener::bind(addr).with_context(|| format!("listening on {addr}"))?;
        Ok(Self {
            listener,
            config: Arc::new(config),
            control: Control {
                state: Arc::default(),
                counters: Arc::default(),
            },
        })
    }

    /// Where it's listening.
    pub fn local_addr(&self) -> SocketAddr {
        self.listener.local_addr().expect("a bound socket")
    }

    /// A handle to change its faults.
    pub fn control(&self) -> Control {
        self.control.clone()
    }

    /// Serves connections on a background thread, each on its own thread,
    /// until the process ends.
    pub fn spawn(self) -> Control {
        let control = self.control.clone();
        thread::spawn(move || self.run());
        control
    }

    /// Serves connections on this thread, each on its own thread. Never
    /// returns.
    pub fn run(self) {
        let mut next_id = 0;
        for stream in self.listener.incoming() {
            let Ok(stream) = stream else { continue };
            let _ = stream.set_nodelay(true);
            next_id += 1;
            let id = next_id;
            if let Ok(clone) = stream.try_clone() {
                lock(&self.control.state).open.push((id, clone));
            }
            self.control
                .counters
                .connections
                .fetch_add(1, Ordering::Relaxed);
            let config = Arc::clone(&self.config);
            let control = self.control.clone();
            thread::spawn(move || {
                let _ = serve(stream, &config, &control);
                lock(&control.state).open.retain(|(open, _)| *open != id);
            });
        }
    }
}

/// Reads `buf` fully. `Ok(false)` if the peer closed before the first byte.
fn read_frame_part(stream: &mut TcpStream, buf: &mut [u8]) -> io::Result<bool> {
    let mut filled = 0;
    while filled < buf.len() {
        match stream.read(&mut buf[filled..]) {
            Ok(0) if filled == 0 => return Ok(false),
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(n) => filled += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(true)
}

fn serve(mut stream: TcpStream, config: &Config, control: &Control) -> io::Result<()> {
    loop {
        let mut header = [0; 7];
        if !read_frame_part(&mut stream, &mut header)? {
            return Ok(());
        }
        let length = usize::from(u16::from_be_bytes([header[4], header[5]]));
        // The length counts the unit byte and the PDU. A request PDU is at
        // most 253 bytes, and anything else means the stream is lost.
        if !(2..=254).contains(&length) || header[2..4] != [0, 0] {
            return Ok(());
        }
        let mut pdu = vec![0; length - 1];
        if !read_frame_part(&mut stream, &mut pdu)? {
            return Ok(());
        }
        control.counters.requests.fetch_add(1, Ordering::Relaxed);
        let faults = control.faults();
        if faults.stalled {
            continue;
        }
        let response = respond(config, header[6], &pdu, faults, Instant::now());
        let Some(response) = response else {
            continue;
        };
        if faults.delay_ms > 0 {
            thread::sleep(Duration::from_millis(faults.delay_ms));
            // A stall that began while waiting still applies.
            if control.faults().stalled {
                continue;
            }
        }
        let mut frame = Vec::with_capacity(7 + response.len());
        frame.extend_from_slice(&header[0..4]);
        frame.extend_from_slice(&(response.len() as u16 + 1).to_be_bytes());
        frame.push(header[6]);
        frame.extend_from_slice(&response);
        stream.write_all(&frame)?;
        control.counters.answered.fetch_add(1, Ordering::Relaxed);
    }
}

/// The response PDU for a request PDU, or `None` to answer nothing.
pub fn respond(
    config: &Config,
    unit: u8,
    pdu: &[u8],
    faults: Faults,
    now: Instant,
) -> Option<Vec<u8>> {
    let function = pdu[0];
    let exception = |code| Some(vec![function | 0x80, code]);
    if !matches!(function, 3 | 4) {
        return exception(ILLEGAL_FUNCTION);
    }
    if pdu.len() != 5 {
        return exception(ILLEGAL_DATA_ADDRESS);
    }
    let address = u16::from_be_bytes([pdu[1], pdu[2]]);
    let count = u16::from_be_bytes([pdu[3], pdu[4]]);
    let Some(index) = BLOCKS.iter().position(|b| {
        config.units.get(b.unit) == unit
            && b.function.code() == function
            && b.address == address
            && b.count == count
    }) else {
        return exception(ILLEGAL_DATA_ADDRESS);
    };
    let mut data = match config.source.answer(index, &config.identity, now) {
        Answer::Data(data) => data,
        Answer::Silence => return None,
    };
    if faults.all_ones {
        data.fill(0xFF);
    }
    let mut out = Vec::with_capacity(2 + data.len());
    out.push(function);
    out.push(data.len() as u8);
    out.extend_from_slice(&data);
    Some(out)
}
