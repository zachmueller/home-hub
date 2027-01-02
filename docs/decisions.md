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

## 19. What Home Assistant receives (WP3)

- **One retained JSON object per device** on `ha/<device_id>/state`, holding
  the latest published value of every allowlisted sensor. The whole object is
  republished whenever a value in it changes. Publishing only what changed
  would leave the retained message holding one sensor, so the other entities
  would be unknown after Home Assistant restarts. Home Assistant doesn't
  record a state that hasn't changed, so the throttle still decides what its
  recorder stores.
- **Each Discovery `value_template` renders nothing for a sensor that isn't
  in the object yet**, which Home Assistant ignores. This is written from Home
  Assistant's documented behaviour and hasn't been checked against a running
  one yet: that happens in the WP6 end-to-end bench test.
- **Throttle windows are aligned to the clock**, so sensors that share a
  throttle close together and go out in one message.
- **Only numeric readings are routed.** Text values (`states`) are stored but
  not sent to Home Assistant in V1. Nothing in the notes needs them there.
- **A message older than `ha_max_age` (30s by default) on arrival is stored
  but not routed**, and neither is one older than a message already routed
  for that device. Without this, a device replaying its backlog after an
  outage would show hours-old values in Home Assistant as if they were
  current, since Home Assistant has no notion of the sample time. It's a
  `[settings]` value in the config.

## 20. The hub is a built-in device (WP3)

Routes can name `hub` without a `[[device]]` entry, and giving it one is an
error. It has no command class, because it takes no commands.

The router publishes `telemetry/hub/availability` itself: `online` when it
connects, `offline` when it stops, and `offline` as its Last Will. That comes
back through its own subscription and is passed on to Home Assistant like any
device's, so the hub's entities go unavailable if the router dies.

## 21. Discovery clean-up (WP3)

The router subscribes to `homeassistant/#` as well as the spec's three
filters. Each time it connects, the broker resends the retained configs, and
the router clears any that it published before (they carry
`"origin": {"name": "home-hub-router"}`) and that aren't in the config now.
Configs without that marker are never touched.

It can't clear a removed device's retained `ha/<id>/state` or
`ha/<id>/availability`, because it has no read access to those. Use the
`admin` login for that.

## 22. Commands (WP3)

- **The OTA URL check** needs `FIRMWARE_BASE_URL` to end with `/`, and the
  URL to be that prefix followed by a plain relative path to a `.bin` file:
  letters, digits, `.`, `_`, `-` and `/` only, with no empty, `.` or `..`
  segments.
- **A command for a device that takes none** (not in the config, or the hub)
  goes to `rejected_messages` as `unknown_device`. It can't go in `commands`,
  whose `class` column must be `guarded` or `direct`.
- **The router's own forwards come back on its `cmd/#` subscription.** It
  recognises them and doesn't log them twice. Any other command on a guarded
  device's `cmd/` topic is logged as `observed` with the reason "not forwarded
  by the router": only `admin` could have sent it.
- **An empty payload on a command topic is ignored.** That's how a retained
  message is cleared.
- **The retain flag is only visible at subscription time.** A broker marks a
  message as retained when it sends it because of a new subscription, not
  when it delivers it live or from a session's queue. So the router rejects
  the retained commands it finds when it connects, and devices do the same.
- **Known limit: commands sent while the router is down are queued by the
  broker and forwarded when it returns.** That's the persistent session doing
  for commands what it does for telemetry. It's harmless for OTA. It wouldn't
  be for battery commands, which will need an expiry time in the command
  before they're added.

## 23. How rows get to the database (WP3)

- **Message handling never touches the database.** A series seen for the
  first time gets an in-memory entry at once, with its kind from the map it
  arrived in, and its rows are buffered against that entry. The writer
  registers it at the next flush. So Home Assistant routing and buffering
  both carry on through a database outage, and a router that starts while the
  database is down still works.
- **The buffer is fixed-size chunks** of up to 5,000 rows, each allocated at
  full size. One chunk is one transaction. The bytes counted against the cap
  are the bytes really allocated, which a growing vector wouldn't guarantee.
  At the cap, the oldest chunk is dropped.
- **A new series' `unit`, `device_class` and `value_labels`** are filled in
  from its Discovery metadata when it's registered. The router can't update
  them later, because it has no `UPDATE` right on `series`.
- **If the database refuses a batch because of its data** (a data or
  integrity error), the writer retries that batch one row at a time, so one
  bad row doesn't take up to 5,000 good ones with it. Refused rows are counted
  in `buffer_rows_dropped`. Any other error means the database is unwell: the
  batch goes back in the buffer and the writer reconnects with backoff.
- **NUL characters in text are replaced** with U+FFFD before they're
  buffered. Postgres can't store them.
- **The reasons in `rejected_messages`:** `malformed`, `unknown_version`,
  `bad_topic`, `unknown_device`, and for a partly bad message the first of
  `bad_sensor_id`, `wrong_map`, `non_finite`, `wrong_type` or `kind_mismatch`,
  with every problem listed in `detail`.

## 24. Other router choices (WP3)

- **Two extra health metrics:** `messages_future_ts` (the count behind the
  future-timestamp flag) and `buffer_rows` (how many rows are waiting for the
  database).
- **Config additions:** a `[settings]` table (`future_ts_threshold`,
  `ha_max_age`), an optional `name` on a device, and in `[route.discovery]`
  an optional `component` (`sensor` or `binary_sensor`), `name` and
  `value_labels`. `mode` can be left out when the throttle is `"0s"`.
- **Everything the router publishes is QoS 1.** It acks each incoming message
  as soon as it has been handled, using manual acks.
- **The image holds both `router` and `migrate`**, and is built with a pinned
  `rust:1.91` image so the build doesn't depend on what `stable` is that day.
- **The integration tests run the router in-process** against the dev stack.
  The OTA test uses `sigen_inverter`, because the dev broker's ACL only lets
  the router write the `cmd/` topic of a device it lists as guarded.

## 25. A value is only repeated to Home Assistant while its readings keep arriving (WP4)

This changes decision 19. The router still publishes each device's whole
state object, but a sensor is left out of it once it has had no reading for
twice its throttle (and at least 30 seconds), until one arrives.

**Why:** rehearsing the freshness alert showed that without this, the alert
could never fire. If the inverter stops answering while the ESP32 stays
online, the ESP32 keeps publishing its own health readings, each of those
made the router republish the object, and every republish reported the last
`pv_power_w` again. Home Assistant couldn't tell a sensor that had stopped
from one that was steady. It also matches the router note's rule for `mean`
("nothing is published if the window had no samples") better than repeating
an old value did.

A device should therefore send a heartbeat for its on-change fields, as the
spec suggests. One that only ever sends a field when it changes will see that
field drop out of the object between changes. A running Home Assistant keeps
showing the last value, but one that restarts shows `unknown` until the next
change.

## 26. Discovery details settled against a running Home Assistant (WP4)

Decision 19 said the Discovery templates were unverified. They've now been
checked against Home Assistant 2026.12 in the rehearsal, which changed three
things:

- **Entity IDs are fixed.** Each config sets `default_entity_id` to
  `<component>.<device_id>_<sensor_id>`, for example
  `sensor.sigen_inverter_pv_power_w`. Without it, Home Assistant builds the ID
  from the device and entity names, and the alert automations couldn't rely
  on it.
- **Every routed sensor that isn't a boolean or an enum gets `state_class:
  measurement`** unless its config says otherwise. Home Assistant only
  ignores an empty template result for sensors it expects to be numeric.
- **An enum's template repeats the entity's current state** when its sensor
  isn't in the object. An empty result made Home Assistant log a warning each
  time.

Checked and working: a partial object leaves the other entities alone and
logs nothing, an unlabelled enum code shows as unknown, entities go
unavailable with the device, and each alert fires at its threshold.

## 27. Home Assistant's disk and memory sensors are `command_line` sensors (WP4)

The hub note names the System Monitor integration. It can only be set up in
the UI now, its disk entities start disabled, and their IDs come from the UI.
An alert in YAML couldn't name them reliably, so `sensor.hub_disk_used` and
`sensor.hub_memory_used` read the same figures with `df` and
`/proc/meminfo`. The MQTT broker login is the one thing that still has to be
entered in the UI: `deploy/homeassistant/README.md`.

## 28. The Pi's stack (WP4)

- **Every published port is bound to `HUB_BIND_IP`**, the Pi's LAN address.
  The cost is that the address must exist before Docker starts: see
  `deploy/README.md`. Setting it to `0.0.0.0` would remove that dependency
  and listen on every interface.
- **Home Assistant is the exception.** With host networking its web UI
  listens on every interface the Pi has, behind its own login. It can't be
  bound from the repo: Home Assistant 2026.12 imports a `http:` block from
  YAML once, as a change that must be confirmed in the UI within 5 minutes,
  and ignores it afterwards. The rehearsal showed it reverting. Narrowing it
  is a UI step, in `deploy/homeassistant/README.md`.
- **The Postgres targets are command-line flags**, which override what
  `timescaledb-tune` writes on first start. `check-postgres-tuning` shows the
  targets, the running values and the tuner's choices together.
- **`pg_hba.conf` has exactly the note's two network rules**: `router` from
  the Compose network and `analyst` from the Mac's address. The owner has no
  network rule. `migrate` connects over Postgres's Unix socket, through a
  volume it shares with the database container, and runs with no network.
  There's also a rule for the container's own loopback, for the health check.
- **The Compose network has a fixed subnet** (`HUB_NETWORK_SUBNET`), so
  `pg_hba.conf` can name it.
- **Mosquitto's `password_file` and `acl_file` live in the data folder**,
  owned by Mosquitto's user and private to it. `prepare-data-dir` puts them
  there, working inside a container so it needs no sudo. Mounted straight
  from the repo, Mosquitto warns about their ownership and says a later
  version will refuse them.
- **`max_queued_bytes` is set to 64MB** next to the note's
  `max_queued_messages 100000`. 100,000 inverter messages is well over the
  container's 128MB limit, so the count alone wouldn't stop the broker being
  killed during a long router outage.
- **The firmware server refuses everything but `GET`**, including `HEAD`, and
  only serves `firmware/<device_type>/<file>.bin` and `.sha256`.
- **`.env` is made by `make-env`** from a filled-in copy of `.env.example`,
  reading each `op://` value with `op read`. `make-password-file` hashes with
  `mosquitto_passwd -U`, so a password is never on a command line.
- **`acl_file`s are generated and committed**, for the dev broker and the
  Pi's, with a test that fails if either is out of date (`make acl`). Device
  rules are `pattern` lines, as the hub note says. A pattern applies to every
  login, so the three service logins also get `telemetry/<own name>/#` and
  `cmd/<own name>/#`, which nothing reads.

## 29. What Home Assistant gets from the inverter (WP4)

`deploy/router.toml` is a first allowlist. The notes fix the modes for the
state and alarm fields (`change`) and the example throttles for power and
SOC. The rest is a starting point to adjust once it's in use:

| Sensors | Mode |
|---|---|
| The four power flows | 10s mean |
| `battery_soc_pct` | 60s last |
| Run state, grid mode, EMS mode, grid sensor, and the 12 alarm words | change, 5-minute heartbeat |
| The six lifetime energy counters | 5-minute last, as `total_increasing` energy |
| The ESP32's eight health readings (nine since decision 37) | 60s last |
| The hub's seven health metrics | pass-through (they arrive every 15 minutes) |

Voltages, currents, temperatures, the config registers and everything else
are stored but not sent. The health reading names are the ESP32 note's, and
WP5 has to use the same ones.

## 30. The OTA URL check lives in `telemetry-spec` (WP5)

`check_ota_url` moved from the router to `telemetry_spec::check_ota_url`,
unchanged except that it returns an `OtaUrlError`. The router and the
inverter firmware both call it, so they can't disagree about which URLs are
allowed, and `sigen-core` doesn't depend on the router.

**The device's base is narrower than the router's.** The router checks
against `FIRMWARE_BASE_URL` (`…/firmware/`). The firmware is configured with
its own folder (`…/firmware/sigen-esp32/`), so it also refuses an image meant
for another device that the router let through.

## 31. The decode and rename tables (WP5)

- **The block plan is hard-coded in `build.rs`**, copied from the old
  `log.py`, and `build.rs` checks every span against `regmap.json`: each one
  starts and ends on a field (in every register group, the chargers' too),
  and holds only registers its function can read. A test checks the spans
  and the old `plan_hash` fingerprint (`08c047b8` at 0.5Hz), so the archive
  tools can match files to this plan.
- **Signed maximum (`0x7FFF`, `0x7FFFFFFF`) is "no value" too.** The notes
  only name unsigned all-ones, but `lib.py`'s `is_sentinel` also drops these,
  and `decode.py` uses it. Matching it keeps the WP6 golden tests exact.
  Signed `-1` is still kept.
- **Text is decoded as `lib.py` does it** (ASCII, other bytes as U+FFFD,
  trailing NULs and surrounding whitespace removed). Empty text counts as no
  value, so a blank identity read isn't published as the model or serial.
- **Numbers are `raw × factor / gain`**: the same value as `raw / gain`
  followed by the unit factor, but a counter in kWh with gain 100 comes out
  as an exact whole number of Wh. The golden tests should compare with a
  tolerance of one unit in the last place, or compute it the same way.
- **Two things the note's tables don't say:**
  - `grid_export_limit_w` and `grid_import_limit_w` have no unit in
    `regmap.json`. They have gain 1000 like the kW limits beside them, so
    they're taken as kW and multiplied by 1000.
  - `remote_ems_mode` gets value labels from `regmap.json`'s
    `RemoteEMSControlMode` enum, in the same style as the note's labels.
- **The slow tier has 16 fields**, the rows of the note's table. The note's
  heading says 18.

## 32. `fields.json` is generated and committed (WP5)

`make export-mapping` writes the rename table to
`devices/sigen-core/fields.json`, and a test fails if the committed copy is
out of date, the same pattern as the `acl_file`s (decision 28). Each entry
has the `sensor_id`, the register's key, address, width, type, gain and
block, the unit factor, the tier and mode, the payload map and the value
labels.

**Why committed:** it's the import mapping, so a reviewer can see exactly
what a change to `fields.toml` does to it, and a tool that isn't Rust can
read it without building anything. Rust tools (the history import) can use
`sigen_core::fields::FIELDS` directly.

## 33. The Modbus client (WP5)

- **Any failure but an exception closes the connection**: a timeout, a
  socket error, or a response with the wrong transaction ID, unit, function
  or length. After a timeout the late reply could still arrive, and a fresh
  connection is the only way to be sure it isn't taken as the answer to the
  next request. So a mismatched transaction ID isn't skipped and read past:
  it means the stream can't be trusted. An exception (such as 2, for a
  misaligned span) leaves the connection open, as in `lib.py`.
- **The client doesn't own the socket, and doesn't reconnect by itself.**
  The state machines around it decide when to, with backoff, and
  rediscovery uses the same transport to try other hosts.
- **What the "no write function code" test looks for.** The plan asks for a
  test that fails if 5, 6, 15, 16, 22 or 23 appears anywhere in the crate's
  source. A decimal 5 or 16 is everywhere in ordinary code, so it looks for
  the forms a function code would take: a hex literal or `\x` escape with
  one of those values, the decimal value right after `fc` or "function
  code", a write function's name (`write_single`, `WriteMultiple` and so
  on), and a `FunctionCode` variant other than 3 or 4. It also covers 21
  (write file record). The structural guarantee is that a request can only
  be built from `FunctionCode`, which has the two read variants.

## 34. The tier rules (WP5)

The note gives each tier's rate. These are the details it leaves open:

- **One message per tick.** Whatever a tick publishes (fast fields, a
  changed state field, a medium window that just closed, the health
  readings) goes in one payload with that tick's `ts`, the time the fast
  blocks were read.
- **Windows and heartbeats are aligned to the clock** (UTC), from the sample
  time, like the router's throttle windows (decision 19). A state field's
  heartbeat is due when it was last published in an earlier minute, a config
  field's in an earlier UTC day, and a slow field from a fast block goes out
  in the first sample of each minute. A field read less often than its
  heartbeat (an inverter alarm or battery-block field, every 60s) goes out
  every time it's read, so jitter in the tick can't skip one.
- **A medium value is stamped with the first sample after its window.** The
  mean of 01:40:00–01:40:10 goes out in the 01:40:10 sample. It's dropped if
  the loop stalled past the next window, rather than published with a time
  well after the readings it describes. A window with no readings publishes
  nothing.
- **"Changed" compares with the last published value**, exactly. Values come
  from integers, so there's no rounding noise to allow for. A field that
  goes to "no value" and comes back is compared with what was published
  before the gap.
- **Static fields**: the identity strings go out every time the identity
  block is read, which is after every Modbus connect. The engine also asks
  for every static value after each MQTT connect, and
  `battery_rated_capacity_wh` (read every sample) goes out when it changes.
- **The rules are a pure `Publisher`**, given each sample's time and blocks,
  so the history import (WP6) can run the archive through the same code and
  thin the change-detected fields exactly as the firmware would.
- **Buffered messages are binary**: 8 bytes of time, then a sensor byte, a
  tag and the value for each entry. Most numbers are a short decimal (an
  integer over a power of ten), stored as a varint mantissa, and anything
  else as an `f64`, so every value comes back bit for bit. A 1Hz sample is
  about 60 bytes, under the note's 100-byte budget.

## 35. The resilience state machines and health readings (WP5)

The note gives the timings. These are the details it leaves open:

- **A dead tick is one with blocks due and no data**, including the ticks
  degraded mode skips. So `modbus_dead_ticks` is 60 a minute during an outage
  at 1Hz, and shows how much of the minute was lost.
- **Degraded mode is timed**, not counted: it starts 5s after the last data,
  whatever the sample rate. The old logger counted 5 dead ticks, which was
  10s at 0.5Hz.
- **Probes are on ticks that are multiples of 30**, as in the old logger.
  Those are always fast ticks, so the probe reads `plant_live`. A probe
  that gets data ends degraded mode, and its sample is published like any
  other.
- **One retry, only on a connection that was open before the tick.** A
  device that dropped an old connection gets a reconnect and a second read
  in the same tick, as the old logger did. A connection made this tick isn't
  retried, and the rest of the tick is skipped, so a dead host costs one
  timeout per tick, not one per block.
- **Reconnect backoff** doubles from 1s to 30s, counted from the start of the
  failed attempt. It only applies before degraded mode starts. After that the
  probe schedule is the limit: with the backoff at its 30s cap, a probe whose
  tick started a few milliseconds earlier than the last one was being
  refused, so about half the probes were skipped (found in review).
- **The identity block** is read after every connect, on the first tick with
  fewer than 4 requests, so it never makes a fifth. Recycles and adoptions
  count as connects, as the note asks ("after every Modbus reconnect").
- **The saved serial is written once**, from the first identity read that
  has one, and never overwritten. A different serial on the configured host
  is still polled: the configured address is the source of truth, as in the
  old logger, and only rediscovery checks identity.
- **Rediscovery** runs on a probe tick, at most every 10 minutes, after 120s
  without data. With no saved serial it doesn't sweep at all, since it
  couldn't adopt anything, and says so in the log. The adopted address lasts
  until reboot; NVS is only changed by hand.
- **Counters are per 60s interval**: `modbus_reconnects` (connects nothing
  asked for), `modbus_recycles`, `modbus_rediscoveries` and
  `buffer_samples_dropped`. The recycle and rediscovery counts are extra
  readings, stored but not routed, so reconnects can be "counted separately
  from scheduled recycles" as the note says.
- **Latency is the whole tick's read time** (all its requests), over ticks
  that got data. The percentiles are nearest-rank, the same as `lib.py`'s
  `pct`, so the two quote the same p95 for the same data. With no data in
  the interval the latency readings are left out.
- **Health goes out in the first tick of each UTC minute**, after the first
  minute since boot.

## 36. The firmware's main loop (WP5)

`sigen_core::engine::Engine` is the whole of the firmware's logic, driven by
the device's loop: it calls `step()`, sleeps for the time it returns, feeds
the watchdog, and passes MQTT events in. Details the note leaves open:

- **The SNTP gate stops polling, not the broker connection.** Until the
  clock syncs nothing is read from the inverter, so no message can exist
  with a bad time. Availability (`online`) still goes out when MQTT
  connects, since it carries no time.
- **The sample time is when the tick's reads start**, after any
  rediscovery sweep on that tick.
- **The tick schedule moves on after a stall** of more than 5s (the old
  logger's `max_lag_s`) rather than firing every missed tick back to back.
  Ticks keep counting, so the slow blocks keep their offsets.
- **Live first, then the backlog.** While MQTT is connected a message is
  published at once, even with a backlog waiting. The backlog is replayed
  oldest first, one message every 50ms (20 a second), each with its own
  `ts`. The router doesn't route a message more than 30s old to Home
  Assistant, so replayed data is stored but not shown as current. A replay
  that fails is kept and retried a second later.
- **`Mqtt::publish` must fail when the client isn't connected**, not queue,
  so the ring buffer is the only place telemetry waits. WP7's `esp-mqtt`
  wrapper has to check the connection state itself, since `esp-mqtt`'s
  enqueue accepts messages while disconnected.
- **Static values go out after every MQTT connect** too (spec: "once after
  connecting"), as well as after each Modbus connect. `reset_reason` goes
  out only in the first static message after boot, so a broker reconnect
  can't be mistaken for a reset.
- **A rediscovery sweep blocks the loop** for as long as it takes, so WP7's
  watchdog timeout, or its scanner, has to allow for it.
- **`Engine::status()`** reports when data last arrived from the inverter
  (`None` until it first does) and how many messages have been published,
  which is what WP7 needs to decide when to mark a new OTA image valid. The
  published count includes messages with only the firmware's own values, so
  it doesn't prove the inverter is answering. The decision itself is WP7's.
- **A refused identity read isn't retried** until the next connect, so it
  can't add a fourth request to every tick.

## 37. The "rediscovered event" is a count (answers open question 8)

Zach agreed the suggested default on 2026-12-21. The ESP32 note asks for a
`rediscovered` event when rediscovery adopts a new address, and the spec has
no events. So:

- **The event is a reading, `modbus_rediscoveries`**: the number of
  addresses adopted in each 60s health interval, so 1 in the minute it
  happens and 0 otherwise, published with the other health readings.
- **The new address is `modbus_host`** in `states`, sent at boot, after
  each reconnect and when it changes. The adoption is also logged.
- **`deploy/router.toml` routes it to Home Assistant** with the other health
  readings (60s, last), and the `sigen_inverter_address_changed` automation
  in `hub_monitoring.yaml` alerts when it's above 0. Text isn't routed to
  Home Assistant (decision 19), so the alert can't show the new address: it
  points at `modbus_host` in `sensor_text` instead.

No spec change was needed: it's an ordinary numeric reading.

## 38. The archive reader is its own crate, and decodes nothing itself (WP6)

`tools/sigen-archive` reads the old logger's `.bin.gz` files and daily
manifests into records of raw blocks, indexed like `sigen_core::plan::BLOCKS`,
so `Field::value` and the `Publisher` work on them unchanged. It isn't in
`sigen-core` because it needs gzip and file I/O, which the ESP32 build
shouldn't carry.

- **It refuses what `decode.py` refuses**, and a little more: a manifest
  whose format isn't `sigen-raw-1`, a plan fingerprint other than `08c047b8`
  (checked against `plan_spec` plus SHA-1, so a change to `sigen-core`'s
  plan fails too), a file whose name carries another plan, and a block that
  isn't one of `sigen-core`'s. A record whose bitmask names a block the
  plan doesn't have is an error. `decode.py` ignores the unknown bit and so
  would misread the rest of the file.
- **A torn last record ends the file**, as in `decode.py`. A gzip error is
  an error.
- **Files pair with the manifest of the same local date**, which is how
  `log.py` writes them. A file holds the records from its first one until
  the next file's first one, so a range of time is found by reading only
  the first record of each file near it.
- **The archive starts on 2026-08-14, not 2026-09-11** as the decommission
  note says. The manifests from 2026-08-15 to 2026-09-04 have an identity
  `error` instead of the model, serial and firmware (the old logger
  restarted during an outage, FINDINGS 22), and 2026-09-04 has a device
  outage of about 16 hours. The import has to cope with both.

## 39. The golden tests (WP6)

- **Two committed fixtures**, each 6 minutes, cut by `sigen-archive
  fixture`: a sunny midday on 2026-10-18 (every block, PV near 10kW) and
  the start of the 2026-09-04 outage (empty probe records, then data
  again). `make golden-fixtures` cuts them again, byte for byte.
- **What's anonymised:** the manifest's `host` becomes `null` and its
  identity strings become `TEST MODEL`, `TEST0000000001` and `TEST-FW-1`.
  An identity `error` keeps its key and loses its message. The archived
  blocks hold no identity or text, so the records are copied unchanged. A
  test checks the committed manifests.
- **The expected output is `decode.py --all --format jsonl`**, gzipped,
  committed beside each fixture. The test compares every register
  `decode.py` reads (in the register map's units) as well as every
  published field (in published units), so it checks the whole decode
  table and not only the rename table. Missing values must match too.
- **Numbers agree to within one unit in the last place**: `decode.py`'s
  `raw / gain` times the unit factor, against `sigen-core`'s
  `raw × factor / gain` (decision 31). The expected output is parsed with
  `serde_json`'s `float_roundtrip`, without which it can be a bit off
  itself.
- **The whole-day check** (`make test-golden`) runs `decode.py` over every
  synced day into `../data/decode-py/` (published fields only, to keep the
  files small) and compares every record. On the first three days that was
  110,000 records and 7.1 million values, all in agreement.

## 40. `fake-modbus` (WP6)

- **It answers only the block plan.** FC3 and FC4 reads that match one of
  `sigen-core`'s blocks exactly (unit, function, address and count) get
  data. Any other span or unit gets exception 2, as the device answers a
  misaligned span, and every other function code gets exception 1. It
  can't be written to.
- **Replay** serves the archive from a chosen start at a chosen speed. A
  read gets each block as it was last read at or before that moment of
  archive time, so a slow block holds its value between reads. Where the
  archive has no data (an empty probe record, or no record for 10s because
  the old logger was down) it answers nothing, so replaying an outage looks
  like one. At the end it goes silent, or starts again with `--loop`.
- **Fixed** serves every register as its own address, like the old repo's
  `FakeModbus`, or zeros, with `--set` for chosen fields.
  `RegisterImage::address_pattern` in `sigen_core::testing` builds it.
- **The identity is fake by default** (`TEST0000000001`), even in a
  replay, so the real serial doesn't end up in test output or the dev
  database. `--identity-from-manifest` uses the archive's.
- **Faults are switched while it runs**, through `Control` in tests or a
  control port on loopback (one command a line: `stall`, `resume`, `delay
  <ms>`, `all-ones on|off`, `drop`, `status`). A stall accepts connections
  and requests and answers nothing, which is how the device hung in
  FINDINGS 6.
- **It listens on `127.0.0.1:15020`** by default, with the control port one
  above. `--bind` can name another address, with a warning: the on-device
  bench checks (WP8) need the ESP32 to reach it over the LAN.

## 41. `sigen-sim` (WP6)

`tools/sigen-sim` runs `sigen_core::engine::Engine` on a desktop, through a
`Board` of real implementations, and drives it the way the ESP32's loop
will: `step()`, wait, pass MQTT events in.

- **Loopback only.** The configured Modbus endpoint and rediscovery's list
  must be loopback IP addresses (not names), and the TCP transport refuses
  anything else before trying, so the simulator can't reach the inverter
  or the LAN. The `Scanner` returns the configured list and sweeps nothing.
- **A publish succeeds only when the broker has acked it.** `rumqttc`
  queues while disconnected, and with a clean session it drops what it was
  holding when it reconnects, so neither behaviour meets decision 36. The
  wrapper fails at once while disconnected, and otherwise waits up to 2s
  for the `PUBACK`. A publish that times out goes into the ring buffer and
  is replayed, so a broker restart loses nothing: at worst a message whose
  ack was lost is stored twice, and the unique index drops the second. The
  outbox (`rumqttc`'s channel and in-flight window) is 4 messages.
- **The clean session matches the device**: the subscription to
  `cmd/sigen_inverter/#` is made again after each connect.
- **The rest:** "NVS" is a JSON file holding the saved serial, the ring
  buffer is a 6MB `Vec`, OTA is refused with a log line, `free_heap_bytes`
  is a fixed 4MiB, and `reset_reason` is `sim_start`. The "SNTP sync" can
  be held back with `--sntp-delay-s` to watch the gate.
- `make fake-modbus` and `make sim` run the two against the dev broker.

## 42. The end-to-end bench test (WP6)

`make bench` runs `tools/sigen-sim/tests/bench.rs` against the dev stack:
two `fake-modbus` servers replaying a sunny morning (A is the inverter, B
the same serial "at a new address"), `sigen-sim` polling A, the router
in-process with the Pi's `deploy/router.toml`, TimescaleDB, and Home
Assistant with the Pi's alerts. It's `#[ignore]`d, and takes
`BENCH_MINUTES` (default 60).

- **The dev Home Assistant now has the Pi's configuration.**
  `dev/homeassistant/Dockerfile` copies `deploy/homeassistant` into the
  image, with no volume, so every new container starts from the repo's
  config, unonboarded. `dev/ha-setup.sh` onboards it and adds the MQTT
  integration through the API, and keeps the throwaway login and a refresh
  token in `../data/dev-ha/`. The bench uses the router's real routes and
  Discovery, so the automations it checks are the ones the Pi runs.
- **What it checks, in order:** data at 1Hz in the database and in Home
  Assistant; a 60s Mosquitto stop, after which the buffered backlog is
  replayed and every second is stored; a stall of A (with B stalled too),
  which starts degraded mode within 10s, cuts A's traffic to a probe every
  30s, shows 60 `modbus_dead_ticks` a minute and fires
  `sigen_inverter_no_fresh_data`, after which no energy counter has gone
  backwards; then A stalling for good while B answers, until rediscovery
  adopts B, `modbus_host` changes and `sigen_inverter_address_changed`
  fires; then steady running to the end, with nothing in
  `rejected_messages` and no counter drop over the whole run.
- **Not checked by the bench:** that replayed data isn't shown in Home
  Assistant as current. The router's own tests cover that (decision 19),
  and Home Assistant keeps no sample times to check it against.
- **Rediscovery takes up to 10 minutes** to adopt the new address in the
  bench, because the first sweep (120s into the stall) found nothing and
  the note allows one sweep every 10 minutes. On the real device an outage
  that starts with the address change is adopted about 2 minutes in.

## 43. The history import (WP6)

`tools/history-import` reads the archive with `sigen-archive`, decides what
to store with the firmware's own rules, and writes through the router's
library.

- **The tier rules are the firmware's.** Every record goes through
  `sigen_core::publish::Publisher` at 0.5Hz (decision 34), so state, alarm
  and config fields are thinned to changes plus heartbeats, slow fields come
  out once a minute and static ones on change, as the firmware would publish
  them. **Fast and medium fields keep every archived value**, as the build
  plan says, so the medium fields are 0.5Hz samples rather than the
  firmware's 10s means. `--medium 10s` stores the 10s values instead. Over a
  day that's about 390,000 medium rows against about 78,000.
- **The identity comes from the manifest.** The archive never held the
  identity block, so the manifest's strings are put into the first record
  with data, and again when they change, as a reconnect would. A manifest
  with an identity `error` adds none. Nothing the firmware reports about
  itself (health, `firmware_version`, `modbus_host` and so on) is imported:
  the old logger had none of it.
- **Rows go through the router's path**: `router::db::Db` as the `router`
  role, its staging tables, binary `COPY` and `ON CONFLICT DO NOTHING`, so a
  day can be imported again and only counts duplicates. New series are
  registered with `source = 'legacy'`, with the unit, device class and
  labels the router would give them (from `deploy/router.toml`, and the
  rename table's labels for enums it doesn't route).
- **Days are UTC days**, the chunks' boundaries, though the archive's file
  names are in the Pi's local time: records are picked by their time. The
  owner decompresses the day's chunk first if the compression policy has
  compressed it, and refreshes `readings_1m` and `readings_1h` over the day
  afterwards, since their policies only look back 3 and 7 days.
- **`--before` is required**, and nothing at or after it is imported. It
  refuses a `PG_HOST` that isn't this machine: WP6 imports into the dev
  database only.
- **Which series the rows join** is open question 9. It writes into
  `sigen_inverter`'s series by default (answer A), and `--device-id` gives
  answer B.

## 44. The Grafana starter dashboard (WP6)

`dev/grafana/provisioning/dashboards/inverter.json`, provisioned into a
"Home hub" folder and read-only in the UI (change it in the repo). It reads
`readings_1m` only, as the store note asks for anything longer than a few
hours, and re-buckets it to Grafana's interval with `sum(sum) /
sum(count)`, so a month stays a few hundred points a series.

- **Panels:** the four power flows; battery SOC; the energy over the
  selected range (the rise in each lifetime counter, so "Today" in the time
  picker gives today's totals in the browser's time zone, with no zone in
  the repo); PV string current and voltage; and the lifetime counters.
- **The data source is the provisioned `telemetry` one** (by UID). The
  Mac's Grafana, which reads the Pi, needs a PostgreSQL data source with the
  same UID, or the dashboard's data source changed on import.
- Every panel's query was run through Grafana's API against the imported
  history and returns data. Nothing checked how the panels look.

## 45. Imported history joins the live series (answers open question 9)

Zach chose the suggested default on 2026-12-21. The store note asks for
imported fields to be registered as `source = 'legacy'` series of their
own, but `series` is unique on `(device_id, sensor_id)`, so imported
history can't be both the live series and a separate one. So:

- **`history-import` writes into `sigen_inverter`'s series**, and each
  sensor's history runs straight through the cutover. Grafana and any
  other query need no changes.
- **The `--before` cutover keeps the two eras apart in time.** Every row
  before it is from the old logger, and every row after it from the
  ESP32.
- **`source = 'legacy'` only marks a series the import creates.** On the
  hub the import runs after V1, so the published fields already exist as
  `live`. In the dev database the import ran first, so there they're
  marked `legacy`.

`--device-id` still imports under another ID, should a separate copy ever
be wanted. No schema change was needed.

## 46. The default `time` index stays (WP6)

Decision 18 left the index `create_hypertable` adds on `time` in place
until the sizing report measured it, to be dropped in a new migration if it
was a large share of the open chunk. It's 11.7% of an imported day's chunk
and 10.5% of the live one (`docs/sizing.md`), so it stays and there's no
migration. It's also what serves the time-range reads of the open chunk
that the continuous aggregates' refresh and real-time aggregation make
every few minutes, which the unique `(series_id, time DESC)` index can't.

## 47. Answers to WP6's follow-up questions (2026-12-21)

Zach answered four questions raised at the end of WP6:

- **The medium fields stay at the archive's 0.5Hz** in the history import
  (decision 43), as the build plan says. `--medium 10s` is there if that
  changes.
- **The hub's import starts at the archive's first day, 2026-08-14**, not
  2026-09-11. The decommission and store notes now say the archive starts
  there.
- **The spec's example firmware string stays.** `V100R001C22SPC116` in the
  spec's example payload (and the tests that use it) is the inverter's
  real firmware version, but a firmware build is shared by every unit on
  that release, so it isn't treated as identifying. Serial numbers,
  addresses and the rest of the identity are still kept out.
- **`readings_1m` compression was measured in dev first** (`docs/sizing.md`):
  23 to 1 with the raw table's `segmentby`, and the import still works
  over it. Whether to add a migration is still open.

The store note's Migration section now matches decision 45, and its Sizing
section has WP6's measured figures beside the estimates.

## 48. `readings_1m` is compressed after 7 days (migration 0006)

Zach approved it on 2026-12-21, after the measurements in `docs/sizing.md`.
Migration 0006 turns on compression for `readings_1m`, segmented by
`series_id` and ordered newest first like the raw table, and adds a policy
that compresses its chunks once they're more than 7 days old.

- **Why:** uncompressed it was about 9.8MB a day, the largest table, more
  than the compressed raw data it summarises. Compressed it's about 0.4MB a
  day (23 to 1). In the dev database, with the whole old archive, it went
  from 1,075MB to 133MB.
- **Why 7 days:** well clear of the refresh policy's 3-day window, so the
  routine refresh never writes into a compressed chunk. The aggregate's
  chunks are 10 days long, so the newest two or three stay uncompressed.
  TimescaleDB would accept a shorter age, so the choice is ours, not a
  limit.
- **The history import still works**: refreshing an imported day into a
  compressed chunk was checked in dev (a whole day took 15.5s, against about
  14s before) and by `make test-import`.
- **`readings_1h` stays uncompressed**: about 20MB for the whole archive.
- `make test-db` checks the settings and the policy, and the deploy
  rehearsal expects six migrations.

## 49. When a new firmware image marks itself valid (WP7)

`sigen_core::validate::ImageCheck` is the rule, so it's tested on the desktop
with the rest of the logic, and the firmware only acts on its verdict. It's
checked against `Engine::status()` on every pass of the main loop while the
running image is pending verify.

- **Healthy, at a check,** means all of these: polling has started (so SNTP
  has synced), MQTT is connected, data arrived from the inverter in the last
  10s, and the published count grew in the last 10s. The data check is there
  because the published count includes messages with only the firmware's own
  values (decision 36). The publish check is there because "connected" is
  only what the engine has been told, and a message that went into the ring
  buffer hasn't gone out.
- **Valid after 5 minutes healthy without a break.** The note's "about 5
  minutes of telemetry" is read as 5 unbroken minutes, so a short outage in
  the middle doesn't count towards it. Any unhealthy check starts the 5
  minutes again. 10s is the freshness limit because degraded mode starts
  5s after the last data, and at 0.5Hz a message goes out every 2s.
- **Roll back after 30 minutes without becoming valid** (decision 56). The
  note leaves it out, and without it an image that runs but can't reach the
  broker would never be reverted.
- Once valid, it stays valid: the check isn't run again on that boot.

## 50. The firmware crate, and the flash layout (WP7)

`firmware/sigen-esp32` was written by hand in the shape of
`esp-idf-template`, rather than generated with `cargo-generate`.

- **Versions:** `esp-idf-svc` 0.54 and ESP-IDF v5.5.5 (the default of
  `esp-idf-sys` 0.39), pinned in `.cargo/config.toml`, so a rebuild from a
  tagged commit gets the same ESP-IDF and the same bootloader. Edition 2024,
  like the workspace. ESP-IDF and its tools download into the crate's
  `.embuild/` (`ESP_IDF_TOOLS_INSTALL_DIR = "workspace"`), which is
  gitignored.
- **The partition table is given to `espflash`, not to the build.**
  `esp-idf-sys` doesn't use `CONFIG_PARTITION_TABLE_CUSTOM` (its README says
  not to set it), so `partitions.csv` takes effect only when it's flashed with
  `--partition-table`. `make firmware-build` checks it with ESP-IDF's own
  `gen_esp32part.py`. The first USB flash must also name the bootloader that
  the build makes (`--bootloader`), because `espflash`'s built-in one has no
  rollback (`CONFIG_BOOTLOADER_APP_ROLLBACK_ENABLE` is a bootloader setting).
  `firmware/sigen-esp32/README.md` has the command.
- **The layout** (16MB): `nvs` 84KB at 0x9000, `otadata` 8KB at 0x1E000,
  `ota_0` and `ota_1` 6MB each at 0x20000 and 0x620000, `coredump` 256KB at
  0xC20000, and `spare` (data, subtype `undefined`) 3.6MB at 0xC60000 to the
  end. `espflash` refuses a custom data subtype such as 0x40, though ESP-IDF
  allows it, so `spare` uses ESP-IDF's subtype for data of no set use.
  - No factory app: the USB flash writes `ota_0`, and every update writes the
    other slot. A factory slot would only hold a third copy.
  - 6MB slots leave a release build room to grow several times over, which
    matters more than the spare space, because a bigger slot needs USB.
  - `nvs` takes the space up to the first 64KB boundary instead of leaving a
    20KB gap.
  - `coredump` and `spare` are there now so a later firmware can use them
    without a new table: core dumps are already on
    (`CONFIG_ESP_COREDUMP_ENABLE_TO_FLASH`), and `spare` is unused.
- **The image's header names `sigen-esp32` and the crate's version**
  (`esp_app_desc!`), which an OTA update checks (decision 54).
- **`sigen-core` and `telemetry-spec` build for `xtensa-esp32s3-espidf`
  unchanged**, so neither needed a fix for the device.
- **`libc` is held at 0.2.191** in the firmware's `Cargo.lock`, the version
  `esp-idf-sys` 0.39 was released with. 0.2.192 dropped `flock` for ESP-IDF,
  which breaks `esp-idf-sys`'s own libc checks. Check this before running
  `cargo update` there.
- **The first image is 1.09MB**, 17% of its slot.

## 51. The firmware's build-time config (WP7)

- **From the environment, with `option_env!`**: `SIGEN_MQTT_HOST`,
  `SIGEN_MQTT_PORT` (default 1883), `SIGEN_MQTT_PASSWORD`,
  `FIRMWARE_BASE_URL` (the router's value; the device adds `sigen-esp32/`,
  decision 30), `SIGEN_MODBUS_HOST` and `SIGEN_SNTP_SERVER` (default
  `pool.ntp.org`; the notes name no server). `option_env!` rather than a
  `build.rs` that passes values on, so the password never appears in the
  build script's output.
- **`firmware/sigen-esp32/.env.example`** is the template, in the same style
  as `deploy/.env.example`: `CHANGE_ME` for addresses, and
  `op://Smart Home Hub/mqtt-sigen_inverter/password` for the password, read by
  `op run --env-file`. It's separate from the root `.env`, which is the Mac's
  dev stack.
- **Unset values become placeholders**, so `cargo build --release` works in
  CI and on a bare checkout. `build.rs` warns, naming the missing variables
  (never their values), and the firmware logs the same names at boot.
- **Never logged by the firmware**: the broker URL, the firmware folder and
  the password aren't in any of its log lines. On the device's serial console
  only, `sigen-core` logs an accepted OTA command's URL and a rediscovered
  Modbus host, and ESP-IDF logs the broker's name if `SIGEN_MQTT_HOST` is a
  name whose lookup fails. On the build machine, rustc records each
  `option_env!` value, the password included, in the dependency files under
  `target/`, which git ignores.
- **The password is in the image**, and images are served over plain HTTP on
  the LAN, so anyone on the LAN could download one and read it. Accepted for
  V1: the broker has no TLS, so the same password crosses the LAN in the clear
  on every connect anyway, and the device's ACL only allows its own topics.
  Moving it into NVS would keep it out of images, if TLS ever arrives.
- **The inverter's address and the sample rate can come from NVS**
  (`modbus_host`, `sample_period`), which override the build's values. V1 has
  no command to set them, so they're written over USB with an NVS image
  (README).

## 52. The firmware's MQTT client (WP7)

`src/mqtt.rs` meets decisions 36 and 41 on `esp-mqtt`:

- **`publish`, not `enqueue`.** `publish` writes to the socket at once.
  `enqueue` leaves it to the client's task, which only gets to its outbox
  between waits of up to a second, too slow for a 20-a-second replay.
- **Fails while disconnected** three ways: the wrapper's own connection flag
  (set from `MQTT_EVENT_CONNECTED` and `_DISCONNECTED`),
  `CONFIG_MQTT_SKIP_PUBLISH_IF_DISCONNECTED`, and a lost connection ending
  any wait for an ack.
- **Done at the `PUBACK`**: up to 2s (`MQTT_EVENT_PUBLISHED` with the
  message's ID), as in `sigen-sim`.
- **A small outbox**: 16KB, and anything unacked is dropped after 10s
  (`CONFIG_MQTT_OUTBOX_EXPIRED_TIMEOUT_MS`). Until then `esp-mqtt`
  retransmits an unacked message about every second, and sends what it holds
  after a reconnect. So a message whose publish was reported failed (and
  went into the ring buffer) can still reach the broker, and be stored twice.
  The unique index absorbs it.
- **The retain flag of incoming messages** isn't in `esp-idf-svc`'s event
  type, so a second handler for `MQTT_EVENT_DATA` reads it from ESP-IDF's
  event (`src/sys.rs`). It's registered before anything is subscribed, and the
  main loop subscribes only after it sees `Connected`, so no message can
  arrive before it's there. Messages bigger than the 2KB buffer are dropped.
- **Clean session, resubscribed after every connect**, by the main loop (the
  engine doesn't subscribe), and retried on later passes until the subscribe
  goes out. A broker that refused it wouldn't be noticed, but the ACL allows
  it.
- **Reconnects every 5s**, `esp-mqtt`'s fixed interval. The note asks for
  backoff on MQTT reconnects too, but `esp-mqtt` has no backoff, and one
  connection attempt every 5s to a broker on the LAN costs nothing. The
  Modbus link keeps its backoff (decision 35).
- **`offline` before a planned reboot** (after an update, or when rolling
  back), then half a second for it to leave, so Home Assistant shows the
  device unavailable at once rather than when the Last Will fires about 22s
  later.

## 53. Rediscovery's sweep, and the watchdog's timeout (WP7)

- **The sweep** tries every host on the device's own /24 but itself
  (`sigen_core::rediscover::sweep_hosts`), on the Modbus port, 8 connects at
  a time, each giving up after 400ms. That's at most about 13s. At most 8
  hosts that answer are passed to the identity check, the lowest addresses
  first.
- **The watchdog's timeout is 300s.** A rediscovery blocks the main loop
  (decision 36), and the timeout allows for the slowest pass that isn't
  stuck, with every step at its worst:
  - the sweep: 13s
  - 8 candidates, each a connect and four identity reads, where a read is a
    write and two socket reads that can each take the 2s timeout: 208s
  - the probe, with a reconnect and retry: 16s
  - three publishes, each waiting up to 6s for `esp-mqtt`'s task to let go
    of its lock (one pass of it can resend, retransmit and ping), then the
    write and the ack: 30s
  - a subscribe after a connect: 8s

  That's about 275s. (The first estimate, 111s against a 120s timeout,
  counted a Modbus read as one timeout and left out `esp-mqtt`'s lock: found
  in review.) The firmware works it out at start-up and logs an error if it
  ever exceeds the timeout. In practice a sweep takes a few seconds. A stuck
  loop still resets the board, within 5 minutes, which loses the ring
  buffer's contents, so the timeout errs long.
- **The watchdog is fed only in the main loop**, which is the only task
  subscribed to it. ESP-IDF's idle tasks are watched too, as by default.

## 54. How the firmware installs an OTA update (WP7)

`src/ota.rs`. The note's steps, plus these choices:

- **The download runs on its own thread**, so polling, publishing and
  feeding the watchdog carry on. `start_ota` returns once the thread has
  started. The thread asks the main loop to reboot when it's done, so the
  reboot never lands in the middle of a Modbus read or a publish.
- **Refused while the running image is pending verify.** The update would
  overwrite the other slot, which holds the image a rollback would go back
  to. Also refused while another update is running or waiting to reboot.
- **The response must be 200 with a `Content-Length`**, and the body exactly
  that long. The length lets ESP-IDF erase only what the image needs, and
  refuse one bigger than the slot.
- **The image's header must name `sigen-esp32` at the command's `version`.**
  It's checked as soon as the header arrives, so a file in the wrong folder or
  under the wrong name is refused before most of it is written.
- **The SHA-256 is checked before ESP-IDF's own image check and before the
  boot slot changes.** Any failure leaves the boot slot alone.
- **No redirects.** The download doesn't follow one, since it could lead
  outside the folder the command was checked against (decision 30).
- **Reading the OTA state can't stop start-up.** `esp-idf-svc`'s slot API
  also reads each image's description into a type whose version holds 24
  characters, and fails on a longer one, which would make every boot fail
  and need USB to fix (found in review). So the states are read straight
  from ESP-IDF (`src/sys.rs`).
- **Marking an image valid is retried** on later passes if ESP-IDF refuses
  it, rather than left pending for the next reset to roll back.
- **`ota_state`**: `pending_verify` for a new image until it's marked valid;
  `rolled_back` while the other slot holds an image that was reverted or
  failed to verify, which lasts until the next update replaces it; `ok`
  otherwise, including the first image flashed over USB, which the
  bootloader marks valid on its first boot.

## 55. Smaller firmware choices (WP7)

- **`reset_reason`** is ESP-IDF's reason in snake case: `power_on`,
  `software`, `panic`, `task_watchdog`, `brownout`, `usb_peripheral` and so
  on. That's the form
  the engine's tests already used.
- **`free_heap_bytes`** is internal RAM and PSRAM together
  (`esp_get_free_heap_size`). After the ring buffer's 6MB it should be
  about 2MB (a bench check), and a leak shows as a fall either way.
- **The ring buffer** is a 6MB zeroed allocation from PSRAM
  (`heap_caps_calloc` with `MALLOC_CAP_SPIRAM`), so it fails loudly at boot
  if the PSRAM isn't there, rather than quietly taking internal RAM.
- **The W5500** runs at 20MHz SPI, with the MAC address ESP-IDF derives for
  Ethernet from the chip's eFuse, since the W5500 has none of its own.
- **The SNTP gate** latches the first sync in SNTP's callback, because
  ESP-IDF's sync status resets once it's been read.
- **A Modbus host given as an IP address never waits on DNS.** A name is
  allowed, but its lookup isn't bounded by the socket timeout.

## 56. A new image that never proves itself rolls back after 30 minutes (answers open question 10)

Zach agreed the suggested default on 2026-12-22. ESP-IDF only reverts a
pending image on a reset, so one that runs but never gets healthy (a wrong
broker password, say) would otherwise stay, and couldn't be sent another
update over MQTT. So if the running image isn't valid 30 minutes after it
boots, it marks itself invalid and reboots into the previous image
(`esp_ota_mark_app_invalid_rollback_and_reboot`).

- **The cost** is a spurious rollback if the hub is down for more than 30
  minutes straight after an update, which also loses what the ring buffer
  held. The previous image then runs, and the update can be sent again.
- A healthy streak already under way at the deadline is allowed to finish.
- The 30 minutes is `sigen_core::validate::Rule::give_up_after_ms`.

## 57. Answers to the security questions, first round (2026-12-22)

Zach answered open questions 11, 12, 13 and 17 from `security.md`:

- **11: port 1883 closes.** Mosquitto has only a TLS listener, on 8883, on
  the LAN address and the Compose network. Every client uses TLS, the router
  and Home Assistant included. This reverses the hub note's "No TLS":
  passwords on a flat LAN are readable by any compromised device on it, and
  the device's password was readable in every OTA image.
- **12: the CA lasts 20 years, and the broker's certificate 5.** A Home
  Assistant alert fires 60 days before the server certificate expires. The
  CA key lives in 1Password and never on the Pi. Reissuing the server
  certificate touches no device, because clients trust the CA.
- **13: the ESP32 doesn't check certificate dates.**
  `CONFIG_MBEDTLS_HAVE_TIME_DATE` stays off, ESP-IDF's default, so MQTT
  connects at boot as before and decision 36 is unchanged: `online` goes
  out before the SNTP gate opens. An expired certificate, or no internet to
  sync the clock, can't keep the device off the broker and out of reach of
  an OTA fix. The router and Home Assistant do check dates.
- **17: Postgres TLS for `analyst`, signed OTA images, and client
  certificates (mTLS) for devices** are in this round. HTTPS on the firmware
  server isn't: once no secret is in the image, the SHA-256 (which now
  arrives over TLS) is what matters. Choosing mTLS raised questions 18 and
  19.

## 58. Answers to the security questions, second round (2026-12-22)

Zach answered open questions 14, 15, 16, 18 and 19:

- **14: neither flash encryption nor secure boot, for now.** Nothing in the
  bootloader changes and no eFuse is burned for them. Either can still be
  added later, in one USB session that flashes a new bootloader and
  everything else.
- **15: NVS is encrypted with the HMAC scheme, with a key the chip makes.**
  `CONFIG_NVS_ENCRYPTION`, `CONFIG_NVS_SEC_KEY_PROTECT_USING_HMAC` and
  `CONFIG_NVS_SEC_HMAC_EFUSE_KEY_ID=5`. On the first boot of the first image
  built with it, `nvs_flash_init()` burns 256 random bits into eFuse key
  block 5 with purpose `HMAC_UP`, read- and write-protected. Nobody ever
  knows the key. The spare dev board gets one too. The Mac can no longer
  read or make NVS images, so settings go in through the mailbox.
- **16: the device's credential goes in through a mailbox** in the first 4KB
  of `spare`, written over USB with `espflash write-bin`. The firmware moves
  it into NVS and erases the sector on its next boot. `modbus_host` and
  `sample_period` travel the same way, replacing the NVS-image method.
- **18: every MQTT client logs in with a client certificate**: the router,
  Home Assistant, `admin` and each device. One listener (8883),
  `require_certificate true`, `use_identity_as_username true`. No
  `password_file`, and no MQTT passwords anywhere.
- **19: device keys are made on the Mac**, delivered through the mailbox,
  and kept nowhere else: replacing one means issuing a new one. Client
  certificates last until the CA expires (20 years). A revoked certificate
  goes on a CRL that Mosquitto reads, made with a 20-year `nextUpdate`.

## 59. `make-certs`: the hub's CA (security step 2)

`deploy/scripts/make-certs` is the only thing that makes keys and
certificates, for the Pi, the dev stack and the tests alike.

- **ECDSA P-256 keys (PKCS#8) and SHA-256 signatures** throughout.
  Everything that uses them takes them: Mosquitto and Postgres (OpenSSL),
  rustls, Python's `ssl` in Home Assistant, and mbedTLS on the ESP32.
- **The CA folder is `openssl ca`'s database** (`index.txt`, `issued/`), so
  every certificate issued is on record, which `revoke` needs. It holds
  nothing secret once `ca.key` is deleted, but it belongs outside the repo
  (the README suggests a folder in the home directory), and `.gitignore`
  gains `*.key`, `*.crt`, `*.csr`, `*.srl`, `certs/` and `tls/` in case.
- **The CA key comes from the `tls-ca` document in the vault** (`op document
  get`), into a 0600 file in a private temporary folder that's deleted on
  exit. A folder that has its own `ca.key` (a dev or test CA) uses that
  instead. Either way the key is checked against `ca.pem` before use.
- **Serial numbers are random** (128 bits), not openssl's counter, so two
  copies of a CA folder can never issue the same serial.
- **Client certificates end when the CA does**, and the common name is the
  MQTT login. It must be in `acl-gen --logins` for the router config, so
  nothing can be issued for a login the ACL doesn't know, and the reserved
  service names only go to the services.
- **`make-certs hub`** makes everything the Pi needs in one folder: the
  server certificates for Mosquitto (the hub's address, `mosquitto`,
  `127.0.0.1`) and Postgres (the hub's address, `timescaledb`, `127.0.0.1`),
  the router's and Home Assistant's client certificates, and copies of
  `ca.pem` and `crl.pem`.
- **It needs OpenSSL 3 or later**, and refuses macOS's LibreSSL, whose `ca`
  and date options differ. Its tests run in `make check`, so `make check`
  needs `openssl` 3 on the `PATH` too (Homebrew's is). Still no Docker.

## 60. MQTT over TLS in the dev stack, the router and `sigen-sim` (security step 3)

- **rustls with `aws-lc-rs`, not `ring`.** `security.md` proposed `ring` to
  avoid a C build. But rustls 0.23.48 deprecated its `ring` provider (no
  post-quantum key exchange), and `aws-lc-rs` builds in the arm64 image
  without anything added. So the router and `sigen-sim` use rustls's
  default provider, installed once at start-up, with `rumqttc`'s
  `use-rustls-no-provider` so nothing else picks one.
- **The broker's listener** (dev and Pi alike): 8883, `require_certificate
  true`, `use_identity_as_username true`, `crlfile`, `tls_version tlsv1.2`
  (the minimum). No `password_file`. Checked on Mosquitto 2.0.23: a client
  certificate's common name becomes the username (`u'admin'` in the log),
  the ACL's `%u` patterns apply to it, and a client with no certificate is
  refused during the handshake.
- **The router's TLS files** are `MQTT_CA_FILE`, `MQTT_CERT_FILE` and
  `MQTT_KEY_FILE`, read and checked at start-up, before anything else
  runs. `rumqttc` checks the broker's certificate against `MQTT_HOST`.
- **`sigen-sim` always uses TLS**, with `sigen_inverter`'s certificate, as
  the firmware will. `MqttConfig::tls` is `None` only in the socket test
  that needs no broker.
- **The dev stack bakes its certificates into its images** (the broker's,
  and the router's in `dev/router/Dockerfile`), keeping the dev stack's
  rule of no bind mounts. `make dev-certs` makes them, with a dev CA whose
  key stays in `dev/certs/ca/`. The dev broker is on `127.0.0.1:18883`
  (was 11883, plain). `.env`'s certificate paths are relative to the repo's
  root, and the tests resolve them from there.
- **Home Assistant takes TLS and its client certificate in the MQTT config
  flow**, checked against Home Assistant 2026.12.3: the three files go up
  through `/api/file_upload`, and the flow's `other_settings` take their
  IDs (`set_ca_cert: custom`, `set_client_cert: true`), with no username or
  password. With the right CA the entry is created and the broker logs
  `u'homeassistant'`. With a CA that didn't sign the broker's certificate,
  the flow fails with `cannot_connect`, so HA does verify it.
- **The dev stack's passwords are Compose secrets too**: Postgres's owner,
  Grafana's admin (`GF_SECURITY_ADMIN_PASSWORD__FILE`) and the data
  source's `analyst` password (`$__file{…}`). Dev Postgres stays without
  TLS: it's on loopback only, and Postgres's TLS is for the Pi's LAN
  listener (decision 57).

## 61. The Pi's stack on TLS (security step 5)

- **Mosquitto on the Pi is configured as in decision 60**: one listener on
  8883, published on `HUB_BIND_IP`, and nothing on 1883 at all. The
  rehearsal checks that only 8883 is published, that nothing listens on
  1883 inside the container, that plain MQTT and a client without a
  certificate are refused, and that `admin`, the router and a device get
  in with theirs (the positive case, so the refusals mean something).
- **The CA is what decides who may log in.** A certificate's common name is
  the login, so any certificate the CA has signed gets in, with the ACL
  rules of its name. That's the job the `password_file` did. `make-certs`
  only issues certificates for logins in `router.toml`, and a lost one is
  revoked through the CRL. The ACL test checks that certificates from
  another CA, revoked ones, and clients that don't trust the hub's CA are
  all refused.
- **`make-password-file` is gone**, and with it the vault's `mqtt-<login>`
  items: no MQTT login has a password now. The build plan's 1Password
  layout still describes them. That plan isn't edited here.
- **The data folder's `tls/`** has one folder per service, owned by the user
  it runs as and private to it (0700, keys 0600): `mosquitto` (uid 1883),
  `postgres` (uid 70) and `router` (uid 10001), each with only what it uses.
  `prepare-data-dir <data dir> <tls dir> <acl_file>` installs them from
  what `make-certs hub` wrote. Home Assistant's certificate and key aren't
  installed on the Pi: they're uploaded in its UI, which keeps its own
  copies.
- **The certificate-expiry alert** is a `command_line` sensor,
  `sensor.hub_certificate_days_left`: the days until the first certificate
  in the data folder's `tls/` expires (Home Assistant already mounts the
  folder read-only, and ships the `cryptography` package). The automation
  fires below 60 days. In the dev stack there's no data folder, so the
  sensor is unavailable and never fires.

## 62. TLS on Postgres's LAN listener (security step 6, answer 17)

- **`ssl=on` with the hub's server certificate** (`postgres.pem`, from
  `make-certs hub`: the hub's address, `timescaledb` and `127.0.0.1`), TLS
  1.2 at least. The key is mounted from `tls/postgres/`, owned by
  Postgres's user (uid 70) and 0600, which is what Postgres requires.
- **`analyst` connects with `hostssl` only.** It's the one role whose
  connection crosses the LAN, so a connection without TLS matches no line
  and is refused. The router keeps `host` on the Compose network: its
  connection never leaves the Pi, and its password is never sent (SCRAM).
  `local` and the health check's loopback line are unchanged.
- **No client certificates for Postgres.** `analyst` still logs in with its
  password (SCRAM, inside TLS). Answer 18's certificates are for MQTT.
- **Clients check the server**: Grafana on the Mac and `psql` use
  `verify-full` against `ca.pem`. The rehearsal checks that `analyst`
  connects that way, gets TLS (`pg_stat_ssl`), and is refused without it.
- **The dev stack's Postgres has no TLS.** It's only on loopback.

## 63. The provisioning record (security step 7, answers 16 and 19)

`devices/device-provision` is the record's format, with no dependencies, so
the firmware builds it unchanged and `make check` tests it. Its binary
writes and shows records, and `firmware/sigen-esp32/scripts/provision`
(`make firmware-provision CA=<ca folder>`) uses it.

- **One sector (4KB):** a magic that ends in the format's version, a
  length, the entries, and a CRC-32 over the length and the entries. The
  rest is `0xFF`. A sector without the magic (an erased one) holds no
  record. A bad checksum, an unknown key or version, a duplicate, or a value
  that fails its check rejects the whole record, so a partial write can't
  set half the keys.
- **The keys are NVS's:** `tls_cert`, `tls_key`, `modbus_host`,
  `sample_period`, each checked as the firmware will use it: PEM blocks of
  the right kind (ASCII, no NUL), a host of at most 127 characters, a
  period of 1 or 2. A certificate and its key go together.
- **The script makes a new key every time**, with `make-certs client` for
  `sigen_inverter`, into a private temporary folder that's deleted on exit.
  So the key exists only in the record and then the board. The
  certificate stays in the CA folder's `issued/`, which `make-certs revoke`
  needs. It writes the record at `spare`'s offset, read from
  `partitions.csv`, with `espflash write-bin`. `--out` writes a file instead,
  which the test uses: no board, and no `espflash`.

## 64. The firmware's MQTT over TLS, and its credential in encrypted NVS (security step 7)

- **`mqtts://<SIGEN_MQTT_HOST>:8883`**, trusting only the hub's CA, which is
  compiled in from `SIGEN_MQTT_CA_FILE` (`build.rs` adds the NUL mbedTLS
  wants; without it the image gets a placeholder that verifies nothing).
  The host stays the hub's reserved IP. esp-tls passes it to
  `mbedtls_ssl_set_hostname`, and mbedTLS 3.6.6 matches it against the
  certificate's `iPAddress` SANs. `skip_cert_common_name_check` is off.
- **No password, and no username.** The client certificate and key come from
  NVS (`tls_cert`, `tls_key`), read once at boot and kept for the life of
  the firmware, because `esp-mqtt` keeps pointers to them rather than
  copies. A board that hasn't been provisioned starts MQTT without them, and
  the broker refuses every attempt, so it runs as during a broker outage.
- **The image holds nothing that logs in.** What's compiled in is the
  broker's address, the CA certificate, the firmware folder, the Modbus
  default and the SNTP server. rustc's dep-info under `target/` records only
  those now.
- **NVS is encrypted, HMAC scheme, eFuse key block 5** (answer 15). The
  build was checked: the generated `sdkconfig` has `CONFIG_NVS_ENCRYPTION`,
  `CONFIG_NVS_SEC_KEY_PROTECT_USING_HMAC` and
  `CONFIG_NVS_SEC_HMAC_EFUSE_KEY_ID=5`, and the ELF links
  `nvs_sec_provider`'s HMAC scheme and its registration
  (`generate_keys_hmac`, `nvs_flash_secure_init`). Whether the burn and
  `nvs_flash_init()` work is a bench check.
- **The mailbox is applied before anything reads NVS** (`provision.rs`), so
  a new Modbus host or sample rate takes effect on that boot. Its sector is
  erased only once every value has been written and read back. A record
  that fails its checks is erased at once, since it may hold a key and
  can't be used.
- **Certificate dates aren't checked** (answer 13):
  `CONFIG_MBEDTLS_HAVE_TIME_DATE` stays off, now stated in
  `sdkconfig.defaults`. MQTT still connects before SNTP syncs, and decision
  36 is unchanged.
- **mbedTLS keeps ESP-IDF's defaults**: TLS 1.2, 16KB in and 4KB out,
  allocated from internal RAM. A handshake's peak is a few tens of KB, and
  `free_heap_bytes` shows it on the bench. PSRAM stays the ring buffer's.
- **The watchdog arithmetic (decision 53) with TLS.** `esp-mqtt` holds its
  lock through its whole connect pass (TCP, TLS handshake, `CONNECT`), but
  the connection flag is down then, and everything in the main loop that
  takes the lock checks the flag first, so the handshake never blocks the
  main loop. What TLS adds is one network timeout per wait for the lock: in
  a connected pass, a receive that finds part of a TLS record blocks until
  the rest arrives. So `worst_publish` goes from 10s to 12s, and the slowest
  pass from about 275s to about 283s, still under the 300s watchdog. The
  start-up check that compares them uses the new figure.

## 65. Signed OTA images (security step 7, answer 17)

- **`CONFIG_SECURE_SIGNED_APPS_NO_SECURE_BOOT`, RSA-3072 (Secure Boot V2's
  scheme), checked on update.** No eFuse is burned and secure boot stays
  off. `esp_ota_end()` refuses an image unless its signature checks against
  a key in the running image's own signature block. So whoever holds the
  Pi can't install firmware of their own, which could write to the
  inverter: they'd need the signing key, which lives in 1Password (the
  `firmware-signing` document), not on the Pi.
- **The bootloader does change, a little.** `security.md` said it wouldn't.
  ESP-IDF builds the bootloader from the same settings, and with signed apps
  on, its image loader counts a 4KB-aligned signature block in each app's
  length when checking that the app fits its slot
  (`esp_image_format.c`). It doesn't check the signature at boot (on the
  ESP32-S3 that's only with secure boot). So this is now part of what the
  first USB flash fixes. It costs nothing in practice: the image is 1.1MB in
  a 6MB slot, and a later image without signing would still boot.
- **An unsigned image of this firmware stops at start-up.** ESP-IDF's
  `check_signature_on_update_check` aborts an app that has signed updates on
  but no signature of its own, since it could never take an update. It
  runs before NVS is opened, so nothing is burned, and a USB flash recovers
  it. So the first USB flash must write the signed `.bin` (`espflash
  write-bin` at `ota_0`), never the ELF with `espflash flash`. The README
  says so.
- **Images are signed after the build**, by `scripts/sign-image` with
  `espsecure.py` from ESP-IDF's Python environment in `.embuild/`, so
  nothing is installed system-wide. `CONFIG_SECURE_BOOT_BUILD_SIGNED_BINARIES`
  is off: the key never goes near the build. `make firmware-image` signs,
  checks the signature with the same tool, and writes the `.sha256` of the
  signed image, which is what the OTA command carries. The key is the file
  `SIGEN_SIGNING_KEY` names (a throwaway one for test builds), or else the
  vault's, read into a private temporary file that's deleted afterwards.
- **Checked on the Mac with a throwaway key**: the signed image is 1.12MB.
  `espsecure.py signature_info_v2` finds a valid RSA signature block, and
  `esptool.py image_info` finds the image's checksum and hash valid. The
  device's own check, and an update refused because of a bad signature, are
  bench checks.
- **Changing the key** goes over USB (decision 72). As first written, this
  said an image signed with both keys would bring in the new one; the bench
  showed it doesn't.

## 66. `tools/counter-check` (WP8)

Step 6 of the cutover checks that the ESP32's lifetime energy counters
carry on from the old logger's. `counter-check` does it.

- **The old values are `decode.py --last`'s text**, as the build plan says,
  run on the Mac over the last synced day with `TZ=UTC` (its time is in the
  local zone, with no zone printed) and `--fields` set to the six
  counters' old keys (`counter-check --print-fields`; the default fields
  hold only two of them). The tool takes the keys and gains from
  `sigen-core`'s rename table, not a copy.
- **`decode.py` prints with `%g`, 6 significant digits.** The counters are
  0.01 kWh steps, so they print exactly below 10,000 kWh (the largest, PV,
  was about 7,300 at the archive's end) and lose a digit above it. The
  tool works out each value's rounding from its size and allows for it.
- **The new values are each counter's first reading after the old
  record's time**, from the `readings` view. It reads as `analyst`, the
  role the Mac uses, so it needs no new grant. That role only connects over
  TLS (decision 62), so the tool connects with rustls (the router's build
  of it, through `tokio-postgres-rustls`), trusting only `PG_CA_FILE` and
  checking the certificate names `PG_HOST`, which is `verify-full`.
  Without `PG_CA_FILE` it only connects to a database on the same machine
  (the dev stack). Checked against `make deploy-rehearse`: it connects over
  verified TLS, and a certificate from another CA fails the handshake.
- **Three checks, and any failure exits 1:**
  - a counter that fell (beyond the printed value's rounding)
  - a counter that rose faster than `--max-power-w` (default 20kW, a
    generous ceiling for a single-phase house) over the gap
  - **the balance**: energy in (PV, grid import, battery discharge) minus
    energy out (load, grid export, battery charge). Over the archive's
    5.5M records it always stayed between −10 and +30 Wh, so it may move by
    at most 100 Wh across the gap (plus any rounding). That catches a
    counter read from the wrong register, which the first two can miss.
- `make test-counter-check` runs it against the dev database, with
  readings it writes and deletes under a device ID of its own.

## 67. The cutover runbook's order (WP8)

`docs/cutover.md`. Where it differs from the design notes:

- **The AWS teardown waits until the hub has proved itself.** The notes run
  all seven decommission steps between stopping the old logger and
  rebuilding the Pi. Only the first two need to: stopping the logger cleanly
  (with its last hour uploaded), and recording the last counters and the
  cutover time. The rest (redeploying `SigenSite`, deleting `SigenLive`, the
  IoT certificate and the IAM key, checking the links) doesn't touch the Pi.
  Zach chose on 2026-12-29 to move them after the hub and ESP32 are
  confirmed. That shortens the gap, and until then a rollback gets the old
  setup back whole, uploads and live stream included.
- **The SD card comes out at the cutover**, rather than staying in as the
  rollback. With `BOOT_ORDER=0xf14` the Pi falls back to the SD card if the
  SSD ever fails to enumerate, and the old logger's units are still
  enabled, so it would start polling the inverter beside the ESP32.
  2027-01-01: the old Pi turned out to boot from a USB stick, with no SD
  card, on the bootloader's default order, so Zach skipped A3's
  `BOOT_ORDER` change. The reason stands for the stick, which comes out
  before the SSD goes in: with both plugged in, the Pi boots whichever it
  finds first.
- **Home Assistant's broker login, the reboot check and `apt full-upgrade`
  come after the ESP32 is publishing.** None of them is needed for data to
  reach the database, so they're out of the gap.
- **The images are pulled and saved on the Mac** and loaded on the Pi
  (`docker load`), so the gap doesn't depend on registries. Docker itself is
  installed from Docker's Debian repository during the gap, because that
  needs the Pi to be running from the SSD. A rehearsal window, written up as
  optional, does that part before the cutover at the cost of a second short
  gap.
- **The old logger's last record is decoded on the Mac**, from the S3
  archive (`make archive-sync`), which also checks that the last hour was
  uploaded. The runbook covers both accounts of the last partial hour: the
  decommission note's (the `SIGTERM` handler gzips it) and the old repo's
  `docs/MIGRATION.md` (it's left as a `.bin`, to gzip by hand).
- **What the old repo's CDK code says** is in the runbook's part D: the
  tracker table is `RETAIN` (deleted by hand), the `SigenSite` → `SigenLive`
  reference is weak (so nothing but the runbook's order protects it), and
  `cdk destroy SigenLive` can't select the stack once `live_region` is
  empty (so it's deleted with CloudFormation).

## 68. The bench network (WP8)

`docs/on-device-checks.md`, "Bench network". A bench board must never share
a network with the inverter before the cutover: a board that loses
`fake-modbus` for 120s sweeps its /24 for port 502, which on the home LAN
finds the inverter. The checks said "the Mac's LAN address" before, which
would have put it there.

- **The board is cabled straight to the Mac**, on USB-C for power and the
  console, with Ethernet into a port the Mac shares its Wi-Fi to (Internet
  Sharing). That gives it DHCP, SNTP through NAT, and a /24 holding only the
  Mac. USB alone can't stand in for it: the firmware's network is the
  W5500, and most of the checks are about that path.
- **Docs only, no tooling** (Zach, 2026-12-29): what the board will need
  can only be known with it on the bench. The one certain gap, that the dev
  broker's certificate doesn't name the bench address and the broker only
  listens on loopback, is covered by commands: make the certificate again
  with the bench address, and relay the port with `socat` on the Mac,
  because Colima's VM doesn't have the Mac's addresses to publish on.
  Checked on the Mac: the certificate command works, and macOS refuses an
  unprivileged bind to port 502 on a particular address, so `fake-modbus`
  runs under `sudo` there.
- **Every bench listener binds the bench address or loopback**, never every
  interface, and the section ends with an `lsof` check for it.

## 69. Answers to the cutover's open items (2026-12-29)

Zach answered these after reviewing the first draft of `docs/cutover.md`:

- **The viewer page stays as it is.** No change to the old deployment, so
  `/view` isn't edited to say where the archive ends (the decommission
  note's step 6). Step D11 records it.
- **The switch port nearest the inverter supplies 802.3af PoE**, so the
  production board is powered from it at step C9, with no injector.
- **The board's enclosure is printed**, with ventilation. It's in step A2's
  parts.
- **The inverter-level PV energy block** stays in the block plan until after
  the cutover. Part E has the follow-up: decide with a week of
  `modbus_latency_p95_ms` history.
- **The old logger's units** were read from the old repo's `deploy/systemd/`
  (read only), with Zach's agreement, so C1, C2 and the rollback name them:
  `sigen-logger.service`, `sigen-live.service`, `sigen-sync.timer` and
  `sigen-watchdog.timer`. The watchdog was new: it reads the archive every
  15 minutes and sends an alert when capture stalls, so it's stopped first.

## 70. The history import runs on the Pi, in a one-off container (answers open question 20)

Zach chose the suggested default on 2026-12-29, with two simplifications
found while building it:

- **A `history-import` service in `deploy/compose.yaml`**, in the `tools`
  profile like `migrate`, from the router image (which now carries the
  binary). It has no network (`network_mode: none`) and reaches Postgres
  over the shared socket volume, both as `router` (through the router's
  staging tables, as before) and as the owner (to decompress chunks and
  refresh the aggregates). `pg_hba.conf` already allows every role over the
  socket with its password, so it needs no new rule.
- **No `--allow-host` flag.** `history-import` refused any `PG_HOST` but
  loopback. It now also accepts a Unix socket directory (a path starting
  with `/`), which is this machine by definition. Anything else is still
  refused.
- **Passwords from files.** `PG_ROUTER_PASSWORD_FILE` and
  `PG_OWNER_PASSWORD_FILE` take precedence, as for `migrate`, so they come
  from Compose secrets, not the environment.
- **The archive is read-only**, from `$HUB_DATA_DIR/sigen-archive`, where it
  stays as a cold copy afterwards.
- **256MB of memory.** A dry run of a full archived day (46,000 records,
  990,000 rows) peaked at 93MB.
- `deploy/scripts/rehearse check` runs it over the golden tests' sunny
  fixture: it inserts rows, a second run inserts none, and the rows are in
  `readings`. Passed on 2026-12-29.

## 71. Review of the cutover runbook (2026-12-29)

Zach's review found four gaps, and answered three questions about them:

- **The history import could silently skip data.** The Mac's archive ended
  on 2026-12-21, and syncing only the cutover's month would have left the
  rest of December out. A missing day only prints a row with no records.
  And `--from 2026-08-14` is a UTC day, while the first file starts at
  21:25 UTC on 2026-08-13. So part E syncs by year (`DAYS="2026 2027"`,
  and `aws s3 sync` fetches only what's missing), starts at 2026-08-13, and
  runs a `--dry-run` on the Mac first. It also lists the measured counts of
  a full day (43,975 to 46,369 records) and the known short days, so a
  missing file stands out.
- **OTA was never exercised on the real hub**, though a failed counter check
  is fixed over OTA, and a wrong `FIRMWARE_BASE_URL` (compiled in) is only
  fixable over USB. Step C14 reinstalls the running version's own image
  through the router while Zach is still by the board. The firmware allows
  an update to the version that's running, into the other slot. The exact
  command was checked against `make deploy-rehearse`: the router logged it
  as `forwarded` and passed it to `cmd/sigen_inverter/ota` unchanged.
- **Nothing watched how the inverter takes 1Hz.** Step C11 shows the ESP32's
  latency, dead ticks, reconnects and recycles in 5-minute buckets beside
  the old logger's own tick latency (`decode.py --latency`). Zach chose to
  decide by hand, with no fixed threshold. That was the better call: the
  old logger's ticks ran at about 80 to 165 ms median and up to 345 ms p95
  on its last day, so the 200 ms rule suggested would have fired on normal
  behaviour.
- **The fallback to 0.5Hz no longer re-keys the board.** `scripts/provision
  --settings-only` (and `make firmware-provision PROVISION_ARGS="--settings-only
  ..."`) writes a record with only the settings given: no certificate, no CA
  and no 1Password. The record format always allowed it, and the firmware
  applies only the keys a record has.
- **Part D now protects what must keep working.** D1 proves the old
  checkout is what's deployed: AWS records no commit for it, so the proof
  is a clean `git status` and an empty `cdk diff` over every stack before
  `cloud.json` is touched (Zach's choice). D2 records the distribution's
  aliases, certificate and behaviours, the ACM certificate and its
  validation CNAME, the site's CNAME, and Cognito's Google provider and app
  client. D4 lists the stop conditions for the diff after the change. D5
  compares everything to D2's records, with a `jq` filter checked on sample
  configs. D4 can be undone by deploying the old `cloud.json` again until
  D6 deletes `SigenLive`.

## 72. The spare board's bench run (2026-12-31)

The on-device checks ran on the spare board (`docs/on-device-checks.md`).
Two results contradicted the design, and Zach chose what to do about both.

- **The signing key changes over USB only.** Decision 65 said an image
  signed with both keys would bring in the new one. It doesn't: with
  `CONFIG_SECURE_SIGNED_ON_UPDATE_NO_SECURE_BOOT`, ESP-IDF 5.5 checks only a
  new image's first signature block against the running image's first key
  (`secure_boot_signatures_app.c` sets `secure_boot_num_blocks` to 1). On
  the bench, after an image signed with the old and the new key, one with
  the new key alone was refused, and one with the old key alone installed.
  Zach chose to accept that, rather than turn on Secure Boot V2 (eFuses,
  irreversible) or check keys in the firmware. A key change, or a lost or
  leaked key, means a USB flash of an image signed with the new key, at
  `ota_0` with `otadata` erased. NVS and its certificate stay. From then on
  only the new key works over the air. The board is in the house, and a key
  change is rare.
- **A retained command is refused only after a reconnect.** MQTT 3.1.1 drops
  the retain flag when the broker passes a message to a client that's
  already subscribed. So a retained command published while the board is
  connected arrives as a normal one, and is acted on. The guard still does
  what it's for: a stray retained command isn't replayed on every
  reconnect. Only the router and `admin` may publish on
  `cmd/sigen_inverter/#`, and the router never retains. A command that gets
  through still faces the URL, SHA-256, version and signature checks. Zach
  chose to accept and document it, rather than take `cmd/` away from
  `admin`, or move the device to MQTT 5 (whose retain-as-published option
  would show the flag).
- **The unsigned-image check needs an erased slot.** ESP-IDF's start-up
  check (decision 65) reads the running image's keys from the signature
  block after it, without checking the signature. A block left over from
  the slot's earlier image, in the 4KB after a shorter unsigned image,
  passed it: the image started, and trusted the old image's key. With the
  slot erased first, it stopped before NVS was opened, as decision 65
  says. The README's rule stands (flash the signed `.bin`, never the ELF),
  and erasing `ota_0` is now part of the check.

## 73. The production board's flash (stage 4, 2027-01-01)

`docs/on-device-checks.md`, "The production board, before the cutover", and
`docs/cutover.md`, A12.

- **The bench network comes down before the production flash**, not at the
  end of part A. The production record holds the inverter's address, and the
  bench Mac's Internet Sharing NATs the bench port to the home LAN, so from
  A12 a cable put into the board by mistake would let it poll the real
  inverter beside the old logger. With Internet Sharing off and the cable
  out of the Mac, it can't.
- **Both app slots are erased as well as `nvs` and `otadata`.** Writing the
  image erases only the sectors it needs, and decision 72 found that bytes
  left after a shorter image (a signature block) can change what the board
  does. Erasing `ota_0` and `ota_1` leaves neither the bench image, signed
  with a bench key, nor anything the board shipped with. Zach left the
  choice to the agent, which took it: it costs a few seconds.
- **`--after watchdog-reset`** starts the app on the production board, where
  `--after hard-reset` and a console's reset came up in the ROM's download
  mode. The spare didn't do that. Why isn't known; the RESET button works
  either way.

## 74. The cutover (stage 5, 2027-01-01)

`docs/cutover.md`, part C. The gap was 35m 34s. What was decided on the way:

- **The board stays at 1Hz** (decision 71's open choice). Its first hour had
  no dead ticks, reconnects or rediscoveries, no inverter alarm, and
  latency like the old logger's at a third of the rate. Zach chose it; a
  day's and a week's history are the next looks (part E).
- **PoE waits for the switch's installer.** The board got no power from
  its switch port, the first time its PoE module was used. Rather than
  stretch the gap, Zach put it on a USB-C charger at an ordinary router
  port, and C10 to C14 passed like that. The follow-up is an open task in
  `docs/on-device-checks.md`, and its PoE box stays unticked.
- **The memory limits needed the kernel's memory controller**, which
  Raspberry Pi OS leaves off, so every `mem_limit` in `compose.yaml` was
  dropped without a failure. `cgroup_enable=memory` went into
  `cmdline.txt` before C13's reboot, and the containers were recreated
  after it (agreed with Zach). The runbook now does it at C5, where it
  costs the gap nothing, and `deploy/README.md` says why.
- **A hub reboot can lose a second.** One second, the last before the
  shutdown, reached the broker at C13 but not the database. Corrected
  2027-01-01: this said Compose stops the router before the broker and the
  router's MQTT session is clean. The session isn't clean: the broker logs
  the router's login with clean session off (`c0`), and the router logs
  `session_present=true` when it reconnects. The probable cause, not
  confirmed because that boot's logs went when C13's containers were
  recreated: on a host reboot Docker stops every container at once and
  ignores `depends_on`, so Postgres can be gone before the router's SIGTERM
  flush, and the router had already acked the reading (decision 24's ack
  once handled). A `docker compose stop` or `restart` keeps Compose's order and
  loses nothing. Closing it for reboots would mean stopping the stack in
  Compose's order before Docker's own shutdown; not done yet.
- **The deploy bundle went into 1Password before C12's deletion**, as one
  document, at Zach's request. The vault already holds the CA key that can
  issue everything in it again, so it adds little exposure.
- **The old stick holds about 10 minutes that never reached S3**: a
  stranded `.bin` from 2026-11-26 (209KB), the known short day, where the
  archive has nothing for several hours. A copy is beside the repo, for
  part E to decide on.

## 75. Home Assistant learns a sensor has stopped from `null`, not `last_reported` (2027-01-02)

The first night after the cutover, `sigen_inverter_no_fresh_data` fired at
dusk and ten times at dawn, while the database had every second. PV sat at
exactly 0 W, and the alert's premise was wrong: Home Assistant's MQTT
entities only write their state when it changes (unless `force_update` is
set), so `last_reported` stands still while a value is steady, not only once
it has stopped. The bench missed it because it replays a sunny morning.

- **`force_update` was tried first** (Zach's first choice) and dropped. With
  one state topic per device, it makes every message write every entity that
  reads the topic, even one whose key isn't in it. So the alert stopped
  firing falsely, but also stopped firing when `pv_power_w` went quiet while
  grid readings kept coming: the case it's for. Shown on the dev stack.
  `expire_after` has the same problem: any message on the topic resets it.
- **The router now sends a quiet sensor as `null`** (`router/src/ha.rs`),
  where it used to leave it out: after twice its throttle without a
  reading, at least 30s, as before. The Discovery templates render `null` as
  `None`, which Home Assistant shows as unknown, for numbers, booleans and
  enums alike, and a missing key still leaves the entity as it was. The
  `null` stays in the object until a value is published again.
- **Going stale doesn't publish on its own.** It's noticed at the next
  publish the device causes. The hub's sensors are pass-through and arrive
  every 15 minutes, so a timer would turn them unknown between reports, and
  their `numeric_state` alerts would fire again on each return. The
  inverter's 60s health report keeps arriving while Modbus is down, which
  is enough.
- **The alert is a state trigger**: `pv_power_w` unknown for 80s, about 2
  minutes after the last reading.
- **A second alert, `sigen_inverter_modbus_dead_ticks`**, fires when
  `modbus_dead_ticks` is above 0 in a health report (Zach asked for both).
  It catches a link that fails now and then without ever going quiet for 2
  minutes, and it fires first in a full outage. `docs/cutover.md` already
  counts any dead tick as worth acting on, and there were none in the first
  day.
- **Not covered:** an ESP32 that stays connected but publishes nothing at
  all causes no publish, so no `null`, and its availability stays online.
  Neither alert fires. And a state trigger needs a change, so an entity
  that's already unknown when Home Assistant starts doesn't fire until it
  has had a value.
- Checked on the dev stack with the Pi's `router.toml`: a steady 0 W for 4
  minutes raised nothing, where the old setup fired at 2 minutes. With PV
  stopped and grid readings still arriving, the entity was unknown within
  30s, the dead-ticks alert fired at about 40s and the freshness alert at
  about 1m 50s. `null`, a missing key and a returning value were checked
  on a number, an enum and a boolean entity.

## 76. Grafana waits for the NAS, and reads a replica on the Mac Studio (2027-01-02)

The design notes put Grafana on the Mac Studio, reading the Pi's Postgres
over the LAN as `analyst` in V1, with replicas restored from backups later.
The repo had drifted to "the Mac", meaning the laptop that ran the cutover,
and A5 gave `pg_hba.conf`'s one outside address to it. Nothing ran Grafana
against the hub yet. Zach chose to build only the long-term version, once
the NAS is on the LAN:

- **Backups to the NAS**, as the hub note says: `pgBackRest`, with
  incremental backups and continuous WAL archiving, so any point in time
  can be restored. Home Assistant's `/config` goes there too.
- **A replica on the Mac Studio, restored on demand**: the latest backup
  plus the archived WAL, into a Postgres with the hub's versions
  (TimescaleDB 2.32.3 on PG16 today), when there's something to look at.
  It's as fresh as its last restore, which Zach preferred to a standby that
  replays WAL all the time. Each restore also proves the backups restore.
- **Grafana on the Mac Studio reads the replica**, never the Pi, with the
  provisioned dashboard (decision 44). Heavy queries then never load the
  hub, and nothing but backups leaves it.
- **`analyst`'s LAN access closes once the replica works**: `pg_hba.conf`'s
  `hostssl` rule, `PG_HBA_ANALYST_ADDRESS` and the published `PG_PORT`.
  Until then it stays, for `counter-check` and `psql` from the laptop. On
  the Pi itself, `analyst` works over the container's loopback, which is how
  part D's D0 reads it.
- **Stage 6 no longer waits for Grafana.** Its gate is D0: a day of data
  checked with SQL on the Pi.
- The details that depend on the NAS are open question 21.

This is stage 8 of `docs/hardware-stages.md`.
