//! The Sigenergy inverter logger's ESP32-S3 firmware.
//!
//! So far it only boots and logs its version: this is the scaffold, the
//! flash layout and ESP-IDF's settings, with `sigen-core` built for the
//! ESP32-S3. The board under `sigen-core`'s engine comes next.

/// The image's header names this crate and its version, which an OTA update
/// will check before it installs an image.
// The macro tests ESP-IDF settings that `embuild` passes to rustc as `cfg`s
// without declaring them.
#[allow(unexpected_cfgs)]
mod app_desc {
    esp_idf_svc::sys::esp_app_desc!();
}

fn main() {
    esp_idf_svc::sys::link_patches();
    esp_idf_svc::log::EspLogger::initialize_default();
    log::info!(
        "sigen-esp32 {} for {}",
        env!("CARGO_PKG_VERSION"),
        sigen_core::DEVICE_ID
    );
}
