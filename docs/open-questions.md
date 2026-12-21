# Open questions

Places where the design notes contradict each other or leave a gap. Each entry
names the work package it blocks and a suggested default. Remove an entry once
it's answered, and record the answer in `decisions.md`.

## 1. Which topic carries availability to Home Assistant?

**Blocks:** WP3 (HA routing and Discovery). Not WP1 or WP2.

The spec says the router "passes availability through to HA", but the topic
table has no row for it. Devices publish `telemetry/<device_id>/availability`,
and the broker's access rules only let Home Assistant read `ha/#` and
`homeassistant/#`, so HA can't read that topic itself.

**Suggested default:** the router republishes to `ha/<device_id>/availability`,
retained, with the same `online`/`offline` payload, and every Discovery config
names it as its `availability_topic`. The router's ACL (`ha/#`) already allows
it. This adds a row to the spec's topic table, so it needs a yes before the
code relies on it. `telemetry-spec` has no builder for it yet.

## 2. What payload does the router forward to `cmd/<device_id>/ota`?

**Blocks:** WP3 (commands) and WP5 (command handling).

The notes give the payload on `ha/<device_id>/set` as
`{"ota": {"url", "sha256", "version"}}` and say the router forwards it to
`cmd/<device_id>/ota`. They don't say whether the forwarded payload keeps the
`ota` wrapper or is only the inner object.

**Suggested default:** forward the same wrapped form. There's then one command
format, and the device parses it with the same `telemetry_spec::Command` type
the router used.

## 3. Should the spec be published in this repo?

**Blocks:** nothing.

The crate's docs point at spec sections by name, but the spec itself isn't in
the repo, so a reader of the public repo can't follow them.

**Suggested default:** copy the spec into `docs/spec.md` once it leaves draft,
with a line saying which copy is the source of truth.

## 4. What does `db_rows_per_day` read from?

**Blocks:** WP3 (health metrics).

The router note defines it as "rows inserted over the last 24h". The Access
table gives `router` only `INSERT` on `sensor_readings`, so it can't count
them, and it can't read `readings_1m` either. (The size functions do work for
`router` as granted.)

**Suggested default:** a new migration with `GRANT SELECT ON readings_1m TO
router`, and the metric is `sum(count)` over the last 24 hours of that view.
It's a small read of the rollup, not of raw data, and it survives a router
restart, which an in-memory counter wouldn't.

## 5. The router can't read `homeassistant/#`, but Discovery cleanup needs it

**Blocks:** WP3 (Discovery) and WP4 (`acl-gen`).

The build plan has the router read the retained
`homeassistant/+/<device>/+/config` topics at startup, to clear entities that
left the allowlist. The hub note's access rules table gives `router` write
access to `homeassistant/#` but not read access, and `acl-gen` is meant to
match that table exactly.

**Suggested default:** add `homeassistant/#` to the router's Read column in
the table, and generate the ACL from that.

## 6. Is the default `time` index on each hypertable wanted?

**Blocks:** nothing.

`create_hypertable` as written in the store note also creates an index on
`time DESC` for each hypertable (`sensor_readings_time_idx` and so on). The
unique `(series_id, time DESC)` index plus chunk exclusion already serve the
queries in the notes, so on `sensor_readings` the extra index is mostly cost:
it grows the open chunk that `db_open_chunk_bytes` watches.

**Suggested default:** leave it as the note has it for now. Measure it in the
WP6 sizing report, and if it's a large share, drop it in a new migration.

## 7. Rehearsing the Pi's `deploy/` stack on the Mac needs the repo's folder shared with Docker

**Blocks:** the last step of WP4.

The Pi's Compose file bind-mounts its config. On this Mac, Colima shares only
the home folder with its VM, and the repo is on another volume, so those
mounts arrive empty. The dev stack avoids bind mounts for this reason, but the
Pi's stack should keep them.

**Suggested default:** add the repo's volume to Colima's `mounts` and restart
it (this restarts every container it runs), or rehearse from a copy of
`deploy/` under the home folder.
