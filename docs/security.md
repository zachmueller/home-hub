# Credentials and transport security

How the hub handles passwords, keys and certificates, written before any
hardware arrives. Nothing has been flashed to a board yet, so the bootloader,
the partition table and every eFuse are still unset. They become fixed at the
first USB flash, and the [last section](#fixed-at-the-first-flash) lists what
has to be decided before then.

The open questions this raises are 11 to 19 in `open-questions.md`. Until
they're answered, the design below shows each suggested default, marked
**(Q<n>)**. Answers so far: decision 57 (11, 12, 13 and 17 as suggested,
plus signed OTA images and client certificates for devices, which raised
18 and 19).

## Threat model

- **A flat home LAN.** The hub, the ESP32, the inverter and personal devices
  share one network (hub note, *Network exposure*). The people on it are
  trusted, but the devices aren't all trustworthy: a phone, a TV or a guest's
  laptop can be compromised and then read or forge anything unencrypted on
  the LAN. That's the case TLS on the broker covers.
- **Physical access to the board.** The ESP32 sits by the inverter. Anyone
  who can reach it with a USB cable can read its whole flash with one
  `espflash` command, and flash their own code. Burglars, tradespeople and
  visitors count here. Physical access to the Pi is out of scope: whoever
  holds the Pi has the broker, the database and Home Assistant anyway.
- **A public repo.** Anything committed is published forever. No secret,
  address, hostname, certificate for a real host or identity string goes in
  git, `target/`, the Docker build context or an image that leaves the house.
- **Not covered:** a compromised Pi (it holds everything), the internet (V1
  has no remote access), and the inverter's own Modbus TCP port. **Modbus has
  no authentication**, so any LAN host can already read the inverter and
  write its registers directly. This work doesn't change that. It's the
  softest target on the LAN, and only network separation (a VLAN, or a
  firewall on the inverter's port) would fix it.

## Credential audit

Every credential, where it lives, how it travels, and where it could leak.
"Today" is the state at commit `868879a`.

| Credential | Source | Lives in | Travels | Leaks today |
|---|---|---|---|---|
| MQTT `sigen_inverter` | `op://…/mqtt-sigen_inverter/password` | `op run` env at firmware build; **compiled into the image** (decision 51); rustc's dep-info under `firmware/sigen-esp32/target/` (`# env-dep:SIGEN_MQTT_PASSWORD=<value>`); `out/<version>.bin`; the Pi's firmware folder; the board's flash | ESP32 → broker over the LAN, **in clear**, on every connect | **Anyone on the LAN can download the image over plain HTTP and read it** (`strings`). Anyone sniffing the LAN sees it. A USB cable reads it off the board |
| MQTT `router` | `mqtt-router` | Pi `.env` (0600 from `make-env`); router container env; hashed in `password_file` | Router → broker over the Compose bridge, in clear (never on the LAN wire) | `docker inspect home-hub-router-1` shows it |
| MQTT `homeassistant` | `mqtt-homeassistant` | Typed into HA's UI; HA keeps it in plain JSON in `$HUB_DATA_DIR/homeassistant/.storage/core.config_entries`; hashed in `password_file` | HA (host network) → the Pi's own LAN address, in clear. It stays in the Pi's kernel and never reaches the wire | HA's `.storage` files are readable by root on the Pi |
| MQTT `admin` | `mqtt-admin` | Hashed in `password_file`; typed by hand | Mac → broker over the LAN, **in clear** | Shell history and `ps` if passed with `-P` |
| `password_file` | `make-password-file` | The Mac (temp, 0600, deleted); the copy handed to the Pi; `$HUB_DATA_DIR/mosquitto/password_file` (0600, mosquitto) | `scp` to the Pi | Hashes only (PBKDF2-SHA512). The copy next to `compose.yaml` stays after `prepare-data-dir` unless deleted |
| Postgres owner | `pg-postgres` | Pi `.env`; **`timescaledb` and `migrate` container env** | Unix socket only (no network rule, decision 28) | `docker inspect home-hub-timescaledb-1`. The image only needs it on its first start, but it stays in the env |
| Postgres `router` | `pg-router` | Pi `.env`; `migrate` and `router` env; a SCRAM verifier in Postgres | SCRAM over the Compose bridge (the password itself never crosses) | `docker inspect` |
| Postgres `analyst` | `pg-analyst` | Pi `.env`; `migrate` env; Grafana's data source on the Mac | SCRAM over the LAN. Query results travel **in clear** | `docker inspect` of `migrate` while it runs |
| Grafana admin | Dev `.env` only | Dev container env | Loopback | Dev only. The real Grafana runs on the Mac, outside this repo |
| HA owner login and tokens | Made in HA's UI | HA's `.storage`; dev: `../data/dev-ha/auth.json` (0600) | Loopback or LAN (HA's UI is plain HTTP on every interface, decision 28) | HA's UI login crosses the LAN in clear. Out of scope here (HA's own HTTP) |
| AWS `solar` SSO profile | The Mac's `~/.aws` | The Mac | — | Read-only S3. The old Pi's `live-cert/` is deleted at the cutover (hub note) |
| Dev and rehearsal passwords | `make .env`, `scripts/dev-op` | `.env`, `deploy/.env.dev`, `deploy/.dev-secrets` (all 0600, ignored) | Loopback | Throwaway. The dev broker hashes them with `mosquitto_passwd -b` and its healthcheck uses `-P`, so they're on a command line inside a dev container |

### Other places checked

- **Logs.** The router's `Settings` has no `Debug`, and nothing logs it.
  Mosquitto logs usernames and client addresses, not passwords. The firmware
  never logs its config (decision 51). `build.rs` names missing variables,
  never values. `op run` masks secrets in its output. `sigen-sim`'s
  `MqttConfig` derives `Debug` with the password in it. Nothing prints it
  today, but one `{:?}` would.
- **The Docker build context.** `.dockerignore`'s patterns only match at the
  root of the context, so `deploy/.env`, `deploy/.env.dev`,
  `deploy/.dev-secrets` and any key under `deploy/` would be copied into the
  router's build stage. They don't reach the final image (only two binaries
  are copied out), but they sit in Docker's build cache.
- **`target/`.** rustc writes every `option_env!` value into the crate's
  dep-info file. Today that includes the device password. After this work the
  firmware's dep-info holds addresses only, and `target/` stays ignored.
- **File permissions on the Pi.** `make-env` and `make-password-file` write
  0600. `scp` keeps the mode of a new file, so `.env` arrives 0600, but
  copying over an existing file keeps that file's mode. The runbook should
  `chmod 600 .env` and delete the `password_file` copy once
  `prepare-data-dir` has installed it.
- **Core dumps.** A panic writes the crashed tasks' stacks to the `coredump`
  partition in plain text (`CONFIG_ESP_COREDUMP_CAPTURE_DRAM` is off, so not
  the heap). The password lives on the heap (`esp-mqtt` copies its config),
  so a dump would only hold it if it happened to be on a stack at the time.
  Accepted: it needs physical access as well as a crash, and the dumps are
  worth having.

### Fixes that aren't trade-offs

These follow from the audit and change nothing in the design notes:

- `.dockerignore` matches at every depth (`**/.env`, `**/.dev-secrets`,
  `**/password_file`, `**/*.pem`, `**/*.key`, and the new certificate
  folders).
- `sigen-sim`'s `MqttConfig` prints `password: "<redacted>"` in its `Debug`.
- **Secrets reach containers as files, not environment variables.** Compose
  `secrets:` mount each one at `/run/secrets/<name>` (0400). The router and
  `migrate` take `*_FILE` variables as well as the plain ones, and the
  TimescaleDB image already reads `POSTGRES_PASSWORD_FILE`. `docker inspect`
  then shows paths, not passwords. This is hygiene more than a barrier: anyone
  who can run `docker inspect` can also `docker exec` and read the file. But
  it keeps passwords out of `inspect` output that gets pasted into notes, and
  out of every child process's environment.
- The deploy README and the runbook say to `chmod 600 .env`, delete the
  handed-over `password_file`, and use `mosquitto_sub`'s options file
  instead of `-P` for the `admin` login.

## Design

### 1. A private CA, and the broker's certificate

- **One private CA for the hub**, ECDSA P-256 with SHA-256. Its certificate
  is the only trust anchor every client gets: the router, Home Assistant,
  `sigen-sim`, the ESP32, the tests, `mosquitto_sub` on the Mac, and Postgres
  clients if Q17 adds Postgres TLS.
- **Clients trust the CA, not the server certificate.** So the server
  certificate can be reissued (on expiry, or when the hub's address changes)
  without touching any device.
- **The server certificate's SAN** covers every way clients connect:
  - `IP:<HUB_BIND_IP>`: the ESP32, Home Assistant (host network, so it
    connects to the Pi's LAN address) and `admin` from the Mac
  - `DNS:mosquitto`: the router, over the Compose network
  - `IP:127.0.0.1`: Mosquitto's own health check and `docker exec`
- **`deploy/scripts/make-certs`** (`ca`, `server`, `show`) makes them with
  `openssl`, run by Zach on the Mac:
  - `make-certs ca <dir>` writes `ca.pem` and `ca.key` (0600), and prints the
    `op document create` command that stores the key in the vault as
    `tls-ca`. Then the local key can be deleted.
  - `make-certs server <dir> --ip <HUB_BIND_IP>` reads the CA key with `op
    read` (stubbed in tests, like the other scripts) into a 0600 temp file,
    deleted afterwards. It writes `server.pem` and `server.key`.
  - `make-certs show <file>` prints the subject, the SANs and the expiry.
  - The CA key never goes to the Pi. The server key is made on the Mac and
    handed over with the `password_file`. `prepare-data-dir` installs both
    (0600, owned by Mosquitto) and the CA certificate (0644).
- **Lifetimes (Q12, suggested):** the CA for 20 years and the server
  certificate for 5. A Home Assistant alert fires 60 days before the server
  certificate expires: a `command_line` sensor reads its expiry from the data
  folder, which HA already mounts read-only, like the disk sensor. Rotating
  the server certificate is `make-certs server`, `prepare-data-dir`, then
  restart Mosquitto. Rotating the CA means an OTA image that trusts both CAs
  first (a PEM bundle can hold two), then the new server certificate, then
  an image that trusts only the new CA. HA's CA is uploaded again in its UI.
- **Throwaway certificates for dev and the tests**, made by the same script
  into ignored folders: `make dev-certs` for the dev stack
  (`dev/certs/`), and a fresh CA per run for `make test-acl`, `make
  test-integration` and `make deploy-rehearse`, in their scratch folders. No
  certificate or key is committed. `.gitignore` gains `*.key`, `*.crt`,
  `*.srl` and `certs/`.

### 2. TLS on Mosquitto

- **A TLS listener on 8883**, the standard port. `cafile`, `certfile`,
  `keyfile`, and `tls_version tlsv1.2` as the minimum. No client
  certificates (`require_certificate false`): passwords still log in, now
  inside TLS. Q17 covers mTLS.
- **1883 closes (Q11, suggested).** Mosquitto has only the TLS listener, on
  the LAN address and the Compose network. Every client uses TLS, including
  the router and Home Assistant. Neither of their links reaches the LAN
  wire, so TLS there is defence in depth. The point is one path that's
  tested, and no plain listener left for a misconfigured client to fall back
  to.
- **The router:** `rumqttc` with `use-rustls-no-provider`, plus `rustls` with
  the `ring` provider, installed at start-up. `ring` rather than `aws-lc-rs`
  avoids a C build of `aws-lc-sys` in the arm64 image. The CA comes from
  `MQTT_CA_FILE` (PEM). `rumqttc` verifies the name it connects to,
  `mosquitto`, against the SAN. `MQTT_CA_FILE` is required: there's no
  plain-text fallback.
- **`sigen-sim`, the ACL tests and the router's integration tests** use the
  same client setup against a TLS broker with a throwaway CA. The ACL tests
  also check that a client with the wrong CA, or connecting to a name that
  isn't in the SAN, is refused.
- **Home Assistant:** its MQTT login is UI-only (decision 27), and so is its
  TLS: in the MQTT options, broker port 8883, "Broker certificate
  validation: Custom", and upload `ca.pem`. `dev/ha-setup.sh` does the same
  through the config-flow API. That will be checked against a running HA, as
  in WP4 and WP6, because the flow's field names change between releases.
- **The deploy rehearsal** makes a throwaway CA, runs the stack on 8883, and
  checks that a plain connection to 8883 fails, that 1883 isn't listening,
  and that a verified TLS login works.

### 3. The ESP32's password: out of the image, into encrypted NVS

- **The password moves into NVS**, key `mqtt_password` in the `sigen`
  namespace. The image keeps only non-secret build config: the broker's
  address, the firmware folder, the Modbus default, the SNTP server and the
  CA certificate. An image on the LAN then gives away nothing that logs in.
- **A board with no password in NVS** boots, logs that it isn't provisioned,
  and doesn't connect to MQTT. It polls and buffers exactly as it does while
  the broker is down, until a password arrives.
- **NVS encryption (Q15, suggested): HMAC-based, with a key the device
  generates.** `CONFIG_NVS_ENCRYPTION` with
  `CONFIG_NVS_SEC_KEY_PROTECT_USING_HMAC` and
  `CONFIG_NVS_SEC_HMAC_EFUSE_KEY_ID=5`. No `nvs_keys` partition, so no
  partition-table change.
  - **What is burned, and when:** on the first boot of the first image built
    with this, `nvs_flash_init()` finds eFuse key block 5 empty, fills it with
    256 random bits, sets its purpose to `HMAC_UP`, and read- and
    write-protects it (`nvs_sec_provider.c`, `generate_keys_hmac`). It
    happens on the spare dev board too, the first time it runs this firmware.
    Nobody, Zach included, ever knows the key.
  - **What it protects:** a raw flash read (`espflash read-flash`) gets
    ciphertext for NVS. It doesn't stop someone who flashes their own code to
    the board, because any code on the chip can use the HMAC key. Only secure
    boot stops that (Q14).
  - **What it rules out:** key block 5 for anything else, reading NVS from the
    Mac for debugging, and NVS images made on the Mac (the README's current
    way of setting `modbus_host` and `sample_period`), since the Mac can't
    encrypt for a key it doesn't know. Settings move to the provisioning
    mailbox below. It doesn't rule out plaintext USB re-flashing, flash
    encryption or secure boot later: five key blocks stay free.
- **Provisioning (Q16, suggested): a mailbox in the first 4KB of `spare`.**
  `make firmware-provision` reads the password with `op read`, writes a small
  record (magic, version, length, `key=value` lines, CRC-32) to a 0600 temp
  file, writes it at `spare`'s offset with `espflash write-bin`, and deletes
  the temp file. On boot, the firmware checks the sector, copies each key
  into encrypted NVS, reads them back, erases the sector, and logs which keys
  it set, never their values. The same record carries `modbus_host` and
  `sample_period`, replacing the NVS-image method. The plaintext sits in
  flash only until the next boot. `spare` keeps its partition-table entry,
  and the firmware never uses its first sector for anything else.
- **Rotating the device password:** change the 1Password item, run `make
  firmware-provision` with the board on USB and reset it, then rebuild the
  `password_file` and restart Mosquitto. This is the hub note's "reflash
  that device", minus the reflash. Rotation over the network would need a
  command that carries a secret, and commands are logged in the database
  (`commands`), so V1 doesn't have one.

### 4. The firmware's MQTT over TLS

- **`mqtts://<host>:8883`**, with the CA certificate compiled in from
  `SIGEN_MQTT_CA_FILE` (a path in the firmware's `.env`; `build.rs` copies
  the PEM into `OUT_DIR` with its terminating NUL). Without it the build
  warns and embeds a placeholder that can't verify anything, like the other
  placeholders.
- **The broker is verified by IP.** esp-tls passes the URL's host to
  `mbedtls_ssl_set_hostname`, and mbedTLS 3.6.6 (ESP-IDF v5.5.5) matches an
  IP address against the certificate's `iPAddress` SANs. So `SIGEN_MQTT_HOST`
  stays the hub's reserved IP, and that IP must be in the server
  certificate. A bench check confirms it against a certificate without the
  IP.
- **Certificate dates (Q13, suggested): not checked.**
  `CONFIG_MBEDTLS_HAVE_TIME_DATE` stays off, ESP-IDF's default. mbedTLS then
  ignores "valid from" and "valid to", and checks the signature chain and the
  SAN. MQTT keeps connecting at boot, before SNTP has synced, so decision 36
  is unchanged: `online` still goes out before the gate opens. The reason is
  recovery. If the device checked dates, an expired server certificate, or a
  clock that never syncs because the internet is down (the SNTP server is
  `pool.ntp.org`), would keep it off the broker, and so out of reach of an
  OTA fix. It would need USB. What's given up: a leaked server key stays
  usable against the device after its certificate expires. The answer to
  that is a new CA, sent by OTA. The router and Home Assistant do check
  dates, which is what the expiry alert is for.
- **mbedTLS memory.** TLS 1.2, `ECDHE-ECDSA` with P-256. ESP-IDF's
  asymmetric buffers stay (16KB in, 4KB out), allocated from internal RAM
  (the default). The peak during a handshake is about 40–50KB against roughly
  300KB of free internal heap. PSRAM stays the ring buffer's. If a bench
  measurement shows internal RAM is tight, `CONFIG_MBEDTLS_EXTERNAL_MEM_ALLOC`
  moves it to PSRAM in an OTA update. `free_heap_bytes` already shows it.
- **`Mqtt::publish` keeps decisions 36, 41 and 52.** It fails at once while
  disconnected and succeeds only at the `PUBACK`. Nothing about that depends
  on the transport.
- **The watchdog arithmetic (decision 53) with TLS.** `esp-mqtt` holds its
  API lock for its whole connect pass: TCP connect, TLS handshake, `CONNECT`
  and `CONNACK` (`mqtt_client.c`, `esp_mqtt_task`, `MQTT_STATE_INIT`). The
  wrapper's connected flag is false for that whole pass, and every main-loop
  call that takes the lock (publish, subscribe, `say_offline`) checks the
  flag first. So **the handshake never blocks the main loop.** What TLS does
  add: in a connected pass, a receive that finds part of a TLS record blocks
  until the rest arrives, up to the network timeout, where plain TCP returned
  at once. That's one more network timeout (2s) in each wait for the lock,
  so `worst_publish` goes from 10s to 12s. The slowest pass goes from about
  275s to about 283s, still under the 300s watchdog. `slowest_pass()` changes
  to match, and the start-up check that logs an error if it ever passes the
  timeout stays.

### 5. Evaluated: the options in Q14 and Q17

| Item | Protects against | Costs | Reversible | Suggested |
|---|---|---|---|---|
| **TLS for Postgres's LAN listener** (`analyst` from the Mac) | Reading query results on the LAN (power use shows when the house is occupied); hijacking a session after SCRAM | A server certificate from the same CA (same SANs), `ssl=on`, `hostssl` for `analyst`; Grafana on the Mac uses `sslmode=verify-full` with `ca.pem`. The router stays plain on the Compose network | Yes | **Yes** (Q17) |
| **Signed OTA images** (`CONFIG_SECURE_SIGNED_APPS_NO_SECURE_BOOT`, RSA-3072, on update only) | A compromised Pi pushing its own firmware, which could write to the inverter. Today anyone who can put a file on the firmware server and send an OTA command can do it | A signing key in 1Password; `espsecure.py sign_data` (esptool, via pip) after `make firmware-image`; a bench check that `espflash save-image` output signs and verifies. **No eFuses, no bootloader change:** on the S3 the check runs in the app, against the running image's own signature block | Yes, by OTA. It can also start later: an image that doesn't check installs the first one that does | **Later**, after the bench (Q17) |
| **HTTPS on the firmware server** | Reading the image on the LAN. Once the password is in NVS, the image holds nothing secret (addresses and a public CA certificate) | nginx TLS, `esp_https_ota`, and `check_ota_url`, the router's `FIRMWARE_BASE_URL` and the firmware all move to `https://` together | Yes | **No.** Integrity already comes from the SHA-256, which now arrives over TLS (Q17) |
| **Client certificates (mTLS)** instead of device passwords | The same as a password inside TLS, here. It also lets the broker drop the shared secret | A key and a certificate per device, issued by the CA. Mosquitto's `require_certificate` plus `use_identity_as_username`. **The broker checks client-certificate dates**, so a device certificate's expiry locks the device out, OTA included. The S3's Digital Signature peripheral would keep the key unreadable, but it burns its own eFuse key block and needs Espressif's provisioning tools | Yes, by OTA plus broker config, later | **No** (Q17) |
| **Flash encryption** | Reading the image and NVS off the flash | Burns an XTS-AES key block and `SPI_BOOT_CRYPT_CNT` on first boot. Every later USB write has to be encrypted (`esptool --encrypt`; `espflash` support needs checking). Development mode can be turned off only once, and doesn't stop an attacker, who can write an encrypted image the same way. Release mode stops plaintext USB flashing for good | **No** | **No** (Q14) |
| **Secure boot v2** | Running anyone else's code on the board, which is what makes flash and NVS encryption hold against physical access | Burns up to three signing-key digests and sets secure boot on. Only signed bootloaders and apps run, forever. **Losing the signing key with no spare digest bricks the board for updates.** The bigger bootloader may not fit below the partition table at 0x8000, which would mean a new table | **No** | **No** (Q14) |

Turning on flash encryption or secure boot later isn't ruled out. It means a
USB session that flashes a new bootloader (the bootloader is never updated
over the air) and everything else, and provisions NVS again. That's one
afternoon at the bench, not a lost board.

## Order of the work

After the answers, in small commits, each passing `make check`, plus `make
firmware-build` or the Docker tests where they apply:

1. The audit fixes: `.dockerignore`, `sigen-sim`'s `Debug`, secrets as files
   in both Compose files.
2. `make-certs`, with tests against a stub `op`.
3. The dev stack on TLS: `make dev-certs`, the dev broker on 8883, the
   router and `sigen-sim` on rustls, `dev/ha-setup.sh` with the CA (checked
   against a running HA). Then `make test-integration`.
4. The ACL tests on TLS. Then `make test-acl`.
5. `deploy/` on TLS: Mosquitto, Compose, `prepare-data-dir`, the HA README
   and the certificate-expiry alert, the rehearsal. Then `make
   deploy-rehearse`.
6. Postgres TLS for `analyst`, if Q17 says so, also rehearsed.
7. The firmware: the provisioning mailbox, the password in NVS with
   encryption as Q15 says, `mqtts://` with the CA, the mbedTLS settings, and
   the watchdog arithmetic. Then `make firmware-build`.
8. Docs: the hub note, `decisions.md`, the READMEs, `toolchain.md` and
   `on-device-checks.md`.

## Fixed at the first flash

What has to be decided before any board is flashed, and why:

- **NVS encryption (Q15).** With the HMAC scheme, the first boot burns key
  block 5. If the first image has NVS encryption off, it can be turned on by
  a later OTA, which then has to move the existing NVS contents across. It's
  simpler to decide now.
- **The provisioning path (Q16).** It decides what the first sector of
  `spare` means, and how the very first password gets in.
- **Flash encryption and secure boot (Q14).** Both live in the bootloader,
  which only USB can change. "Not now" leaves them possible later, at the
  cost of a full USB reflash.
- **Never flash an image that has the password in it.** The firmware as of
  `868879a` compiles it in. The first image on any board, the spare included,
  should be one built after step 7, so no copy of the password ever reaches
  a board's flash or the firmware server.
- **The partition table and the bootloader don't change** under the
  suggested answers: HMAC NVS encryption needs no `nvs_keys` partition, and
  everything else is in the app. Flash-encryption-based NVS encryption, or
  secure boot with a bootloader too big for 0x8000, would change the table.
