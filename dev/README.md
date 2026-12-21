# Local dev stack

Everything the router needs, on one machine: TimescaleDB, Mosquitto and
Grafana, plus Home Assistant if you ask for it.

```sh
make dev-up      # start it and apply the database migrations
make dev-up-ha   # the same, plus Home Assistant
make dev-up-router  # the same, plus the router as the container the Pi will run
make dev-ps      # what's running
make dev-down    # stop it, keeping the data
make dev-reset   # stop it and delete the data
make test-db     # run the migrations on a fresh container and check the result
make test-integration   # the router's integration tests
```

Day to day, run the router with cargo against the stack:

```sh
set -a && . ./.env && set +a
ROUTER_CONFIG=dev/router.toml cargo run -p router
```

The first `make dev-up` writes `.env` from `.env.example`, with a random
password in place of every `change-me`. These are throwaway dev passwords.

| Service | Address (from `.env`) | Login |
|---|---|---|
| TimescaleDB | `127.0.0.1:$PG_PORT`, database `$PG_DATABASE` | `router` and `analyst`, with `PG_ROUTER_PASSWORD` and `PG_ANALYST_PASSWORD`. The owner (`PG_OWNER_USER`) is only for migrations |
| Mosquitto | `127.0.0.1:$MQTT_PORT` | `router`, `homeassistant`, `admin`, and each name in `MQTT_DEV_DEVICES` (they share `MQTT_DEVICE_PASSWORD`) |
| Grafana | `http://127.0.0.1:$GRAFANA_PORT` | `admin` with `GRAFANA_ADMIN_PASSWORD`. The `Telemetry` data source is already set up, as `analyst` |
| Home Assistant | `http://127.0.0.1:$HA_PORT` | Create a user on first visit |

Every port is published on `127.0.0.1` only, and the defaults are unusual
ports so they don't clash with a Postgres or Grafana you already run.

## How it differs from the Pi

- **Config is copied into images, not bind-mounted.** `mosquitto/` and
  `grafana/` each have a small Dockerfile that copies the config in. Bind
  mounts only work when the Docker VM can see the repo's folder, which isn't a
  given on a Mac.
- **Mosquitto's password file is built at start-up** from the passwords in
  `.env`. On the Pi it's built from 1Password by a deploy script.
- **`mosquitto/acl_file` is written by hand** from the access rules table. The
  Pi's is generated from the router's config.
- **Grafana is here for convenience.** On the real setup it runs on the Mac
  and reads the Pi's database over the LAN.

## Home Assistant

MQTT can't be configured from a file, so after `make dev-up-ha`: Settings →
Devices & services → Add integration → MQTT, with broker `mosquitto`, port
`1883`, username `homeassistant` and `MQTT_HOMEASSISTANT_PASSWORD` from `.env`.
