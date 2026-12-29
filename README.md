# home-hub

Code for a home telemetry hub that runs on a Raspberry Pi. Devices around the
house publish their readings over MQTT, and the hub stores every reading at
full resolution and passes a smaller, throttled subset on to Home Assistant.

```
devices ──MQTT──▶ Mosquitto ──▶ router ──▶ TimescaleDB   (everything, kept)
                                   └─────▶ Home Assistant (allowlisted, throttled)
```

The first device is an ESP32 that reads a solar inverter over Modbus TCP. It
only ever reads: the firmware has no code path that writes to the inverter.

## Status

Early. The pieces below are being built in order. So far: the spec crate, the
database schema, the local dev stack, the router, the Pi's deploy config, the
firmware's logic, and the tools to test it end to end and import the old
logger's history.

## Layout

| Path | What it is |
|---|---|
| `telemetry-spec/` | The MQTT topic and payload contract as a small, I/O-free crate. Every device and the router use it |
| `router/` | The ingestion and routing service: MQTT in, TimescaleDB and Home Assistant out |
| `devices/sigen-core/` | The inverter firmware's logic, with no I/O, so it's tested on a desktop |
| `firmware/sigen-esp32/` | The ESP32 app. It sits outside the Cargo workspace because it has its own toolchain |
| `tools/` | `migrate`, `acl-gen`, `sigen-archive` (reads the old logger's archive), `fake-modbus` (a fake inverter), `sigen-sim` (the firmware's logic on a desktop) and `history-import` |
| `db/` | Numbered SQL migrations |
| `deploy/` | Config for the Pi: Compose, Mosquitto, Postgres, nginx, Home Assistant |
| `dev/` | A local Compose stack for development |
| `docs/` | The spec (`spec.md`), decisions, open questions, security (`security.md`), the on-device checks, the cutover runbook, the stages once the hardware is here (`hardware-stages.md`) and sizing |

## Working on it

You need a stable Rust toolchain (`rust-toolchain.toml` pins the channel),
`make`, OpenSSL 3 (`brew install openssl`: macOS's own is LibreSSL), and
Docker for the dev stack.

```sh
make check              # fmt, clippy, tests and docs: must pass before every commit
make dev-up             # start the local stack and apply migrations
make test-db            # run the migrations on a fresh container and check the result
make test-integration   # router tests against the local stack
make test-acl           # the broker's access rules, in a real Mosquitto with TLS
make deploy-rehearse    # the Pi's whole stack on this machine, with throwaway certificates
make image              # build the router's arm64 image
make bench              # the end-to-end bench test: fake inverter to Home Assistant (an hour)
```

`make help` lists every target. The dev stack is described in
[dev/README.md](dev/README.md).

Building the firmware needs the ESP toolchain as well. See
[docs/toolchain.md](docs/toolchain.md).

## Secrets

This repo is public. It holds no passwords, keys, certificates, IP
addresses, hostnames, account IDs, bucket names or serial numbers. Those go
in an uncommitted `.env` (copy `.env.example` and fill it in) and in
certificate folders git ignores. Deploy scripts reference secrets as
1Password `op://` paths and documents, and never contain the values.

Every MQTT client connects over TLS and logs in with a client certificate
from the hub's own CA (`deploy/scripts/make-certs`). The ESP32 keeps its key
in encrypted NVS, put there over USB, so firmware images hold nothing that
logs in, and they're signed. [docs/security.md](docs/security.md) has the
whole design, and what it means for the first flash.

## License

MIT. See [LICENSE](LICENSE).
