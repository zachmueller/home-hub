//! Passes ESP-IDF's build settings to rustc, and warns when the build-time
//! config (`src/config.rs`) is missing. It only looks at whether a value is
//! set, and never prints one.

fn main() {
    embuild::espidf::sysenv::output();
    let missing: Vec<&str> = [
        "SIGEN_MQTT_HOST",
        "SIGEN_MQTT_PASSWORD",
        "FIRMWARE_BASE_URL",
        "SIGEN_MODBUS_HOST",
    ]
    .into_iter()
    .filter(|name| {
        println!("cargo:rerun-if-env-changed={name}");
        std::env::var(name).map_or(true, |value| {
            value.is_empty() || value.contains("CHANGE_ME")
        })
    })
    .collect();
    if !missing.is_empty() {
        println!(
            "cargo:warning=built with placeholders for {}: this image can't reach the hub or the inverter (see .env.example)",
            missing.join(", ")
        );
    }
}
