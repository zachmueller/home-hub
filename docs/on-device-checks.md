# On-device checks for the ESP32 firmware

WP7 built the firmware without a board, and the security work
(`docs/security.md`, decisions 57–65) added TLS, encrypted NVS, provisioning
and signed images, also without one. The spare board passed every check
here on 2026-12-31, and the production board its own on 2027-01-01. What's
left is Ethernet over PoE: at the cutover (C9) the board got no power from
its switch port, so it runs from USB-C until that's fixed (an [open
task](#open-tasks-for-zach)).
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
- [ ] **Get the production board running on PoE**, with whoever set up the
  PoE switch. At the cutover (2027-01-01, C9) the board got no power from
  its switch port: no LEDs at all. It was the first time anything had been
  powered through its PoE module: both bench runs were on USB-C. Since then
  it runs from a USB-C charger, with its Ethernet in an ordinary (non-PoE)
  port on the router. Same LAN, same DHCP reservation, so it publishes as
  normal. Nothing has been tried on the PoE side yet. In this order:
  1. **The switch port**: is PoE on for it, and what does the switch say
     about it (power drawn, a detection or class fault, the PoE budget)? Is
     the cable at the switch end in a port that gives PoE?
  2. **The cable**: a known PoE device (a camera or access point) on the
     same cable and port. If that powers up, the switch and cable are fine
     and the fault is at the board. A cable with only two pairs wired, or a
     damaged one, can pass data and still fail PoE.
  3. **The module**: board out of its enclosure, Ethernet out first. Is the
     PoE module fully seated on the board's PoE header, the right way round,
     with no pin offset or bent pin? Does it have an LED of its own?
  4. **A PoE injector** on the bench, if the above doesn't settle it, as the
     box under [Board](#board) says.

  Never have USB-C and a powered PoE cable on the board at once: nothing
  here says the board isolates the two supplies. Unplugging it costs a minute
  or two of data each time (its buffer goes with the power). Once it works:
  plug it in with no USB-C, check it comes back `online` with its `states`
  and no rediscoveries, then tick the PoE box under [Board](#board).
  The real addresses and switch details are beside the repo, in
  `../data/cutover/poe-followup.md`.

## Bench network

The board must never share a network with the real inverter before the
cutover. A board that loses `fake-modbus` for 120s sweeps its own /24 for port
502 (rediscovery), and on the home LAN that finds the inverter and reads its
identity block while the old logger is polling it. So the board is cabled
straight to the Mac, and the Mac gives it a network of its own. First tried
with the spare board on 2026-12-31; the fixes from that day are in the steps.

You need the board on USB-C (power, console and flashing), and an Ethernet
cable from the board to an Ethernet port on the Mac that isn't on the home LAN
(a USB-C Ethernet adapter if the built-in port is). Run everything from the
repo's root.

Use a Mac without endpoint security software. On one that has it (a managed
work laptop, say), rediscovery's sweep looks like a port scan: on 2026-12-31
the laptop's agents silently dropped every new TCP connection from the board
after its first sweep, for at least 20 minutes, while pings and open
connections still worked. The board can be on a second Mac, with the dev
stack still on the first: see step 4.

1. **Internet Sharing.** First turn off IP on the board's port. IPv4: System
   Settings → Network → that port → Details… → TCP/IP: **Configure IPv4:
   Off**. Otherwise macOS runs its own DHCP client on the port, gives it a
   `169.254.x.x` address each time the board's link comes up, and from then
   on hands the board's DHCP broadcasts to the port, not to the bridge: the
   bench DHCP server never answers them (found 2026-12-31; turning Internet
   Sharing off and on clears it until the next link change). IPv6: the menu
   offers only Link-local only, not Off, which leaves the port an `fe80::`
   address on the board's cable. Turn it off with `sudo networksetup
   -setv6off "<the port's service name>"` (`networksetup
   -listallnetworkservices` lists them), and check that `networksetup
   -getinfo` says `IPv6: Off` and `ifconfig` shows no `inet6` on the port.
   Then System Settings → General → Sharing → Internet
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

   If the board is on a second Mac, keep the dev stack here and tunnel the
   broker to the second Mac's loopback, then relay from its bench address to
   that (so nothing listens beyond loopback and the bench address):

   ```sh
   ssh -N -R 127.0.0.1:18883:127.0.0.1:18883 <the other Mac>   # here
   socat TCP-LISTEN:18883,bind="$BENCH_IP",reuseaddr,fork TCP:127.0.0.1:18883   # there
   ```

   `fake-modbus`, the image server, flashing and the console then run on the
   second Mac. Make provisioning records here (`scripts/provision` with
   `--out`, so the CA key stays here), copy each one over, write it with
   `espflash write-bin`, and delete it: it holds the device's key.
5. **`fake-modbus` on the bench address**, at port 502, which is the only
   port the firmware dials. macOS lets only root bind a port below 1024 to
   a particular address (checked: `Permission denied` on 127.0.0.1:502), so
   it runs under `sudo`. Its control port stays on loopback, one port up
   (`127.0.0.1:503`, not the 15021 it has with its default port). It replays the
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
   truncated download, no `Content-Length`, a redirect, an image bigger
   than the slot) need a small server of their own. On 2026-12-31 it was a
   Python `ThreadingHTTPServer` in place of this one, serving the folder as
   usual plus `truncated/`, `nolength/`, `redirect/` and `big/` paths. It
   isn't in the repo.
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
   netstat -anp tcp | grep LISTEN | grep -E '\.(502|503|8080|18883) '
   ```

   (`lsof` without `sudo` doesn't show root's sockets, so it misses
   `fake-modbus`.) Every line must be `127.0.0.1` or `$BENCH_IP`, never `*`. Who can reach
   what: only hosts on the board's cable. The broker wants a client
   certificate from the dev CA, `fake-modbus` has no login but serves fake
   data, and the image server serves images, which hold nothing secret.
   Nothing on the home LAN routes to the bench network.

Afterwards, stop `socat`, `fake-modbus`, the image server, any packet
capture and the SSH tunnel, and turn Internet Sharing off. If the port is
needed for anything else, set its IPv4 and IPv6 back to automatic
(`networksetup -setdhcp` and `-setv6automatic`). The bench address in the dev broker's certificate is
harmless, but to drop it: delete `dev/certs/mosquitto.*`, then `make
dev-certs` and `make dev-up`.

## Flash and layout

- [x] **Before the first flash, know that it burns an eFuse.** The first boot
  writes a random HMAC key into eFuse key block 5 and read-protects it
  (decision 58). It's irreversible, and harmless to everything else, but do
  it on the spare dev board first. Check with `espefuse.py summary` (from
  the `.embuild` Python environment) before and after: before, `BLOCK_KEY5`
  is empty and `KEY_PURPOSE_5` is `USER`; after, `KEY_PURPOSE_5` is
  `HMAC_UP` and the block is read-protected. No other eFuse changes: no
  `SPI_BOOT_CRYPT_CNT`, no `SECURE_BOOT_EN`, no download-mode or JTAG bits.
  Done 2026-12-31 on the spare: exactly that, and nothing else changed
  (`WR_DIS` and `RD_DIS` gained only key block 5's bits).
- [x] **First USB flash** follows the README: erase `nvs` and `otadata`, then
  write this crate's bootloader and `partitions.bin`, not `espflash`'s
  built-in ones, and the **signed** image at `ota_0`. A board fresh from
  Waveshare runs a demo that stops `espflash` resetting it into the
  bootloader ("Failed to connect"): hold BOOT, press and release RESET,
  release BOOT, then pass `--before no-reset --after no-reset` to each
  `espflash` command so it stays there (and `ESPFLASH` to `make
  firmware-provision`, through a wrapper that adds them). Once this firmware
  runs, `--before usb-reset` works without the buttons. Check the boot log's partition table: `nvs`
  at 0x9000, `otadata` at 0x1E000, `ota_0` at 0x20000 and `ota_1` at 0x620000
  (6MB each), `coredump` at 0xC20000 and `spare` at 0xC60000, ending at 16MB.
  Done 2026-12-31 on the spare: the table was exactly that.
- [x] The boot log says it's running from `ota_0`, and `ota_state` is `ok`.
  Done 2026-12-31 on the spare.
- [x] The bootloader has rollback on: its log mentions the app rollback
  support, or `espflash` reads `otadata` as expected after the OTA checks
  below.
  Done 2026-12-31 on the spare: no log line with an empty `otadata`, but
  after the good update `otadata`'s second sector read `ota_seq` 2
  (`ota_1`), state 2 (valid), and both rollbacks below worked.
- [x] Flash size is detected as 16MB, and the app's size leaves room in its
  6MB slot.
  Done 2026-12-31 on the spare: the bench image is 1.1MB.
- [x] **An unsigned image stops at start-up**, as ESP-IDF's check means it
  to (decision 65): flash the ELF with `espflash flash` once, see the abort
  ("This app is not signed…") before NVS is opened, and see that `espefuse`
  shows nothing new burned. Then flash the signed `.bin`, which boots.
  Done 2026-12-31 on the spare, once `ota_0` was erased first (`espflash
  erase-region 0x20000 0x600000`, and `otadata`): it aborts straight after
  flash init, before NVS, and resets in a loop. The log says only `abort()
  was called`, not "This app is not signed". Erase the slot first: `espflash
  flash` erases only the sectors the image needs, and a signature block left
  from the slot's earlier image, in the next 4KB, made the unsigned image
  pass for signed. It started, and accepted updates signed with the old
  image's key. `espefuse` then showed nothing new burned.

## Encrypted NVS and provisioning

- [x] **NVS opens encrypted**: the first boot logs the HMAC key being
  generated, the next ones "HMAC Key already present", and NVS works
  (the serial is saved and read back).
  Done 2026-12-31 on the spare, but ESP-IDF 5.5 logs only `NVS partition
  "nvs" is encrypted` at info level, not "HMAC Key already present" (the
  first boot's lines weren't captured). The serial was saved once and read
  back on every boot after.
- [x] **A raw read shows ciphertext**: after provisioning, `espflash
  read-flash 0x9000 0x15000 nvs.bin`, and neither the certificate's PEM
  header nor the Modbus host appears in it (`strings`). Delete `nvs.bin`.
  Done 2026-12-31 on the spare: about 1.2KB written, with no PEM header, no
  address and not even the key names in clear.
- [x] **Provisioning**: `make firmware-provision CA=<dev CA folder>
  PROVISION_ARGS="--modbus-host <fake-modbus address>"`, then reset. The log
  names the keys set (`tls_cert, tls_key, modbus_host`), never values; the
  board logs in to the dev broker as `sigen_inverter` (the broker's log
  says `u'sigen_inverter'`); `espflash read-flash` at `spare`'s offset shows
  `0xFF` (the mailbox was erased); and a reset after that doesn't apply it
  again.
  Done 2026-12-31 on the spare.
- [x] **A damaged record is refused and erased**: write a record with a
  byte changed (`device-provision write`, then edit it), reset, and see the
  error in the log, the mailbox erased, and NVS unchanged.
  Done 2026-12-31 on the spare: "the provisioning record's checksum doesn't
  match: erasing it", and the settings were unchanged.
- [x] **An unprovisioned board** (NVS erased, mailbox empty) logs that it has
  no certificate, polls and buffers, and the broker refuses it every 5s.
  Provisioning it and resetting brings it online, with the buffer replayed.
  Done 2026-12-31 on the spare, except two details: the broker refused it
  about every 8s (the 5s wait plus the failed handshake), and the buffer
  can't be replayed after provisioning, because the reset that applies the
  record clears the PSRAM ring buffer.
- [x] **Replacing the certificate**: provision again, reset, and the board
  logs in with the new certificate. Revoke the old one with `make-certs
  revoke`, restart the broker, and a board still holding the old one is
  refused.
  Done 2026-12-31 on the spare. The first certificate's key went with the
  NVS erase, so the board's current certificate was revoked instead: the
  broker refused it ("certificate verify failed") until a new one was
  provisioned.

## TLS

- [x] **The broker is verified by its IP address**: the board connects to
  the dev broker by the Mac's LAN IP, with a server certificate whose SAN
  has that IP. With a server certificate that doesn't name it, or one from
  another CA, the connection fails during the handshake.
  Done 2026-12-31 on the spare: both bad certificates failed with mbedTLS
  `-0x2700`.
- [x] **Certificate dates aren't checked**, on purpose (decision 57): with a
  server certificate already expired (make one with `openssl ca -enddate`
  in the past), the board still connects.
  Done 2026-12-31 on the spare. (The router does check them, and refused the
  expired one.)
- [x] **Memory**: `free_heap_bytes` after the first TLS connection, against
  the same figure from the WP7 build without TLS. The largest free internal
  block (`heap_caps_get_largest_free_block(MALLOC_CAP_INTERNAL)` in a debug
  build) stays comfortably above what a handshake needs (tens of KB).
  2026-12-31, the first half: `free_heap_bytes` 2.38MB disconnected and
  2.35MB connected, so a TLS session costs about 29KB (no WP7 figure exists:
  it never ran on a board).
  Done 2026-12-31 on the spare, with a throwaway build (not committed) that
  logged the internal heap every 15s. Before connecting: 294KB free, the
  largest block 221KB. Connected: 262KB free, the largest block 184 to
  188KB, and the low-water mark 223KB, so the handshake's peak took about
  40KB beyond what the session keeps. The total free heap matched
  `free_heap_bytes` (2.36MB).
- [x] **Handshake time**: from `MQTT_EVENT_BEFORE_CONNECT` to `Connected`,
  with debug logging. A few hundred milliseconds is expected.
  Done 2026-12-31 on the spare, from the packet capture instead: about 0.7s
  from ClientHello to the board's Finished, and 1.0s from the TCP SYN to the
  MQTT CONNECT, most of it the board's own crypto. More than expected, and
  harmless.

## Board

- [x] **PSRAM**: 8MB octal is found at boot, and the 6MB ring buffer
  allocation succeeds ("no room in PSRAM" would stop start-up). Note the
  `free_heap_bytes` reading after start-up.
  Done 2026-12-31 on the spare: `free_heap_bytes` about 2.35MB.
- [x] **W5500 pins** (`src/net.rs`, from Waveshare's wiki and schematic): the
  driver starts, the link comes up on a switch port, and DHCP gives an
  address.
  Done 2026-12-31 on the spare, on the Mac's port: SPI, the link (100Mb full
  duplex), receive (so INT works) and DHCP.
- [x] The Ethernet MAC is the chip's own (derived from eFuse), and stays the
  same across reboots, so the DHCP reservation holds. On the bench network,
  `/var/db/dhcpd_leases` on the Mac shows it against the address it got.
  Done 2026-12-31 on the spare: the chip's base MAC + 3, with the same lease
  on every boot.
- [ ] Ethernet over PoE on the production board (SKU 28771), and that the
  switch port gives 802.3af. On the bench only with a PoE injector between
  the board and the Mac. Otherwise it's checked at the cutover, when the
  board goes on its switch port (`docs/cutover.md`, step C9).
  Not yet: at C9 (2027-01-01) the board got no power from its switch port,
  and it runs from USB-C for now. The follow-up is an [open
  task](#open-tasks-for-zach).
- [x] `reset_reason` reads `power_on` after a power cycle and `software`
  after a reboot.
  Done 2026-12-31 on the spare. Also seen: `usb_peripheral` after a reset
  over USB, `panic` and `task_watchdog`.

## Against `fake-modbus` and the dev broker

Use the bench build, on the [bench network](#bench-network): its
`SIGEN_MQTT_HOST`, `SIGEN_MODBUS_HOST` and `FIRMWARE_BASE_URL` are all the
Mac's bench address.

- [x] **The SNTP gate**: with SNTP blocked, it connects to MQTT and says
  `online`, but polls nothing and publishes no telemetry. It starts once
  SNTP is allowed.
  Done 2026-12-31 on the spare, with a bench variant whose
  `SIGEN_SNTP_SERVER` is the bench address, and a small SNTP server started
  there under `sudo` to allow it: about 40s later it polled and published.
- [x] **Payloads** match `sigen-sim`'s for the same `fake-modbus` replay: the
  router stores them with no rejected messages, and the fields, tiers and
  timing are the same.
  Done 2026-12-31 on the spare: the same fields in each tier (13 every
  second, 9 every 10s, 39 every minute), 1.01s apart, and the five settings
  at start-up and at each reconnect, in both.
- [x] **Availability and the Last Will**: `online` (retained) after connect;
  `offline` from the Last Will when the Ethernet cable is pulled (after about
  22s, 1.5 × the 15s keep-alive); `offline` straight away before a planned
  reboot.
  Done 2026-12-31 on the spare: the Last Will came 22.4s after the cable was
  pulled. After a planned reboot a second `offline` (the old session's Last
  Will) arrives just before the new `online`.
- [x] **A publish fails while disconnected**: stop Mosquitto, and telemetry
  goes into the ring buffer (`buffer_samples` grows), not into `esp-mqtt`'s
  outbox.
  Done 2026-12-31 on the spare: `buffer_samples` grew by 60 a minute, and
  free heap stayed flat.
- [x] **Buffer and replay across a broker restart**, with real PSRAM: stop
  Mosquitto for 10 minutes or more, start it again, and check the backlog
  replays at about 20 messages a second while live data keeps flowing, with
  no gap in the database and no rejected messages.
  Done 2026-12-31 on the spare: 11 minutes, about 600 samples replayed in
  about 30s, 60 readings in every minute, nothing dropped or rejected.
- [x] **Retained commands are dropped on a reconnect**: publish a retained OTA
  command to `cmd/sigen_inverter/ota` as `admin`, reset the board, and check
  it logs the command as refused ("the command was retained") and does
  nothing. Clear it afterwards (an empty retained message).
  Done 2026-12-31 on the spare. Published while the board is connected, the
  same command is acted on, because MQTT 3.1.1 drops the retain flag on live
  delivery. That's accepted (decision 72): only the router and `admin` may
  publish there, the router never retains, and the URL, SHA-256, version and
  signature checks still apply.
- [x] **Degraded mode**: stall `fake-modbus`, and check the probes every 30s
  with a 2s timeout, and that `modbus_dead_ticks` counts.
  Done 2026-12-31 on the spare: probes at exactly 30s intervals, each closed
  at 2s.
- [x] **The hourly recycle** shows in `modbus_recycles`, not
  `modbus_reconnects`.
  Done 2026-12-31 on the spare: one `modbus_recycles`, no `modbus_reconnects`.
- [x] **NVS**: the serial is saved after the first identity read and survives
  a reboot; `modbus_host` and `sample_period` provisioned through the
  mailbox (README) take effect on the boot that applies them, and a
  `--settings-only` record (`--sample-period 2`, say) leaves the serial and
  the certificate alone: the board still logs in afterwards.
  Done 2026-12-31 on the spare.

## Watchdog

- [x] **A stuck loop resets the board**: a debug build that stops feeding
  the watchdog resets after 300s, with `reset_reason` `task_watchdog` and a
  core dump in the `coredump` partition.
  Done 2026-12-31 on the spare, with the OTA check's hanging image instead
  of a debug build: the core dump's panic details say "Task watchdog got
  triggered … main (CPU 0)".
- [x] **A slow Modbus read doesn't**: with `fake-modbus` delaying every
  response by just under 2s, the board keeps running.
  Done 2026-12-31 on the spare: at 1.9s a reply, a pass took about 5.7s,
  with no reconnects.
- [x] **Rediscovery's sweep doesn't** either. Check it on the bench network,
  whose /24 holds only the Mac, so the sweep can only find `fake-modbus`:
  stall it (`echo stall | nc 127.0.0.1 503`) for over 120s. Never on the
  home LAN before the cutover. It
  takes up to about 13s for the sweep, plus up to 26s for each host that
  answers on port 502 (`src/scanner.rs`), against the 300s watchdog.
  Done 2026-12-31 on the spare: the sweep took 13.1s (402 ARP requests). On
  a work laptop with endpoint security it got the board blocked: see [Bench
  network](#bench-network).
- [x] **A TLS reconnect doesn't**: stop the dev broker for a minute, then
  start it, with telemetry flowing. The board reconnects (each attempt a TLS
  handshake, in `esp-mqtt`'s task), and the main loop's pass times
  (debug log) stay short: no publish waits for a handshake (decision 64).
  Done 2026-12-31 on the spare, across the 11-minute outage (about 70 failed
  reconnects) with `uptime_s` steady; the pass times weren't measured.

## OTA and rollback

Serve images from a static server on the Mac, at the bench build's
`FIRMWARE_BASE_URL` + `sigen-esp32/`, and send commands as `admin` on
`cmd/sigen_inverter/ota` (or through the router on `ha/sigen_inverter/set`).

Images are signed (`make firmware-image`). Use a throwaway signing key on the
bench (`scripts/sign-image --new-key`), and flash the first image signed with
it.

- [x] **A good update**: version N+1, signed with the same key, downloads while telemetry keeps flowing,
  installs, says `offline`, reboots into `ota_1`, reports `ota_state`
  `pending_verify`, and after 5 healthy minutes is marked valid and reports
  `ok`. A reboot after that stays on `ota_1`.
  Done 2026-12-31 on the spare: 12s from the command to `pending_verify`,
  `ok` 5 minutes later, and it stayed on `ota_1` after a reboot.
- [x] **Refusals**, each leaving the running image alone: a wrong SHA-256; a
  truncated download (server stops early); no `Content-Length`; a 404; an
  image whose header says another version; another project's image; a URL
  outside `sigen-esp32/`; a redirect; an image bigger than the slot; a second command
  while one is downloading; a command while the image is still pending
  verify. And, for signing: an unsigned image, and one signed with a
  different key (each with a correct SHA-256), both refused at
  `esp_ota_end()` with the signature error.
  Done 2026-12-31 on the spare, every one, with a server that misbehaves on
  purpose (step 6 of the bench section). A truncated download says only
  `ESP_FAIL`.
- [x] **A key change, over USB** (decision 72): an image signed with a new
  key, written over USB at `ota_0` with `otadata` erased, boots and keeps
  its NVS (it logs in with its certificate). After it, an update signed with
  the new key installs, and one signed with the old key alone is refused.
  2026-12-31: over the air it can't be done. An image signed with both keys
  installed, but then trusted only the old one: an image signed with the new
  key alone was refused, and one with the old key alone installed.
  Done 2026-12-31 on the spare, over USB: the image signed with the second
  throwaway key booted from `ota_0`, opened the encrypted NVS, and logged in
  with the certificate already there (no provisioning record). An update
  signed with the new key installed and was marked valid 5 minutes later.
  One signed with the old key alone was refused at `esp_ota_end()` ("Secure
  boot signature verification failed", `ESP_ERR_OTA_VALIDATE_FAILED`), and
  the board carried on. Send that one only after the update is marked
  valid: while it's pending verify, every command is refused anyway. The
  bench image, signed with the first key, went back the same way.
- [x] **A bad image rolls back on a reset**: an image that panics at start-up
  boots once, resets, and the bootloader goes back to the previous slot, which
  then reports `ota_state` `rolled_back`.
  Done 2026-12-31 on the spare: `reset_reason` `panic`.
- [x] **A bad image rolls back on the watchdog**: an image whose main loop
  hangs is reset by the watchdog and rolled back.
  Done 2026-12-31 on the spare: about 5 minutes after it booted.
- [x] **An image that never gets healthy rolls back after 30 minutes**
  (decision 56): one built with a broker address nothing answers on runs, never connects,
  and after 30 minutes marks itself invalid and reboots into the previous
  image.
  Done 2026-12-31 on the spare: back on the previous image 30 minutes after
  it booted, with `reset_reason` `software` and `ota_state` `rolled_back`.
- [x] **A broker outage straight after an update** shorter than 30 minutes
  doesn't roll it back, and the 5 minutes start again when the broker is back.
  Done 2026-12-31 on the spare: 8 minutes down, 2 minutes into the verify.
  It stayed `pending_verify` and was marked `ok` 5 minutes after the broker
  came back.

## The production board, before the cutover

The PoE board (SKU 28771), once the spare has passed everything above. Its
first boot burns its eFuse too.

- [x] **A short bench run**: the bench build, flashed and provisioned as for
  the spare. It boots, gets a link and an address on the bench network, logs
  in to the dev broker and publishes what `fake-modbus` serves.
  Done 2027-01-01, on a second Mac, with the bench image the spare ran. Its
  eFuses before matched the spare's (bar per-chip calibration), and its
  first boot burned key block 5 (`BURN BLOCK9 - OK`), opened NVS encrypted
  and applied the record. Ethernet went in after that boot: a 100Mb full
  duplex link, DHCP, the dev broker, SNTP, then `fake-modbus`, with `state`
  every second, `ota_state` `ok`, `free_heap_bytes` 2.35MB, a p95 of 14ms
  and no rejected messages. Unlike the spare, it didn't need the BOOT
  button for `espflash`, but every USB-triggered reset into the app (the
  last write's `--after hard-reset`, and a console reset) came up in the
  ROM's download mode (`boot:0x23`), and only RESET started the app.
- [x] **Its Ethernet MAC**, from `/var/db/dhcpd_leases`, for its DHCP
  reservation (`docs/cutover.md`, step A5). Write it in `../data/cutover/`,
  not in the repo.
  Done 2027-01-01: the chip's base MAC + 3, as on the spare, and the same
  in the boot log and the lease.
- [x] **The production flash.** From here until the cutover, its Ethernet
  stays unplugged: it's provisioned with the inverter's address, so take the
  bench network down first (Internet Sharing off, and the cable out of the
  Mac too), so a cable put in by mistake can't reach the home LAN. The
  README's first-flash commands, with the production image (`docs/cutover.md`,
  step A11), signed with the vault's key. Erasing `nvs` and `otadata` also
  clears the bench run's certificate and settings. Erase both app slots too
  (`espflash erase-region 0x20000 0x600000` and `0x620000 0x600000`), so
  neither the bench image nor anything the board shipped with is left
  behind (decision 72's leftover signature block). From then on the board
  takes updates signed with the vault's key only, and changing that key
  means a USB flash like this one (decision 72). Then provision it from the
  hub's CA:

  ```sh
  make firmware-provision CA=<the hub's CA folder> PROVISION_ARGS="--modbus-host <the inverter's wired address>"
  ```

  If the board is on another Mac's USB, flash it there, and make the record
  here with `--out` and write it there (`docs/cutover.md`, "USB on another
  Mac"): the CA key stays here, and the record is deleted once written.

  Reset it, and with `espflash monitor` check: it's running from `ota_0`; `NVS
  partition "nvs" is encrypted` (ESP-IDF 5.5 doesn't log "HMAC Key already
  present"); the provisioning log names `tls_cert, tls_key, modbus_host`;
  and there's no link. Power it off, and keep it unplugged from
  any network until step C9 of the cutover.
  Done 2027-01-01 on the second Mac, with the four erases, the record and
  the image written last with `--after watchdog-reset`, which started the
  app (where `hard-reset` had left this board in download mode). That reset
  drops the board off USB for a moment, so the console has to wait for the
  port to come back, and the first boot's provisioning line was missed.
  Checked instead: the mailbox read back all `0xFF` (applied and erased), and
  a second boot showed the production build, `NVS partition "nvs" is
  encrypted`, `running from ota_0: ok`, `using the Modbus host saved in
  NVS`, no "no client certificate" error, and no link. Before it,
  `espefuse summary` showed only key block 5's changes (`HMAC_UP`, read- and
  write-protected), the same `WR_DIS` and `RD_DIS` bits as the spare's. The
  image's one signature block is the vault's key, not either bench key
  (`espsecure.py signature_info_v2`, against `digest_rsa_public_key` of
  each).
