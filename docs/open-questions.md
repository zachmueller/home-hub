# Open questions

Places where the design notes contradict each other or leave a gap. Each entry
names the work package it blocks and a suggested default. Remove an entry once
it's answered, and record the answer in `decisions.md`.

The first seven were answered on 2026-12-21: see decision 18.

## 8. What is the "rediscovered event"? (WP5, touches the payload contract)

The ESP32 note says that when rediscovery adopts a new address, the firmware
should "publish `modbus_host` (in `states`) and a `rediscovered` event so
it's visible". The spec has no events: a payload carries `readings`
(numbers) and `states` (text), and nothing else.

**Suggested default, built that way in WP5 so it's easy to change:** the
event is a reading, `modbus_rediscoveries`, the number of addresses adopted
in each 60s health interval (so 1 in the minute it happens, 0 otherwise),
published with the other health readings. `modbus_host` goes in `states`
at boot, after each reconnect and when it changes. The adoption is also
logged.

Why a count: it's numeric, so the router can route it to Home Assistant
and an automation can alert on it, while text values aren't routed (decision
19). It's stored with the other health readings and needs no change to the
spec. `deploy/router.toml` doesn't route it yet.

**Other options:** a text value such as `modbus_event = "rediscovered"`
(stored, but not routable to HA without a router change), or a new optional
top-level `events` list in the payload (a spec change, additive, but it
needs the router and the store to handle it).
