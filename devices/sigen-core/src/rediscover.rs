//! Finding the inverter again when its address has changed: a port of the
//! old `discover.py`, with FINDINGS 43–44's fixes.
//!
//! An address isn't an identity, so a host is only a match if the serial
//! number it reports is the one saved in NVS. Among matches, the fastest by
//! *steady-state* latency wins: one connection, the first read discarded,
//! then the median of the next three. Timing one cold call once ranked the
//! slow Wi-Fi module ahead of the wired port (FINDINGS 44).
//!
//! Note: *Resilience* ("Rediscovery").

use std::net::Ipv4Addr;

use crate::fields::{Value, by_sensor_id};
use crate::io::Clock;
use crate::modbus::{Client, Endpoint, ReadRequest, Transport};
use crate::plan::{BLOCKS, UnitIds, block};

/// Timed reads per candidate, after the discarded first one.
pub const TIMED_READS: usize = 3;

/// A host whose serial matched, and its steady-state latency.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Match {
    /// Where it answered.
    pub endpoint: Endpoint,
    /// The median of [`TIMED_READS`] identity reads, in milliseconds.
    pub median_ms: u64,
}

/// The identity block read.
pub fn identity_request(units: UnitIds) -> ReadRequest {
    let identity = BLOCKS[block::IDENTITY];
    ReadRequest {
        unit: units.get(identity.unit),
        function: identity.function,
        address: identity.address,
        count: identity.count,
    }
}

/// The serial number in an identity block response.
pub fn serial_of(identity: &[u8]) -> Option<String> {
    match by_sensor_id("serial_number")?.value(identity)? {
        Value::Text(serial) => Some(serial),
        Value::Number(_) => None,
    }
}

/// The addresses a sweep tries: every host on the device's own /24 (note:
/// "sweep the ESP32's own /24"), whatever the netmask, except the network
/// and broadcast addresses and the device itself. At most 253.
pub fn sweep_hosts(own: Ipv4Addr) -> impl Iterator<Item = Ipv4Addr> {
    let [a, b, c, me] = own.octets();
    (1..=254)
        .filter(move |&d| d != me)
        .map(move |d| Ipv4Addr::new(a, b, c, d))
}

/// Probes each candidate and returns the ones reporting `serial`, fastest
/// first.
///
/// It uses `transport` for every probe and leaves it closed, so the caller
/// must close its own connection on it first.
pub fn find(
    candidates: &[Endpoint],
    transport: &mut impl Transport,
    clock: &impl Clock,
    serial: &str,
    units: UnitIds,
    timeout_ms: u32,
) -> Vec<Match> {
    let request = identity_request(units);
    let mut matches = Vec::new();
    for endpoint in candidates {
        let mut client = Client::new(endpoint.clone(), timeout_ms);
        if let Err(error) = client.connect(transport, clock.monotonic_ms()) {
            log::info!("rediscovery: {endpoint} didn't connect: {error}");
            continue;
        }
        // The first read is the identity check, and its time is discarded:
        // it may still be paying for the sweep (FINDINGS 44).
        let found = client
            .read(transport, &request)
            .ok()
            .and_then(|bytes| serial_of(&bytes));
        if found.as_deref() != Some(serial) {
            log::info!("rediscovery: {endpoint} isn't the inverter (serial doesn't match)");
            client.close(transport);
            continue;
        }
        let mut times = Vec::with_capacity(TIMED_READS);
        for _ in 0..TIMED_READS {
            let start = clock.monotonic_ms();
            if client.read(transport, &request).is_err() {
                break;
            }
            times.push(clock.monotonic_ms() - start);
        }
        client.close(transport);
        if times.len() < TIMED_READS {
            log::info!("rediscovery: {endpoint} matched but stopped answering");
            continue;
        }
        times.sort_unstable();
        matches.push(Match {
            endpoint: endpoint.clone(),
            median_ms: times[TIMED_READS / 2],
        });
    }
    matches.sort_by_key(|m| m.median_ms);
    matches
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{FakeClock, FakeDevice, FakeNetwork, RegisterImage, fake_endpoint};

    const SERIAL: &str = "TEST0000000001";

    fn device(serial: &str, latency_ms: u64) -> FakeDevice {
        let mut image = RegisterImage::new();
        image.set_text("serial_number", serial);
        FakeDevice::new(image).latency(latency_ms)
    }

    #[test]
    fn picks_the_fastest_host_with_the_saved_serial() {
        let clock = FakeClock::synced();
        let mut net = FakeNetwork::new(&clock);
        // The slow interface answers its first read fastest, the way the
        // wired port wore the sweep's cost in FINDINGS 44.
        net.add(fake_endpoint(1), device(SERIAL, 70).first_read_ms(5));
        net.add(fake_endpoint(2), device(SERIAL, 19).first_read_ms(500));
        net.add(fake_endpoint(3), device("TEST0000000002", 1));
        let candidates: Vec<_> = (1..=4).map(fake_endpoint).collect();
        let found = find(
            &candidates,
            &mut net,
            &clock,
            SERIAL,
            UnitIds::default(),
            2000,
        );
        assert_eq!(
            found,
            [
                Match {
                    endpoint: fake_endpoint(2),
                    median_ms: 19
                },
                Match {
                    endpoint: fake_endpoint(1),
                    median_ms: 70
                },
            ]
        );
        // One connection per candidate, and every one closed.
        assert_eq!(net.connect_attempts().len(), 4);
        assert!(!net.is_open());
        // Four identity reads on each match, one on the wrong serial.
        let reads = |n| {
            net.requests()
                .iter()
                .filter(|r| r.endpoint == fake_endpoint(n))
                .count()
        };
        assert_eq!((reads(1), reads(2), reads(3)), (4, 4, 1));
    }

    #[test]
    fn nothing_matches_without_the_right_serial() {
        let clock = FakeClock::synced();
        let mut net = FakeNetwork::new(&clock);
        net.add(fake_endpoint(1), device("TEST0000000002", 10));
        net.add(fake_endpoint(2), FakeDevice::new(RegisterImage::new()));
        let found = find(
            &[fake_endpoint(1), fake_endpoint(2)],
            &mut net,
            &clock,
            SERIAL,
            UnitIds::default(),
            2000,
        );
        assert!(found.is_empty());
    }

    #[test]
    fn the_sweep_covers_the_own_slash_24_and_nothing_else() {
        let own = Ipv4Addr::new(192, 0, 2, 40);
        let hosts: Vec<_> = sweep_hosts(own).collect();
        assert_eq!(hosts.len(), 253);
        assert_eq!(hosts[0], Ipv4Addr::new(192, 0, 2, 1));
        assert_eq!(hosts[252], Ipv4Addr::new(192, 0, 2, 254));
        assert!(!hosts.contains(&own));
        assert!(hosts.iter().all(|h| h.octets()[..3] == [192, 0, 2]));
        // The network and broadcast addresses are left out.
        assert!(!hosts.contains(&Ipv4Addr::new(192, 0, 2, 0)));
        assert!(!hosts.contains(&Ipv4Addr::new(192, 0, 2, 255)));
        // At .1 the device is still left out, and an address that is no
        // host of its own leaves out nothing but the ends.
        assert_eq!(sweep_hosts(Ipv4Addr::new(192, 0, 2, 1)).count(), 253);
        assert_eq!(sweep_hosts(Ipv4Addr::new(192, 0, 2, 255)).count(), 254);
    }

    #[test]
    fn reads_the_serial_from_the_identity_block() {
        let mut image = RegisterImage::new();
        image.set_text("serial_number", SERIAL);
        assert_eq!(
            serial_of(image.block(block::IDENTITY)).as_deref(),
            Some(SERIAL)
        );
        assert_eq!(serial_of(RegisterImage::new().block(block::IDENTITY)), None);
    }
}
