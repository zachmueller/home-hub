# The hub's deployment

Everything the Pi runs, as config: one Compose file, and the config each
service reads. Nothing here holds an address, a hostname or a password. Those
go in `.env`, which git ignores.

| Service | Image | Memory limit | Reachable from |
|---|---|---|---|
| `mosquitto` | `eclipse-mosquitto` | 128MB | The LAN, on `MQTT_PORT` |
| `timescaledb` | `timescale/timescaledb` (PG16) | 1.5GB | The Compose network (as `router`) and the Mac (as `analyst`), on `PG_PORT` |
| `router` | `home-hub/router`, built by `make image` | 256MB | Nothing: it only connects out |
| `homeassistant` | `ghcr.io/home-assistant/home-assistant` | 1.2GB | Every interface the Pi has, on 8123 (host networking), behind its own login |
| `firmware` | `nginx` | 32MB | The LAN, on `FIRMWARE_PORT` |

`migrate` is a one-off that isn't started by `up`. It applies the database
migrations and sets the role passwords.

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

The step-by-step runbook comes with the cutover (`docs/cutover.md`). In
outline, with the first three steps on the Mac, where 1Password is:

1. **`.env`.** Copy `.env.example` to `.env.tpl`, replace every `CHANGE_ME`,
   then `scripts/make-env .env.tpl .env`. It reads each `op://` value from
   1Password.
2. **The broker's password file.** `scripts/make-password-file router.toml
   password_file`, run from the repo root. One login per service and per
   device in `router.toml`, each from the `mqtt-<login>` item.
3. **The router image.** `make image`, then `docker save home-hub/router |
   ssh <pi> docker load`.
4. **On the Pi**, from this folder, with `.env` and `password_file` copied
   across:

   ```sh
   scripts/prepare-data-dir "$HUB_DATA_DIR" password_file mosquitto/acl_file
   docker compose --env-file .env up -d --wait timescaledb mosquitto
   docker compose --env-file .env run --rm migrate
   docker compose --env-file .env up -d
   scripts/check-postgres-tuning
   ```

5. **Home Assistant's broker login**, once, in its UI: see
   `homeassistant/README.md`.

## Changing things later

| To | Do |
|---|---|
| Add a device, or change one's class | Edit `router.toml`, run `make acl`, add its `mqtt-<id>` item to 1Password, redo steps 2 and 4 (`prepare-data-dir`), then restart `mosquitto` and `router` |
| Change what Home Assistant gets | Edit `router.toml` and restart `router`. It clears the Discovery configs of sensors that left |
| Rotate a broker password | Change the item in 1Password, redo steps 2 and 4 (`prepare-data-dir`), restart `mosquitto`. For a device, reflash it too |
| Rotate a database password | Change the item, redo step 1, then `run --rm migrate` and restart `router` |
| Upgrade the router | `make image`, load it on the Pi, `run --rm migrate`, `up -d router` |
| Publish a firmware image | Copy `<version>.bin` and its `.sha256` into `$HUB_DATA_DIR/firmware/<device_type>/` |

## Things worth knowing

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
- **The Postgres settings from the design note are pinned as flags** in the
  Compose file. The image still runs `timescaledb-tune` on its first start,
  and `scripts/check-postgres-tuning` shows the two side by side.
- **The broker's `acl_file` is generated.** Edit `router.toml` and run `make
  acl`. A test fails if the committed file is out of date.
- **The broker caps each client's queue at 64MB** as well as 100,000
  messages, so a long router outage can't push Mosquitto past its memory
  limit.
