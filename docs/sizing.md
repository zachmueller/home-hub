# Sizing

Measured figures, to replace the estimates in the design notes as they come
in. Everything down to "On the Pi" was measured on the Mac's dev stack
(Docker in an arm64 Linux VM), not on the Pi, so treat it as a first look.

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

## The database, from the imported history (WP6, 2026-12-21)

The old logger's archive was imported into the dev TimescaleDB with
`history-import`. Rows are what the firmware's tier rules keep, except that
the fast and medium fields keep the archive's full 0.5Hz (decision 43). The
figures below are from 27 full days, 2026-11-20 to 2026-12-20 UTC,
measured before and after compressing them (four days with a gap or a
second import were left out of the averages).

| | Measured (legacy, 0.5Hz) | Store note's estimate |
|---|---|---|
| Rows a day | 992,000 | 1.2M |
| Bytes a row, uncompressed, with indexes | 122.7 | about 85 |
| Uncompressed day (one chunk) | 116MB | about 100MB |
| Bytes a row, compressed | 6.1 | about 3 |
| Compressed day | 5.8MB | about 4MB |
| Compression ratio | 19.7 (17.3 to 20.5 a day) | about 28 (85 ÷ 3) |

### Where an uncompressed row's bytes go

| Part | Bytes a row | Share |
|---|---|---|
| Heap (the row itself) | 52.2 | 43% |
| Unique index `(series_id, time DESC)` | 56.1 | 46% |
| Default `time` index | 14.3 | 11.7% |

The bench's own chunk (2026-12-21, 123,000 rows of live firmware output
at 1Hz) came out the same: 114 bytes a row, of which the heap is 52.2, the
unique index 49.5 and the `time` index 12.0 (10.5%).

- **The default `time` index is 11.7% of a chunk, so it stays** (decision
  18's test: drop it only if it's a large share). It's also what keeps
  time-range reads of the open chunk cheap. The continuous aggregates'
  refresh every 5 minutes, and real-time aggregation, read the last few
  minutes of every series by time, and the unique index can't serve that
  because it leads with `series_id`. No migration.
- **The unique index is the large one**: bigger than the heap, and probably
  about twice what a packed index of the same rows would take (about 25
  bytes a row: a 12-byte key, an 8-byte tuple header and a 4-byte line
  pointer, at 90% fill). The two days that were decompressed and then
  filled again, which rebuilds the index for the rows already there, came
  to 109 bytes a row instead of 123. Rows arrive in time order across about
  55 series, so every insert lands in the middle of the index and pages
  split half full.
  The live router writes in the same order, so the open chunk will look the
  same. It only matters until a chunk is compressed, a day later.

### Compressed bytes a row, by tier

One day (2026-12-01), from the compressed chunk's own columns:

| Tier | Rows | Bytes a row |
|---|---|---|
| Fast (13 fields at 0.5Hz) | 561,000 | 5.2 |
| Medium, mean fields (frequency, voltage, current, power factor) at 0.5Hz | 173,000 | 7.8 |
| Medium, last fields at 0.5Hz | 216,000 | 3.7 |
| Slow | 20,000 | 4.2 |
| State and alarms | 22,000 | 3.1 |

Noisy analogue values cost the most: the grid current, voltage and
frequency and the power factor at 7 to 8.5 bytes a row, and the PV string
currents and voltages at about 6. Rarely changing values cost almost
nothing per day.

### The live firmware's day, projected

`make bench` ran the firmware's logic at 1Hz for an hour (`sigen-sim`
against `fake-modbus`). Its steady 18 minutes, scaled to a day:

| Tier | Rows a day |
|---|---|
| Fast (13 fields, 1Hz) | 1,123,200 |
| Medium (9 fields, 10s) | 77,760 |
| Slow | 20,160 |
| State and alarms (heartbeats only: nothing changed) | 21,600 |
| Health | 14,400 |
| **Total** | **1,257,000** |

With the bytes a row measured above, that's about **155MB a day
uncompressed** and about **7.5MB a day compressed** (the tier figures, plus
the compressed chunk's overhead of about 16%), so about **2.7GB a year**.
The note estimated 100MB, 4MB and 1.5GB. The 380GB still lasts over a
century. The compressed figure should be on the high side: values 1s apart
differ less than values 2s apart, so they should compress at least as well
a row. That's untested: the fake repeats each 0.5Hz record twice, so the
bench's own chunk can't show it, and it waits for real data on the Pi.

- **The open chunk reaches the 384MB guideline at about 36 sensors-at-1Hz**
  of load, not the note's 50 (384MB ÷ 123 bytes a row is 3.1M rows a day).
  The inverter alone is at about 40% of it, and the 250MB alert would fire
  at about 1.6 times the inverter's load.

### The whole archive

Everything in the archive before `--before 2026-12-21T00:00:00Z` (from
2026-08-14 local time, 130 days of files and 5.95 million records in all)
was imported, one UTC day at a time, in about 14 seconds a day:

| | |
|---|---|
| Rows | 127 million |
| Before compression | 14GB |
| After compression | 729MB (20.3 to 1) |
| `readings_1m` | 1.27GB, about 9.8MB a day, uncompressed |
| `readings_1h` | 20MB |

- **`readings_1m` is now bigger than the raw data it summarises**: 1.7
  times the compressed `sensor_readings`. The store note says to compress
  the aggregates "if their size starts to matter". At about 3.6GB a year
  for the inverter alone it still fits the disk for decades, but it's the
  largest table. Migration 0006 now compresses it after 7 days (below, and
  decision 48).
- `make test-golden` checked every one of the 5.95 million records against
  `decode.py`, and all agree.

### Compressing `readings_1m`

Compression was first tried by hand in the dev database: its 13 chunks
older than 2026-12-13 (10 days each, about 125 days of history) were
compressed, measured, and then decompressed again. Migration 0006 then made
it permanent, with the raw table's settings and a 7-day policy (decision
48). Its first run in dev took 2.2s and brought `readings_1m` from 1,075MB
to 133MB, with the newest 10-day chunk left uncompressed.

| Settings | Before | After | Ratio |
|---|---|---|---|
| TimescaleDB's defaults (no `segmentby`, ordered by `bucket, series_id`) | 1,189MB | 163MB | 7.3 |
| `segmentby = 'series_id'`, `orderby = 'bucket DESC'`, as for the raw table | 1,230MB | 53MB | 23.1 |

- With the raw table's settings it's about **0.4MB a day instead of
  9.8MB**, so about 150MB a year for the inverter instead of 3.6GB.
- **Reading it is still quick**: a month of one sensor (44,640 rows) from
  compressed chunks took 49ms.
- **The history import still works over compressed aggregate chunks.** A
  whole day's import (992,000 rows) took 15.5s, against about 14s before,
  and its refresh wrote the right counts into the compressed chunk.
  `make test-import` passes against it too.
- **A policy is accepted at any age**, even 2 days, inside the refresh
  policy's 3-day window, so the migration chose 7 days itself. The
  aggregate's chunks are 10 days long, and a chunk is only compressed once
  all of it is older than the policy's age.

### Working with the compressed archive

Two things the import's test ran into once all 130 days were compressed:

- **Bound every query by time.** A query that picks rows by joining to
  `series` (`WHERE s.device_id = …`) without a time range can't tell which
  compressed batches to skip, so it decompresses every chunk. A `DELETE`
  written that way stopped at TimescaleDB's limit of 100,000 decompressed
  rows a statement, after decompressing all 127 million (3½ minutes).
  Grafana's `$__timeFilter` bounds its queries.
- **Deleting a `series` row takes minutes**: the foreign key from
  `sensor_readings` makes Postgres check every chunk for rows that still
  refer to it (3 minutes for 55 rows). Renaming a series is an `UPDATE`,
  which doesn't need that check.

### How to repeat it

```sh
make archive-sync DAYS="202611 202612"
make dev-up
make history-import IMPORT_ARGS="--before 2026-12-21T00:00:00Z --from 2026-11-20 --to 2026-12-20"
```

Then, with `psql` in the database container (`docker exec -it
home-hub-dev-timescaledb-1 psql -U postgres -d telemetry`), measure the
chunks before compressing them:

```sql
SELECT c.range_start::date AS day,
       pg_relation_size(format('%I.%I', c.chunk_schema, c.chunk_name)) AS heap,
       pg_total_relation_size(format('%I.%I', c.chunk_schema, c.chunk_name)) AS total,
       (SELECT string_agg(format('%s=%s', ic.relname, pg_relation_size(i.indexrelid)), ', ')
          FROM pg_index i JOIN pg_class ic ON ic.oid = i.indexrelid
         WHERE i.indrelid = format('%I.%I', c.chunk_schema, c.chunk_name)::regclass) AS indexes
FROM timescaledb_information.chunks c
WHERE c.hypertable_name = 'sensor_readings' AND NOT c.is_compressed;
```

then compress them (`SELECT compress_chunk(c) FROM show_chunks('sensor_readings',
older_than => …) c`) and read `chunk_compression_stats('sensor_readings')`.
In TimescaleDB 2.32 a chunk's compressed rows are in
`<chunk>_compressed`, with `_ts_meta_count` rows per batch, which is how
the per-tier figures were taken.

## Still to measure

- Everything again on the Pi with a week of data (the cutover's part E),
  including the real 1Hz data's compression. "On the Pi" below is only
  its first hour.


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

## On the Pi

### The first `docker stats` (cutover C15, 2027-01-01)

On the Pi 4 (4GB, Raspberry Pi OS Lite on Debian 13, Docker 29.10), from
the SSD, 66 minutes after the ESP32 started publishing at 1Hz and 24 minutes
after the containers were last created, with their limits. The database
held 57,855 readings (17MB), and Home Assistant had one MQTT entry, its
Discovery entities, one phone and a few minutes of history.

| Service | Memory | Limit | Of the limit | CPU | Rehearsal, idle |
|---|---|---|---|---|---|
| Home Assistant | 499.5MiB | 1.172GiB | 41.6% | 0.69% | 385–520MiB |
| TimescaleDB | 54.3MiB | 1.465GiB | 3.6% | 0.01% | 40–50MiB |
| Mosquitto | 2.7MiB | 128MiB | 2.1% | 0.12% | 1.5MiB |
| Router | 2.2MiB | 256MiB | 0.9% | 0.11% | 1.3MiB |
| Firmware server | 2.6MiB | 32MiB | 8.0% | 0.00% | 2.1MiB |

The Pi as a whole: 825MiB used of 3,788MiB, 2,963MiB available, no swap
used, a load average of 0.2. Everything is within its limit by a wide
margin, and close to the rehearsal's idle figures: the 1Hz stream costs the
router, the broker and the database next to nothing. Home Assistant is the
one that matters, as the note expected. TimescaleDB is far below its
`shared_buffers` (384MB) because it has read almost nothing yet: that grows
with the history import and a week of data.

Taken early: the runbook says after an hour or so, and the containers had
been created 24 minutes before (the memory limits needed them recreated,
`docs/cutover.md`, C7). Home Assistant, already at 504MiB straight after
starting, is the one to measure again with a week of history.
