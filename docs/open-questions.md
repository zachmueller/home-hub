# Open questions

Places where the design notes contradict each other or leave a gap. Each entry
names the work package it blocks and a suggested default. Remove an entry once
it's answered, and record the answer in `decisions.md`.

The first seven were answered on 2026-12-21 (decision 18), the eighth on
2026-12-21 too (decision 37), the ninth on 2026-12-21 as well (decision 45),
the tenth on 2026-12-22 (decision 56), and the eleventh to nineteenth, from
the credential and TLS work in `security.md`, on 2026-12-22 (decisions 57
and 58), and the twentieth on 2026-12-29 (decision 70).

## 21. The NAS backups' details (blocks stage 8)

Decision 76 fixes the shape: `pgBackRest` to the NAS with WAL archiving, and
a replica restored on demand on the Mac Studio for Grafana. These wait until
the NAS is chosen:

- **How `pgBackRest` reaches the NAS**: an NFS mount on the Pi (`posix`), SFTP,
  or the NAS's S3-compatible service. Suggested: whichever the NAS does
  natively, preferring SFTP or S3, which need no mount on the Pi.
- **Where `pgBackRest` runs**: in the `timescaledb` container (its
  `archive_command` has to reach it) or a sidecar sharing its data volume.
  Suggested: in the container, built into a small image on top of the
  TimescaleDB one.
- **Encryption and its key**: suggested `repo1-cipher-type=aes-256-cbc`, with
  the passphrase in 1Password, because the NAS holds every reading.
- **Schedule and retention**: suggested a weekly full and a daily
  incremental, keeping four fulls. Raw data is kept forever, so retention
  only limits how far back a restore can start, not what it holds.
- **How the Mac Studio reads the repository** for a restore: the same
  access as the Pi, with a read-only login if the NAS offers one.
- **Whether a failed backup or archive alerts in Home Assistant**, the way
  the router's other health metrics do. Suggested: yes.
