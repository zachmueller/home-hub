# On-device checks for the ESP32 firmware

WP7 built the firmware without a board, so everything here is still
unchecked. WP8 turns this list into the on-device section of
`docs/cutover.md`. Each item says what to check and what WP7 relies on.

Ground rules while doing them: use the spare dev board (SKU 28972) first,
point it at `fake-modbus` and the dev Mosquitto on the Mac, never at the real
inverter while the old logger runs, and never on a LAN with the inverter until
the cutover. Flashing commands are in `firmware/sigen-esp32/README.md`.

## Open tasks for Zach

- [ ] **Check the W5500 pinout on the boards that arrive.** WP7 took the pins
  from Waveshare's wiki and the board's schematic, which agree (MISO 12,
  MOSI 11, SCLK 13, CS 14, RST 9, INT 10; `firmware/sigen-esp32/src/net.rs`).
  Before the first flash, check them against the documentation or silkscreen
  that comes with both boards (SKU 28972 and the PoE SKU 28771), in case the
  board revision differs. If they don't match, change `src/net.rs` and
  rebuild before flashing.

## Flash and layout

- [ ] **First USB flash** writes this crate's bootloader and `partitions.csv`,
  not `espflash`'s built-in ones. Check the boot log's partition table: `nvs`
  at 0x9000, `otadata` at 0x1E000, `ota_0` at 0x20000 and `ota_1` at 0x620000
  (6MB each), `coredump` at 0xC20000 and `spare` at 0xC60000, ending at 16MB.
- [ ] The boot log says it's running from `ota_0`, and `ota_state` is `ok`.
- [ ] The bootloader has rollback on: its log mentions the app rollback
  support, or `espflash` reads `otadata` as expected after the OTA checks
  below.
- [ ] Flash size is detected as 16MB, and the app's size leaves room in its
  6MB slot.

## Board

- [ ] **PSRAM**: 8MB octal is found at boot, and the 6MB ring buffer
  allocation succeeds ("no room in PSRAM" would stop start-up). Note the
  `free_heap_bytes` reading after start-up.
- [ ] **W5500 pins** (`src/net.rs`, from Waveshare's wiki and schematic): the
  driver starts, the link comes up on a switch port, and DHCP gives an
  address.
- [ ] The Ethernet MAC is the chip's own (derived from eFuse), and stays the
  same across reboots, so the DHCP reservation holds.
- [ ] Ethernet over PoE on the production board (SKU 28771), and that the
  switch port gives 802.3af.
- [ ] `reset_reason` reads `power_on` after a power cycle and `software`
  after a reboot.

## Against `fake-modbus` and the dev broker

Use a bench build whose `SIGEN_MQTT_HOST` and `SIGEN_MODBUS_HOST` are the
Mac's LAN address (with `fake-modbus` bound to it, not to loopback), and
`FIRMWARE_BASE_URL` pointing at a static server on the Mac.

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
  a reboot; `modbus_host` and `sample_period` written over USB (README) take
  effect at the next boot.

## Watchdog

- [ ] **A stuck loop resets the board**: a debug build that stops feeding
  the watchdog resets after 300s, with `reset_reason` `task_watchdog` and a
  core dump in the `coredump` partition.
- [ ] **A slow Modbus read doesn't**: with `fake-modbus` delaying every
  response by just under 2s, the board keeps running.
- [ ] **Rediscovery's sweep doesn't** either. This can only be checked on the
  home LAN after the cutover (the sweep covers the device's real /24), or on
  an isolated bench switch with nothing but the board and the Mac on it. It
  takes up to about 13s for the sweep, plus up to 26s for each host that
  answers on port 502 (`src/scanner.rs`), against the 300s watchdog.

## OTA and rollback

Serve images from a static server on the Mac, at the bench build's
`FIRMWARE_BASE_URL` + `sigen-esp32/`, and send commands as `admin` on
`cmd/sigen_inverter/ota` (or through the router on `ha/sigen_inverter/set`).

- [ ] **A good update**: version N+1 downloads while telemetry keeps flowing,
  installs, says `offline`, reboots into `ota_1`, reports `ota_state`
  `pending_verify`, and after 5 healthy minutes is marked valid and reports
  `ok`. A reboot after that stays on `ota_1`.
- [ ] **Refusals**, each leaving the running image alone: a wrong SHA-256; a
  truncated download (server stops early); no `Content-Length`; a 404; an
  image whose header says another version; another project's image; a URL
  outside `sigen-esp32/`; a redirect; an image bigger than the slot; a second command
  while one is downloading; a command while the image is still pending
  verify.
- [ ] **A bad image rolls back on a reset**: an image that panics at start-up
  boots once, resets, and the bootloader goes back to the previous slot, which
  then reports `ota_state` `rolled_back`.
- [ ] **A bad image rolls back on the watchdog**: an image whose main loop
  hangs is reset by the watchdog and rolled back.
- [ ] **An image that never gets healthy rolls back after 30 minutes**
  (decision 56): one built with a wrong broker password runs, never connects,
  and after 30 minutes marks itself invalid and reboots into the previous
  image.
- [ ] **A broker outage straight after an update** shorter than 30 minutes
  doesn't roll it back, and the 5 minutes start again when the broker is back.
