//! The clock and the Modbus socket.

use std::io::{self, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use esp_idf_svc::sntp::{EspSntp, SntpConf};
use sigen_core::io::Clock;
use sigen_core::modbus::{Endpoint, Transport};

/// The monotonic clock since boot, and the wall clock once SNTP has synced.
///
/// ESP-IDF's sync status resets once it's read, so the first sync is latched
/// by the SNTP callback instead. After it, the wall clock is the system time,
/// which SNTP keeps correcting.
pub struct EspClock {
    boot: Instant,
    synced: Arc<AtomicBool>,
    _sntp: EspSntp<'static>,
}

impl EspClock {
    /// Starts SNTP against `server`. It syncs once the network is up. The
    /// monotonic clock counts from `boot`.
    pub fn start(server: &str, boot: Instant) -> anyhow::Result<Self> {
        let synced = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&synced);
        let mut conf = SntpConf::default();
        conf.servers[0] = server;
        let sntp = EspSntp::new_with_callback(&conf, move |_| {
            if !flag.swap(true, Ordering::SeqCst) {
                log::info!("SNTP synced");
            }
        })?;
        Ok(Self {
            boot,
            synced,
            _sntp: sntp,
        })
    }
}

impl Clock for EspClock {
    fn monotonic_ms(&self) -> u64 {
        self.boot.elapsed().as_millis() as u64
    }

    fn wall_ms(&self) -> Option<i64> {
        if !self.synced.load(Ordering::SeqCst) {
            return None;
        }
        let since_epoch = SystemTime::now().duration_since(UNIX_EPOCH).ok()?;
        Some(since_epoch.as_millis() as i64)
    }
}

/// A blocking TCP socket for the Modbus client, with the timeout on the
/// connect and on every read and write, and `TCP_NODELAY`. The framing is
/// all in `sigen-core`.
#[derive(Debug, Default)]
pub struct TcpTransport {
    stream: Option<TcpStream>,
}

/// The address to connect to. An IP address is used as it is, so a
/// configured address never waits on DNS. A name is looked up, which can
/// take longer than the timeout.
fn resolve(endpoint: &Endpoint) -> io::Result<SocketAddr> {
    if let Ok(ip) = endpoint.host.parse::<IpAddr>() {
        return Ok(SocketAddr::new(ip, endpoint.port));
    }
    (endpoint.host.as_str(), endpoint.port)
        .to_socket_addrs()?
        .next()
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no address for the host"))
}

impl Transport for TcpTransport {
    fn connect(&mut self, endpoint: &Endpoint, timeout_ms: u32) -> io::Result<()> {
        self.stream = None;
        let addr = resolve(endpoint)?;
        let timeout = Duration::from_millis(u64::from(timeout_ms.max(1)));
        let stream = TcpStream::connect_timeout(&addr, timeout)?;
        stream.set_read_timeout(Some(timeout))?;
        stream.set_write_timeout(Some(timeout))?;
        stream.set_nodelay(true)?;
        self.stream = Some(stream);
        Ok(())
    }

    fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.stream
            .as_mut()
            .ok_or(io::ErrorKind::NotConnected)?
            .write_all(bytes)
    }

    fn read_exact(&mut self, buf: &mut [u8]) -> io::Result<()> {
        self.stream
            .as_mut()
            .ok_or(io::ErrorKind::NotConnected)?
            .read_exact(buf)
    }

    fn close(&mut self) {
        self.stream = None;
    }
}
