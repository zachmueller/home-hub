# Cutover runbook

Moving the Sigenergy logging from the old logger on the Pi to the ESP32, and
the Pi itself to the hub. Part A ran on 2027-01-01 (stage 4 of
`docs/hardware-stages.md`), and part C the same day (stage 5), with the
fixes below: the board's PoE is the one thing still open. Parts D and E
haven't run yet: fix this file wherever they turn out wrong.

**Who ran what in part C, which worked well:** an agent session on the Mac
ran every command it could, over SSH on the old Pi, the new Pi and the USB
Mac, and `sudo` where it needed no password. Zach did the physical steps,
anything that reads 1Password (C10's `counter-check` under `op run`, and
storing passwords), Home Assistant's UI (C8, C12), and every `sudo` on the
new Pi, whose user needs a password (C5, the `cmdline.txt` change, C13,
C14's install, C16). The session gave those as one command each, and asked
before C1, the old Pi's shutdown, C12's deletion, C13 and C14's OTA.

There's one data gap, from stopping the old logger (step C1) until the ESP32
publishes to the hub (C9), because the hub is the same Pi. Everything that
can happen before C1 does, and everything that can wait until after C9 does.
That includes the AWS teardown, which waits until the hub has proved itself
(Part D), so a rollback until then gets the old setup back whole.

**The repo is public.** Every address, name and ID here is a placeholder.
Keep the real ones in `../data/cutover/` (beside the repo, never committed),
in `.env` files, or in 1Password:

| Placeholder | What |
|---|---|
| `<pi>` | SSH to the Pi: its user and `<HUB_BIND_IP>` |
| `<HUB_BIND_IP>` | The Pi's reserved address (`deploy/.env`) |
| `<inverter>` | The inverter's wired Modbus address (its reservation) |
| `<ca folder>` | The hub's CA folder on the Mac, say `~/home-hub-ca` |
| `<old logger>` | The old logger's folder on the Pi (its repo checkout) |
| `<YYYYMMDD>` | The Pi's local date of the old logger's last hour |
| `<bucket>`, `<live_cert_id>`, `<site>` | From the old repo's `cloud.json` |
| `<usb mac>` | SSH to the Mac that does the USB steps, if it isn't this one |
| `<vault>` | The 1Password vault with the hub's secrets. The scripts that read it (`make-certs`, `sign-image`, and so `scripts/provision` and `make firmware-image`) take it from `VAULT`, and default to `Smart Home Hub`: for another, `export VAULT=<vault>` in the shell first. `.env.tpl`'s `op://` lines name it too (A7) |

Commands on the Mac run from this repo's root unless they say otherwise.
`docs/hardware-stages.md` says when each part happens, and has the prompts
for the agent sessions that help with them.

## USB on another Mac

The board's USB steps (A12's flash and provisioning, C11's fallback, and the
console) can run on a second Mac, the USB Mac, if this one can't use USB
devices. It needs `espflash` and `espefuse` (esptool), and key-based SSH
from here. Over SSH, Homebrew's `bin` may not be on its `PATH`: add
`/opt/homebrew/bin` to the commands sent. Everything else stays
here, and 1Password and the CA key never leave this Mac:

- **Images** hold nothing secret. Copy them over: the signed image, and
  `bootloader.bin` and `partitions.bin` from the build
  (`firmware/sigen-esp32/target/xtensa-esp32s3-espidf/release/`). Run the
  README's flash commands there.
- **Provisioning records** do hold a secret: the device's new key. Make
  each one here, copy it over, write it to the mailbox (`spare`'s offset in
  `partitions.csv`), and delete both copies straight away:

  ```sh
  R=$(mktemp -d)/record.bin
  firmware/sigen-esp32/scripts/provision <ca folder> --modbus-host <inverter> --out "$R"
  scp "$R" <usb mac>:record.bin && rm -r "$(dirname "$R")"
  ssh <usb mac> 'PATH=/opt/homebrew/bin:$PATH espflash write-bin 0xC60000 record.bin; rm record.bin'
  ```

  A `--settings-only` record (C11) is made the same way, with no CA.
- **Starting the app after a write.** On the production board,
  `espflash … --after hard-reset` and a console that resets the board
  both came up in the ROM's download mode (`boot:0x23` in the log), and
  `--after watchdog-reset` started the app. That one drops the board off USB
  for a moment, so wait for the port to come back before opening the
  console. The RESET button always works.
- **A desktop Mac can't go to the board**, so the board goes to it: its
  Ethernet comes out first, which also powers it off (PoE), and USB-C
  powers it at the USB Mac.

## A. Before the cutover

The old logger keeps running through all of this. Nothing here touches the
inverter, and the production ESP32 stays off every network.

- **A1. The bench checks**, below ([Bench checks](#b-bench-checks)). They come
  first, because they can change the firmware.
- **A2. The parts.** The SSD and its USB-to-SATA adapter, a patch cable to
  the switch port nearest the inverter (confirmed to supply 802.3af PoE), a
  USB-C cable, and the board's printed enclosure, with ventilation. Check the
  adapter's chip: plug it into the running Pi and run `lsusb` (or on the Mac,
  `system_profiler SPUSBHostDataType`, or `SPUSBDataType` before macOS 26).
  Note its vendor and product IDs.
  - ASMedia (`174c:…`) works well on the Pi 4: nothing to do.
  - JMicron (`152d:…`) is often unreliable over UAS: plan to add the quirk
    in A4.
  - Anything else: try it as it is, and add the quirk if `dmesg` shows UAS
    errors or resets after C4.
- **A3. How the Pi boots**, on the running old Pi. Nothing here changes
  anything:

  ```sh
  lsblk -o NAME,SIZE,TRAN,MOUNTPOINT   # what / is on
  vcgencmd bootloader_version; vcgencmd bootloader_config
  sudo rpi-eeprom-update               # reports only, without -a
  ```

  Checked 2027-01-01: **the old Pi has no SD card.** It runs from a USB
  stick (`/dev/sda`, `TRAN usb`, mounted at `/` and `/boot/firmware`), its
  bootloader is up to date, and its config sets no `BOOT_ORDER`, so it has
  the default, which tries the SD card, finds none, and boots USB. So it
  needs no bootloader change: at C4 the SSD takes the stick's place, and the
  stick is the rollback. The old logger's `ExecStart` and
  `WorkingDirectory` (`systemctl show sigen-logger.service`) give
  `<old logger>`.

  Only if it ever boots from an SD card instead: just after the old
  logger's rotation, `sudo rpi-eeprom-config --apply` a copy of
  `rpi-eeprom-config`'s output with `BOOT_ORDER=0xf14` (USB first, then
  the SD card, then start again), then `sudo reboot`, which costs a minute
  or two of data.
- **A4. Pi OS onto the SSD**, on the Mac, with Raspberry Pi Imager: Raspberry
  Pi 4, Raspberry Pi OS Lite (64-bit), the SSD (through its adapter) as the
  storage. In the OS customisation: a hostname, a user whose password goes
  in `<vault>`, SSH with your public key only (no password
  login), time zone `Pacific/Auckland`, and no Wi-Fi. The key is the one on
  the Mac that runs the cutover's Mac-side steps (C6 and C14 `scp` from it):
  if you image the SSD on another Mac, paste that one in, not Imager's
  default. Choose the storage by its size (480GB) if the Mac has other
  external disks.
  - If A2 found a JMicron chip, open `cmdline.txt` on the SSD's `bootfs`
    volume on the Mac, and put `usb-storage.quirks=<vid>:<pid>:u` (A2's IDs)
    at the start of its one line, followed by a space.
  - Eject it. Don't boot it yet. It boots for the first time at C4.
- **A5. DHCP reservations**, in the home router:
  - the Pi: its MAC from `cat /sys/class/net/eth0/address` on the old Pi
    (the same hardware, so the same MAC from the SSD). Its address is
    `<HUB_BIND_IP>`. Check with `ip -br -4 addr` that the address it has
    today is on `eth0`: the SSD's Pi OS has no Wi-Fi, so the hub is wired.
  - the inverter's wired port, if it hasn't one already (FINDINGS 43). Its
    address is `<inverter>`.
  - the production ESP32: its MAC from its bench run
    (`docs/on-device-checks.md`, the production board's section).
  - the Mac: `PG_HBA_ANALYST_ADDRESS`, the only outside address Postgres
    accepts, as `analyst` over TLS. `counter-check` (C10) and `psql` connect
    from it. Grafana doesn't: it waits for the NAS and reads a replica on the
    Mac Studio, and this rule goes once that works (decision 76). On Wi-Fi, macOS uses a private address per network, not the
    hardware MAC (`ifconfig en0` shows the one in use): its **Private Wi-Fi
    address** (System Settings → Wi-Fi → the network → Details…) must be
    **Fixed**, not Rotating, or the reservation stops matching.
- **A6. The database passwords**, in 1Password, one item per role:

  ```sh
  for role in postgres router analyst; do
      op item create --vault "<vault>" --category password \
          --title "pg-$role" --generate-password='letters,digits,32'
  done
  ```

- **A7. The Pi's `.env`**: `deploy/README.md`, step 1. `HUB_BIND_IP`,
  `PG_HBA_ANALYST_ADDRESS` (`/32`) and `FIRMWARE_BASE_URL` from A5, and the
  three `op://` lines with `<vault>` in place of `Smart Home Hub` if that
  isn't its name.
- **A8. The CA, once**: `deploy/README.md`, step 2 (`make-certs ca <ca
  folder>`). Its key goes into `<vault>` as the `tls-ca` document, and the
  local copy is deleted once `op document get` gives back the same key. Keep the folder: it records every certificate
  issued.
- **A9. The hub's certificates, and `admin`'s**: `deploy/README.md`, step 3
  (`make-certs hub <ca folder> tls router.toml --ip <HUB_BIND_IP>`, from
  `deploy/`).
- **A10. The firmware signing key, once**:

  ```sh
  firmware/sigen-esp32/scripts/sign-image --new-key ~/firmware-signing.pem
  ```

  Store it as it says, as the `firmware-signing` document in `<vault>`, then
  delete the local file once `op document get firmware-signing` gives back
  the same bytes (`cmp`). From then on `make firmware-image` reads it from
  1Password.
- **A11. The production firmware image.** Fill in
  `firmware/sigen-esp32/.env` from its `.env.example`: `SIGEN_MQTT_HOST` is
  `<HUB_BIND_IP>`, `SIGEN_MQTT_CA_FILE` is `<ca folder>/ca.pem`,
  `FIRMWARE_BASE_URL` is the Pi's, and `SIGEN_MODBUS_HOST` is `<inverter>`.
  Then:

  ```sh
  set -a && . firmware/sigen-esp32/.env && set +a && make firmware-image
  cp firmware/sigen-esp32/out/<version>.bin* ../data/cutover/
  ```

  It must be a build from after commit `868879a` (`docs/security.md`, "Fixed
  at the first flash"): anything current is.
- **A12. The production ESP32, flashed and provisioned** with A11's image,
  the hub's CA and `--modbus-host <inverter>`, with its Ethernet unplugged,
  on the USB Mac if there is one ([USB on another Mac](#usb-on-another-mac)):
  `docs/on-device-checks.md`, [the production board's
  section](on-device-checks.md#the-production-board-before-the-cutover). Its
  first boot burns its eFuse, which is irreversible: in practice that's its
  bench run, before this. Take the bench network down before this step
  (Internet Sharing off, the cable out of the Mac), and erase both app slots
  as well as `nvs` and `otadata`. From then on it stays off every network
  until C9.
- **A13. The images**, on the Mac (Apple silicon builds arm64 natively).
  The tags are `deploy/compose.yaml`'s:

  ```sh
  colima start
  make image
  for i in eclipse-mosquitto:2.0.23 timescale/timescaledb:2.32.3-pg16 \
           ghcr.io/home-assistant/home-assistant:2026.12.3 nginx:1.30.9-alpine; do
      docker pull --platform linux/arm64 "$i"
  done
  docker save home-hub/router eclipse-mosquitto:2.0.23 timescale/timescaledb:2.32.3-pg16 \
      ghcr.io/home-assistant/home-assistant:2026.12.3 nginx:1.30.9-alpine |
      gzip > ../data/cutover/hub-images.tar.gz
  colima stop
  ```

- **A14. The deploy bundle**: `deploy/`, with its `.env` and `tls/`, and
  nothing from the rehearsal. It holds real passwords and keys, so it's
  private and gets deleted after C6:

  ```sh
  (umask 077 && tar -C deploy --exclude .rehearsal --exclude '.env.dev*' \
      --exclude .env.tpl -czf ../data/cutover/deploy.tar.gz .)
  ```

- **A15. The Mac's tools**: Mosquitto's clients (`brew install mosquitto`),
  for watching the broker, and `counter-check` built once, so it's quick on
  the day (`make counter-check COUNTER_ARGS=--print-fields`).
- **A16. The archive's sync works**: `aws sso login --profile solar` if
  needed, then `make archive-sync DAYS=<today>`. That's the only AWS call
  before Part D, and it's read-only.

If you'd rather find problems without the gap's clock running, you can do a
rehearsal window first: C1 to C8 without the ESP32, then shut the Pi down,
unplug the SSD and put the old USB stick back, which brings the old logger
back.
That's two shorter gaps instead of one, and the real cutover then skips C5
to C7.

## B. Bench checks

Run these before the cutover, at home. The checks themselves are in
`docs/on-device-checks.md`, the only detailed list of them. This is the
order, with links. Every one is on the [bench
network](on-device-checks.md#bench-network), never the home LAN.

**The spare dev board (SKU 28972) first:**

1. [Open task](on-device-checks.md#open-tasks-for-zach): check the W5500
   pinout against what comes with both boards. Change `src/net.rs` before
   the first flash if they differ.
2. [Bench network](on-device-checks.md#bench-network): set it up, make the
   bench build and its throwaway signing key, and check what's listening.
3. [Flash and layout](on-device-checks.md#flash-and-layout): `espefuse.py
   summary` before the first flash; the first USB flash, and the partition
   table and `ota_0`/`ota_1` layout in the boot log; rollback in the
   bootloader; flash size; `espefuse.py summary` after (the eFuse burn, and
   nothing else); and that an unsigned image won't start.
4. [Encrypted NVS and provisioning](on-device-checks.md#encrypted-nvs-and-provisioning):
   that NVS opens encrypted, a raw flash read shows ciphertext, provisioning
   through the mailbox, a damaged record, an unprovisioned board, and
   replacing the certificate.
5. [Board](on-device-checks.md#board): PSRAM, that the W5500 starts and
   Ethernet gets a link and an address, the MAC, and `reset_reason`.
6. [TLS](on-device-checks.md#tls): the broker verified by its IP address,
   dates not checked, memory, and the handshake's time.
7. [Against `fake-modbus` and the dev broker](on-device-checks.md#against-fake-modbus-and-the-dev-broker):
   the SNTP gate, the payloads, availability and the Last Will, a publish
   while disconnected, buffer and replay across a broker restart (real
   PSRAM), retained commands, degraded mode, the hourly recycle, and NVS.
8. [Watchdog](on-device-checks.md#watchdog): a stuck loop resets the board,
   but a slow Modbus read, rediscovery's sweep and a TLS reconnect don't.
9. [OTA and rollback](on-device-checks.md#ota-and-rollback): a good update;
   the refusals, including an unsigned image and one signed with another
   key; a key change over USB (decision 72); and the bad images that must
   roll back.

**Then the production board (SKU 28771):** [its
section](on-device-checks.md#the-production-board-before-the-cutover), which
is step A12. It needs the hub's CA (A8) and the production image (A11).

## C. The cutover

The gap starts at C1. Allow about half an hour to C9: most of it is C5's
Docker install and C6's image load.
On 2027-01-01 it was 35m 34s, with two hold-ups: the SSD's first boot hung
(C4, about 14 minutes), and the board got no power over PoE (C9, about 9).
Without them, C4 to C9 took about 17 minutes: C5 took under 2, and C6's
copy and load about 4.

- **C1. Stop the old logger**, just after its hourly rotation, so the least
  data is in an open file. Go by the newest file, not the clock: `ls -t
  <old logger>/data | head -2` shows this hour's `.bin` beside the last
  hour's `.bin.gz`. On 2027-01-01 it rotated at about :55 local time,
  a second or two later each hour. On the old Pi:

  ```sh
  systemctl list-units --all 'sigen*'      # the four below, and the inactive .services of the two timers (the old config.json can rename them)
  sudo systemctl stop sigen-watchdog.timer sigen-logger.service sigen-live.service
  ```

  The old repo's `deploy/systemd/` units: `sigen-logger.service` (the
  capture), `sigen-live.service` (the AWS live stream), `sigen-sync.timer`
  (the S3 upload, every 5 minutes) and `sigen-watchdog.timer` (the staleness
  check, every 15 minutes). The watchdog opens no Modbus connection, but it
  would send a "capture stalled" alert all through the cutover, so it stops
  first. Leave the uploader for C2. Don't disable anything: if there's a
  rollback, they should start again on their own.

  2027-01-01: stopped at :12, mid-hour, by choice, rather than wait for the
  :55 rotation. It made no difference, because the handler gzips the open
  hour (C2).
- **C2. The final partial hour.** The decommission note says the logger's
  `SIGTERM` handler gzips the open hour. The old repo's `docs/MIGRATION.md`
  says it's left as a `.bin`. 2027-01-01: the note is right, and the
  handler gzipped it. Still check, in `<old logger>`:

  ```sh
  ls data/*.bin 2>/dev/null                 # nothing, if the handler gzipped it
  ls data/ | sed -E 's#\.bin\.gz$##; s#\.bin$##' | sort | uniq -d   # must print nothing
  gzip data/<stem>.bin                      # only if a .bin was left and the line above printed nothing
  sudo systemctl start sigen-sync.service   # one upload now, as its own user
  journalctl -u sigen-sync.service -n 20     # it finished without errors
  python3 sync.py --status                  # 0 pending, no stranded block
  sudo systemctl stop sigen-sync.timer
  ```

  A stranded block from an earlier day (an un-rotated `.bin` that rotation
  moved past) isn't this hour's, and the uploader never uploads a `.bin`, so
  its data is only on the stick. 2027-01-01 found one, about 10 minutes from
  2026-11-26 (the known short day in part E's table): it was copied to `../data/cutover/`
  with `scp`, checked with `sha256sum`, and left on the stick. Do that
  before C3's shutdown, and decide later whether to add it to the archive.
  `ls data/*.bin` lists it too: only a `.bin` of today's stem is C2's.
- **C3. The last record, and the cutover time.** On the Mac, while the Pi
  shuts down (`sudo shutdown -h now` on it):

  ```sh
  make archive-sync DAYS=<YYYYMMDD>        # also the day before, if the last hour started before midnight
  mkdir -p ../data/cutover
  A=../data/sigen-archive D=<YYYYMMDD>
  TZ=UTC PYTHONDONTWRITEBYTECODE=1 python3 ../../sigen-modbus-logger/decode.py \
      $A/sigen-$D-08c047b8.manifest.json $A/sigen-${D}T*-08c047b8.bin.gz \
      --last --fields "$(make -s counter-check COUNTER_ARGS=--print-fields)" |
      tee ../data/cutover/old-last.txt
  ```

  - The last `.bin.gz` it read is C2's: that's the check that it reached S3.
  - It should say `latest record`, not `DEVICE NOT ANSWERING`, and list all
    six counters. It also warns `no record of ANY kind for …s` once the
    logger has been stopped for over 90s: that's expected here.
  - Its time is UTC (that's `TZ=UTC`), and it's **the cutover time**: the
    last record in the archive. Write it down. For the history import later,
    `--before` is one second after it (the time is cut to the second).
    Its UTC day can be the day before the local one (in New Zealand, any
    cutover before 13:00 in summer): that's part E's `--to`.
  - The sync needs the `solar` profile's SSO session. If it's close to
    expiring (its token in `~/.aws/sso/cache/`), `aws sso login --profile
    solar` before C1, so C3 doesn't stop for a browser. Running C3's
    commands once before C1, on the day's synced files, also checks them
    with nothing at stake.
- **C4. Boot the SSD.** Pull the Pi's power. Take the old USB stick out
  first, and label it (it's the rollback, and with it out the old logger
  can never start beside the ESP32). Never power the Pi with both plugged
  in: it boots whichever USB disk it finds first. Plug the SSD into a blue
  USB 3 port, and power on.

  The first boot resizes the root partition and gives the disk a new ID,
  rewriting `cmdline.txt` and `fstab` to match. It should answer `ssh`
  within about 3 minutes, and show up by its new hostname in the router's
  DHCP list. 2027-01-01: it hung instead, with the red LED on, the green
  flickering and the Ethernet link up, but no ping and no `ssh`, for about
  14 minutes. One power cycle got past it: the next boot finished the setup
  and came up within a minute. No journal was kept of the stuck boot. Only a
  screen (the Pi 4 has micro-HDMI only) would say why. So: if there's no
  `ssh` after 5 minutes and the LEDs look normal, power-cycle it once.
  C13's reboot is then the first on the disk's new ID.

  The first `ssh <pi>` warns that the host key has changed: it's a new OS at
  the old Pi's address. Drop the old entry (`ssh-keygen -R <HUB_BIND_IP>`,
  and the Pi's name if you use one, with and without `.local`) and accept
  the new key. After a rollback the old stick's key, and the warning, come
  back. Then, over `ssh <pi>`:

  ```sh
  findmnt -no SOURCE /             # /dev/sda2: running from the SSD
  ip -4 addr show eth0             # <HUB_BIND_IP>
  lsusb -t                         # the adapter's driver (uas, or usb-storage with the quirk), at 5000M
  dmesg | grep -i -E 'uas|reset|quirk'
  sudo -n true && echo "sudo needs no password"
  ```

  Imager's user needs its password for `sudo`, unlike the old Pi's. A
  fresh Pi OS Lite has no `tmux`. So run C5 as a unit that a dropped `ssh`
  can't stop, with the password typed once:
  `sudo systemd-run --unit=c5-docker -p StandardOutput=append:$HOME/c5.log
  -p StandardError=append:$HOME/c5.log /bin/sh -e ~/c5.sh`, with C5's
  commands (without their `sudo`, with the user named in `usermod`, and
  `tmux` added to the first install) in `~/c5.sh`. C6's `scp` needs neither
  Docker nor `sudo`, so start it now, alongside C5.
- **C5. Docker**, from Docker's Debian repository:

  ```sh
  sudo apt-get update
  sudo apt-get install -y ca-certificates curl
  sudo install -m 0755 -d /etc/apt/keyrings
  sudo curl -fsSL https://download.docker.com/linux/debian/gpg -o /etc/apt/keyrings/docker.asc
  sudo chmod a+r /etc/apt/keyrings/docker.asc
  echo "deb [arch=$(dpkg --print-architecture) signed-by=/etc/apt/keyrings/docker.asc] https://download.docker.com/linux/debian $(. /etc/os-release && echo "$VERSION_CODENAME") stable" |
      sudo tee /etc/apt/sources.list.d/docker.list > /dev/null
  sudo apt-get update
  sudo apt-get install -y docker-ce docker-ce-cli containerd.io docker-buildx-plugin docker-compose-plugin
  sudo usermod -aG docker "$USER"   # then log out and back in
  ```

  Then turn on the kernel's memory controller, which Raspberry Pi OS leaves
  off (its firmware adds `cgroup_disable=memory`). Without it Docker drops
  every `mem_limit` when it creates a container (`Your kernel does not
  support memory limit capabilities … Limitation discarded`), and keeps them
  dropped after a reboot. It takes effect at C13's reboot, so the gap isn't
  made longer:

  ```sh
  sudo cp -p /boot/firmware/cmdline.txt /boot/firmware/cmdline.txt.before-cgroup
  sudo sed -i '1 s/$/ cgroup_enable=memory/' /boot/firmware/cmdline.txt
  cat /boot/firmware/cmdline.txt   # still one line, ending in cgroup_enable=memory
  ```

  2027-01-01: done only after C12, once C7's warning showed the limits
  weren't applied, and the containers were recreated after C13.
- **C6. The images and the bundle.** From the Mac:

  ```sh
  scp ../data/cutover/hub-images.tar.gz ../data/cutover/deploy.tar.gz <pi>:
  ```

  Then on the Pi:

  ```sh
  gunzip -c hub-images.tar.gz | docker load
  mkdir -p ~/home-hub/deploy && tar -C ~/home-hub/deploy -xzf deploy.tar.gz
  chmod 600 ~/home-hub/deploy/.env && rm deploy.tar.gz hub-images.tar.gz
  ```

  2027-01-01: the copy took 34 seconds over the LAN and the load about 3
  minutes. Run the load as `setsid nohup sh -c '…' > ~/c6-load.log 2>&1 <
  /dev/null &`, so a dropped `ssh` can't stop it.
- **C7. The stack**: `deploy/README.md`, step 5, from `~/home-hub/deploy`:

  ```sh
  set -a && . ./.env && set +a
  scripts/prepare-data-dir "$HUB_DATA_DIR" tls mosquitto/acl_file
  rm -r tls
  docker compose --env-file .env up -d --wait timescaledb mosquitto
  docker compose --env-file .env run --rm migrate
  docker compose --env-file .env up -d
  docker compose --env-file .env ps         # every service up, and healthy where it has a check
  scripts/check-postgres-tuning
  ```

  Until C13's reboot turns the memory controller on (C5), `up` warns that
  each memory limit is discarded. The broker's log shows a TLS `unexpected
  eof` from `127.0.0.1` every 10 seconds: that's its own health check, and
  harmless.

- **C8. Home Assistant's owner account**, at `http://<HUB_BIND_IP>:8123`,
  with its password in `<vault>`. Its broker login can wait until C12: it
  isn't needed for data to reach the database.
- **C9. Start the ESP32.** Watch the broker from the Mac as `admin` first:

  ```sh
  mosquitto_sub -h <HUB_BIND_IP> -p 8883 --cafile <ca folder>/ca.pem \
      --cert ~/.config/home-hub/admin.pem --key ~/.config/home-hub/admin.key \
      -t 'telemetry/sigen_inverter/#' -v
  ```

  Then plug the board into its PoE switch port. This is the first time it
  polls the real inverter. Within a minute: `availability` is `online`;
  `states` has the model, the serial, `firmware_version` and `ota_state`
  `ok`; and `state` messages arrive every second once SNTP has synced.
  **The gap ends here.** If nothing arrives, check PoE (does the board
  power up?) and then the router's log (`docker compose --env-file .env logs
  --since 10m router`).

  2027-01-01: the board got no power from its switch port, with no LEDs at
  all. It was the first time its PoE module had been powered: both bench
  runs were on USB-C. To end the gap, it went on a USB-C charger with its
  Ethernet in an ordinary (non-PoE) router port, on the same LAN and the
  same reservation. It came `online`, with `state` every second 24
  seconds later (SNTP), and C10 to C14 all passed on it like that. Never put USB-C and a powered PoE cable on it at once. The PoE
  follow-up is an open task in `docs/on-device-checks.md`.
- **C10. Counter continuity**, a minute or two after C9, from the Mac on its
  reserved address:

  ```sh
  PG_HOST=<HUB_BIND_IP> PG_CA_FILE=<ca folder>/ca.pem \
  PG_ANALYST_PASSWORD='op://<vault>/pg-analyst/password' \
      op run -- make counter-check COUNTER_ARGS="--old ../data/cutover/old-last.txt"
  ```

  It checks each of the six lifetime counters is level or higher than the
  old logger's last value, by no more than the gap allows, and that the
  energy balance across them held (decision 66). A failure here doesn't mean
  roll back, because the data is being captured. It means the decode or the
  units are wrong somewhere, to fix in the firmware (and over OTA, which
  C14 checks works) before the history import.

  Also check nothing was rejected, on the Pi:

  ```sh
  docker compose --env-file .env exec -T timescaledb sh -c \
      'PGPASSWORD=$(cat /run/secrets/pg_owner_password) psql -U "$POSTGRES_USER" -d "$POSTGRES_DB" -f -' <<'SQL'
  SELECT reason, count(*) FROM rejected_messages WHERE time > now() - interval '1 hour' GROUP BY reason;
  SQL
  ```

- **C11. How the inverter takes 1Hz**, over the first hour. C9 was the
  first time anything polled it at 1Hz, with three requests a tick and four
  when a slow block is due, against the old logger's three every 2s. There's
  no fixed rule for this: watch, and decide (decision 71).
  - **The old logger's baseline**, on the Mac, from C3's files (and its `A`
    and `D`). Its "tick latency" is the read time of a whole tick, as the
    ESP32's is:

    ```sh
    PYTHONDONTWRITEBYTECODE=1 python3 ../../sigen-modbus-logger/decode.py \
        $A/sigen-$D-08c047b8.manifest.json $A/sigen-${D}T*-08c047b8.bin.gz --latency 10
    ```

    For scale: on 2026-12-21, the archive's last day, its 10-minute buckets
    had a median of about 80 to 165 ms a tick and a p95 of about 190 to
    345 ms, far above the 19 ms a read FINDINGS 43 measured on the wired
    port. At 1Hz a tick has a second.

  - **The ESP32's figures**, on the Pi, in 5-minute buckets. They're
    published every 60s. Latency counts only ticks that got data, and
    `modbus_recycles` is the hourly reconnect on purpose, apart from
    `modbus_reconnects`:

    ```sh
    docker compose --env-file .env exec -T timescaledb sh -c \
        'PGPASSWORD=$(cat /run/secrets/pg_owner_password) psql -U "$POSTGRES_USER" -d "$POSTGRES_DB" -f -' <<'SQL'
    SELECT time_bucket('5 minutes', time) AS t,
           max(value) FILTER (WHERE sensor_id = 'modbus_latency_p50_ms') AS p50_ms,
           max(value) FILTER (WHERE sensor_id = 'modbus_latency_p95_ms') AS p95_ms,
           sum(value) FILTER (WHERE sensor_id = 'modbus_dead_ticks') AS dead_ticks,
           sum(value) FILTER (WHERE sensor_id = 'modbus_reconnects') AS reconnects,
           sum(value) FILTER (WHERE sensor_id = 'modbus_recycles') AS recycles
    FROM readings
    WHERE device_id = 'sigen_inverter' AND time > now() - interval '1 hour'
      AND sensor_id IN ('modbus_latency_p50_ms', 'modbus_latency_p95_ms',
                        'modbus_dead_ticks', 'modbus_reconnects', 'modbus_recycles')
    GROUP BY 1 ORDER BY 1;
    SQL
    ```

  - **The inverter's own view**: `run_state` stays running, no new bits in
    `plant_alarm*` or `inverter_alarm*`, and the Sigen app shows no
    communication alarm.

  Things worth acting on: dead ticks or reconnects that aren't the hourly
  recycle, p95 well above the old baseline or climbing, or a new alarm.

  2027-01-01, the first hour: no dead ticks, reconnects or rediscoveries,
  `run_state` running, every alarm register 0, and no alarm in the Sigen
  app. Per minute, p50 72 to 94 ms and p95 mostly 102 to 244 ms, against
  the old logger's 51 to 114 ms medians and 105 to 205 ms p95s that
  morning, with a few single minutes above (534, 380 and 259 ms), all after
  C13 and C14's restarts. Zach kept 1Hz. The hourly recycle restarts its
  clock when the board reboots, so it may not show in the first hour.

  **Falling back to 0.5Hz** needs the board on a Mac's USB (the USB Mac, if
  there is one: [USB on another Mac](#usb-on-another-mac)), and changes only
  the sample rate (the board keeps its certificate):

  1. Unplug the board's Ethernet, so it stops polling. Its buffer goes with
     the power, so this costs a minute or two of data.
  2. Connect it to the Mac with USB-C, then:

     ```sh
     make firmware-provision PROVISION_ARGS="--settings-only --sample-period 2"
     espflash monitor          # reset the board: the log names `sample_period`
     ```

     On the USB Mac, make the record here with `--out` and write it there,
     as [USB on another Mac](#usb-on-another-mac) says, then run `espflash
     monitor` there. Taking the board to a desktop Mac costs the minutes it's
     away.
  3. Unplug USB, and plug its Ethernet back in (back at its switch port, if
     it went to the USB Mac). `--sample-period 1` the same
     way goes back to 1Hz.
- **C12. Home Assistant's broker login**: `deploy/homeassistant/README.md`,
  "What has to be done in the UI", with `tls/ca.pem`, `homeassistant.pem`
  and `homeassistant.key` from the Mac's `deploy/tls/`. Then check
  `sensor.sigen_inverter_pv_power_w` and `sensor.hub_db_open_chunk_bytes`
  have values. Then delete the Mac's `deploy/tls/` and
  `../data/cutover/deploy.tar.gz`: the Pi and Home Assistant have their own
  copies, and `<ca folder>` can make them again.
  Home Assistant's MQTT form shows the certificate fields only with
  Advanced mode on (the user's profile). 2027-01-01: the bundle, which
  holds every file in `deploy/tls/`, was stored first as a document in
  `<vault>` (`op document create`, then `op document get` and `cmp`).
- **C13. A reboot**, once: `sudo reboot`. It checks that Docker starts after
  `<HUB_BIND_IP>` is up (`deploy/README.md`, "Things worth knowing"). The
  ESP32 buffers while the broker's down: afterwards `docker compose ps` is
  healthy again, and the ESP32's `buffer_samples` drains back to 0. It can
  still lose a second. On a host reboot Docker stops every container at
  once, ignoring `depends_on`, so Postgres can be gone before the router's
  SIGTERM flush of a reading it has already acked. That's the probable
  cause, not a confirmed one (decision 74). It isn't the MQTT session, which
  is persistent: the broker logs the router with clean session off. A
  `docker compose stop` or `restart` keeps Compose's order and loses
  nothing. 2027-01-01: back in 43 seconds, 48 samples buffered and drained
  within a minute, and one second (the last before the shutdown) missing
  from `readings`.

  Then give the containers their memory limits, now that the controller is
  on (C5). Docker dropped them when C7 created the containers, and a restart
  doesn't bring them back:

  ```sh
  cat /sys/fs/cgroup/cgroup.controllers     # includes memory
  docker compose --env-file .env up -d --force-recreate
  docker inspect -f '{{.Name}} {{.HostConfig.Memory}}' $(docker ps -q)   # not 0
  ```

  That's another 30 seconds or so without the hub: the ESP32 buffers again.
  Do it before C14, whose new image must stay healthy for 5 minutes.
- **C14. A smoke-test OTA update**, while you're still by the board.
  `FIRMWARE_BASE_URL` is compiled into the image, so a wrong one only shows
  when an update is needed, and then only USB fixes it. This reinstalls
  A11's own image: an update to the version that's running is allowed, and
  it goes into `ota_1`. It costs one reboot, a few seconds of data.

  From the Mac, then on the Pi (from `~/home-hub/deploy`, with `.env`
  sourced as in C7):

  ```sh
  scp ../data/cutover/<version>.bin ../data/cutover/<version>.bin.sha256 <pi>:
  ```

  ```sh
  sudo install -D -m 644 -t "$HUB_DATA_DIR/firmware/sigen-esp32" ~/<version>.bin ~/<version>.bin.sha256
  rm ~/<version>.bin ~/<version>.bin.sha256
  ```

  Then from the Mac: fetch it as the board will, and send the command
  through the router, so its URL check runs too:

  ```sh
  URL=<FIRMWARE_BASE_URL>sigen-esp32/<version>.bin
  curl -fsS "$URL" | shasum -a 256                   # the same as <version>.bin.sha256
  SHA=$(cut -d' ' -f1 ../data/cutover/<version>.bin.sha256)
  mosquitto_pub -h <HUB_BIND_IP> -p 8883 --cafile <ca folder>/ca.pem \
      --cert ~/.config/home-hub/admin.pem --key ~/.config/home-hub/admin.key \
      -q 1 -t ha/sigen_inverter/set \
      -m "{\"ota\":{\"url\":\"$URL\",\"sha256\":\"$SHA\",\"version\":\"<version>\"}}"
  ```

  In C9's `mosquitto_sub`: telemetry keeps flowing while it downloads, then
  `availability` goes `offline` and back to `online`, `ota_state` is
  `pending_verify`, and after 5 healthy minutes it's `ok`. If nothing
  happens, the router's log says whether it refused the command, and
  `espflash monitor` on USB (on the USB Mac, with the board taken to it)
  says why the board did. A failed update leaves
  the running image alone, and a new one that never gets healthy rolls back
  by itself within 30 minutes.
  2027-01-01: the router forwarded it, the board downloaded the image 4
  seconds later, and it was back `online` 11 seconds after going `offline`,
  with `pending_verify`, then `ok` 5 minutes later. The firmware folder
  belongs to root, so the `install` needs `sudo`.
- **C15. The first `docker stats`**, after an hour or so:

  ```sh
  docker stats --no-stream --format 'table {{.Name}}\t{{.MemUsage}}\t{{.MemPerc}}\t{{.CPUPerc}}'
  ```

  Compare each against its `mem_limit` (`deploy/README.md`'s table), and
  write it into `docs/sizing.md` under a new "On the Pi" heading. The
  hub note's memory budget gets adjusted from it.
- **C16. Updates**: `sudo apt-get full-upgrade -y`, then a reboot when
  convenient. It waits until now because it isn't needed to end the gap.
  Run it under `systemd-run` like C5, with
  `DEBIAN_FRONTEND=noninteractive` and `-o
  Dpkg::Options::=--force-confold`, so it can't stop at a question.
  2027-01-01: nothing to upgrade, on an image a week old, so no reboot.

## D. After the hub has proved itself: the AWS decommission

Steps 3 to 7 of the decommission note's "Decommission steps". Steps 1 and 2
were C1 to C3. Wait until C10 has passed and D0 has: until then, a rollback
gets the old logger back with its S3 uploads and live stream working. From the old repo's `cloud/infrastructure`, with
the `solar` profile (logged in with `aws sso login --profile solar`). These
change and delete production resources, and some can't be undone.

Everything in the decommission note's "Things that must keep working" must
still work afterwards: the ACM certificate and its validation CNAME, the
site's CNAME and the `SigenSite` distribution, the shares' `v/*` bundles,
and Cognito with the Google OAuth client. D2 records them before anything
changes, and D5 compares. **Stop at any check that fails.** Nothing has
changed before D4, and D4 can be undone until D6.

### What the CDK code says

Checked read-only in the old repo's `cloud/` on 2026-12-29, for the two
questions the decommission note left open:

- **`SigenLive`'s tables aren't all `DESTROY`.** The live table (the
  five-minute cache) is `RemovalPolicy.DESTROY`, and so are its log groups.
  **The device tracker's table is `RETAIN`**, with point-in-time recovery
  on, because it was the one thing not copied from the archive. It survives
  the stack's deletion, so D7 deletes it by hand, and D3 reads its name
  first, while the stack's outputs still exist.
- **`SigenSite` does read an output of `SigenLive`**, but through a weak
  reference: `cdk.json` sets `@aws-cdk/core:defaultCrossStackReferences` to
  `weak`, so the CLI resolves `Fn::GetStackOutput` at deploy time and inlines
  it as a literal. There's no CloudFormation export, so **CloudFormation
  won't stop `SigenLive` being deleted first**. Only this order does: delete
  it before `SigenSite` drops the routes, and CloudFront sends `/live`,
  `/api/live/*`, `/devices` and `/api/tracker/*` to an API that no longer
  exists, and the next `cdk deploy SigenSite` fails to resolve the output.
- **What drops the routes**: `bin/app.ts` passes `live_api_domain ||
  SigenLive's domain` to `SigenSite`, and `SiteStack` adds the four live
  behaviours, the live pages and their assets only when that's set. So
  `live_region` must be `""` **and** `live_api_domain` absent or `""`. It's
  absent today (only the key's presence was checked).
- **`cdk destroy SigenLive` won't find it** once `live_region` is `""`,
  because the app no longer defines it. D6 deletes it with CloudFormation
  instead.
- **The IoT certificate isn't in any stack.** It was made by hand. The stack
  only attaches the policy and the `sigen-pi` thing to it, so it's left
  behind when the stack goes, detached, and D8 deletes it.
- **The Pi's IAM user is `<bucket>-logger`**, in `SigenData`
  (`sigen-logger-pi` is only the Pi's profile name). Its access key was made
  by hand, so it isn't in the stack either. D9 deletes the key, and leaves
  the user, which can only `PutObject` under `raw/`.
- **`cdk deploy SigenSite` without `--exclusively`.** The old README says
  never to add it (the edge gate's asset hash comes out wrong). Without it
  the other stacks report no changes, and `SigenAuthPool`'s secret isn't
  needed.
- **`v/*` is safe.** `SigenSite`'s site deployment prunes, but excludes `v/*`
  (the shares' pinned bundles) and the entry points. The live pages and
  their assets are pruned, which is what's wanted.

### The steps

- **D0. A day of good data**, checked on the Pi with SQL (decision 76: the
  check used to be Grafana, which now waits for the NAS). Once the hub has
  run a day or more, read it as `analyst` over the container's loopback,
  from the Mac, where 1Password is. The password goes in on stdin, never on
  a command line:

  ```sh
  { op read op://<vault>/pg-analyst/password; cat d0.sql; } | ssh <pi> \
    'cd ~/home-hub/deploy && docker compose exec -T timescaledb sh -c \
     "IFS= read -r PGPASSWORD; export PGPASSWORD; exec psql -X -h 127.0.0.1 -U analyst -d telemetry"'
  ```

  with `d0.sql` (not kept in the repo) holding, from `<from>`, the first
  full hour after C9:

  ```sql
  -- Every hour: 3600 at 1Hz, 360 at 10s, 60 a minute (the last hour is partial).
  SELECT date_trunc('hour', time) AS hour,
    count(*) FILTER (WHERE sensor_id = 'pv_power_w')        AS "1hz",
    count(*) FILTER (WHERE sensor_id = 'grid_frequency_hz') AS "10s",
    count(*) FILTER (WHERE sensor_id = 'uptime_s')          AS "60s"
  FROM readings WHERE device_id = 'sigen_inverter' AND time >= '<from>'
  GROUP BY 1 ORDER BY 1;
  -- Every gap over 1.5s.
  WITH t AS (SELECT time, lag(time) OVER (ORDER BY time) AS prev FROM readings
             WHERE device_id = 'sigen_inverter' AND sensor_id = 'pv_power_w' AND time >= '<from>')
  SELECT prev, time, time - prev AS gap FROM t WHERE time - prev > interval '1.5 s';
  -- The ESP32's health: all 0.
  SELECT sensor_id, max(value) FROM readings WHERE device_id = 'sigen_inverter' AND time >= '<from>'
    AND sensor_id IN ('modbus_dead_ticks', 'modbus_reconnects', 'modbus_rediscoveries', 'buffer_samples_dropped')
  GROUP BY 1;
  -- No energy counter goes backwards: every drop 0.
  WITH c AS (SELECT sensor_id, value - lag(value) OVER (PARTITION BY sensor_id ORDER BY time) AS step
             FROM readings WHERE device_id = 'sigen_inverter' AND sensor_id LIKE '%energy_total_wh' AND time >= '<from>')
  SELECT sensor_id, min(step) AS worst_step FROM c GROUP BY 1;
  SELECT count(*) AS rejected FROM rejected_messages WHERE time >= '<from>';
  ```

  **Stop** at a short hour or a gap you can't explain (a known restart, a
  reboot's second: decision 74), any health value above 0, a negative
  `worst_step`, or a rejected message. **Passed 2027-01-02**, from
  2027-01-01 00:00Z to 05:09Z: every hour complete (08:00 had one row more,
  when the board's sample phase crossed a whole second), only the three gaps
  of 1 January's maintenance window (00:25 to 00:33Z: a reboot's second, a
  router restart, the OTA), every health value 0, no counter step below 0,
  nothing rejected.
Set `OUT` to this repo's `../data/cutover` folder in the shell you run them
in, and fill the placeholders from `cloud.json` (`domain`, `certificate_arn`,
`cognito_user_pool_id`, `cognito_client_id`, `live_cert_id`, `bucket`).

- **D1. The checkout is what's deployed.** AWS records no commit for the old
  deployment (its only version marker is a hash of the viewer's sources), so
  the proof is that the checkout and `cloud.json`, as they are, make exactly
  what's deployed. Before touching `cloud.json`:

  ```sh
  git status --porcelain              # prints nothing
  npx cdk diff --profile solar        # every stack: no differences
  ```

  Any difference at all is a stop. Find out why (an edit since the last
  deploy, a dependency in `node_modules`, `cloud.json`) before going on.
  `cdk deploy SigenSite` without `--exclusively` (as the old README insists)
  also deploys the stacks it depends on, which this shows have nothing to
  change.
- **D2. Record what must keep working**, for D5 to compare:

  ```sh
  DIST=$(aws cloudfront list-distributions --profile solar --output text \
      --query "DistributionList.Items[?contains(Aliases.Items || \`[]\`, '<domain>')].Id")
  aws cloudfront get-distribution-config --id "$DIST" --profile solar \
      --query 'DistributionConfig.{Aliases:Aliases,Cert:ViewerCertificate,Default:DefaultCacheBehavior,Behaviors:CacheBehaviors.Items,Origins:Origins.Items[].Id}' \
      > "$OUT/distribution-before.json"
  aws cloudfront get-distribution --id "$DIST" --profile solar --query 'Distribution.DomainName' --output text
  dig +short CNAME <domain>           # that domain: the site's CNAME
  aws acm describe-certificate --certificate-arn <certificate_arn> --region us-east-1 --profile solar \
      --query 'Certificate.{Status:Status,Renewal:RenewalEligibility,NotAfter:NotAfter,Record:DomainValidationOptions[0].ResourceRecord}' \
      > "$OUT/acm-before.json"
  dig +short CNAME <Record.Name from acm-before.json>   # its Record.Value: the validation CNAME
  aws cognito-idp list-identity-providers --user-pool-id <cognito_user_pool_id> --region us-east-1 --profile solar \
      > "$OUT/cognito-idps-before.json"     # Google is there
  aws cognito-idp describe-user-pool-client --user-pool-id <cognito_user_pool_id> --client-id <cognito_client_id> \
      --region us-east-1 --profile solar \
      --query 'UserPoolClient.{Callbacks:CallbackURLs,Logouts:LogoutURLs,Providers:SupportedIdentityProviders}' \
      > "$OUT/cognito-client-before.json"
  ```

  The certificate is `ISSUED` and `ELIGIBLE` for renewal, and both CNAMEs
  answer as shown. In the Google Cloud console, the OAuth consent screen's
  publishing status is "In production", not "Testing" (which limits
  sessions to 7 days).
- **D3. Record what `SigenLive` holds**, and, optionally, a last export of
  the device tracker (`GET /api/tracker/export`, signed in, at `<domain>`).
  The note says its data isn't kept.

  ```sh
  aws cloudformation describe-stacks --stack-name SigenLive --region ap-southeast-2 \
      --profile solar --query 'Stacks[0].Outputs' --output table   # note TrackerTableName
  ```

- **D4. Drop the live routes.** In `cloud.json`, set `"live_region": ""`, and
  leave `live_api_domain` out. Then diff every stack again:

  ```sh
  npx cdk diff --profile solar
  ```

  Go on only if all of these hold. Otherwise put `live_region` back.
  - Every stack but `SigenSite` shows no differences, and `SigenLive` isn't
    listed.
  - In `SigenSite`, what goes is the four live behaviours (`/live`,
    `/api/live/*`, `/devices`, `/api/tracker/*`), the live API's origin and
    the `LiveApiCache` policy, and what changes besides is the site
    deployment's source and invalidation paths (the live pages are no
    longer built). The behaviours after the four shift up the list, which
    can show as changed entries: their path patterns and settings must be
    the same as before.
  - Nothing is replaced, and nothing changes the distribution's aliases,
    its certificate, its default behaviour, the edge functions (the sign-in
    gate) on any behaviour that stays, the bucket or its policy, or the
    deployment's `exclude` (`v/*` and the entry points).

  Then:

  ```sh
  npx cdk deploy SigenSite --profile solar
  ```

  CloudFront takes several minutes to update.
- **D5. Check it**, against D2's records:

  ```sh
  aws cloudfront get-distribution-config --id "$DIST" --profile solar \
      --query 'DistributionConfig.{Aliases:Aliases,Cert:ViewerCertificate,Default:DefaultCacheBehavior,Behaviors:CacheBehaviors.Items,Origins:Origins.Items[].Id}' \
      > "$OUT/distribution-after.json"
  jq -S '.Behaviors |= map(select(.PathPattern | IN("/live", "/api/live/*", "/devices", "/api/tracker/*") | not))
         | del(.Origins)' "$OUT/distribution-before.json" > "$OUT/distribution-expected.json"
  diff "$OUT/distribution-expected.json" <(jq -S 'del(.Origins)' "$OUT/distribution-after.json")   # prints nothing
  jq -r '.Origins[]' "$OUT/distribution-before.json" "$OUT/distribution-after.json" | sort | uniq -u   # only the live API's origin
  ```

  Then D2's other commands again: the same CNAMEs, the certificate still
  `ISSUED` and `ELIGIBLE` with the same record, and Cognito's output the
  same as the `-before` files (`diff`). And by hand: `/live` no longer serves
  the live page, `/api/live/seed` no longer reaches the API, a few
  `/p/{uid}` links work signed out, and `/view` works signed in through
  Google.

  If anything's wrong, put `live_region` back in `cloud.json` and `cdk
  deploy SigenSite` again: `SigenLive` still exists, so that's the state
  before D4.
- **D6. Delete `SigenLive`.** From here the live stream can't come back:

  ```sh
  aws cloudformation delete-stack --stack-name SigenLive --region ap-southeast-2 --profile solar
  aws cloudformation wait stack-delete-complete --stack-name SigenLive --region ap-southeast-2 --profile solar
  ```

- **D7. Delete the tracker's table**, which the stack kept:

  ```sh
  aws dynamodb describe-table --table-name <TrackerTableName> --region ap-southeast-2 \
      --profile solar --query 'Table.TableStatus'                # ACTIVE: it outlived the stack
  aws dynamodb delete-table --table-name <TrackerTableName> --region ap-southeast-2 --profile solar
  ```

- **D8. The IoT certificate** (the old logger's live stream login):

  ```sh
  aws iot update-certificate --certificate-id <live_cert_id> --new-status INACTIVE \
      --region ap-southeast-2 --profile solar
  aws iot delete-certificate --certificate-id <live_cert_id> --region ap-southeast-2 --profile solar
  ```

  If it says the certificate is still attached, `aws iot
  list-attached-policies --target <its ARN>` and `aws iot
  list-principal-things --principal <its ARN>` show what to detach.
- **D9. The old logger's access key** (the S3 upload login):

  ```sh
  aws iam list-access-keys --user-name <bucket>-logger --profile solar
  aws iam update-access-key --user-name <bucket>-logger --access-key-id <id> --status Inactive --profile solar
  aws iam delete-access-key --user-name <bucket>-logger --access-key-id <id> --profile solar
  ```

- **D10. The old USB stick** still holds `live-cert/` and the `sigen-logger-pi`
  profile, which are now dead, and the old logger's local archive. Keep it
  as a cold copy, or wipe it once a rollback is no longer wanted.
- **D11. The viewer page stays as it is.** Decided 2026-12-29: no change to
  the old deployment for this, so `/view` keeps saying its data can be up to
  an hour behind (decision 69).
- **D12. Afterwards.** The budget alarm stays, and the next bill should be
  under $1 a month. `SigenLive`'s region still has its CDK bootstrap stack,
  which costs next to nothing: leave it, or delete it if nothing else will
  use that region. ACM renews the certificate about 60 days before its
  `NotAfter` (in `acm-before.json`). Put a reminder in that window to check
  `aws acm describe-certificate` shows a later `NotAfter`: if the
  validation CNAME has gone, renewal fails silently.

## E. Afterwards

- **The history import**, once C10 has passed: the old archive into the
  hub, in the one-off `history-import` container (decision 70). It has no
  network, reaches Postgres over its socket, and reads the archive from the
  data folder, read-only. First the archive, on the Mac: everything up to
  the cutover (the Mac's copy ended on 2026-12-21, and `aws s3 sync` fetches
  only what's missing), then a dry run, which reads every day without a
  database:

  ```sh
  make archive-sync DAYS="2026 2027"
  make history-import IMPORT_ARGS="--dry-run --before <cutover time + 1s, like 2027-01-10T04:50:13Z> --from 2026-08-13 --to <the cutover's UTC day>"
  ```

  It prints a line per UTC day. Measured over the archive to 2026-12-21, a
  full day has 43,975 to 46,369 records, and these are the known short
  ones:

  | Day (UTC) | Records | Why |
  |---|---|---|
  | 2026-08-13 | 3,768 | The first file starts at 21:25 UTC |
  | 2026-09-03, 2026-09-04 | 30,426, 32,706 | The 16-hour outage |
  | 2026-11-26 | 39,263 | A shorter gap |
  | the cutover's day | fewer | It stops at the cutover |

  Any other day well under 44,000, or missing, means files are missing:
  sync again before going on. Then copy it (390MB or so):

  ```sh
  rsync -a ../data/sigen-archive/ <pi>:sigen-archive/
  ```

  Then on the Pi, from `~/home-hub/deploy`, inside `tmux` (`sudo apt-get
  install tmux`), since it runs for a while:

  ```sh
  set -a && . ./.env && set +a
  sudo mkdir -p "$HUB_DATA_DIR/sigen-archive"
  sudo rsync -a ~/sigen-archive/ "$HUB_DATA_DIR/sigen-archive/" && rm -r ~/sigen-archive
  sudo chmod -R a+rX "$HUB_DATA_DIR/sigen-archive"
  docker compose --env-file .env run --rm history-import \
      --before <cutover time + 1s, like 2027-01-10T04:50:13Z> --from 2026-08-13 --to <the cutover's UTC day>
  ```

  Its days should match the dry run's, line for line, with `inserted` close
  to `rows`.

  `--before` is one second after C3's time, which `decode.py` cut to the
  second, so the last record is included and nothing after it. It prints a
  line per day; running it again only counts duplicates, so an interrupted
  run can just start again (with `--from` at the day it stopped). The
  archive stays in the data folder as a cold copy. It's about 14GB in the
  database before compression and 729MB after (`docs/sizing.md`), and the
  compression policy takes care of it over the following days.
- **Grafana waits for the NAS** (decision 76): the backups, a replica
  restored from them on the Mac Studio, and Grafana reading that, never the
  Pi. That's stage 8 of `docs/hardware-stages.md`.
- **The real sizing figures**, after a week or so: the router's `db_*`
  health metrics (bytes per row before and after compression, rows per
  day) into `docs/sizing.md` beside WP6's, and into the TimescaleDB store
  note in place of its estimates (its `TODO`).
- **The inverter-level PV energy block** (31509 + 4, every 60s): nothing is
  published from it. Once `modbus_latency_p95_ms` has a week of history,
  decide whether to drop it from the block plan in the next firmware
  release (the ESP32 note's `TODO`).

## Rollback

If the hub doesn't come up, or the ESP32 can't publish to it, and it can't
be fixed in the time you're willing to lose data for.

1. **Stop the ESP32 first**: unplug its Ethernet. Otherwise it's a second
   Modbus client once the old logger starts.
2. Shut the Pi down (`sudo shutdown -h now`, or pull the power if it's
   unreachable), and unplug the SSD.
3. Put the old USB stick back, and power on. The bootloader finds no SD
   card, boots the stick, and the old logger's units start, because C1
   didn't disable them. Check with its `bin/status.sh` and `python3 sync.py
   --status`.
   - **Before Part D** (the plan): everything works as before. The archive
     has a gap from C1 to now, and nothing else is lost.
   - **After Part D**: the logger records, but its uploads fail (D9 deleted
     the key) and the live stream can't connect (D8, and `SigenLive` is
     gone). Its data stays on the stick. Stop and disable the uploader and
     the live stream to quiet the errors (`sudo systemctl disable --now
     sigen-sync.timer sigen-live.service`). To upload again, make a
     new key with `aws iam create-access-key --user-name <bucket>-logger`
     and put it in the Pi's `sigen-logger-pi` profile.
4. The SSD keeps everything the hub wrote. The next attempt starts again at
   C1, and with C5 to C7 already done, it's shorter.
