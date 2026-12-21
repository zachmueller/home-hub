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
| `src/store.rs` | NVS |
| `src/ota.rs` | OTA updates, rollback, and the board's `System` |
| `src/net.rs` | W5500 Ethernet, with its pins |
| `src/sys.rs` | The few raw ESP-IDF calls, and every `unsafe` |
| `src/config.rs` | The build-time config |
| `partitions.csv` | The flash layout |
| `sdkconfig.defaults` | ESP-IDF's settings |

## Building

Install the toolchain first (`docs/toolchain.md`). Then, from the repo root:

```sh
make firmware-build      # cargo build --release, and checks partitions.csv
make firmware-image      # also writes out/<version>.bin and its .sha256 (needs espflash)
```

The first build downloads ESP-IDF and its tools into `.embuild/` (over 1GB,
gitignored), which takes a while.

The broker's address, the firmware server and the MQTT password are compiled
in from the environment (`.env.example`). Without them the build still works,
warns, and the image can't connect to anything. A real build:

```sh
cp firmware/sigen-esp32/.env.example firmware/sigen-esp32/.env   # then fill it in
op run --env-file=firmware/sigen-esp32/.env -- make firmware-image
```

The version is `version` in `Cargo.toml`. It's in the image's header, and an
OTA update refuses an image whose header doesn't name `sigen-esp32` at the
command's `version`. So bump it before each release.

## Flashing (bench checks only)

Nothing is flashed in WP7. These are the commands the on-device checks
(`docs/on-device-checks.md`) will use. The first flash must be over USB, and
must write this crate's partition table and bootloader, not `espflash`'s
built-in ones: the built-in bootloader has no rollback, and the built-in table
has no OTA slots. Neither can be changed over the air afterwards.

```sh
T=firmware/sigen-esp32/target/xtensa-esp32s3-espidf/release
espflash flash --chip esp32s3 --flash-size 16mb \
    --bootloader $T/bootloader.bin \
    --partition-table firmware/sigen-esp32/partitions.csv \
    --erase-parts otadata \
    $T/sigen-esp32
espflash monitor
```

`--erase-parts otadata` makes it boot `ota_0`, where the image is written.

After that, updates go over the air: copy `out/<version>.bin` and its
`.sha256` into the hub's `firmware/sigen-esp32/` folder, then send the OTA
command to `ha/sigen_inverter/set`.

## Settings in NVS

The `sigen` namespace (see `src/store.rs`):

| Key | Type | What |
|---|---|---|
| `modbus_host` | string | The inverter's address. Overrides the build's `SIGEN_MODBUS_HOST` |
| `sample_period` | u8 | 1 (1Hz, the default) or 2 (0.5Hz) |
| `serial` | string | Written by the firmware on the first identity read. Rediscovery needs it |

V1 has no command for changing them, so they're written over USB: make an NVS
image with ESP-IDF's `nvs_partition_gen.py` and write it at the `nvs`
partition's offset. That replaces the whole partition, so include `serial`
if it's been saved already (the device publishes it as `serial_number`, so
it's in `sensor_text`). Keep the CSV out of the repo: it holds the inverter's
address and serial.

```csv
key,type,encoding,value
sigen,namespace,,
modbus_host,data,string,<the inverter's address>
serial,data,string,<the saved serial, if there is one>
sample_period,data,u8,2
```

```sh
IDF=firmware/sigen-esp32/.embuild/espressif/esp-idf/v5.5.5
python3 $IDF/components/nvs_flash/nvs_partition_generator/nvs_partition_gen.py \
    generate nvs.csv nvs.bin 0x15000
espflash write-bin 0x9000 nvs.bin
```

Changing the sample rate this way needs no new firmware, but it does need the
board on USB.
