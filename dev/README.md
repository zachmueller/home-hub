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
password in place of every `change-me`, and `make dev-certs` writes a dev CA
and a client certificate for every MQTT login into `dev/certs/` (both
ignored by git). These are throwaway: delete `dev/certs/` and run `make
dev-certs` again to start over, then rebuild the images (`make dev-up` does).

| Service | Address (from `.env`) | Login |
|---|---|---|
| TimescaleDB | `127.0.0.1:$PG_PORT`, database `$PG_DATABASE` | `router` and `analyst`, with `PG_ROUTER_PASSWORD` and `PG_ANALYST_PASSWORD`. The owner (`PG_OWNER_USER`) is only for migrations |
| Mosquitto | `127.0.0.1:$MQTT_PORT`, TLS only | A client certificate per login: `dev/certs/<login>.pem` and `.key` for `router`, `homeassistant`, `admin` and each device in `dev/router.toml`. Trust `dev/certs/ca.pem`. No passwords |
| Grafana | `http://127.0.0.1:$GRAFANA_PORT` | `admin` with `GRAFANA_ADMIN_PASSWORD`. The `Telemetry` data source is already set up, as `analyst` |
| Home Assistant | `http://127.0.0.1:$HA_PORT` | `dev`, with the password `dev/ha-setup.sh` writes to `../data/dev-ha/auth.json` |

Every port is published on `127.0.0.1` only, and the defaults are unusual
ports so they don't clash with a Postgres or Grafana you already run.

To watch the broker as `admin` (Mosquitto's clients: `brew install
mosquitto`):

```sh
mosquitto_sub -h 127.0.0.1 -p "$MQTT_PORT" --cafile dev/certs/ca.pem \
    --cert dev/certs/admin.pem --key dev/certs/admin.key -t '#' -v
```

## How it differs from the Pi

- **Config is copied into images, not bind-mounted.** `mosquitto/` and
  `grafana/` each have a small Dockerfile that copies the config in. Bind
  mounts only work when the Docker VM can see the repo's folder, which isn't a
  given on a Mac.
- **The certificates are copied into the images**, the broker's and the
  router's, with a dev CA whose key stays in `dev/certs/ca/`. On the Pi the
  CA's key is in 1Password, and the certificates are mounted from the data
  folder.
- **`mosquitto/acl_file` is written by hand** from the access rules table. The
  Pi's is generated from the router's config.
- **Grafana is here for convenience.** On the real setup it runs on the Mac
  Studio and reads a replica restored from the NAS backups, never the Pi
  (decision 76). The starter dashboard is in
  `grafana/provisioning/dashboards/`.
- **Home Assistant has the Pi's configuration and alerts baked in**
  (`homeassistant/Dockerfile`), and no volume, so a new container starts
  fresh from the repo.

## Home Assistant

After `make dev-up-ha`, run `dev/ha-setup.sh`. It does the onboarding and
adds the MQTT integration (broker `mosquitto` on 8883, the `homeassistant`
client certificate, and `ca.pem` as its CA) through Home Assistant's API,
since MQTT can't be configured from a file.
It's safe to run again. `dev/ha-setup.sh token` prints an access token for
the REST API.

## The bench: a fake inverter and the simulated firmware

```sh
make fake-modbus   # a fake inverter on 127.0.0.1:15020, replaying the archive
make sim           # the firmware's logic, polling it and publishing as sigen_inverter
make bench         # the whole end-to-end test, about an hour (BENCH_MINUTES)
```

`fake-modbus` takes commands on `127.0.0.1:15021`, one a line: `stall`,
`resume`, `delay <ms>`, `all-ones on|off`, `drop`, `status`.
