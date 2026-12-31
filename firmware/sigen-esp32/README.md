# sigen-esp32

The Sigenergy inverter logger's firmware, for the Waveshare ESP32-S3-ETH
(ESP32-S3R8: 8MB octal PSRAM, 16MB flash, W5500 Ethernet). All of its logic
is `devices/sigen-core`, tested on the desktop. This crate is the board under
it: `esp-idf-svc` (std, ESP-IDF underneath) implementing `sigen-core`'s
traits, and the main loop that drives the engine. `tools/sigen-sim` is the
same thing on a desktop.

It's outside the workspace, because it has its own target and toolchain.
`make check` never builds it.

| File | What |
|---|---|
| `src/main.rs` | Start-up, and the main loop: `step()`, wait, MQTT events, the watchdog |
| `src/board.rs` | The clock (SNTP) and the Modbus socket |
| `src/scanner.rs` | Rediscovery's sweep of the device's own /24 |
| `src/mqtt.rs` | `esp-mqtt`: QoS 1, the Last Will, fail while disconnected, done at the `PUBACK` |
| `src/store.rs` | NVS, encrypted: the device's credential and its settings |
| `src/provision.rs` | The provisioning mailbox, read at boot |
| `src/ota.rs` | OTA updates, rollback, and the board's `System` |
| `src/net.rs` | W5500 Ethernet, with its pins |
| `src/sys.rs` | The few raw ESP-IDF calls, and every `unsafe` |
| `src/config.rs` | The build-time config |
| `partitions.csv` | The flash layout |
| `sdkconfig.defaults` | ESP-IDF's settings, including the eFuse one |
| `scripts/provision` | Provisions a board over USB (`make firmware-provision`) |
| `scripts/sign-image` | Signs an image (`make firmware-image` runs it) |

## Building

Install the toolchain first (`docs/toolchain.md`). Then, from the repo root:

```sh
make firmware-build      # cargo build --release, and checks partitions.csv
make firmware-image      # also writes out/<version>.bin and its .sha256 (needs espflash)
```

The first build downloads ESP-IDF and its tools into `.embuild/` (over 1GB,
gitignored), which takes a while.

The broker's address, the hub's CA certificate (`ca.pem`, public) and the
firmware server are compiled in from the environment (`.env.example`).
Nothing secret is: the device's MQTT login is a client certificate in its
encrypted NVS, put there over USB ([Provisioning](#provisioning)). Without
them the build still works, warns, and the image can't connect to anything.
A real build:

```sh
cp firmware/sigen-esp32/.env.example firmware/sigen-esp32/.env   # then fill it in
set -a && . firmware/sigen-esp32/.env && set +a && make firmware-image
```

**Every image is signed** (decision 65): `make firmware-image` signs it with
`scripts/sign-image`, using the `firmware-signing` document in 1Password, or
the file `SIGEN_SIGNING_KEY` names (a throwaway one for a test build:
`scripts/sign-image --new-key <file>`). An update is installed only if it's
signed with a key in the running image's own signature block, and **an
unsigned image of this firmware stops at start-up** (ESP-IDF's check, since
without a signature it could never take an update). So never flash the ELF
from `make firmware-build`: flash `out/<version>.bin`.

The version is `version` in `Cargo.toml`. It's in the image's header, and an
OTA update refuses an image whose header doesn't name `sigen-esp32` at the
command's `version`. So bump it before each release.

## Flashing (bench checks only)

The spare board was flashed with these on 2026-12-31, and the production
board hasn't been yet. These are the commands the on-device checks
(`docs/on-device-checks.md`) use. The first flash must be over USB, and
must write this crate's bootloader and partition table, not `espflash`'s
built-in ones: the built-in bootloader has no rollback, and the built-in table
has no OTA slots. Neither can be changed over the air afterwards.

**The first boot burns an eFuse.** NVS is encrypted with keys derived from an
HMAC key in eFuse key block 5, and the first boot of this firmware on a board
writes that key (random, never known to anyone) and read-protects it
(decision 58). It can't be undone. Every board this firmware runs on gets
one, the spare dev board included. USB flashing works as before afterwards.

```sh
T=firmware/sigen-esp32/target/xtensa-esp32s3-espidf/release
O=firmware/sigen-esp32/out
# NVS and otadata are erased: an encrypted NVS can't start from a plaintext
# one (a new board's demo firmware may have left one), and an empty otadata
# boots ota_0.
espflash erase-region 0x9000 0x15000     # nvs
espflash erase-region 0x1E000 0x2000     # otadata
espflash write-bin 0x0 $T/bootloader.bin
espflash write-bin 0x8000 $T/partitions.bin
espflash write-bin 0x20000 $O/<version>.bin   # the signed image, into ota_0
make firmware-provision CA=<ca folder>        # its client certificate, into the mailbox
espflash monitor
```

The offsets are `partitions.csv`'s. `make firmware-build` writes
`partitions.bin` next to the bootloader.

To flash from a Mac other than the one with the build and the CA, see
`docs/cutover.md`, "USB on another Mac": the images are copied over, and
provisioning records are made here with `scripts/provision --out`.

After that, updates go over the air: copy `out/<version>.bin` (signed) and
its `.sha256` into the hub's `firmware/sigen-esp32/` folder, then send the OTA
command to `ha/sigen_inverter/set`.

## Provisioning

NVS is encrypted with a key only the chip knows, so nothing on the Mac can
write it. Instead the Mac writes a provisioning record into the first 4KB of
the `spare` partition (the mailbox), and the firmware moves it into NVS on its
next boot, reads it back, and erases the mailbox (decisions 58 and 63). With
the board on USB:

```sh
make firmware-provision CA=<ca folder>
make firmware-provision CA=<ca folder> PROVISION_ARGS="--modbus-host <address> --sample-period 2"
```

Then reset the board. The log says which keys it set, never their values.

- **Every run makes a new client certificate and key** for `sigen_inverter`,
  from the hub's CA (its key comes from 1Password). The key is kept nowhere
  but the board. The certificate stays in the CA folder's `issued/`, so it
  can be revoked (`deploy/scripts/make-certs revoke`) if the board is lost.
- **A board without a certificate** runs as if the broker were down: it polls
  and buffers, and every connection attempt is refused. Provision it and
  reset it.
- **To replace the certificate**, run it again: the new one replaces the old
  in NVS. Revoke the old one if it might be out there.
- **To change only a setting**, without a new certificate (no CA, and no
  1Password): `make firmware-provision PROVISION_ARGS="--settings-only
  --sample-period 2"` (or `--modbus-host <address>`). The board keeps its
  certificate.

## Settings in NVS

The `sigen` namespace, encrypted (see `src/store.rs`):

| Key | Type | What |
|---|---|---|
| `tls_cert`, `tls_key` | blob | The device's client certificate and key: its MQTT login |
| `modbus_host` | string | The inverter's address. Overrides the build's `SIGEN_MODBUS_HOST` |
| `sample_period` | u8 | 1 (1Hz, the default) or 2 (0.5Hz) |
| `serial` | string | Written by the firmware on the first identity read. Rediscovery needs it |

V1 has no command for changing them, so all but `serial` arrive through the
mailbox (above), with the board on USB. A record changes only the keys it
sets, so `serial` survives. Changing the sample rate needs no new firmware.
