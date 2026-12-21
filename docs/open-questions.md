# Open questions

Places where the design notes contradict each other or leave a gap. Each entry
names the work package it blocks and a suggested default. Remove an entry once
it's answered, and record the answer in `decisions.md`.

The first seven were answered on 2026-12-21 (decision 18), the eighth on
2026-12-21 too (decision 37), and the ninth on 2026-12-21 as well
(decision 45).

## 10. What if a new image never proves itself? (WP7, OTA and safety)

The ESP32 note says a new image boots "pending verify", marks itself valid
after Modbus reads succeed, MQTT connects and about 5 minutes of telemetry has
gone out, and "otherwise the bootloader reverts to the previous slot on the
next reset". But ESP-IDF only reverts on a reset. An image that keeps running
without ever getting healthy is never reverted: for example one built with the
wrong broker address or password, or one whose MQTT client is broken. That
image can't receive another OTA command either, because commands arrive over
MQTT. Getting it back would need a power cycle, which means going to the
board.

- **A (suggested default, and what the firmware does now): a deadline.** If
  the image isn't valid 30 minutes after it boots, it marks itself invalid and
  reboots into the previous image (`esp_ota_mark_app_invalid_rollback_and_reboot`).
  - The cost is a spurious rollback if the hub is down for more than 30
    minutes straight after an update. The previous image then runs, and the
    update can be sent again. A rollback also loses what the ring buffer held,
    which is up to 30 minutes of data the hub never received.
  - The 30 minutes is `sigen_core::validate::Rule::give_up_after_ms`. A
    streak of healthy minutes that's already running at the deadline is
    allowed to finish.
- **B: no deadline**, as the note reads. A broken image stays until someone
  power-cycles the board. The watchdog still rolls back an image that hangs,
  and a panic still rolls back one that crashes.
- **C: a longer deadline**, such as 2 hours. Spurious rollbacks are rarer, but
  a broken image loses more data before it reverts.

Either way the image is valid only after 5 minutes healthy without a break
(decision 49).
