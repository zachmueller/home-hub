//! The generated `acl_file`s that are committed must match what the tool
//! writes from their configs today. If this fails, run `make acl`.

use std::path::Path;

use router::config::Config;

fn root() -> &'static Path {
    Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
}

fn check(config: &str, acl_file: &str) {
    let config = Config::load(&root().join(config)).unwrap();
    let committed = std::fs::read_to_string(root().join(acl_file)).unwrap();
    assert_eq!(
        committed,
        acl_gen::generate(&config),
        "{acl_file} is out of date: run `make acl`"
    );
}

#[test]
fn the_dev_brokers_acl_is_current() {
    check("dev/router.toml", "dev/mosquitto/acl_file");
}

#[test]
fn the_pis_acl_is_current() {
    check("deploy/router.toml", "deploy/mosquitto/acl_file");
}
