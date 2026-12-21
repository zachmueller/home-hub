//! Rediscovery's sweep: every host on the device's own /24 that accepts a
//! TCP connection on the Modbus port (note: *Resilience*, "Rediscovery"), and
//! nothing else.
//!
//! It runs only on a probe tick in degraded mode, after 120s without data
//! and at most every 10 minutes (`sigen-core`'s `Link`), and it blocks the
//! main loop while it runs (decision 36). So it's bounded: [`WORKERS`]
//! connects at a time, each giving up after [`CONNECT_TIMEOUT`], and at most
//! [`MAX_CANDIDATES`] hosts are passed on for the identity check.
//! [`worst_case`] is the longest a whole rediscovery can take, and the
//! watchdog's timeout allows for it (`src/main.rs`).
//!
//! **It can't be exercised until the board is on the home LAN**, and never
//! on any other network: see the bench checks in `docs/on-device-checks.md`.

use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use sigen_core::io::Scanner;
use sigen_core::modbus::Endpoint;
use sigen_core::rediscover::{self, sweep_hosts};

/// Connects in flight at once. Each is a socket, so `CONFIG_LWIP_MAX_SOCKETS`
/// allows for them.
pub const WORKERS: usize = 8;

/// How long a connect waits. A host on the LAN answers a SYN in a few
/// milliseconds, and an address with no host never does.
pub const CONNECT_TIMEOUT: Duration = Duration::from_millis(400);

/// The most hosts passed on for the identity check. The inverter answers on
/// two (its wired port and its Wi-Fi module), and a LAN rarely has many more
/// Modbus servers. If there are more, the lowest addresses are kept.
pub const MAX_CANDIDATES: usize = 8;

/// Each sweep worker's stack.
const WORKER_STACK: usize = 4096;

/// The longest a rediscovery can take, with `socket_timeout` the Modbus
/// client's timeout: the sweep, then for each candidate a connect and up to
/// four identity reads (`rediscover::find`). Each read is a write and two
/// reads of the socket, and each of those can take up to the timeout, if a
/// host answers just slowly enough.
pub fn worst_case(socket_timeout: Duration) -> Duration {
    let hosts = 253u32;
    let rounds = hosts.div_ceil(WORKERS as u32);
    let reads = 1 + rediscover::TIMED_READS as u32;
    let per_candidate = socket_timeout * (1 + reads * SOCKET_OPS_PER_REQUEST);
    CONNECT_TIMEOUT * rounds + per_candidate * MAX_CANDIDATES as u32
}

/// A Modbus request is a write, then a read of the header, then a read of
/// the rest (`sigen_core::modbus::Client::read`), each with its own timeout.
pub const SOCKET_OPS_PER_REQUEST: u32 = 3;

/// The device's own address, which the main loop keeps up to date from the
/// Ethernet interface. 0 means none yet.
#[derive(Clone, Debug, Default)]
pub struct OwnAddress(Arc<AtomicU32>);

impl OwnAddress {
    /// Sets it, or clears it with `None`.
    pub fn set(&self, ip: Option<Ipv4Addr>) {
        self.0.store(ip.map_or(0, u32::from), Ordering::Relaxed);
    }

    fn get(&self) -> Option<Ipv4Addr> {
        match self.0.load(Ordering::Relaxed) {
            0 => None,
            raw => Some(Ipv4Addr::from(raw)),
        }
    }
}

/// Sweeps the device's own /24.
#[derive(Debug)]
pub struct SubnetScanner {
    own: OwnAddress,
}

impl SubnetScanner {
    /// Sweeps the /24 of whatever address `own` holds at the time.
    pub fn new(own: OwnAddress) -> Self {
        Self { own }
    }
}

impl Scanner for SubnetScanner {
    fn scan(&mut self, port: u16) -> Vec<Endpoint> {
        let Some(own) = self.own.get() else {
            log::warn!("rediscovery: no IP address yet, so nothing to sweep");
            return Vec::new();
        };
        let hosts: Vec<Ipv4Addr> = sweep_hosts(own).collect();
        let next = AtomicUsize::new(0);
        let found = Mutex::new(Vec::new());
        let work = || {
            loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                let Some(&host) = hosts.get(i) else { break };
                let addr = SocketAddr::new(host.into(), port);
                if TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT).is_ok()
                    && let Ok(mut found) = found.lock()
                {
                    found.push(host);
                }
            }
        };
        thread::scope(|scope| {
            let mut spawned = 0;
            for n in 0..WORKERS {
                let worker = thread::Builder::new()
                    .name(format!("sweep{n}"))
                    .stack_size(WORKER_STACK)
                    .spawn_scoped(scope, work);
                match worker {
                    Ok(_) => spawned += 1,
                    Err(error) => log::warn!("rediscovery: couldn't start a sweep worker: {error}"),
                }
            }
            // With no worker at all, sweep on this thread: slower, but it
            // still finishes.
            if spawned == 0 {
                work();
            }
        });
        let mut found = found.into_inner().unwrap_or_default();
        found.sort_unstable();
        log::info!(
            "rediscovery: {} hosts on the /24 answer on port {port}",
            found.len()
        );
        if found.len() > MAX_CANDIDATES {
            log::warn!("rediscovery: checking only the first {MAX_CANDIDATES} of them");
            found.truncate(MAX_CANDIDATES);
        }
        found
            .into_iter()
            .map(|ip| Endpoint {
                host: ip.to_string(),
                port,
            })
            .collect()
    }
}
