//! Passes ESP-IDF's build settings to rustc, copies the broker's CA
//! certificate in, and warns when the build-time config (`src/config.rs`) is
//! missing. It only looks at whether a value is set, and never prints one.

use std::path::PathBuf;

fn main() {
    embuild::espidf::sysenv::output();
    let mut missing: Vec<&str> = ["SIGEN_MQTT_HOST", "FIRMWARE_BASE_URL", "SIGEN_MODBUS_HOST"]
        .into_iter()
        .filter(|name| {
            println!("cargo:rerun-if-env-changed={name}");
            std::env::var(name).map_or(true, |value| {
                value.is_empty() || value.contains("CHANGE_ME")
            })
        })
        .collect();

    // The hub's CA, which the broker's certificate must chain to. It's
    // public, but it's this house's, so it comes from a file outside the
    // repo (SIGEN_MQTT_CA_FILE: an absolute path, or one relative to this
    // crate). mbedTLS wants a PEM certificate to end with a NUL.
    println!("cargo:rerun-if-env-changed=SIGEN_MQTT_CA_FILE");
    let out = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR is set"));
    let ca = match std::env::var("SIGEN_MQTT_CA_FILE") {
        Ok(path) if !path.is_empty() && !path.contains("CHANGE_ME") => {
            println!("cargo:rerun-if-changed={path}");
            let mut pem = std::fs::read(&path)
                .unwrap_or_else(|e| panic!("SIGEN_MQTT_CA_FILE: reading {path}: {e}"));
            let text = String::from_utf8_lossy(&pem);
            assert!(
                text.contains("-----BEGIN CERTIFICATE-----") && !pem.contains(&0),
                "SIGEN_MQTT_CA_FILE: {path} isn't a PEM certificate"
            );
            pem.push(0);
            pem
        }
        _ => {
            missing.push("SIGEN_MQTT_CA_FILE");
            // Not a certificate, so this image can't verify any broker.
            b"CHANGE_ME\0".to_vec()
        }
    };
    std::fs::write(out.join("mqtt_ca.pem"), ca).expect("writing the CA into OUT_DIR");

    if !missing.is_empty() {
        println!(
            "cargo:warning=built with placeholders for {}: this image can't reach the hub or the inverter (see .env.example)",
            missing.join(", ")
        );
    }
}
