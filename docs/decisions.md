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
