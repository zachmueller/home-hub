//! `firmware/sigen-esp32/scripts/provision`, with `--out` so that nothing is
//! flashed: the record it writes, and what it leaves behind.
//!
//! Needs OpenSSL 3 as `openssl`, like `make-certs`. No board, no Docker,
//! and no 1Password: the test CA keeps its key in its own folder.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use device_provision::{Key, Record};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap()
}

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn provision_writes_a_record_with_a_fresh_certificate_and_keeps_no_key() {
    let dir = std::env::temp_dir().join(format!("home-hub-provision-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("tmp")).unwrap();
    let scratch = Scratch(dir);
    let path = |name: &str| scratch.0.join(name);

    // The logins make-certs checks a client certificate's name against.
    let acl_gen = path("acl-gen");
    fs::write(
        &acl_gen,
        "#!/bin/sh\nprintf 'router\\nhomeassistant\\nadmin\\nsigen_inverter\\n'\n",
    )
    .unwrap();
    fs::set_permissions(&acl_gen, fs::Permissions::from_mode(0o755)).unwrap();

    let make_certs = root().join("deploy/scripts/make-certs");
    let status = Command::new(&make_certs)
        .args(["ca", path("ca").to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        status.status.success(),
        "{}",
        String::from_utf8_lossy(&status.stderr)
    );

    let record_path = path("record.bin");
    let output = Command::new(root().join("firmware/sigen-esp32/scripts/provision"))
        .arg(path("ca"))
        .args(["--modbus-host", "192.0.2.15", "--sample-period", "2"])
        .arg("--out")
        .arg(&record_path)
        .env("TMPDIR", path("tmp"))
        .env("ACL_GEN", &acl_gen)
        .env("OP", "/nonexistent/op")
        .env("DEVICE_PROVISION", env!("CARGO_BIN_EXE_device-provision"))
        // Fails if the script ever tries to flash.
        .env("ESPFLASH", "/nonexistent/espflash")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    // The record: a sector, private to its owner, with everything in it.
    assert_eq!(
        fs::metadata(&record_path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let sector = fs::read(&record_path).unwrap();
    let record = Record::decode(&sector).unwrap().unwrap();
    assert_eq!(
        record.keys().collect::<Vec<_>>(),
        vec![
            Key::TlsCert,
            Key::TlsKey,
            Key::ModbusHost,
            Key::SamplePeriod
        ]
    );
    assert_eq!(record.get(Key::ModbusHost), Some(&b"192.0.2.15"[..]));
    assert_eq!(record.get(Key::SamplePeriod), Some(&b"2"[..]));

    // Its certificate is the CA's, for `sigen_inverter`, and matches its key.
    let cert = path("cert.pem");
    let key = path("key.pem");
    fs::write(&cert, record.get(Key::TlsCert).unwrap()).unwrap();
    fs::write(&key, record.get(Key::TlsKey).unwrap()).unwrap();
    let openssl = |args: &[&str]| {
        let output = Command::new("openssl").args(args).output().unwrap();
        assert!(output.status.success(), "openssl {args:?}");
        String::from_utf8_lossy(&output.stdout).into_owned()
    };
    let ca_pem = path("ca/ca.pem");
    let (cert_s, key_s, ca_s) = (
        cert.to_str().unwrap(),
        key.to_str().unwrap(),
        ca_pem.to_str().unwrap(),
    );
    openssl(&["verify", "-CAfile", ca_s, cert_s]);
    assert_eq!(
        openssl(&["x509", "-in", cert_s, "-noout", "-subject"]).trim(),
        "subject=CN=sigen_inverter"
    );
    assert_eq!(
        openssl(&["x509", "-in", cert_s, "-noout", "-pubkey"]),
        openssl(&["pkey", "-in", key_s, "-pubout"])
    );

    // The certificate is on record in the CA folder, for revoking. The key
    // is nowhere but the record: the script's temporary folder is gone.
    let issued: Vec<_> = fs::read_dir(path("ca/issued")).unwrap().collect();
    assert_eq!(issued.len(), 1);
    assert_eq!(fs::read_dir(path("tmp")).unwrap().count(), 0);

    // Running it again makes a different key.
    let again = path("again.bin");
    let output = Command::new(root().join("firmware/sigen-esp32/scripts/provision"))
        .arg(path("ca"))
        .arg("--out")
        .arg(&again)
        .env("TMPDIR", path("tmp"))
        .env("ACL_GEN", &acl_gen)
        .env("OP", "/nonexistent/op")
        .env("DEVICE_PROVISION", env!("CARGO_BIN_EXE_device-provision"))
        .env("ESPFLASH", "/nonexistent/espflash")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let second = Record::decode(&fs::read(&again).unwrap()).unwrap().unwrap();
    assert_ne!(second.get(Key::TlsKey), record.get(Key::TlsKey));
    assert_eq!(second.get(Key::ModbusHost), None);
}

#[test]
fn settings_only_writes_no_certificate_and_needs_no_ca() {
    let dir = std::env::temp_dir().join(format!(
        "home-hub-provision-settings-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("tmp")).unwrap();
    let scratch = Scratch(dir);
    let path = |name: &str| scratch.0.join(name);
    let provision = |args: &[&str], out: &Path| {
        Command::new(root().join("firmware/sigen-esp32/scripts/provision"))
            .args(args)
            .arg("--out")
            .arg(out)
            .env("TMPDIR", path("tmp"))
            // Fails if the script ever makes a certificate, asks 1Password
            // or flashes.
            .env("MAKE_CERTS", "/nonexistent/make-certs")
            .env("OP", "/nonexistent/op")
            .env("DEVICE_PROVISION", env!("CARGO_BIN_EXE_device-provision"))
            .env("ESPFLASH", "/nonexistent/espflash")
            .output()
            .unwrap()
    };

    let record_path = path("record.bin");
    let output = provision(&["--settings-only", "--sample-period", "2"], &record_path);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let record = Record::decode(&fs::read(&record_path).unwrap())
        .unwrap()
        .unwrap();
    assert_eq!(record.keys().collect::<Vec<_>>(), vec![Key::SamplePeriod]);
    assert_eq!(record.get(Key::SamplePeriod), Some(&b"2"[..]));
    assert_eq!(fs::read_dir(path("tmp")).unwrap().count(), 0);

    // With nothing to set, it refuses, and writes nothing.
    let nothing = path("nothing.bin");
    let output = provision(&["--settings-only"], &nothing);
    assert_eq!(output.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("needs --modbus-host or --sample-period")
    );
    assert!(!nothing.exists());
}
