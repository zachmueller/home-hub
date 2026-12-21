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
