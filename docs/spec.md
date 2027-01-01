# MQTT topic and payload spec

The contract every device and the router follow. The `telemetry-spec` crate
implements it.

> **Which copy is the source of truth?** This file is a copy of the design
> note the spec is maintained in, taken on 2026-12-21. The design note is the
> source of truth: change it there first, then copy it here. Names in italics
> are other design notes, which aren't in this repo.

The rules every device follows when publishing to Mosquitto on the *Home project - Raspberry Pi home hub*. Part of *Home project - Home telemetry architecture*.

> **Status**
> v1, live since the cutover on 2027-01-01. The first device, `sigen_inverter`, publishes to the hub at 1Hz. No `TODO`s are left open.

> **All device firmware is custom Rust**
> Every ESP32 device runs firmware written from scratch in *Rust*, using the shared `telemetry-spec` crate. No ESPHome anywhere.

## Topic layout

| Prefix | Who publishes | Who subscribes | Retained | Purpose |
|---|---|---|---|---|
| `telemetry/<device_id>/state` | Devices | Router | No | Batched readings, sent at the device's own rate |
| `telemetry/<device_id>/availability` | Devices (Last Will) | Router | Yes | `online` / `offline` |
| `ha/<device_id>/state` | Router | Home Assistant | Yes | Allowlisted, throttled subset |
| `ha/<device_id>/availability` | Router | Home Assistant | Yes | `online` / `offline`, passed through from the device's availability topic |
| `homeassistant/<component>/<device_id>/<object_id>/config` | Router | Home Assistant | Yes | MQTT Discovery config |
| `ha/<device_id>/set` | Home Assistant | Router | Never | Commands for **guarded** devices. The router validates, logs and forwards them |
| `cmd/<device_id>/…` | Router (guarded devices) or Home Assistant (direct devices) | The device, plus the router for logging | Never | Commands the device acts on |

- The router subscribes to `telemetry/#`, `ha/+/set` and `cmd/#`.
- Devices publish only under `telemetry/<own id>/` and subscribe only to `cmd/<own id>/`. They never publish under `ha/` or `homeassistant/`. Keeping HA concerns in the router follows the "devices publish once" principle. The broker ACLs enforce this (see *Home project - Raspberry Pi home hub* (Mosquitto authentication and access)).
- The router publishes all Discovery configs, because it already holds the HA allowlist. When an entity leaves the allowlist, the router clears its config by publishing an empty retained payload.
- Whether a device is guarded or direct is decided in *Q. How should Home Assistant commands reach devices*.
- Devices drop any command that arrives with the retain flag set, so a stray retained command can't replay on reconnect.
    - **Only after a reconnect** (found on the bench, 2026-12-31, repo decision 72). MQTT 3.1.1 clears the retain flag when the broker passes a message to a client that's already subscribed. So a retained command published while the device is connected arrives as an ordinary one, and is acted on. The guard still stops the replay it's for. Accepted as is, rather than moving devices to MQTT 5: only the router and `admin` may write a guarded device's `cmd/` topic, the router never retains, and an OTA command still faces its own checks.
- The router publishes its own health as device `hub`, on `telemetry/hub/state` and `telemetry/hub/availability` (with a Last Will), like any other device.

## Payload format

One batched JSON message per sampling cycle, so a device doesn't send one message per sensor. Example:

```json
{
  "v": 1,
  "ts": "2026-12-19T01:40:00.000Z",
  "readings": {
    "pv_power_w": 3412.0,
    "battery_soc_pct": 78.5,
    "grid_power_w": -220.0,
    "grid_sensor_connected": 1,
    "run_state": 1
  },
  "states": {
    "inverter_firmware": "V100R001C22SPC116"
  }
}
```

- `v` is the spec version, so the router can handle old devices during upgrades.
- `ts` is the sample time (see Timestamps below).
- `readings` maps flat `sensor_id`s to numbers. Each one becomes a `(time, series_id, value)` row in *Home project - TimescaleDB telemetry store*.
- **Booleans and enums go in `readings` as numbers.** Booleans are `0`/`1`. Enums use the device's integer codes, and their labels are stored once in the store's `series` table (`value_labels`), not in each payload.
- **`states`** (optional) maps `sensor_id`s to strings, for values that really are text (firmware version, error messages). Send them when they change, plus once after connecting, not every cycle. They're stored in the `sensor_text` table.
- A `sensor_id` stays in the same map for good. The router logs and drops a value that turns up in the wrong one.
- Adding `states` is an additive change, so it doesn't need a version bump (see *Versioning*).
- **JSON for V1.** It's easy to debug with `mosquitto_sub`, and the bandwidth is trivial on the LAN. A compact binary format (CBOR or MessagePack) could come later as a new `v`, since every device uses the same `telemetry-spec` crate.

## Delivery

- **Telemetry is published at QoS 1**, not retained (see the topic table). The router keeps a persistent session, so Mosquitto queues readings while the router restarts. Duplicates from redelivery are dropped by the store's unique index (see *Home project - Telemetry ingestion and routing service* (MQTT session)).
- Messages the router rejects (malformed, unknown `v`, or a value in the wrong map) are kept for 30 days in `rejected_messages` for debugging (see *Home project - Telemetry ingestion and routing service* (Rejected messages)).

## Naming

- `device_id`: lowercase snake_case, unique and stable, for example `sigen_inverter`, `hp_living_room`.
- `sensor_id`: lowercase snake_case with a unit suffix (`_w`, `_v`, `_pct`, `_c`, `_wh`). Booleans and enums have no unit suffix (for example `grid_sensor_connected`, `run_state`).
- Don't rename an ID on the device once it's live. If a rename is ever needed, update the store's `series` table at the same time (`UPDATE series SET sensor_id = …`) so history stays linked to the new name. See *Home project - TimescaleDB telemetry store* (Series lookup table).

## Timestamps

- **Decision: `ts` is device time from SNTP, and devices don't publish until their clock has synced.** A device with no battery-backed clock (ESP32, Pi) can boot minutes or hours in the past. The data would then look correct while being wrong, so the rule is "don't start", not "start and fix later" (see the old logger's `docs/MIGRATION.md` §1).
- `ts` is when the reading was taken, not when it was sent. This keeps it correct for readings buffered on the device and replayed later.
- No router-time fallback. Router time can't tell a live message from a replayed one, so it would stamp a whole backlog with the arrival time.
- ISO 8601 UTC with milliseconds, as in the example payload.
- **The router flags a `ts` in the future** as a clock fault: more than 5 minutes ahead of arrival by default (`future_ts_threshold` in its config). The message is logged, counted in `messages_future_ts` and still stored. A `ts` in the past is normal during replay.

## Availability

- Devices set an MQTT Last Will of `offline` on `telemetry/<device_id>/availability` and publish `online` (retained) after connecting.
- The router passes availability through to HA so entities show as unavailable when a device drops off. It republishes each device's value to `ha/<device_id>/availability` (retained), and every Discovery config names that topic as its `availability_topic`. HA can't read `telemetry/…` itself.
- This is one small message per device, sent when it connects or drops. It's separate from sensor data, which still reaches HA only through the allowlist and the throttle.

## Sample rates

- Each device publishes at its own natural rate (for example the inverter at 1Hz, a garden sensor every 30s). The narrow table and the router don't care about rate.
- **Devices may downsample their own telemetry** before publishing. For example, a value read at 1Hz can be published as a 10s mean, or a state field only when it changes plus a heartbeat. This decides what gets **stored**, so each device's note should record which fields are downsampled and how.
- **Throttling for HA is separate, and always happens in the router.** Devices never shape their output for HA.

## Versioning

- Additive changes (new sensors) don't need a version bump.
- Breaking changes (renamed fields, a different structure) increase `v`. The router supports the current and previous version during migrations.

## Shared crate: `telemetry-spec`

**Decision:** keep one Cargo workspace containing the router and a shared `telemetry-spec` crate, in the `home-hub` repo. The Rust ESP32 firmware lives in the same repo but is excluded from the workspace, because of its separate toolchain (see *Home project - Telemetry ingestion and routing service* (Repo)). Every device uses the crate, but this document stays the official contract: the crate implements it, and anything else that reads or writes these topics (the history import, test tools, manual `mosquitto_pub`) follows it.

- Contents: topic builder functions, payload structs (`serde`), `device_id`/`sensor_id` newtypes, and the version constant.
- **Decision: `std` for V1.** All V1 firmware uses `esp-idf-svc`, which supports std on the ESP32, so the crate can use `String`, `serde_json` and ordinary maps on both sides. That's simpler to write and test than `heapless` types with fixed sizes.
- **Keep a later `no_std` port cheap:** keep the crate small, with no async, no I/O, and only dependencies that have `no_std` support (`serde`). Only make it `no_std` (with `alloc`) if a device moves to bare-metal `esp-hal`.
