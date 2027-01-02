# The hub's deployment

Everything the Pi runs, as config: one Compose file, and the config each
service reads. Nothing here holds an address, a hostname, a password or a
key. Those go in `.env` and `tls/`, which git ignores, and reach the
containers as files: passwords as Compose secrets, certificates from the
data folder. See `docs/security.md`.

| Service | Image | Memory limit | Reachable from |
|---|---|---|---|
| `mosquitto` | `eclipse-mosquitto` | 128MB | The LAN, on `MQTT_PORT` (8883): TLS only, and every client logs in with a client certificate |
| `timescaledb` | `timescale/timescaledb` (PG16) | 1.5GB | The Compose network (as `router`) and the Mac (as `analyst`, over TLS only, until stage 8's replica replaces it: decision 76), on `PG_PORT` |
| `router` | `home-hub/router`, built by `make image` | 256MB | Nothing: it only connects out |
| `homeassistant` | `ghcr.io/home-assistant/home-assistant` | 1.2GB | Every interface the Pi has, on 8123 (host networking), behind its own login |
| `firmware` | `nginx` | 32MB | The LAN, on `FIRMWARE_PORT` |

`migrate` is a one-off that isn't started by `up`. It applies the database
migrations and sets the role passwords. So is `history-import`, which loads
the old logger's archive from `$HUB_DATA_DIR/sigen-archive` once, after the
cutover (`docs/cutover.md`, part E). Both have no network, and reach
Postgres over its Unix socket.

## Rehearse it first

The whole stack runs on a development machine with throwaway values:

```sh
make deploy-rehearse        # build the image, start everything, check it
make deploy-rehearse-down   # stop it and delete its data
```

`scripts/rehearse check` then confirms each service behaves as the design
notes say: who can connect to Postgres and who can't, what the firmware
server will and won't serve, that a device's reading reaches the database,
and so on. Between the two commands the stack is an ordinary Compose
project: `docker compose --env-file .env.dev ps`, from this folder.

## Putting it on the Pi

The step-by-step runbook is `docs/cutover.md`, which runs these steps in
the order that keeps the data gap short. In outline, with the first four
steps on the Mac, where 1Password is:

1. **`.env`.** Copy `.env.example` to `.env.tpl`, replace every `CHANGE_ME`,
   then `scripts/make-env .env.tpl .env`. It reads each `op://` value from
   1Password.
2. **The CA, once.** `scripts/make-certs ca <ca folder>`, with the folder
   outside the repo (say `~/home-hub-ca`). Store `ca.key` in 1Password as it
   says (the `tls-ca` document), then delete the local copy. Keep the
   folder: it records every certificate issued, which revoking one needs.
   Nothing else in it is secret. Needs OpenSSL 3 (`brew install openssl`).
3. **The hub's certificates.** `scripts/make-certs hub <ca folder> tls
   router.toml --ip <HUB_BIND_IP>`, from this folder. It writes `tls/`
   (ignored by git): the broker's and Postgres's server certificates, the
   router's and Home Assistant's client certificates, the CA and its CRL.
   And one for you, as `admin`: `scripts/make-certs client <ca folder>
   ~/.config/home-hub admin router.toml`.
4. **The router image.** `make image`, then `docker save home-hub/router |
   ssh <pi> docker load`.
5. **On the Pi**, from this folder, with `.env` and `tls/` copied across
   (`chmod 600 .env`):

   ```sh
   scripts/prepare-data-dir "$HUB_DATA_DIR" tls mosquitto/acl_file
   rm -r tls      # the data folder has its own copies now
   docker compose --env-file .env up -d --wait timescaledb mosquitto
   docker compose --env-file .env run --rm migrate
   docker compose --env-file .env up -d
   scripts/check-postgres-tuning
   ```

6. **Home Assistant's broker login**, once, in its UI, with `tls/ca.pem`,
   `homeassistant.pem` and `homeassistant.key` from the Mac: see
   `homeassistant/README.md`. Then delete the Mac's `tls/` too.

To watch the broker from the Mac, as `admin` (Mosquitto's clients: `brew
install mosquitto`):

```sh
mosquitto_sub -h <HUB_BIND_IP> -p 8883 --cafile <ca folder>/ca.pem \
    --cert ~/.config/home-hub/admin.pem --key ~/.config/home-hub/admin.key -t '#' -v
```

## Changing things later

| To | Do |
|---|---|
| Add a device, or change one's class | Edit `router.toml`, run `make acl`, issue the device's certificate (`make-certs client <ca folder> <out> <device_id> router.toml`) and provision it, copy `mosquitto/acl_file` to the Pi and run `prepare-data-dir` again, then restart `mosquitto` and `router` |
| Change what Home Assistant gets | Edit `router.toml` and restart `router`. It clears the Discovery configs of sensors that left |
| Renew the hub's certificates (Home Assistant warns 60 days before one expires, and when the hub's address changes) | Steps 3 and 5's `prepare-data-dir`, then restart `mosquitto`, `timescaledb` and `router`. No device changes: they trust the CA, not the certificate |
| Revoke a client certificate (a lost device, say) | `scripts/make-certs revoke <ca folder> <its certificate>` (the folder keeps a copy of each in `issued/`), copy the new `crl.pem` into `tls/`, `prepare-data-dir`, restart `mosquitto` |
| Replace a device's certificate | Issue a new one and provision it over USB (the firmware's README). Revoke the old one if it might be out there |
| Rotate a database password | Change the item, redo step 1, then `run --rm migrate` and restart `router` |
| Upgrade the router | `make image`, load it on the Pi, `run --rm migrate`, `up -d router` |
| Publish a firmware image | Copy `<version>.bin` and its `.sha256` into `$HUB_DATA_DIR/firmware/<device_type>/` |

## Things worth knowing

- **The memory limits need the kernel's memory controller.** Raspberry Pi
  OS turns it off (`cgroup_disable=memory`), and then Docker drops every
  `mem_limit` when it creates a container, with a warning (`Limitation
  discarded`), and `docker stats` shows the Pi's whole memory as each
  limit. Append `cgroup_enable=memory` to the one line of
  `/boot/firmware/cmdline.txt`, reboot, check
  `/sys/fs/cgroup/cgroup.controllers` lists `memory`, then `docker compose
  up -d --force-recreate`: a container created without its limit keeps
  running without it (`docs/cutover.md`, C5 and C13).
- **`HUB_BIND_IP` must be up before Docker starts.** Every published port
  is bound to the Pi's LAN address and not to every interface. If the Pi boots and Docker starts before that address
  exists, the containers can't bind and don't start. Give the Pi a static
  address, or make sure Docker waits for the network (it does by default on
  Raspberry Pi OS: `docker.service` is ordered after `network-online.target`).
  Check this once by rebooting the Pi.
- **Postgres takes its access rules from `postgres/pg_hba.conf.template`**,
  filled in from `.env` each time the container starts. The owner role can't
  connect over the network at all: `migrate` reaches Postgres over its Unix
  socket, through a shared volume.
- **`analyst` must use TLS**, since it's the one role that connects over the
  LAN (`hostssl` in `pg_hba.conf`). Postgres's certificate names the hub's
  address, and `psql` on the Mac verifies it: `sslmode=verify-full
  sslrootcert=<ca folder>/ca.pem`. Grafana never reads the Pi: it reads a
  replica restored from the NAS backups on the Mac Studio, and this listener
  closes once that works (decision 76). The router stays without TLS: its
  connection never leaves the Compose network.
- **The Postgres settings from the design note are pinned as flags** in the
  Compose file. The image still runs `timescaledb-tune` on its first start,
  and `scripts/check-postgres-tuning` shows the two side by side.
- **The broker's `acl_file` is generated.** Edit `router.toml` and run `make
  acl`. A test fails if the committed file is out of date.
- **The broker is TLS only, on 8883, with a client certificate for every
  login.** Its certificate names the hub's address (for devices, Home
  Assistant and `admin`), `mosquitto` (the router, on the Compose network)
  and `127.0.0.1`. A certificate's common name is its login, so the CA is
  what decides who may log in: `make-certs` only issues certificates for
  the logins in `router.toml`. The CRL lasts 20 years, because an
  out-of-date one would lock every client out.
- **The broker caps each client's queue at 64MB** as well as 100,000
  messages, so a long router outage can't push Mosquitto past its memory
  limit.
