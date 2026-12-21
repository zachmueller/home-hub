# Decisions

Things decided while building that the design notes don't cover. Newest last.
Each entry says what was decided, why, and which work package made it.

## 1. The firmware's logic lives in its own workspace crate (WP0)

`devices/sigen-core` holds the inverter firmware's logic and is a member of the
workspace. The ESP32 app in `firmware/sigen-esp32` stays outside the workspace,
because of its own target and toolchain, and depends on `sigen-core` and
`telemetry-spec` by path.

**Why:** the logic can be tested with plain `cargo test` on a desktop, and
`history-import` can use the same rename table as the firmware.

Future devices follow the same pattern: a `devices/<name>-core` and
`firmware/<name>` pair.

## 2. A Makefile, not a justfile (WP0)

The task runner is `make`. Where the build plan says `just <target>`, run
`make <target>`.

**Why:** `make` is already on every machine that will build this, and `just`
would be one more thing to install. The targets are short enough that `make`'s
quirks don't matter.

## 3. `make check` verifies formatting, and doesn't rewrite files (WP0)

`check` runs `cargo fmt --all --check`, so it fails on unformatted code and
never changes the tree. `make fmt` applies the formatting.

**Why:** a check that edits files can pass while leaving uncommitted changes
behind.

## 4. `unsafe_code` is forbidden across the workspace (WP0)

Set in `[workspace.lints]`. A crate opts in with `[lints] workspace = true`.

**Why:** nothing in the workspace needs it. The ESP32 app is outside the
workspace and sets its own lints, since it may need `unsafe` for ESP-IDF calls.

## 5. `telemetry-spec` uses the `time` crate (WP1)

With default features off and only `std` on.

**Why:** it supports `no_std`, which keeps the later port cheap. It has no
proc-macro dependency in this configuration. And `tokio-postgres` can write its
`OffsetDateTime` straight to a `TIMESTAMPTZ` column, so the router needs no
conversion layer.

## 6. Timestamps parse strictly (WP1)

`ts` must be exactly `YYYY-MM-DDTHH:MM:SS.mmmZ`. A missing fraction, extra
fraction digits, a numeric offset (even `+00:00`) or a lowercase `t`/`z` makes
the message `malformed`. Leap seconds (`:60`) are rejected too.

**Why:** the spec gives one form ("ISO 8601 UTC with milliseconds, as in the
example"). Every device uses this crate to write it, so anything else is a bug
worth seeing in `rejected_messages`, not something to quietly accept.

## 7. What "lowercase snake_case" means (WP1)

One or more words of `a-z` and `0-9`, joined by single underscores, starting
with a letter. So no leading, trailing or doubled underscores, and no leading
digit. There is no length limit, because the spec gives none.

The spec's unit-suffix rule for `sensor_id`s isn't enforced: an ID alone
doesn't say whether it names a measurement (suffix) or a boolean or enum (no
suffix).

## 8. Which payload faults reject the message, and which reject one value (WP1)

The whole message is rejected (`malformed` or `unknown_version`) when it isn't
a JSON object, when `v`, `ts` or `readings` is missing or the wrong type, when
`states` is present but isn't an object, or when `v` isn't 1. `v` is checked
first, because another version may have a different shape.

`readings` is required but may be empty. `states` is optional, and `null`
counts as absent. Unknown top-level fields are ignored, because the spec says
additive changes don't bump the version.

Inside the two maps, each value is judged alone and the rest of the message is
kept:

| Code | Meaning |
|---|---|
| `bad_sensor_id` | The key isn't a valid `sensor_id` |
| `wrong_map` | A string in `readings`, or a number in `states` |
| `non_finite` | NaN or an infinity. In JSON that's a `null` in `readings`, which is what `serde_json` writes for a non-finite float |
| `wrong_type` | A boolean, array or object in either map, or a `null` in `states` |

`Payload::to_json` refuses to write a non-finite reading, so a device using
this crate can't put that `null` on the wire.

The crate can't check that a `sensor_id` stays in the same map over time. That
needs the series registry, so the router does it (`kind_mismatch`).

## 9. Commands parse strictly (WP1)

A command payload must be an object with exactly one known key (`ota`), and
the OTA object must have exactly `url`, `sha256` and `version`, all strings.
Unknown keys and fields are errors. A SHA-256 is 64 hex digits in either case,
held in lowercase.

**Why:** telemetry is forgiving so that data isn't lost, but a command makes a
device act, so anything unexpected is refused.

The rest of a command topic after `cmd/<device_id>/` is only checked for what
MQTT forbids in a published topic (wildcards, NUL, empty levels). The spec
leaves those names to each device, and the router must be able to log whatever
Home Assistant sends to a direct device.

## 10. `make check` also builds the docs (WP1)

With warnings as errors, and `telemetry-spec` denies `missing_docs`.

**Why:** the crate's docs are how each item is tied back to the spec section
it implements, so a missing or broken one should fail the check.

## 11. Migrations are applied by a `migrate` binary, with the SQL compiled in (WP2)

`tools/migrate` embeds the files in `db/` and records what it has applied in a
`schema_migrations` table. Each migration runs in one transaction, so a failed
one leaves nothing behind. A session advisory lock stops two runs overlapping.

It refuses to continue if an applied migration's SQL has changed since (it
keeps a checksum), or if the database has a migration the build doesn't know.
Fix a mistake with a new migration, not by editing an old one.

**Why a binary and not a `psql` script:** the router's integration tests can
call it as a library, and on the Pi it can ship inside the router's image, so
`docker compose run --rm migrate` needs no extra image or mounted files.

## 12. Role passwords are set by `migrate`, from the environment, on every run (WP2)

The roles migration creates `router` and `analyst` with no password, so they
can't log in. `migrate` then sets each one from `PG_ROUTER_PASSWORD` and
`PG_ANALYST_PASSWORD`. It hashes the password itself and sends only the
SCRAM-SHA-256 verifier, so the password never appears in a statement or a
server log.

Rotating a password is: change the value, run `migrate` again.

## 13. Only `router` may create temporary tables (WP2)

Postgres lets every role create temporary tables by default. The roles
migration takes that away from `PUBLIC` and gives it back to `router`, which
needs it for its staging tables.

**Why:** the Access table says `analyst` is read-only, and a temporary table
is a way to write to the hub's disk.

## 14. The router's staging tables spell out their columns (WP2, binds WP3)

The store note creates the staging table with `LIKE sensor_readings`. Postgres
requires `SELECT` on the source table for that, and the Access table gives
`router` only `INSERT` on `sensor_readings`. So the router must create its
staging tables with explicit column lists. `INSERT … SELECT … ON CONFLICT DO
NOTHING` itself works with `INSERT` alone. The database test covers both.

## 15. The continuous aggregates are created `WITH NO DATA` (WP2)

That is the only change from the store note's SQL. Without it the statement
can't run inside a transaction. The tables are empty when the migration runs,
so the result is the same, and the refresh policies fill the views from then
on.

## 16. The dev stack (WP2)

- **Pinned images:** `timescale/timescaledb:2.32.3-pg16`,
  `eclipse-mosquitto:2.0.23`, `grafana/grafana-oss:13.0.2` and
  `ghcr.io/home-assistant/home-assistant:2026.12.3`.
- **Ports are published on `127.0.0.1` only**, on unusual defaults (15432,
  11883, 13000, 18123) so they don't clash with services a developer already
  runs.
- **No bind mounts from the repo.** Config is copied into small local images.
  A Docker VM only shares some host folders (Colima shares the home folder and
  nothing else by default), and a bind mount from anywhere else silently
  arrives as an empty directory.
- **TimescaleDB's usage reporting is off** (`timescaledb.telemetry_level=off`).
  The hub sends nothing outside the house, so the Pi's config (WP4) should set
  the same.
- **Grafana's data source is capped at 2 connections**, because `analyst` is
  limited to 3 and one should stay free for `psql`.
- **`.env` is generated** by `make .env` with a random password for every
  `change-me` in `.env.example`.

## 17. The database test needs Docker, so it's separate from `make check` (WP2)

`make test-db` starts a fresh TimescaleDB container, runs every migration,
and checks the policies, chunk intervals and role rights. It's marked
`#[ignore]`, so `make check` stays fast and works without Docker.

## 18. Answers to the first round of open questions (2026-12-21)

Zach answered all seven. The design notes and `docs/spec.md` were updated to
match.

1. **Availability reaches Home Assistant on `ha/<device_id>/availability`**,
   retained, with the same `online`/`offline` payload, and every Discovery
   config names it as its `availability_topic`. This doesn't loosen the rule
   that HA only gets an allowlisted, throttled subset of sensor data: it is
   one small message per device when it connects or drops.
   `telemetry_spec::Topic::HaAvailability` builds and parses it.
2. **The router forwards an OTA command in the same wrapped form**,
   `{"ota": {…}}`, to `cmd/<device_id>/ota`. The device parses it with the
   same `telemetry_spec::Command` type.
3. **The spec is published as `docs/spec.md`.** The design note stays the
   source of truth: change it there first, then copy it across.
4. **`db_rows_per_day` is `sum(count)` over the last 24 hours of
   `readings_1m`.** Migration 0005 grants `router` `SELECT` on that view. It
   still can't read the raw readings.
5. **The router may read `homeassistant/#`**, so it can find and clear the
   Discovery configs it published before. `acl-gen` (WP4) generates that rule.
6. **The default `time` index stays** as the store note has it. The WP6 sizing
   report measures its share of the open chunk, and it's dropped in a new
   migration if that's large.
7. **Colima now shares the repo's parent folder with its VM**, so the Pi's
   `deploy/` stack can be rehearsed on the Mac with its bind mounts. The dev
   stack still copies its config into images, so it doesn't depend on that.
