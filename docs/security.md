# Credentials and transport security

How the hub handles passwords, keys and certificates, decided and built
before any hardware arrived. Only the spare dev board has been flashed
(2026-12-31). On the production board the bootloader, the partition table
and every eFuse are still unset. They become fixed at its first USB flash, and the [last section](#fixed-at-the-first-flash)
lists what that fixes.

Zach's answers to open questions 11 to 19 are decisions 57 and 58. The work
itself is decisions 59 to 65.

**In short:** every MQTT client, the router, Home Assistant, `admin` and each
device, connects over TLS on 8883 and logs in with a client certificate from
the hub's own CA. There are no MQTT passwords, and no plain listener. The
ESP32's key lives in NVS encrypted with an eFuse key only the chip knows,
reaches it over USB, and isn't in any image. Images are signed. Postgres
requires TLS of `analyst`, the one role on the LAN.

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

Every credential, where it lived, how it travelled, and where it could leak,
as found at commit `868879a`, before this work. [After this
work](#after-this-work) is the state now.

| Credential | Source | Lives in | Travels | Leaks today |
|---|---|---|---|---|
| MQTT `sigen_inverter` | `op://…/mqtt-sigen_inverter/password` | `op run` env at firmware build; **compiled into the image** (decision 51); rustc's dep-info under `firmware/sigen-esp32/target/` (`# env-dep:SIGEN_MQTT_PASSWORD=<value>`); `out/<version>.bin`; the Pi's firmware folder; the board's flash | ESP32 → broker over the LAN, **in clear**, on every connect | **Anyone on the LAN can download the image over plain HTTP and read it** (`strings`). Anyone sniffing the LAN sees it. A USB cable reads it off the board |
| MQTT `router` | `mqtt-router` | Pi `.env` (0600 from `make-env`); router container env; hashed in `password_file` | Router → broker over the Compose bridge, in clear (never on the LAN wire) | `docker inspect home-hub-router-1` shows it |
| MQTT `homeassistant` | `mqtt-homeassistant` | Typed into HA's UI; HA keeps it in plain JSON in `$HUB_DATA_DIR/homeassistant/.storage/core.config_entries`; hashed in `password_file` | HA (host network) → the Pi's own LAN address, in clear. It stays in the Pi's kernel and never reaches the wire | HA's `.storage` files are readable by root on the Pi |
| MQTT `admin` | `mqtt-admin` | Hashed in `password_file`; typed by hand | Mac → broker over the LAN, **in clear** | Shell history and `ps` if passed with `-P` |
| `password_file` | `make-password-file` | The Mac (temp, 0600, deleted); the copy handed to the Pi; `$HUB_DATA_DIR/mosquitto/password_file` (0600, mosquitto) | `scp` to the Pi | Hashes only (PBKDF2-SHA512). The copy next to `compose.yaml` stays after `prepare-data-dir` unless deleted |
| Postgres owner | `pg-postgres` | Pi `.env`; **`timescaledb` and `migrate` container env** | Unix socket only (no network rule, decision 28) | `docker inspect home-hub-timescaledb-1`. The image only needs it on its first start, but it stays in the env |
| Postgres `router` | `pg-router` | Pi `.env`; `migrate` and `router` env; a SCRAM verifier in Postgres | SCRAM over the Compose bridge (the password itself never crosses) | `docker inspect` |
| Postgres `analyst` | `pg-analyst` | Pi `.env`; `migrate` env; read from 1Password for `psql` and `counter-check` on the Mac | SCRAM over the LAN, or the container's loopback on the Pi (part D's D0) | `docker inspect` of `migrate` while it runs |
| Grafana admin | Dev `.env` only | Dev container env | Loopback | Dev only. The real Grafana waits for stage 8: on the Mac Studio, reading a replica, never the Pi (decision 76) |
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

### Fixes that weren't trade-offs

These followed from the audit and changed nothing in the design notes. All
are done:

- `.dockerignore` matches at every depth (`**/.env`, `**/.dev-secrets`,
  `**/password_file`, `**/*.pem`, `**/*.key`, and the new certificate
  folders).
- `sigen-sim`'s `MqttConfig` had a password in its `Debug`. It has no
  password at all now: it logs in with a certificate, like the firmware.
- **Secrets reach containers as files, not environment variables.** Compose
  `secrets:` mount each one at `/run/secrets/<name>` (0400). The router and
  `migrate` take `*_FILE` variables as well as the plain ones, and the
  TimescaleDB image already reads `POSTGRES_PASSWORD_FILE`. `docker inspect`
  then shows paths, not passwords. This is hygiene more than a barrier: anyone
  who can run `docker inspect` can also `docker exec` and read the file. But
  it keeps passwords out of `inspect` output that gets pasted into notes, and
  out of every child process's environment.
- The deploy README says to `chmod 600 .env` and to delete the handed-over
  `tls/` once `prepare-data-dir` has installed it. `admin` logs in with a
  certificate, so `-P` is gone too.

### After this work

| Credential | Lives in | Travels |
|---|---|---|
| The hub's CA key | 1Password (`tls-ca` document). Read into a 0600 temporary file by `make-certs`, deleted on exit. Never on the Pi | Nowhere |
| The ESP32's client key | Made by `make firmware-provision` in a private temporary folder, deleted on exit. Then the board's NVS, encrypted with an eFuse key nobody knows (decision 58) | Over USB once, in the mailbox, which the firmware erases at boot |
| The router's client key | The Pi's `tls/router/` (0600, uid 10001), mounted read-only | Nowhere. TLS to the broker on the Compose network |
| Home Assistant's client key | Its UI, which keeps it in its `.storage` | Made on the Mac, uploaded once, then deleted from the Mac |
| `admin`'s client key | The Mac (`~/.config/home-hub/`) | TLS to the broker on the LAN |
| The broker's and Postgres's server keys | The Pi's `tls/mosquitto/` and `tls/postgres/` (0600, owned by each) | Nowhere |
| Postgres passwords | 1Password, the Pi's `.env` (0600), and Compose secret files in the containers (not their environment) | SCRAM: over the Compose bridge (`router`), or inside TLS on the LAN (`analyst`) |
| The OTA signing key | 1Password (`firmware-signing` document), read into a temporary file by `sign-image` | Nowhere |

Nothing in an OTA image logs in to anything. `docker inspect` shows no
password (a rehearsal check). The firmware's dep-info under `target/` holds
addresses only.

## The design

### 1. A private CA, and the broker's certificate

- **One private CA for the hub**, ECDSA P-256 with SHA-256. Its certificate
  is the only trust anchor every client gets: the router, Home Assistant,
  `sigen-sim`, the ESP32, the tests, `mosquitto_sub` on the Mac, and Postgres
  clients (decision 62).
- **Clients trust the CA, not the server certificate.** So the server
  certificate can be reissued (on expiry, or when the hub's address changes)
  without touching any device.
- **The server certificate's SAN** covers every way clients connect:
  - `IP:<HUB_BIND_IP>`: the ESP32, Home Assistant (host network, so it
    connects to the Pi's LAN address) and `admin` from the Mac
  - `DNS:mosquitto`: the router, over the Compose network
  - `IP:127.0.0.1`: Mosquitto's own health check and `docker exec`
- **`deploy/scripts/make-certs`** (`ca`, `hub`, `server`, `client`,
  `revoke`, `crl`, `show`) makes them with `openssl`, run by Zach on the Mac
  (decision 59):
  - `make-certs ca <dir>` writes `ca.pem` and `ca.key` (0600), and prints the
    `op document create` command that stores the key in the vault as
    `tls-ca`. Then the local key can be deleted.
  - `make-certs hub <ca dir> tls router.toml --ip <HUB_BIND_IP>` reads the
    CA key with `op document get` (stubbed in tests) into a 0600 temporary
    file, deleted afterwards, and writes everything the Pi needs: the
    broker's and Postgres's server certificates, the router's and Home
    Assistant's client certificates, `ca.pem` and `crl.pem`.
  - `make-certs client` issues a client certificate whose common name is
    the login, only for a login in `router.toml`. `revoke` puts one on the
    CRL, which lasts 20 years so it can't go stale and lock everyone out.
  - The CA key never goes to the Pi. `prepare-data-dir` installs each
    service's files in its own folder under the data folder's `tls/`, owned
    by the service's user, keys 0600 (decision 61).
- **Lifetimes (decision 57):** the CA for 20 years, server certificates for
  5, and client certificates until the CA expires (decision 58). A Home Assistant alert fires 60 days before the server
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

- **A TLS listener on 8883**, the standard port: `cafile`, `certfile`,
  `keyfile`, `crlfile`, and `tls_version tlsv1.2` as the minimum.
- **A client certificate for every login** (decision 58):
  `require_certificate true` and `use_identity_as_username true`, so a
  certificate's common name is the login and the ACL's `%u` patterns work
  unchanged. There's no `password_file`. The CA is what decides who may
  log in.
- **1883 closes (decision 57).** Mosquitto has only the TLS listener, on
  the LAN address and the Compose network. Every client uses TLS, including
  the router and Home Assistant. Neither of their links reaches the LAN
  wire, so TLS there is defence in depth. The point is one path that's
  tested, and no plain listener left for a misconfigured client to fall back
  to.
- **The router:** `rumqttc` with `use-rustls-no-provider`, plus `rustls`
  with its default provider, `aws-lc-rs`, installed at start-up. (`ring` was
  the plan, but rustls deprecated it as a provider, and `aws-lc-rs` builds in
  the arm64 image as it is: decision 60.) `MQTT_CA_FILE`, `MQTT_CERT_FILE`
  and `MQTT_KEY_FILE` are required: there's no plain-text fallback.
  `rumqttc` checks the name it connects to, `mosquitto`, against the SAN.
- **`sigen-sim`, the ACL tests and the router's integration tests** use the
  same client setup against a TLS broker with a throwaway CA. The ACL tests
  run the Pi's `mosquitto.conf` in a real Mosquitto, and check that no
  certificate, another CA's certificate, a revoked one, plain MQTT, and a
  client that doesn't trust the hub's CA are all refused.
- **Home Assistant:** its MQTT login is UI-only (decision 27), and so is its
  TLS. Checked against Home Assistant 2026.12.3 (decision 60): the config
  flow takes the CA, the client certificate and the key as uploaded files.
  A CA that didn't sign the broker's certificate makes the flow fail, so it
  does verify. `dev/ha-setup.sh` does it through the API, and
  `deploy/homeassistant/README.md` says what to pick in the UI.
- **The deploy rehearsal** makes a throwaway CA, runs the stack on 8883, and
  checks that only 8883 is published, that nothing listens on 1883, that
  plain MQTT and a client without a certificate are refused, and that
  `admin`, the router and a device get in with theirs.

### 3. The ESP32's credential: out of the image, into encrypted NVS

- **The credential is a client certificate and key** (decision 58), in NVS
  as `tls_cert` and `tls_key` in the `sigen` namespace. There's no password.
  The image keeps only non-secret build config: the broker's address, the
  firmware folder, the Modbus default, the SNTP server and the CA
  certificate. An image on the LAN gives away nothing that logs in.
- **A board with no credential in NVS** boots, logs that it isn't
  provisioned, and the broker refuses it. It polls and buffers exactly as
  it does while the broker is down.
- **NVS encryption (decision 58): HMAC-based, with a key the chip
  makes.** `CONFIG_NVS_ENCRYPTION` with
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
    boot stops that, and it isn't on (decision 58).
  - **What it rules out:** key block 5 for anything else, reading NVS from the
    Mac for debugging, and NVS images made on the Mac (the README's current
    way of setting `modbus_host` and `sample_period`), since the Mac can't
    encrypt for a key it doesn't know. Settings move to the provisioning
    mailbox below. It doesn't rule out plaintext USB re-flashing, flash
    encryption or secure boot later: five key blocks stay free.
- **Provisioning (decisions 58 and 63): a mailbox in the first 4KB of
  `spare`.** `make firmware-provision CA=<ca folder>` issues a new client
  certificate and key for `sigen_inverter`, writes them in a small record
  (magic, version, length, entries, CRC-32) to a private temporary folder,
  writes it at `spare`'s offset with `espflash write-bin`, and deletes the
  folder. The key is kept nowhere else. On boot, the firmware checks the sector, copies each key
  into encrypted NVS, reads them back, erases the sector, and logs which keys
  it set, never their values. The same record carries `modbus_host` and
  `sample_period`, replacing the NVS-image method. The plaintext sits in
  flash only until the next boot. `spare` keeps its partition-table entry,
  and the firmware never uses its first sector for anything else.
- **Replacing the device's credential:** run `make firmware-provision`
  again with the board on USB, and reset it. Revoke the old certificate if
  it might be out there. The broker needs no change: it trusts the CA.
  Doing it over the network would need a command that carries a key, and
  commands are logged in the database (`commands`), so V1 doesn't have one.

### 4. The firmware's MQTT over TLS

- **`mqtts://<host>:8883`**, with the CA certificate compiled in from
  `SIGEN_MQTT_CA_FILE` (a path in the firmware's `.env`; `build.rs` copies
  the PEM into `OUT_DIR` with its terminating NUL). Without it the build
  warns and embeds a placeholder that can't verify anything, like the other
  placeholders. The client certificate and key come from NVS, and there's
  no username or password (decision 64).
- **The broker is verified by IP.** esp-tls passes the URL's host to
  `mbedtls_ssl_set_hostname`, and mbedTLS 3.6.6 (ESP-IDF v5.5.5) matches an
  IP address against the certificate's `iPAddress` SANs. So `SIGEN_MQTT_HOST`
  stays the hub's reserved IP, and that IP must be in the server
  certificate. A bench check confirms it against a certificate without the
  IP.
- **Certificate dates (decision 57): not checked.**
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

### 5. The evaluated items, and what was decided

| Item | Protects against | Costs | Reversible | Decided |
|---|---|---|---|---|
| **TLS for Postgres's LAN listener** (`analyst` from the Mac) | Reading query results on the LAN (power use shows when the house is occupied); hijacking a session after SCRAM | A server certificate from the same CA (same SANs), `ssl=on`, `hostssl` for `analyst`; `psql` on the Mac uses `sslmode=verify-full` with `ca.pem`. The router stays plain on the Compose network | Yes | **Done** (decisions 57, 62). The listener closes in stage 8 (decision 76) |
| **Signed OTA images** (`CONFIG_SECURE_SIGNED_APPS_NO_SECURE_BOOT`, RSA-3072, on update only) | A compromised Pi pushing its own firmware, which could write to the inverter. Today anyone who can put a file on the firmware server and send an OTA command can do it | A signing key in 1Password; `espsecure.py sign_data` (esptool, via pip) after `make firmware-image`; a bench check that `espflash save-image` output signs and verifies. **No eFuses.** The check runs in the app, against the running image's own signature block. (The bootloader changes slightly: decision 65) | Yes, by OTA | **Done** (decisions 57, 65) |
| **HTTPS on the firmware server** | Reading the image on the LAN. Once the password is in NVS, the image holds nothing secret (addresses and a public CA certificate) | nginx TLS, `esp_https_ota`, and `check_ota_url`, the router's `FIRMWARE_BASE_URL` and the firmware all move to `https://` together | Yes | **No** (decision 57). Integrity comes from the SHA-256, which arrives over TLS, and from the signature |
| **Client certificates (mTLS)** instead of device passwords | The same as a password inside TLS, here. It also lets the broker drop the shared secret | A key and a certificate per device, issued by the CA. Mosquitto's `require_certificate` plus `use_identity_as_username`. **The broker checks client-certificate dates**, so a device certificate's expiry locks the device out, OTA included. The S3's Digital Signature peripheral would keep the key unreadable, but it burns its own eFuse key block and needs Espressif's provisioning tools | Yes, by OTA plus broker config | **Done, for every client**, without the Digital Signature peripheral (decisions 57, 58) |
| **Flash encryption** | Reading the image and NVS off the flash | Burns an XTS-AES key block and `SPI_BOOT_CRYPT_CNT` on first boot. Every later USB write has to be encrypted (`esptool --encrypt`; `espflash` support needs checking). Development mode can be turned off only once, and doesn't stop an attacker, who can write an encrypted image the same way. Release mode stops plaintext USB flashing for good | **No** | **No, not now** (decision 58) |
| **Secure boot v2** | Running anyone else's code on the board, which is what makes flash and NVS encryption hold against physical access | Burns up to three signing-key digests and sets secure boot on. Only signed bootloaders and apps run, forever. **Losing the signing key with no spare digest bricks the board for updates.** The bigger bootloader may not fit below the partition table at 0x8000, which would mean a new table | **No** | **No, not now** (decision 58) |

Turning on flash encryption or secure boot later isn't ruled out. It means a
USB session that flashes a new bootloader (the bootloader is never updated
over the air) and everything else, and provisions NVS again. That's one
afternoon at the bench, not a lost board.

## The order it was done in

Each step is a commit that passed `make check`, plus `make firmware-build`
or the Docker tests where they applied:

1. The audit fixes: `.dockerignore`, secrets as files in Compose (decision
   60 for dev).
2. `make-certs` (decision 59).
3. The router as a TLS client, then the dev stack on TLS with certificates,
   `sigen-sim` and `dev/ha-setup.sh` (decision 60).
4. `deploy/` on TLS, the ACL tests, the rehearsal and the expiry alert
   (decision 61).
5. Postgres TLS for `analyst` (decision 62).
6. The provisioning record (decision 63), the firmware's TLS and encrypted
   NVS (decision 64), and signed images (decision 65).
7. Docs: the hub note, the READMEs, `toolchain.md` and
   `on-device-checks.md`.

## Fixed at the first flash

What the first USB flash of a board makes permanent, or hard to change:

- **eFuse key block 5 is burned** on the first boot: 256 random bits,
  purpose `HMAC_UP`, read- and write-protected (decision 58). It can't be
  undone, and it happens on the spare dev board too. Nothing else is
  burned: no flash encryption, no secure boot, no JTAG or download-mode
  changes.
- **The bootloader** is the one `make firmware-build` makes from
  `sdkconfig.defaults`, with rollback (decision 50) and signed apps' length
  check (decision 65). It never changes over the air.
- **The partition table** is unchanged by this work. The first 4KB of
  `spare` is now the provisioning mailbox, which only changes what the
  firmware does with that space.
- **The first image must be the signed `.bin`**, written with `espflash
  write-bin` at `ota_0`. An unsigned image of this firmware stops at
  start-up, and every later update is checked against the key that signed
  the running image.
- **NVS and otadata are erased** before the first boot, so encrypted NVS
  starts from nothing, and the board is provisioned through the mailbox.
- **Never flash a build from before this work** (commit `868879a` or
  earlier). It compiles the MQTT password into the image.
- Flash encryption and secure boot stay possible later, in one USB session
  that flashes a new bootloader and everything else, and provisions the
  board again.
