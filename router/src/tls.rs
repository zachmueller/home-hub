//! The MQTT connection's TLS: the hub's CA, and this client's certificate.
//!
//! Every MQTT client logs in with a client certificate whose common name is
//! its login (`docs/security.md`, decision 58), and trusts only the hub's
//! CA. `rumqttc` checks the broker's certificate against the name it
//! connects to (`MQTT_HOST`), so that name must be in the certificate's
//! SAN: `mosquitto` on the Pi's Compose network, `127.0.0.1` for local
//! tests.

use std::path::{Path, PathBuf};
use std::sync::Once;

use anyhow::{Context, Result, ensure};
use rumqttc::{TlsConfiguration, Transport};
use rustls_pki_types::pem::PemObject;
use rustls_pki_types::{CertificateDer, PrivateKeyDer};

/// Installs `aws-lc-rs` as rustls's crypto provider, once per process.
/// `rumqttc` is built without a provider of its own.
pub fn install_crypto_provider() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        // Fails only if one is already installed, which is just as good.
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    });
}

/// The three files a TLS client needs, all PEM.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TlsFiles {
    /// The CA to trust: `ca.pem`.
    pub ca: PathBuf,
    /// This client's certificate.
    pub cert: PathBuf,
    /// Its private key.
    pub key: PathBuf,
}

impl TlsFiles {
    /// `rumqttc`'s transport for these files. Reads and checks each one now,
    /// so a missing or malformed file stops start-up with its name, rather
    /// than turning into a connection error later.
    pub fn transport(&self) -> Result<Transport> {
        install_crypto_provider();
        let ca = read(&self.ca)?;
        let certs = CertificateDer::pem_slice_iter(&ca)
            .filter(Result::is_ok)
            .count();
        ensure!(certs > 0, "{} holds no certificate", self.ca.display());
        let cert = read(&self.cert)?;
        ensure!(
            CertificateDer::pem_slice_iter(&cert).any(|c| c.is_ok()),
            "{} holds no certificate",
            self.cert.display()
        );
        let key = read(&self.key)?;
        PrivateKeyDer::from_pem_slice(&key)
            .with_context(|| format!("{} holds no private key", self.key.display()))?;
        Ok(Transport::Tls(TlsConfiguration::Simple {
            ca,
            alpn: None,
            client_auth: Some((cert, key)),
        }))
    }
}

fn read(path: &Path) -> Result<Vec<u8>> {
    std::fs::read(path).with_context(|| format!("reading {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_and_malformed_files_are_named() {
        let dir = std::env::temp_dir().join(format!("router-tls-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let not_pem = dir.join("not.pem");
        std::fs::write(&not_pem, "not a certificate\n").unwrap();
        let files = TlsFiles {
            ca: not_pem.clone(),
            cert: not_pem.clone(),
            key: not_pem.clone(),
        };
        let message = format!("{:#}", files.transport().err().unwrap());
        assert!(
            message.contains("not.pem holds no certificate"),
            "{message}"
        );

        let files = TlsFiles {
            ca: dir.join("missing.pem"),
            ..files
        };
        let message = format!("{:#}", files.transport().err().unwrap());
        assert!(
            message.contains("reading") && message.contains("missing.pem"),
            "{message}"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
