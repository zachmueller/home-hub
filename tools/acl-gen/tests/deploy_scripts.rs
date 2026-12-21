//! The deploy scripts that read secrets, run against a fake `op`.
//!
//! The real 1Password CLI is never run here. The stub answers
//! `op read op://<vault>/<item>/<field>` with `pw-<item>`, and fails for an
//! item called `missing`.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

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
        let dir = std::env::temp_dir().join(format!("home-hub-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    /// Writes the fake `op` and returns its path.
    fn fake_op(&self) -> PathBuf {
        let path = self.path("op");
        fs::write(
            &path,
            r#"#!/bin/sh
# A fake 1Password CLI for tests.
[ "$1" = "read" ] || { echo "fake op: unexpected command $1" >&2; exit 2; }
item=${2%/password}
item=${item##*/}
case "$2" in
    "op://Smart Home Hub/"*"/password") ;;
    *) echo "fake op: unexpected reference $2" >&2; exit 1 ;;
esac
[ "$item" != "missing" ] || { echo "fake op: no such item" >&2; exit 1; }
[ "$item" != "blank" ] || exit 0
echo "pw-$item"
"#,
        )
        .unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        path
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn make_env(scratch: &Scratch, template: &str) -> (Output, PathBuf) {
    let template_path = scratch.path("env.tpl");
    let output_path = scratch.path("env.out");
    fs::write(&template_path, template).unwrap();
    let output = Command::new(root().join("deploy/scripts/make-env"))
        .arg(&template_path)
        .arg(&output_path)
        .env("OP", scratch.fake_op())
        .output()
        .unwrap();
    (output, output_path)
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn make_env_fills_in_every_secret_reference_and_nothing_else() {
    let scratch = Scratch::new("make-env");
    let (output, path) = make_env(
        &scratch,
        "# A comment that mentions CHANGE_ME and op://x/y/z stays as it is.\n\
         HUB_BIND_IP=192.0.2.10\n\
         \n\
         PG_ROUTER_PASSWORD=op://Smart Home Hub/pg-router/password\n\
         MQTT_ROUTER_PASSWORD=op://Smart Home Hub/mqtt-router/password\n\
         PG_DATABASE=telemetry\n",
    );
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        "# A comment that mentions CHANGE_ME and op://x/y/z stays as it is.\n\
         HUB_BIND_IP=192.0.2.10\n\
         \n\
         PG_ROUTER_PASSWORD=pw-pg-router\n\
         MQTT_ROUTER_PASSWORD=pw-mqtt-router\n\
         PG_DATABASE=telemetry\n"
    );
    // It holds passwords, so only its owner may read it.
    let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
}

#[test]
fn make_env_reads_every_secret_in_the_committed_example() {
    // Every op:// line in deploy/.env.example follows the vault layout the
    // stub (and the real vault) expects.
    let scratch = Scratch::new("make-env-example");
    let example = fs::read_to_string(root().join("deploy/.env.example")).unwrap();
    let filled = example.replace("CHANGE_ME", "192.0.2.10");
    let (output, path) = make_env(&scratch, &filled);
    assert!(output.status.success(), "{}", stderr(&output));
    let written = fs::read_to_string(&path).unwrap();
    assert!(!written.contains("op://Smart Home Hub"), "{written}");
    for line in [
        "PG_OWNER_PASSWORD=pw-pg-postgres",
        "PG_ROUTER_PASSWORD=pw-pg-router",
        "PG_ANALYST_PASSWORD=pw-pg-analyst",
    ] {
        assert!(written.lines().any(|l| l == line), "{line} is missing");
    }
    // Broker logins are client certificates, so there are no MQTT
    // passwords to fetch.
    assert!(!written.contains("MQTT_ROUTER_PASSWORD"), "{written}");
}

#[test]
fn make_env_refuses_a_template_that_still_has_placeholders() {
    let scratch = Scratch::new("make-env-placeholder");
    let example = fs::read_to_string(root().join("deploy/.env.example")).unwrap();
    let (output, path) = make_env(&scratch, &example);
    assert!(!output.status.success());
    assert!(stderr(&output).contains("CHANGE_ME"), "{}", stderr(&output));
    assert!(!path.exists(), "nothing is written");
}

#[test]
fn make_env_writes_nothing_if_a_secret_cannot_be_read() {
    for (reference, expected) in [
        ("op://Smart Home Hub/missing/password", "couldn't read"),
        ("op://Smart Home Hub/blank/password", "is empty"),
    ] {
        let scratch = Scratch::new("make-env-failure");
        let (output, path) = make_env(&scratch, &format!("A=1\nSECRET={reference}\n"));
        assert!(!output.status.success());
        assert!(stderr(&output).contains(expected), "{}", stderr(&output));
        assert!(!path.exists(), "nothing is written");
    }
}

#[test]
fn the_committed_example_has_no_real_values() {
    let example = fs::read_to_string(root().join("deploy/.env.example")).unwrap();
    for line in example.lines().filter(|l| l.contains("PASSWORD=")) {
        assert!(
            line.contains("=op://Smart Home Hub/"),
            "a password in the example isn't a 1Password reference: {line}"
        );
    }
    // The addresses that identify the house are placeholders.
    for name in ["HUB_BIND_IP", "PG_HBA_ANALYST_ADDRESS", "FIRMWARE_BASE_URL"] {
        let line = example
            .lines()
            .find(|l| l.starts_with(&format!("{name}=")))
            .unwrap();
        assert!(line.contains("CHANGE_ME"), "{line}");
    }
}
