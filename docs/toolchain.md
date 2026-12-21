# Toolchains

## Workspace (router, tools, `sigen-core`)

Stable Rust with `rustfmt` and `clippy`. `rust-toolchain.toml` selects it, so
`rustup` installs what's needed on first use.

## ESP32 firmware (`firmware/sigen-esp32`)

The ESP32-S3 is an Xtensa chip, which upstream Rust doesn't target. It needs
Espressif's toolchain, installed with `espup`:

```sh
# Build prerequisites for ESP-IDF (macOS)
brew install cmake ninja dfu-util

# Espressif's Rust toolchain (installs the `esp` channel under ~/.rustup)
cargo install espup --locked
espup install

# Linker wrapper and flasher used by the esp-idf build
cargo install ldproxy --locked
cargo install espflash --locked

# Project template, only needed to scaffold a new firmware crate
cargo install cargo-generate --locked
```

`espup install` writes `~/export-esp.sh`. Source it in each shell before
building the firmware:

```sh
. ~/export-esp.sh
```

None of this is needed for `make check`, which only builds the workspace.
