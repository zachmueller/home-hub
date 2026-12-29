# Cutover runbook

Moving the Sigenergy logging from the old logger on the Pi to the ESP32, and
the Pi itself to the hub. Every step is run by hand, by Zach. Nothing here
has been run yet: fix this file wherever it turns out wrong.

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

Commands on the Mac run from this repo's root unless they say otherwise.

## A. Before the cutover

The old logger keeps running through all of this. Nothing here touches the
inverter, and the production ESP32 stays off every network.

- **A1. The bench checks**, below ([Bench checks](#b-bench-checks)). They come
  first, because they can change the firmware.
- **A2. The parts.** The SSD and its USB-to-SATA adapter, a patch cable to
  the switch port nearest the inverter (confirmed to supply 802.3af PoE), a
  USB-C cable, and the board's printed enclosure, with ventilation. Check the
  adapter's chip: plug it into the running Pi and run `lsusb` (or on the Mac,
  `system_profiler SPUSBDataType`). Note its vendor and product IDs.
  - ASMedia (`174c:…`) works well on the Pi 4: nothing to do.
  - JMicron (`152d:…`) is often unreliable over UAS: plan to add the quirk
    in A4.
  - Anything else: try it as it is, and add the quirk if `dmesg` shows UAS
    errors or resets after C4.
- **A3. The Pi's bootloader**, on the running old Pi, just after the old
  logger's hourly rotation (its file names are `sigen-<date>THH5…`, so at
  about :51 local time):

  ```sh
  vcgencmd bootloader_version
  sudo rpi-eeprom-update          # says whether a newer one is available
  sudo rpi-eeprom-update -a       # only if it is
  sudo -E rpi-eeprom-config --edit
  #   set BOOT_ORDER=0xf14, save
  sudo reboot
  ```

  `0xf14` is read right to left: USB first (4), then the SD card (1), then
  start again (f). With no SSD plugged in it falls through to the SD card, so
  the old logger comes back. That costs a minute or two of its data. After
  the reboot, `vcgencmd bootloader_config | grep BOOT_ORDER` shows `0xf14`,
  and the old logger's `bin/status.sh` is healthy.
- **A4. Pi OS onto the SSD**, on the Mac, with Raspberry Pi Imager: Raspberry
  Pi 4, Raspberry Pi OS Lite (64-bit), the SSD (through its adapter) as the
  storage. In the OS customisation: a hostname, a user whose password goes
  in the `Smart Home Hub` vault, SSH with your public key only (no password
  login), time zone `Pacific/Auckland`, and no Wi-Fi.
  - If A2 found a JMicron chip, open `cmdline.txt` on the SSD's `bootfs`
    volume on the Mac, and put `usb-storage.quirks=<vid>:<pid>:u` (A2's IDs)
    at the start of its one line, followed by a space.
  - Eject it. Don't boot it yet. It boots for the first time at C4.
- **A5. DHCP reservations**, in the home router:
  - the Pi: its MAC from `cat /sys/class/net/eth0/address` on the old Pi
    (the same hardware, so the same MAC from the SSD). Its address is
    `<HUB_BIND_IP>`.
  - the inverter's wired port, if it hasn't one already (FINDINGS 43). Its
    address is `<inverter>`.
  - the production ESP32: its MAC from its bench run
    (`docs/on-device-checks.md`, the production board's section).
  - the Mac: `PG_HBA_ANALYST_ADDRESS`, the only outside address Postgres
    accepts, as `analyst` over TLS. Grafana and `counter-check` connect from
    it.
- **A6. The database passwords**, in 1Password, one item per role:

  ```sh
  for role in postgres router analyst; do
      op item create --vault "Smart Home Hub" --category password \
          --title "pg-$role" --generate-password='letters,digits,32'
  done
  ```

- **A7. The Pi's `.env`**: `deploy/README.md`, step 1. `HUB_BIND_IP`,
  `PG_HBA_ANALYST_ADDRESS` (`/32`) and `FIRMWARE_BASE_URL` from A5.
- **A8. The CA, once**: `deploy/README.md`, step 2 (`make-certs ca <ca
  folder>`). Its key goes into the vault as the `tls-ca` document, and the
  local copy is deleted. Keep the folder: it records every certificate
  issued.
- **A9. The hub's certificates, and `admin`'s**: `deploy/README.md`, step 3
  (`make-certs hub <ca folder> tls router.toml --ip <HUB_BIND_IP>`, from
  `deploy/`).
- **A10. The firmware signing key, once**:

  ```sh
  firmware/sigen-esp32/scripts/sign-image --new-key ~/firmware-signing.pem
  ```

  Store it as it says, as the `firmware-signing` document in the vault, then
  delete the local file. From then on `make firmware-image` reads it from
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
  the hub's CA and `--modbus-host <inverter>`, with its Ethernet unplugged:
  `docs/on-device-checks.md`, [the production board's
  section](on-device-checks.md#the-production-board-before-the-cutover). Its
  first boot burns its eFuse, which is irreversible. From then on it stays
  off every network until C9.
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
unplug the SSD and put the SD card back, which brings the old logger back.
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
   key; a key change; and the bad images that must roll back.

**Then the production board (SKU 28771):** [its
section](on-device-checks.md#the-production-board-before-the-cutover), which
is step A12. It needs the hub's CA (A8) and the production image (A11).

## C. The cutover

The gap starts at C1. Allow about half an hour to C9: most of it is C5's
Docker install and C6's image load.

- **C1. Stop the old logger**, just after its hourly rotation (about :51
  local time), so the least data is in an open file. On the old Pi:

  ```sh
  systemctl list-units --all 'sigen*'      # expect the five below (the old config.json can rename them)
  sudo systemctl stop sigen-watchdog.timer sigen-logger.service sigen-live.service
  ```

  The old repo's `deploy/systemd/` units: `sigen-logger.service` (the
  capture), `sigen-live.service` (the AWS live stream), `sigen-sync.timer`
  (the S3 upload, every 5 minutes) and `sigen-watchdog.timer` (the staleness
  check, every 15 minutes). The watchdog opens no Modbus connection, but it
  would send a "capture stalled" alert all through the cutover, so it stops
  first. Leave the uploader for C2. Don't disable anything: if there's a
  rollback, they should start again on their own.
- **C2. The final partial hour.** The decommission note says the logger's
  `SIGTERM` handler gzips the open hour. The old repo's `docs/MIGRATION.md`
  says it's left as a `.bin`. So check, in `<old logger>`:

  ```sh
  ls data/*.bin 2>/dev/null                 # nothing, if the handler gzipped it
  ls data/ | sed -E 's#\.bin\.gz$##; s#\.bin$##' | sort | uniq -d   # must print nothing
  gzip data/<stem>.bin                      # only if a .bin was left and the line above printed nothing
  sudo systemctl start sigen-sync.service   # one upload now, as its own user
  journalctl -u sigen-sync.service -n 20     # it finished without errors
  python3 sync.py --status                  # 0 pending, no stranded block
  sudo systemctl stop sigen-sync.timer
  ```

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
    six counters.
  - Its time is UTC (that's `TZ=UTC`), and it's **the cutover time**: the
    last record in the archive. Write it down. For the history import later,
    `--before` is one second after it (the time is cut to the second).
- **C4. Boot the SSD.** Pull the Pi's power. Take the SD card out and label
  it (it's the rollback, and with it out the old logger can never start
  beside the ESP32). Plug the SSD into a blue USB 3 port, and power on.
  Then, over `ssh <pi>`:

  ```sh
  findmnt -no SOURCE /             # /dev/sda2: running from the SSD
  ip -4 addr show eth0             # <HUB_BIND_IP>
  lsusb -t                         # the adapter's driver: uas, or usb-storage with the quirk
  dmesg | grep -i -E 'uas|reset|quirk'
  ```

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

- **C8. Home Assistant's owner account**, at `http://<HUB_BIND_IP>:8123`,
  with its password in the vault. Its broker login can wait until C11: it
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
- **C10. Counter continuity**, a minute or two after C9, from the Mac on its
  reserved address:

  ```sh
  PG_HOST=<HUB_BIND_IP> PG_CA_FILE=<ca folder>/ca.pem \
  PG_ANALYST_PASSWORD='op://Smart Home Hub/pg-analyst/password' \
      op run -- make counter-check COUNTER_ARGS="--old ../data/cutover/old-last.txt"
  ```

  It checks each of the six lifetime counters is level or higher than the
  old logger's last value, by no more than the gap allows, and that the
  energy balance across them held (decision 66). A failure here doesn't mean
  roll back, because the data is being captured. It means the decode or the
  units are wrong somewhere, to fix in the firmware (and over OTA) before
  the history import.

  Also check nothing was rejected, on the Pi:

  ```sh
  docker compose --env-file .env exec -T timescaledb sh -c \
      'PGPASSWORD=$(cat /run/secrets/pg_owner_password) psql -U "$POSTGRES_USER" -d "$POSTGRES_DB" -f -' <<'SQL'
  SELECT reason, count(*) FROM rejected_messages WHERE time > now() - interval '1 hour' GROUP BY reason;
  SQL
  ```

- **C11. Home Assistant's broker login**: `deploy/homeassistant/README.md`,
  "What has to be done in the UI", with `tls/ca.pem`, `homeassistant.pem`
  and `homeassistant.key` from the Mac's `deploy/tls/`. Then check
  `sensor.sigen_inverter_pv_power_w` and `sensor.hub_db_open_chunk_bytes`
  have values. Then delete the Mac's `deploy/tls/` and
  `../data/cutover/deploy.tar.gz`: the Pi and Home Assistant have their own
  copies, and `<ca folder>` can make them again.
- **C12. A reboot**, once: `sudo reboot`. It checks that Docker starts after
  `<HUB_BIND_IP>` is up (`deploy/README.md`, "Things worth knowing"). The
  ESP32 buffers while the broker's down, so it loses nothing: afterwards
  `docker compose ps` is healthy again, and the ESP32's `buffer_samples`
  drains back to 0.
- **C13. The first `docker stats`**, after an hour or so:

  ```sh
  docker stats --no-stream --format 'table {{.Name}}\t{{.MemUsage}}\t{{.MemPerc}}\t{{.CPUPerc}}'
  ```

  Compare each against its `mem_limit` (`deploy/README.md`'s table), and
  write it into `docs/sizing.md` under a new "On the Pi" heading. The
  hub note's memory budget gets adjusted from it.
- **C14. Updates**: `sudo apt-get full-upgrade -y`, then a reboot when
  convenient. It waits until now because it isn't needed to end the gap.

## D. After the hub has proved itself: the AWS decommission

Steps 3 to 7 of the decommission note's "Decommission steps". Steps 1 and 2
were C1 to C3. Wait until C10 has passed and a day of data looks right in
Grafana: until then, a rollback gets the old logger back with its S3 uploads
and live stream working. From the old repo's `cloud/infrastructure`, with
the `solar` profile (logged in with `aws sso login --profile solar`). These
change and delete production resources, and some can't be undone.

### What the CDK code says

Checked read-only in the old repo's `cloud/` on 2026-12-29, for the two
questions the decommission note left open:

- **`SigenLive`'s tables aren't all `DESTROY`.** The live table (the
  five-minute cache) is `RemovalPolicy.DESTROY`, and so are its log groups.
  **The device tracker's table is `RETAIN`**, with point-in-time recovery
  on, because it was the one thing not copied from the archive. It survives
  the stack's deletion, so D5 deletes it by hand, and D1 reads its name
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
  because the app no longer defines it. D4 deletes it with CloudFormation
  instead.
- **The IoT certificate isn't in any stack.** It was made by hand. The stack
  only attaches the policy and the `sigen-pi` thing to it, so it's left
  behind when the stack goes, detached, and D6 deletes it.
- **The Pi's IAM user is `<bucket>-logger`**, in `SigenData`
  (`sigen-logger-pi` is only the Pi's profile name). Its access key was made
  by hand, so it isn't in the stack either. D7 deletes the key, and leaves
  the user, which can only `PutObject` under `raw/`.
- **`cdk deploy SigenSite` without `--exclusively`.** The old README says
  never to add it (the edge gate's asset hash comes out wrong). Without it
  the other stacks report no changes, and `SigenAuthPool`'s secret isn't
  needed.
- **`v/*` is safe.** `SigenSite`'s site deployment prunes, but excludes `v/*`
  (the shares' pinned bundles) and the entry points. The live pages and
  their assets are pruned, which is what's wanted.

### The steps

- **D1. Record what `SigenLive` holds**, and, optionally, a last export of
  the device tracker (`GET /api/tracker/export`, signed in, at `<site>`).
  The note says its data isn't kept.

  ```sh
  aws cloudformation describe-stacks --stack-name SigenLive --region ap-southeast-2 \
      --profile solar --query 'Stacks[0].Outputs' --output table   # note TrackerTableName
  ```

- **D2. Drop the live routes.** In the old repo's `cloud.json`, set
  `"live_region": ""` (and leave `live_api_domain` out). Then:

  ```sh
  npx cdk diff SigenSite --profile solar     # only the live behaviours, LiveApiCache and the live files go
  npx cdk deploy SigenSite --profile solar
  ```

  CloudFront takes several minutes to update.
- **D3. Check the links**: `/live` no longer serves the live page, and
  `/api/live/seed` no longer reaches the API. A few `/p/{uid}` links work
  signed out, and `/view` works signed in.
- **D4. Delete `SigenLive`:**

  ```sh
  aws cloudformation delete-stack --stack-name SigenLive --region ap-southeast-2 --profile solar
  aws cloudformation wait stack-delete-complete --stack-name SigenLive --region ap-southeast-2 --profile solar
  ```

- **D5. Delete the tracker's table**, which the stack kept:

  ```sh
  aws dynamodb describe-table --table-name <TrackerTableName> --region ap-southeast-2 \
      --profile solar --query 'Table.TableStatus'                # ACTIVE: it outlived the stack
  aws dynamodb delete-table --table-name <TrackerTableName> --region ap-southeast-2 --profile solar
  ```

- **D6. The IoT certificate** (the old logger's live stream login):

  ```sh
  aws iot update-certificate --certificate-id <live_cert_id> --new-status INACTIVE \
      --region ap-southeast-2 --profile solar
  aws iot delete-certificate --certificate-id <live_cert_id> --region ap-southeast-2 --profile solar
  ```

  If it says the certificate is still attached, `aws iot
  list-attached-policies --target <its ARN>` and `aws iot
  list-principal-things --principal <its ARN>` show what to detach.
- **D7. The old logger's access key** (the S3 upload login):

  ```sh
  aws iam list-access-keys --user-name <bucket>-logger --profile solar
  aws iam update-access-key --user-name <bucket>-logger --access-key-id <id> --status Inactive --profile solar
  aws iam delete-access-key --user-name <bucket>-logger --access-key-id <id> --profile solar
  ```

- **D8. The SD card** still holds `live-cert/` and the `sigen-logger-pi`
  profile, which are now dead, and the old logger's local archive. Keep it
  as a cold copy, or wipe it once a rollback is no longer wanted.
- **D9. The viewer page stays as it is.** Decided 2026-12-29: no change to
  the old deployment for this, so `/view` keeps saying its data can be up to
  an hour behind (decision 69).
- **D10. The budget alarm stays.** The next bill should be under $1 a month.
  `SigenLive`'s region still has its CDK bootstrap stack, which costs next to
  nothing: leave it, or delete it if nothing else will use that region.

## E. Afterwards

- **The history import**, once C10 has passed: the old archive into the
  hub, in the one-off `history-import` container (decision 70). It has no
  network, reaches Postgres over its socket, and reads the archive from the
  data folder, read-only. First the archive, from the Mac (390MB or so):

  ```sh
  make archive-sync DAYS=<YYYYMM>                 # the cutover's month, so the last days are there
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
      --before <cutover time + 1s, like 2027-01-10T04:50:13Z> --from 2026-08-14 --to <the cutover's UTC day>
  ```

  `--before` is one second after C3's time, which `decode.py` cut to the
  second, so the last record is included and nothing after it. It prints a
  line per day; running it again only counts duplicates, so an interrupted
  run can just start again (with `--from` at the day it stopped). The
  archive stays in the data folder as a cold copy. It's about 14GB in the
  database before compression and 729MB after (`docs/sizing.md`), and the
  compression policy takes care of it over the following days.
- Grafana on the Mac, reading the Pi as `analyst` over TLS
  (`deploy/README.md`, "Things worth knowing").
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
3. Put the SD card back, and power on. The bootloader finds no USB disk,
   boots the SD card, and the old logger's units start, because C1 didn't
   disable them. Check with its `bin/status.sh` and `python3 sync.py
   --status`.
   - **Before Part D** (the plan): everything works as before. The archive
     has a gap from C1 to now, and nothing else is lost.
   - **After Part D**: the logger records, but its uploads fail (D7 deleted
     the key) and the live stream can't connect (D6, and `SigenLive` is
     gone). Its data stays on the SD card. Stop and disable the uploader and
     the live stream to quiet the errors (`sudo systemctl disable --now
     sigen-sync.timer sigen-live.service`). To upload again, make a
     new key with `aws iam create-access-key --user-name <bucket>-logger`
     and put it in the Pi's `sigen-logger-pi` profile.
4. The SSD keeps everything the hub wrote. The next attempt starts again at
   C1, and with C5 to C7 already done, it's shorter.
