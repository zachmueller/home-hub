//! Wired Ethernet: the board's W5500 over SPI, with DHCP.
//!
//! Pin assignments, from Waveshare's ESP32-S3-ETH wiki, "ETH_DHCP" →
//! "Network port control pin description"
//! (<https://www.waveshare.com/wiki/ESP32-S3-ETH>), and the same in the
//! board's schematic, where 20Ω resistors R22–R27 join GPIO 9–14 to the
//! W5500's pins 37–32
//! (<https://files.waveshare.com/wiki/ESP32-S3-ETH/ESP32-S3-ETH-Schematic.pdf>):
//!
//! | W5500 | GPIO |
//! |---|---|
//! | MISO | 12 |
//! | MOSI | 11 |
//! | SCLK | 13 |
//! | CS (SCSn) | 14 |
//! | RST (RSTn) | 9 |
//! | INT (INTn) | 10 |
//!
//! **Still to check on the boards themselves** when they arrive, in case the
//! revision differs: see "Open tasks for Zach" in `docs/on-device-checks.md`.
//!
//! GPIO 33–37 are wired to the headers but used by the ESP32-S3R8's octal
//! PSRAM, so nothing here touches them. Checking the pins and the link on a
//! real board is a bench check (`docs/on-device-checks.md`).

use std::net::Ipv4Addr;

use esp_idf_svc::eth::{EspEth, EthConfiguration, EthDriver, SpiEth, SpiEthChipset};
use esp_idf_svc::eventloop::EspSystemEventLoop;
use esp_idf_svc::hal::gpio::Pins;
use esp_idf_svc::hal::spi::config::DriverConfig;
use esp_idf_svc::hal::spi::{Dma, SPI2, SpiDriver};
use esp_idf_svc::hal::units::FromValueType;

use crate::sys;

/// The W5500's SPI clock. The chip takes up to 80MHz, but a 1Hz poll of a
/// few hundred bytes needs very little, so this stays well inside what the
/// board's traces are sure to manage.
const SPI_CLOCK_MHZ: u32 = 20;

/// The Ethernet interface.
pub type Ethernet = EspEth<'static, SpiEth<SpiDriver<'static>>>;

/// Starts Ethernet with DHCP. It doesn't wait for a link or an address:
/// everything that needs the network retries until it's there.
pub fn start(
    spi: SPI2<'static>,
    pins: Pins,
    sysloop: EspSystemEventLoop,
) -> anyhow::Result<Ethernet> {
    let driver = SpiDriver::new(
        spi,
        pins.gpio13,
        pins.gpio11,
        Some(pins.gpio12),
        &DriverConfig::new().dma(Dma::Auto(4096)),
    )?;
    let mac = sys::ethernet_mac()?;
    let driver = EthDriver::new_spi(
        driver,
        pins.gpio10,
        Some(pins.gpio14),
        Some(pins.gpio9),
        SpiEthChipset::W5500,
        SPI_CLOCK_MHZ.MHz().into(),
        Some(&mac),
        None,
        &EthConfiguration::new(),
        sysloop,
    )?;
    let mut eth = EspEth::wrap(driver)?;
    eth.start()?;
    log::info!("Ethernet started (W5500, waiting for a link and DHCP)");
    Ok(eth)
}

/// The interface's IPv4 address, once DHCP has given it one.
pub fn own_address(eth: &Ethernet) -> Option<Ipv4Addr> {
    let info = eth.netif().get_ip_info().ok()?;
    (!info.ip.is_unspecified()).then_some(info.ip)
}
