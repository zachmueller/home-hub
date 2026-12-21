//! `acl-gen`: write Mosquitto's `acl_file` from the router's config.
//!
//! ```text
//! acl-gen <router.toml>            # print the acl_file
//! acl-gen --logins <router.toml>   # print every broker login, one a line
//! ```

use std::path::Path;

use anyhow::{Result, bail};
use router::config::Config;

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        [path] if !path.starts_with('-') => {
            print!("{}", acl_gen::generate(&Config::load(Path::new(path))?));
        }
        ["--logins", path] => {
            for login in acl_gen::logins(&Config::load(Path::new(path))?) {
                println!("{login}");
            }
        }
        _ => bail!("usage: acl-gen [--logins] <router.toml>"),
    }
    Ok(())
}
