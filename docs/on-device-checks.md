# On-device checks for the ESP32 firmware

WP7 built the firmware without a board, and the security work
(`docs/security.md`, decisions 57–65) added TLS, encrypted NVS, provisioning
and signed images, also without one. So everything here is still unchecked.
This is the only detailed list of them: `docs/cutover.md`'s bench section
gives the order to run them in, and links here. Each item says what to check
and what the firmware relies on.

Ground rules while doing them: use the spare dev board (SKU 28972) first,
point it at `fake-modbus` and the dev Mosquitto on the Mac, never at the real
inverter while the old logger runs, and never on a LAN with the inverter until
the cutover: use the [bench network](#bench-network). Flashing commands are in
`firmware/sigen-esp32/README.md`.

## Open tasks for Zach

- [x] **Check the W5500 pinout on the boards that arrive.** WP7 took the pins
  from Waveshare's wiki and the board's schematic, which agree (MISO 12,
  MOSI 11, SCLK 13, CS 14, RST 9, INT 10; `firmware/sigen-esp32/src/net.rs`).
  Before the first flash, check them against the documentation or silkscreen
  that comes with both boards (SKU 28972 and the PoE SKU 28771), in case the
  board revision differs. If they don't match, change `src/net.rs` and
  rebuild before flashing.
  Done 2026-12-31: neither board came with documentation. The two are the
  same board, and the PoE SKU only adds a PoE module shipped separately, to
  be fitted to the board's PoE header. The silkscreen labels the header pins only, and
  leaves IO9–IO14 off the headers, which fits the W5500 using them on the
  board. It can't show which of them is which, so the
  [W5500 pins](#board) check on the bench is what confirms the mapping. A
  wrong pin there fails safely: the driver doesn't start or the link stays
  down.

## Bench network

The board must never share a network with the real inverter before the
cutover. A board that loses `fake-modbus` for 120s sweeps its own /24 for port
502 (rediscovery), and on the home LAN that finds the inverter and reads its
identity block while the old logger is polling it. So the board is cabled
straight to the Mac, and the Mac gives it a network of its own. Nothing below
has been tried with a board yet: adjust it on the day, and fix this section.

You need the board on USB-C (power, console and flashing), and an Ethernet
cable from the board to an Ethernet port on the Mac that isn't on the home LAN
(a USB-C Ethernet adapter if the built-in port is). Run everything from the
repo's root.

1. **Internet Sharing.** System Settings → General → Sharing → Internet
   Sharing → ⓘ: share the connection from Wi-Fi to the Ethernet port the board
   is on, then turn it on. macOS then gives that port a private /24 with a
   DHCP server, and NATs it out through Wi-Fi, so SNTP works. The Mac's
   address on it is the bench address:

   ```sh
   BENCH_IP=$(ifconfig bridge100 | awk '/inet /{print $2}')   # usually 192.168.2.1
   ```

   NAT means the board could reach the home LAN if it were given an address
   there. Never give a bench build or the mailbox a Modbus host but
   `$BENCH_IP`. Rediscovery only sweeps the board's own /24, where the Mac is
   the only other host.
2. **The dev stack**, with the router: `make dev-up-router` (and `make
   dev-up-ha` for the Home Assistant checks).
3. **A broker certificate that names the bench address.** The board checks
   that the broker's certificate names the address it dialled, and the dev
   broker's names only `mosquitto`, `localhost` and `127.0.0.1`. It's baked
   into the dev broker's image, so make it again and rebuild:

   ```sh
   rm dev/certs/mosquitto.pem dev/certs/mosquitto.key
   deploy/scripts/make-certs server dev/certs/ca dev/certs mosquitto \
       --dns mosquitto --dns localhost --ip 127.0.0.1 --ip "$BENCH_IP"
   deploy/scripts/make-certs show dev/certs/mosquitto.pem   # the SAN has $BENCH_IP
   make dev-up-router
   ```

4. **The broker on the bench address.** Docker here is Colima, whose VM
   doesn't have the Mac's addresses, so a Compose port can't be published on
   `$BENCH_IP`. Relay it on the Mac instead (`brew install socat`). TLS still
   runs end to end, between the board and the broker:

   ```sh
   socat TCP-LISTEN:18883,bind="$BENCH_IP",reuseaddr,fork TCP:127.0.0.1:18883
   ```

   (18883 is `.env`'s `MQTT_PORT`.)
5. **`fake-modbus` on the bench address**, at port 502, which is the only
   port the firmware dials. macOS lets only root bind a port below 1024 to
   a particular address (checked: `Permission denied` on 127.0.0.1:502), so
   it runs under `sudo`. Its control port stays on loopback. It replays the
   day the end-to-end bench test uses (`make archive-sync DAYS=20261018`):

   ```sh
   cargo build -p fake-modbus
   sudo target/debug/fake-modbus replay --archive ../data/sigen-archive \
       --start 2026-10-17T23:00:00Z --bind "$BENCH_IP:502"
   ```
6. **The image server**, for the OTA checks. A static server on the bench
   address, at the bench build's `FIRMWARE_BASE_URL`:

   ```sh
   mkdir -p ../data/bench/www/firmware/sigen-esp32
   python3 -m http.server 8080 --bind "$BENCH_IP" --directory ../data/bench/www
   ```

   It lists directories, which is harmless here: images hold nothing secret.
   The refusal checks that need a server that misbehaves on purpose (a
   truncated download, no `Content-Length`, a redirect) need a small server
   of their own, written on the day.
7. **The bench build.** Its config, outside the repo, in
   `../data/bench/firmware.env`:

   ```sh
   SIGEN_MQTT_HOST=<BENCH_IP>
   SIGEN_MQTT_PORT=18883
   SIGEN_MQTT_CA_FILE=<the repo's absolute path>/dev/certs/ca.pem
   FIRMWARE_BASE_URL=http://<BENCH_IP>:8080/firmware/
   SIGEN_MODBUS_HOST=<BENCH_IP>
   ```

   Sign it with a throwaway key, and move the image out of `out/` straight
   away, so it's never taken for a production image of the same name:

   ```sh
   firmware/sigen-esp32/scripts/sign-image --new-key ../data/bench/signing-key.pem
   set -a && . ../data/bench/firmware.env && set +a &&
       SIGEN_SIGNING_KEY=$PWD/../data/bench/signing-key.pem make firmware-image
   mv firmware/sigen-esp32/out/* ../data/bench/
   ```

   Flash it with the README's first-flash commands (the image from
   `../data/bench/`), and provision it from the dev CA:

   ```sh
   make firmware-provision CA=dev/certs/ca PROVISION_ARGS="--modbus-host $BENCH_IP"
   ```

8. **Check what's listening**, before plugging the board in:

   ```sh
   lsof -nP -iTCP -sTCP:LISTEN | grep -E ':(502|8080|18883|15021) '
   ```

   Every line must be `127.0.0.1` or `$BENCH_IP`, never `*`. Who can reach
   what: only hosts on the board's cable. The broker wants a client
   certificate from the dev CA, `fake-modbus` has no login but serves fake
   data, and the image server serves images, which hold nothing secret.
   Nothing on the home LAN routes to the bench network.

Afterwards, stop `socat`, `fake-modbus` and the image server, and turn
Internet Sharing off. The bench address in the dev broker's certificate is
harmless, but to drop it: delete `dev/certs/mosquitto.*`, then `make
dev-certs` and `make dev-up`.

## Flash and layout

- [ ] **Before the first flash, know that it burns an eFuse.** The first boot
  writes a random HMAC key into eFuse key block 5 and read-protects it
  (decision 58). It's irreversible, and harmless to everything else, but do
  it on the spare dev board first. Check with `espefuse.py summary` (from
  the `.embuild` Python environment) before and after: before, `BLOCK_KEY5`
  is empty and `KEY_PURPOSE_5` is `USER`; after, `KEY_PURPOSE_5` is
  `HMAC_UP` and the block is read-protected. No other eFuse changes: no
  `SPI_BOOT_CRYPT_CNT`, no `SECURE_BOOT_EN`, no download-mode or JTAG bits.
- [ ] **First USB flash** follows the README: erase `nvs` and `otadata`, then
  write this crate's bootloader and `partitions.bin`, not `espflash`'s
  built-in ones, and the **signed** image at `ota_0`. Check the boot log's partition table: `nvs`
  at 0x9000, `otadata` at 0x1E000, `ota_0` at 0x20000 and `ota_1` at 0x620000
  (6MB each), `coredump` at 0xC20000 and `spare` at 0xC60000, ending at 16MB.
- [ ] The boot log says it's running from `ota_0`, and `ota_state` is `ok`.
- [ ] The bootloader has rollback on: its log mentions the app rollback
  support, or `espflash` reads `otadata` as expected after the OTA checks
  below.
- [ ] Flash size is detected as 16MB, and the app's size leaves room in its
  6MB slot.
- [ ] **An unsigned image stops at start-up**, as ESP-IDF's check means it
  to (decision 65): flash the ELF with `espflash flash` once, see the abort
  ("This app is not signed…") before NVS is opened, and see that `espefuse`
  shows nothing new burned. Then flash the signed `.bin`, which boots.

## Encrypted NVS and provisioning

- [ ] **NVS opens encrypted**: the first boot logs the HMAC key being
  generated, the next ones "HMAC Key already present", and NVS works
  (the serial is saved and read back).
- [ ] **A raw read shows ciphertext**: after provisioning, `espflash
  read-flash 0x9000 0x15000 nvs.bin`, and neither the certificate's PEM
  header nor the Modbus host appears in it (`strings`). Delete `nvs.bin`.
- [ ] **Provisioning**: `make firmware-provision CA=<dev CA folder>
  PROVISION_ARGS="--modbus-host <fake-modbus address>"`, then reset. The log
  names the keys set (`tls_cert, tls_key, modbus_host`), never values; the
  board logs in to the dev broker as `sigen_inverter` (the broker's log
  says `u'sigen_inverter'`); `espflash read-flash` at `spare`'s offset shows
  `0xFF` (the mailbox was erased); and a reset after that doesn't apply it
  again.
- [ ] **A damaged record is refused and erased**: write a record with a
  byte changed (`device-provision write`, then edit it), reset, and see the
  error in the log, the mailbox erased, and NVS unchanged.
- [ ] **An unprovisioned board** (NVS erased, mailbox empty) logs that it has
  no certificate, polls and buffers, and the broker refuses it every 5s.
  Provisioning it and resetting brings it online, with the buffer replayed.
- [ ] **Replacing the certificate**: provision again, reset, and the board
  logs in with the new certificate. Revoke the old one with `make-certs
  revoke`, restart the broker, and a board still holding the old one is
  refused.

## TLS

- [ ] **The broker is verified by its IP address**: the board connects to
  the dev broker by the Mac's LAN IP, with a server certificate whose SAN
  has that IP. With a server certificate that doesn't name it, or one from
  another CA, the connection fails during the handshake.
- [ ] **Certificate dates aren't checked**, on purpose (decision 57): with a
  server certificate already expired (make one with `openssl ca -enddate`
  in the past), the board still connects.
- [ ] **Memory**: `free_heap_bytes` after the first TLS connection, against
  the same figure from the WP7 build without TLS. The largest free internal
  block (`heap_caps_get_largest_free_block(MALLOC_CAP_INTERNAL)` in a debug
  build) stays comfortably above what a handshake needs (tens of KB).
- [ ] **Handshake time**: from `MQTT_EVENT_BEFORE_CONNECT` to `Connected`,
  with debug logging. A few hundred milliseconds is expected.

## Board

- [ ] **PSRAM**: 8MB octal is found at boot, and the 6MB ring buffer
  allocation succeeds ("no room in PSRAM" would stop start-up). Note the
  `free_heap_bytes` reading after start-up.
- [ ] **W5500 pins** (`src/net.rs`, from Waveshare's wiki and schematic): the
  driver starts, the link comes up on a switch port, and DHCP gives an
  address.
- [ ] The Ethernet MAC is the chip's own (derived from eFuse), and stays the
  same across reboots, so the DHCP reservation holds. On the bench network,
  `/var/db/dhcpd_leases` on the Mac shows it against the address it got.
- [ ] Ethernet over PoE on the production board (SKU 28771), and that the
  switch port gives 802.3af. On the bench only with a PoE injector between
  the board and the Mac. Otherwise it's checked at the cutover, when the
  board goes on its switch port (`docs/cutover.md`, step C9).
- [ ] `reset_reason` reads `power_on` after a power cycle and `software`
  after a reboot.

## Against `fake-modbus` and the dev broker

Use the bench build, on the [bench network](#bench-network): its
`SIGEN_MQTT_HOST`, `SIGEN_MODBUS_HOST` and `FIRMWARE_BASE_URL` are all the
Mac's bench address.

- [ ] **The SNTP gate**: with SNTP blocked, it connects to MQTT and says
  `online`, but polls nothing and publishes no telemetry. It starts once
  SNTP is allowed.
- [ ] **Payloads** match `sigen-sim`'s for the same `fake-modbus` replay: the
  router stores them with no rejected messages, and the fields, tiers and
  timing are the same.
- [ ] **Availability and the Last Will**: `online` (retained) after connect;
  `offline` from the Last Will when the Ethernet cable is pulled (after about
  22s, 1.5 × the 15s keep-alive); `offline` straight away before a planned
  reboot.
- [ ] **A publish fails while disconnected**: stop Mosquitto, and telemetry
  goes into the ring buffer (`buffer_samples` grows), not into `esp-mqtt`'s
  outbox.
- [ ] **Buffer and replay across a broker restart**, with real PSRAM: stop
  Mosquitto for 10 minutes or more, start it again, and check the backlog
  replays at about 20 messages a second while live data keeps flowing, with
  no gap in the database and no rejected messages.
- [ ] **Retained commands are dropped**: publish a retained OTA command to
  `cmd/sigen_inverter/ota` as `admin`, and check the device logs it as
  refused and does nothing.
- [ ] **Degraded mode**: stall `fake-modbus`, and check the probes every 30s
  with a 2s timeout, and that `modbus_dead_ticks` counts.
- [ ] **The hourly recycle** shows in `modbus_recycles`, not
  `modbus_reconnects`.
- [ ] **NVS**: the serial is saved after the first identity read and survives
  a reboot; `modbus_host` and `sample_period` provisioned through the
  mailbox (README) take effect on the boot that applies them, and a
  `--settings-only` record (`--sample-period 2`, say) leaves the serial and
  the certificate alone: the board still logs in afterwards.

## Watchdog

- [ ] **A stuck loop resets the board**: a debug build that stops feeding
  the watchdog resets after 300s, with `reset_reason` `task_watchdog` and a
  core dump in the `coredump` partition.
- [ ] **A slow Modbus read doesn't**: with `fake-modbus` delaying every
  response by just under 2s, the board keeps running.
- [ ] **Rediscovery's sweep doesn't** either. Check it on the bench network,
  whose /24 holds only the Mac, so the sweep can only find `fake-modbus`:
  stall it (`echo stall | nc 127.0.0.1 15021`) for over 120s. Never on the
  home LAN before the cutover. It
  takes up to about 13s for the sweep, plus up to 26s for each host that
  answers on port 502 (`src/scanner.rs`), against the 300s watchdog.
- [ ] **A TLS reconnect doesn't**: stop the dev broker for a minute, then
  start it, with telemetry flowing. The board reconnects (each attempt a TLS
  handshake, in `esp-mqtt`'s task), and the main loop's pass times
  (debug log) stay short: no publish waits for a handshake (decision 64).

## OTA and rollback

Serve images from a static server on the Mac, at the bench build's
`FIRMWARE_BASE_URL` + `sigen-esp32/`, and send commands as `admin` on
`cmd/sigen_inverter/ota` (or through the router on `ha/sigen_inverter/set`).

Images are signed (`make firmware-image`). Use a throwaway signing key on the
bench (`scripts/sign-image --new-key`), and flash the first image signed with
it.

- [ ] **A good update**: version N+1, signed with the same key, downloads while telemetry keeps flowing,
  installs, says `offline`, reboots into `ota_1`, reports `ota_state`
  `pending_verify`, and after 5 healthy minutes is marked valid and reports
  `ok`. A reboot after that stays on `ota_1`.
- [ ] **Refusals**, each leaving the running image alone: a wrong SHA-256; a
  truncated download (server stops early); no `Content-Length`; a 404; an
  image whose header says another version; another project's image; a URL
  outside `sigen-esp32/`; a redirect; an image bigger than the slot; a second command
  while one is downloading; a command while the image is still pending
  verify. And, for signing: an unsigned image, and one signed with a
  different key (each with a correct SHA-256), both refused at
  `esp_ota_end()` with the signature error.
- [ ] **A key change**: an image signed with both the old and a new key
  installs; after it, an image signed with only the new key installs, and
  one signed with only the old key doesn't.
- [ ] **A bad image rolls back on a reset**: an image that panics at start-up
  boots once, resets, and the bootloader goes back to the previous slot, which
  then reports `ota_state` `rolled_back`.
- [ ] **A bad image rolls back on the watchdog**: an image whose main loop
  hangs is reset by the watchdog and rolled back.
- [ ] **An image that never gets healthy rolls back after 30 minutes**
  (decision 56): one built with a broker address nothing answers on runs, never connects,
  and after 30 minutes marks itself invalid and reboots into the previous
  image.
- [ ] **A broker outage straight after an update** shorter than 30 minutes
  doesn't roll it back, and the 5 minutes start again when the broker is back.

## The production board, before the cutover

The PoE board (SKU 28771), once the spare has passed everything above. Its
first boot burns its eFuse too.

- [ ] **A short bench run**: the bench build, flashed and provisioned as for
  the spare. It boots, gets a link and an address on the bench network, logs
  in to the dev broker and publishes what `fake-modbus` serves.
- [ ] **Its Ethernet MAC**, from `/var/db/dhcpd_leases`, for its DHCP
  reservation (`docs/cutover.md`, step A5). Write it in `../data/cutover/`,
  not in the repo.
- [ ] **The production flash.** From here until the cutover, its Ethernet
  stays unplugged: it's provisioned with the inverter's address. The
  README's first-flash commands, with the production image (`docs/cutover.md`,
  step A11). Erasing `nvs` and `otadata` also clears the bench run's
  certificate and settings. Then provision it from the hub's CA:

  ```sh
  make firmware-provision CA=<the hub's CA folder> PROVISION_ARGS="--modbus-host <the inverter's wired address>"
  ```

  Reset it, and with `espflash monitor` check: it's running from `ota_0`;
  "HMAC Key already present"; the provisioning log names `tls_cert, tls_key,
  modbus_host`; and there's no link. Power it off, and keep it unplugged from
  any network until step C9 of the cutover.
