//! `deploy/scripts/make-certs`: the hub's CA and the certificates it issues.
//!
//! Needs OpenSSL 3 or later as `openssl` (the script refuses LibreSSL), but
//! not Docker. The real 1Password CLI is never run: where the CA key would
//! come from the vault, a fake `op` hands it over.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const CONFIG: &str = r#"
[[device]]
id = "sigen_inverter"
class = "guarded"
"#;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap()
}

/// A scratch folder, removed when dropped.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("home-hub-certs-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("tmp")).unwrap();
        fs::write(dir.join("router.toml"), CONFIG).unwrap();
        Self(dir)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    /// Runs make-certs with these arguments, from the scratch folder, with
    /// its own TMPDIR so the test can see what it leaves behind.
    fn run(&self, args: &[&str]) -> Output {
        self.run_with(args, &[])
    }

    fn run_with(&self, args: &[&str], env: &[(&str, &Path)]) -> Output {
        let mut command = Command::new(root().join("deploy/scripts/make-certs"));
        command
            .args(args)
            .current_dir(&self.0)
            .env("TMPDIR", self.path("tmp"))
            .env("ACL_GEN", env!("CARGO_BIN_EXE_acl-gen"))
            // Fails loudly if the script ever reaches for the real CLI.
            .env("OP", "/nonexistent/op");
        for (name, value) in env {
            command.env(name, value);
        }
        command.output().unwrap()
    }

    fn ok(&self, args: &[&str]) -> String {
        let output = self.run(args);
        assert!(
            output.status.success(),
            "make-certs {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stderr).into_owned()
    }

    /// A CA in `ca/`, with its key kept in the folder (a test CA).
    fn with_ca(name: &str) -> Self {
        let scratch = Self::new(name);
        scratch.ok(&["ca", "ca"]);
        scratch
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn openssl(args: &[&str], dir: &Path) -> String {
    let output = Command::new("openssl")
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "openssl {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn verifies(scratch: &Scratch, cert: &str) -> bool {
    Command::new("openssl")
        .args([
            "verify",
            "-CAfile",
            "ca/ca.pem",
            "-crl_check",
            "-CRLfile",
            "ca/crl.pem",
            cert,
        ])
        .current_dir(&scratch.0)
        .output()
        .unwrap()
        .status
        .success()
}

fn mode(path: &Path) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

fn end_date(scratch: &Scratch, cert: &str) -> String {
    openssl(&["x509", "-in", cert, "-noout", "-enddate"], &scratch.0)
}

#[test]
fn hub_makes_every_file_the_pi_needs() {
    let scratch = Scratch::with_ca("hub");
    scratch.ok(&["hub", "ca", "out", "router.toml", "--ip", "192.0.2.10"]);

    for name in ["mosquitto", "postgres", "router", "homeassistant"] {
        let cert = format!("out/{name}.pem");
        assert!(verifies(&scratch, &cert), "{cert} doesn't verify");
        assert_eq!(
            mode(&scratch.path(&format!("out/{name}.key"))),
            0o600,
            "{name}.key"
        );
        assert_eq!(mode(&scratch.path(&cert)), 0o644, "{cert}");
        let subject = openssl(&["x509", "-in", &cert, "-noout", "-subject"], &scratch.0);
        assert_eq!(subject.trim(), format!("subject=CN={name}"));
    }
    for name in ["ca.pem", "crl.pem"] {
        assert_eq!(
            fs::read(scratch.path(&format!("out/{name}"))).unwrap(),
            fs::read(scratch.path(&format!("ca/{name}"))).unwrap()
        );
    }

    // Each server certificate covers every way its clients connect.
    let san = |cert: &str| {
        openssl(
            &["x509", "-in", cert, "-noout", "-ext", "subjectAltName"],
            &scratch.0,
        )
    };
    let mosquitto = san("out/mosquitto.pem");
    for name in [
        "IP Address:192.0.2.10",
        "DNS:mosquitto",
        "IP Address:127.0.0.1",
    ] {
        assert!(mosquitto.contains(name), "{name} missing: {mosquitto}");
    }
    let postgres = san("out/postgres.pem");
    for name in [
        "IP Address:192.0.2.10",
        "DNS:timescaledb",
        "IP Address:127.0.0.1",
    ] {
        assert!(postgres.contains(name), "{name} missing: {postgres}");
    }

    // Servers and clients can only be what they are.
    let usage = |cert: &str| {
        openssl(
            &["x509", "-in", cert, "-noout", "-ext", "extendedKeyUsage"],
            &scratch.0,
        )
    };
    assert!(usage("out/mosquitto.pem").contains("Server Authentication"));
    assert!(!usage("out/mosquitto.pem").contains("Client Authentication"));
    assert!(usage("out/router.pem").contains("Client Authentication"));
    assert!(!usage("out/router.pem").contains("Server Authentication"));

    // A client certificate lasts as long as the CA. A server one, 5 years.
    assert_eq!(
        end_date(&scratch, "out/router.pem"),
        end_date(&scratch, "ca/ca.pem")
    );
    let year = |text: String| -> i32 { text.trim().rsplit(' ').nth(1).unwrap().parse().unwrap() };
    let ca_year = year(end_date(&scratch, "ca/ca.pem"));
    assert_eq!(year(end_date(&scratch, "out/mosquitto.pem")) + 15, ca_year);

    // Nothing is left in the temporary folder: no stray key.
    assert_eq!(fs::read_dir(scratch.path("tmp")).unwrap().count(), 0);
}

#[test]
fn a_client_certificate_is_only_for_a_known_login() {
    let scratch = Scratch::with_ca("logins");
    scratch.ok(&["client", "ca", "out", "sigen_inverter", "router.toml"]);
    scratch.ok(&["client", "ca", "out", "admin", "router.toml"]);
    assert!(verifies(&scratch, "out/sigen_inverter.pem"));

    for login in ["other_device", "hub", "Router", "a b"] {
        let output = scratch.run(&["client", "ca", "out", login, "router.toml"]);
        assert!(!output.status.success(), "{login} was accepted");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("isn't a login"),
            "{login}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(!scratch.path(&format!("out/{login}.pem")).exists());
    }
}

#[test]
fn a_revoked_certificate_is_on_the_crl() {
    let scratch = Scratch::with_ca("revoke");
    scratch.ok(&["client", "ca", "out", "sigen_inverter", "router.toml"]);
    scratch.ok(&["client", "ca", "out", "router", "router.toml"]);
    scratch.ok(&["revoke", "ca", "out/sigen_inverter.pem"]);
    assert!(!verifies(&scratch, "out/sigen_inverter.pem"));
    assert!(verifies(&scratch, "out/router.pem"));

    // A replacement for the same login is a new certificate, and is fine.
    scratch.ok(&["client", "ca", "out", "sigen_inverter", "router.toml"]);
    assert!(verifies(&scratch, "out/sigen_inverter.pem"));

    // The CRL lasts 20 years, so it can't go out of date and lock everyone
    // out.
    let crl = openssl(
        &["crl", "-in", "ca/crl.pem", "-noout", "-nextupdate"],
        &scratch.0,
    );
    let crl_year: i32 = crl.trim().rsplit(' ').nth(1).unwrap().parse().unwrap();
    let now = Command::new("date").args(["-u", "+%Y"]).output().unwrap();
    let this_year: i32 = String::from_utf8_lossy(&now.stdout).trim().parse().unwrap();
    assert!(crl_year - this_year >= 19, "the CRL expires in {crl_year}");
}

#[test]
fn the_ca_key_comes_from_1password_when_the_folder_has_none() {
    let scratch = Scratch::with_ca("vault");
    // As for a real CA: the key goes in the vault, and the local copy goes.
    let vault_key = scratch.path("vault-ca.key");
    fs::rename(scratch.path("ca/ca.key"), &vault_key).unwrap();
    let log = scratch.path("op.log");
    let op = scratch.path("op");
    fs::write(
        &op,
        format!(
            "#!/bin/sh\n\
             echo \"$*\" >> '{log}'\n\
             [ \"$1 $2 $3 $4 $5\" = \"document get tls-ca --vault Smart Home Hub\" ] || exit 1\n\
             cat '{key}'\n",
            log = log.display(),
            key = vault_key.display(),
        ),
    )
    .unwrap();
    fs::set_permissions(&op, fs::Permissions::from_mode(0o755)).unwrap();

    let output = scratch.run_with(
        &["client", "ca", "out", "sigen_inverter", "router.toml"],
        &[("OP", &op)],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(verifies(&scratch, "out/sigen_inverter.pem"));
    assert_eq!(
        fs::read_to_string(&log).unwrap().trim(),
        "document get tls-ca --vault Smart Home Hub"
    );
    // The key was used from a temporary file, which is gone, and wasn't
    // copied anywhere else.
    assert_eq!(fs::read_dir(scratch.path("tmp")).unwrap().count(), 0);
    assert!(!scratch.path("ca/ca.key").exists());
    let key = fs::read_to_string(&vault_key).unwrap();
    for dir in ["ca", "out"] {
        for entry in fs::read_dir(scratch.path(dir)).unwrap() {
            let path = entry.unwrap().path();
            if path.is_file() {
                assert_ne!(
                    fs::read_to_string(&path).unwrap_or_default(),
                    key,
                    "{path:?}"
                );
            }
        }
    }
}

#[test]
fn a_key_that_isnt_the_cas_is_refused() {
    let scratch = Scratch::with_ca("wrong-key");
    let other = Scratch::with_ca("wrong-key-other");
    fs::copy(other.path("ca/ca.key"), scratch.path("ca/ca.key")).unwrap();
    let output = scratch.run(&["client", "ca", "out", "router", "router.toml"]);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("doesn't match"));
    assert!(!scratch.path("out/router.pem").exists());
}

#[test]
fn a_ca_is_never_replaced() {
    let scratch = Scratch::with_ca("replace");
    let before = fs::read(scratch.path("ca/ca.pem")).unwrap();
    let output = scratch.run(&["ca", "ca"]);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("already has a CA"));
    assert_eq!(fs::read(scratch.path("ca/ca.pem")).unwrap(), before);
}

#[test]
fn server_names_and_addresses_are_checked() {
    let scratch = Scratch::with_ca("server");
    for args in [
        &["server", "ca", "out", "mosquitto", "--ip", "192.0.2.300x"][..],
        &["server", "ca", "out", "mosquitto", "--dns", "bad name"],
        &["server", "ca", "out", "Mosquitto", "--dns", "mosquitto"],
        &["server", "ca", "out", "mosquitto"],
    ] {
        let output = scratch.run(args);
        assert!(!output.status.success(), "{args:?} was accepted");
    }
    assert!(!scratch.path("out/mosquitto.pem").exists());
}
