# Sizing

Measured figures, to replace the estimates in the design notes as they come
in. Everything here was measured on the Mac's dev stack (Docker in an arm64
Linux VM), not on the Pi, so treat it as a first look.

## Router memory and CPU (WP3, 2026-12-21)

The router ran as its container, built for `linux/arm64`, with the Pi's
`mem_limit` of 256MB, against the dev Mosquitto and TimescaleDB. Figures are
from `docker stats`. The image is 31MB.

| Load | Router memory | Router CPU | Stored |
|---|---|---|---|
| Idle | 1.2MiB | under 0.1% | — |
| 1Hz, 15 readings a message (about the inverter alone), for 3 minutes | 1.2MiB | about 0.1% | 2,492 of 2,492 rows |
| 1Hz, 1,001 readings a message (the planning ceiling), for 1 minute | 1.9MiB | about 0.2% | 60,060 of 60,060 rows |

- The note budgets "< 100MB" for the router. In normal running it uses about
  1% of that.
- **The buffer is what the limit is for.** Memory only grows when
  TimescaleDB is unreachable: a buffered reading is 24 bytes, so the 150MB cap
  holds about 6.5 million rows. That's about 5 days of the inverter alone
  (1.2M rows a day), or about 1.8 hours at the planning ceiling (1,000 rows a
  second). 150MB plus the idle footprint fits in the 256MB limit with room to
  spare.
- TimescaleDB and Mosquitto stayed at about 80MiB and 8MiB during these
  short runs. They aren't sized by this test: the database's memory depends
  on its tuning and on the open chunk, which a few minutes of data doesn't
  exercise.

### How to repeat it

```sh
make dev-up-router      # builds the image, starts the stack and the router container
docker stats --no-stream
```

Publish a load as a dev device from inside the broker's container, for
example one message a second with `mosquitto_pub -u sigen_inverter -t
telemetry/sigen_inverter/state`.

## Still to measure

- Database bytes per row before and after compression, rows per day, and the
  share of the open chunk taken by the default `time` index (WP6, after the
  history import).
- Everything again on the Pi, after the cutover (WP8).

## The Pi's stack, idle (WP4, 2026-12-21)

From the rehearsal of `deploy/` on the Mac: every service up with its limit,
one device message stored, nothing else going on. Against the hub note's
memory budget:

| Service | Idle | Limit | Note's estimate |
|---|---|---|---|
| Home Assistant | 385–520MiB | 1.2GB | 0.5–1GB |
| TimescaleDB | 40–50MiB | 1.5GB | 0.8–1.2GB |
| Mosquitto | 1.5MiB | 128MB | under 50MB |
| Router | 1.3MiB | 256MB | under 100MB |
| Firmware server | 2.1MiB | 32MB | under 10MB |

Home Assistant is the only one near its estimate at idle, and it has no
devices or history yet. TimescaleDB's figure means little until it holds
data: `shared_buffers` alone is 384MB once it fills.
