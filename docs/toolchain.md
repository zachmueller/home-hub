# Toolchains

## Workspace (router, tools, `sigen-core`)

Stable Rust with `rustfmt` and `clippy`. `rust-toolchain.toml` selects it, so
`rustup` installs what's needed on first use.

**OpenSSL 3 or later as `openssl`**, for `deploy/scripts/make-certs` and its
tests, which `make check` runs. macOS's own `/usr/bin/openssl` is LibreSSL,
which `make-certs` refuses. Homebrew's is OpenSSL, and comes first on the
`PATH` once installed:

```sh
brew install openssl
```

Optional: Mosquitto's command-line clients, to watch the broker as `admin`
(`mosquitto_sub` with `--cafile`, `--cert` and `--key`). Nothing in the repo
needs them: scripts that use them run them in the Mosquitto image.

```sh
brew install mosquitto
```

`psql` is optional too, for looking at the database by hand (`brew install
libpq`). The scripts run it in the TimescaleDB image.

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

# Optional: the project template, only for scaffolding a new firmware crate
# (sigen-esp32 was written by hand in the template's shape)
cargo install cargo-generate --locked
```

`dfu-util` is only for flashing over USB DFU, and `espflash` only for
flashing, for `make firmware-image` and for `make firmware-provision`.
Signing an image (`make firmware-image`) uses `espsecure.py`, and the bench
checks use `espefuse.py summary`. Both come with ESP-IDF's Python
environment in `.embuild/`, which the first build sets up, so nothing more
is installed for them. Building needs `espup`'s toolchain,
`ldproxy`, `cmake`, `ninja`, Python 3 and git.

`espup install` writes `~/export-esp.sh`. Source it in each shell before
building the firmware:

```sh
. ~/export-esp.sh
```

Then, from the repo root:

```sh
make firmware-build   # cargo build --release in firmware/sigen-esp32
make firmware-image   # also writes the OTA image and its .sha256
```

The first build downloads ESP-IDF (pinned to v5.5.5 in
`firmware/sigen-esp32/.cargo/config.toml`) and its tools into
`firmware/sigen-esp32/.embuild/`, over 1GB, which git ignores. `make
firmware-build` sources `~/export-esp.sh` itself.

None of this is needed for `make check`, which only builds the workspace.
