# Open questions

Places where the design notes contradict each other or leave a gap. Each entry
names the work package it blocks and a suggested default. Remove an entry once
it's answered, and record the answer in `decisions.md`.

The first seven were answered on 2026-12-21 (decision 18), the eighth on
2026-12-21 too (decision 37), the ninth on 2026-12-21 as well (decision 45),
the tenth on 2026-12-22 (decision 56), and the eleventh to nineteenth, from
the credential and TLS work in `security.md`, on 2026-12-22 (decisions 57
and 58).

## 20. How the history import reaches the hub's database

**Blocks:** the history import after the cutover (`docs/cutover.md`, part
E). No work package: the build plan stops at the cutover.

The ESP32 note's cutover plan imports the old archive into TimescaleDB once
V1 works. `history-import` (decision 43) writes as `router` through the
router's staging tables, and refuses a `PG_HOST` that isn't the machine it
runs on, because WP6 only imported into the dev database. On the Pi, `router`
can only connect from the Compose network, and the owner only over the Unix
socket, so it can't run from the Mac as it is.

**Suggested default:** run it on the Pi, in a one-off container on the
Compose network (like `migrate`), with the archive copied to the SSD and the
owner reached through the shared socket volume. It needs `history-import` in
the router image and a `--allow-host` (or similar) for the Compose name.
About 14GB before compression and 729MB after, so it fits the SSD easily.
