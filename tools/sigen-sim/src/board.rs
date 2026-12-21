//! The desktop's implementations of `sigen-core`'s traits, except MQTT.

use std::io::{self, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream};
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Result, bail};
use sigen_core::io::{Clock, OtaState, Scanner, Store, System};
use sigen_core::modbus::{Endpoint, Transport};
use telemetry_spec::OtaCommand;

/// Refuses any address that isn't loopback, so the simulator can never
/// reach the real inverter or anything else on the LAN (ground rule 1).
pub fn loopback(endpoint: &Endpoint) -> Result<SocketAddr> {
    let Ok(ip) = endpoint.host.parse::<IpAddr>() else {
        bail!("{endpoint}: the simulator only takes loopback IP addresses, not names");
    };
    if !ip.is_loopback() {
        bail!("{endpoint} isn't loopback: the simulator only polls fakes on this machine");
    }
    Ok(SocketAddr::new(ip, endpoint.port))
}

/// The host's monotonic clock, and its wall clock once "SNTP" has synced.
/// The sync can be held back, to watch the firmware wait for it.
#[derive(Clone, Debug)]
pub struct SimClock {
    boot: Instant,
    synced_at: Instant,
}

impl SimClock {
    /// A clock that reports wall time `sync_after` after it's created.
    pub fn new(sync_after: Duration) -> Self {
        let boot = Instant::now();
        Self {
            boot,
            synced_at: boot + sync_after,
        }
    }
}

impl Clock for SimClock {
    fn monotonic_ms(&self) -> u64 {
        self.boot.elapsed().as_millis() as u64
    }

    fn wall_ms(&self) -> Option<i64> {
        if Instant::now() < self.synced_at {
            return None;
        }
        let since_epoch = SystemTime::now().duration_since(UNIX_EPOCH).ok()?;
        Some(since_epoch.as_millis() as i64)
    }
}

/// A blocking TCP socket for the Modbus client, loopback only.
#[derive(Debug, Default)]
pub struct TcpTransport {
    stream: Option<TcpStream>,
}

impl Transport for TcpTransport {
    fn connect(&mut self, endpoint: &Endpoint, timeout_ms: u32) -> io::Result<()> {
        self.stream = None;
        let addr = loopback(endpoint)
            .map_err(|e| io::Error::new(io::ErrorKind::PermissionDenied, e.to_string()))?;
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

/// Rediscovery's "network sweep": a fixed list of loopback endpoints from
/// the config. It never scans anything.
#[derive(Clone, Debug)]
pub struct FixedScanner {
    endpoints: Vec<Endpoint>,
}

impl FixedScanner {
    /// Finds `endpoints` every time. Each must be loopback.
    pub fn new(endpoints: Vec<Endpoint>) -> Result<Self> {
        for endpoint in &endpoints {
            loopback(endpoint)?;
        }
        Ok(Self { endpoints })
    }
}

impl Scanner for FixedScanner {
    /// The configured list, whatever the port: each fake has its own.
    fn scan(&mut self, _port: u16) -> Vec<Endpoint> {
        self.endpoints.clone()
    }
}

/// NVS: the saved serial, in a small JSON file.
#[derive(Clone, Debug)]
pub struct FileStore {
    path: PathBuf,
}

impl FileStore {
    /// Keeps its state in `path`, which needn't exist yet.
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }
}

impl Store for FileStore {
    fn saved_serial(&self) -> Option<String> {
        let text = std::fs::read_to_string(&self.path).ok()?;
        let json: serde_json::Value = serde_json::from_str(&text).ok()?;
        json["saved_serial"].as_str().map(str::to_owned)
    }

    fn save_serial(&mut self, serial: &str) -> Result<(), String> {
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        let json = serde_json::json!({ "saved_serial": serial });
        let tmp = self.path.with_extension("tmp");
        std::fs::write(&tmp, json.to_string() + "\n").map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, &self.path).map_err(|e| e.to_string())
    }
}

/// The board: fixed figures, and no OTA.
#[derive(Clone, Debug, Default)]
pub struct SimSystem;

impl System for SimSystem {
    /// A desktop has no heap figure like the ESP32's, so this is a fixed
    /// stand-in.
    fn free_heap_bytes(&self) -> u64 {
        4 * 1024 * 1024
    }

    fn reset_reason(&self) -> String {
        "sim_start".to_owned()
    }

    fn ota_state(&self) -> OtaState {
        OtaState::Ok
    }

    fn start_ota(&mut self, command: &OtaCommand) -> Result<(), String> {
        log::warn!(
            "an OTA command for {} passed every check; the simulator doesn't install firmware",
            command.version
        );
        Err("the simulator doesn't install firmware".to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_loopback_is_allowed() {
        assert!(loopback(&Endpoint::new("127.0.0.1")).is_ok());
        assert!(loopback(&Endpoint::new("::1")).is_ok());
        for bad in [
            "192.0.2.10",
            "10.0.0.5",
            "0.0.0.0",
            "inverter.local",
            "localhost",
        ] {
            assert!(loopback(&Endpoint::new(bad)).is_err(), "{bad}");
        }
        assert!(FixedScanner::new(vec![Endpoint::new("192.0.2.10")]).is_err());
    }

    #[test]
    fn the_transport_refuses_the_lan_without_trying() {
        let mut transport = TcpTransport::default();
        let started = Instant::now();
        let error = transport
            .connect(&Endpoint::new("192.0.2.10"), 2000)
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert!(started.elapsed() < Duration::from_millis(100));
    }

    #[test]
    fn the_clock_waits_for_its_sync() {
        let clock = SimClock::new(Duration::from_millis(100));
        assert_eq!(clock.wall_ms(), None);
        std::thread::sleep(Duration::from_millis(120));
        assert!(clock.wall_ms().unwrap() > 1_700_000_000_000);
        assert!(clock.monotonic_ms() >= 100);
    }

    #[test]
    fn the_store_keeps_the_serial_in_a_file() {
        let dir = std::env::temp_dir().join(format!("sigen-sim-store-{}", std::process::id()));
        let path = dir.join("state.json");
        let mut store = FileStore::new(path.clone());
        assert_eq!(store.saved_serial(), None);
        store.save_serial("TEST0000000001").unwrap();
        assert_eq!(
            FileStore::new(path).saved_serial().as_deref(),
            Some("TEST0000000001")
        );
        std::fs::remove_dir_all(dir).unwrap();
    }
}
