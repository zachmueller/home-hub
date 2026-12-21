# Open questions

Places where the design notes contradict each other or leave a gap. Each entry
names the work package it blocks and a suggested default. Remove an entry once
it's answered, and record the answer in `decisions.md`.

The first seven were answered on 2026-12-21 (decision 18), the eighth on
2026-12-21 too (decision 37), the ninth on 2026-12-21 as well (decision 45),
and the tenth on 2026-12-22 (decision 56).

Questions 11 to 17 come from the credential and TLS work in `security.md`,
which isn't a work package in the build plan. Each one blocks the step of
that plan named in it. They're in dependency order.

## 11. Does port 1883 stay open in any form?

Blocks steps 3–5 (the dev stack, the ACL tests, `deploy/`).

- **A. Close it.** Mosquitto has only the TLS listener (8883), on the LAN
  address and the Compose network, and every client uses TLS: the router,
  Home Assistant, the ESP32, `admin`.
- B. Keep 1883 on the Compose network only (not published), for the router.
  The LAN gets 8883 only. The router's link never leaves the Pi anyway.
- C. Keep 1883 on the LAN as well, for a transition.

**Suggested: A.** One path, tested end to end, and no plain listener for a
misconfigured client to fall back to. B saves the router a TLS client but
leaves a plain listener that every container on the Compose network can
reach. C has nothing to transition from, since nothing is deployed.

## 12. Certificate lifetimes, and how they rotate

Blocks step 2 (`make-certs`).

- **A. The CA for 20 years and the server certificate for 5, with a Home
  Assistant alert 60 days before the server certificate expires.** The CA key
  lives in 1Password (`tls-ca`) and never on the Pi.
- B. The CA for 20 years and the server certificate for 2, with the same
  alert.
- C. Both for 20 years, with no planned rotation.

**Suggested: A.** Clients trust the CA, so reissuing the server certificate
touches no device: `make-certs server`, `prepare-data-dir`, restart
Mosquitto. An expired server certificate stops the router and Home Assistant
(both check dates), so the alert matters more than the length. Five years is
long enough to be rare, and short enough that the procedure still exists when
it's needed. The server key sits on the Pi, which holds everything else
anyway, so a shorter life buys little. Rotating the CA itself goes by OTA
(`security.md`, section 1).

## 13. Does the ESP32 check certificate dates?

Blocks step 7 (the firmware). Touches OTA and decision 36.

- **A. No.** `CONFIG_MBEDTLS_HAVE_TIME_DATE` stays off (ESP-IDF's default).
  The device checks the CA signature and the IP in the SAN, not the dates.
  MQTT connects at boot as it does now, and decision 36 is unchanged.
- B. Yes, and MQTT connects only after SNTP has synced. `online` then goes out
  after the gate opens, which changes decision 36.

**Suggested: A.** With B, an expired server certificate, or an internet
outage at boot (the SNTP server is `pool.ntp.org`), keeps the device off the
broker, and so out of reach of an OTA fix, which leaves USB. What A gives up:
a leaked server key stays usable against the device after its certificate
expires. The answer to that is a new CA, sent by OTA.

## 14. Flash encryption and secure boot

Blocks the first flash. **Burns eFuses** if anything but A.

- **A. Neither, for now.** Nothing burned. Both stay possible later, at the
  cost of a USB session that flashes a new bootloader and everything else.
- B. Flash encryption in development mode: burns an XTS-AES key and
  `SPI_BOOT_CRYPT_CNT` on first boot. USB writes must be encrypted from then
  on, and it doesn't stop an attacker who can write an encrypted image the
  same way.
- C. Secure boot v2 plus flash encryption in release mode: burns signing-key
  digests, the flash key and the security bits. Only signed code ever runs.
  Plaintext USB flashing ends for good, and a lost signing key bricks the
  board for updates. It may need the partition table moved, for the bigger
  bootloader.

**Suggested: A.** The threat is someone with physical access reading the
device's MQTT password, which only lets them publish as the inverter. That's
not worth an irreversible step with a bricking failure mode. Q15 covers a raw
flash read without burning anything that restricts flashing.

## 15. How is NVS encrypted?

Blocks step 7 and the first flash. **Burns an eFuse** under A or B.

- **A. HMAC-based, with a key the device makes.** On the first boot of the
  first image built with it, `nvs_flash_init()` burns 256 random bits into
  eFuse key block 5, with purpose `HMAC_UP`, read- and write-protected.
  Nobody ever knows the key.
- B. HMAC-based, with a key made on the Mac, burned by hand with `espefuse.py
  burn_key BLOCK_KEY5 … HMAC_UP` and kept in 1Password. The Mac can then
  build encrypted NVS images and decrypt a flash dump.
- C. No encryption for now. Nothing burned. A later OTA can turn on A, and
  move what NVS holds across.
- D. Flash-encryption-based. Needs Q14's flash encryption, and an `nvs_keys`
  partition, which changes the partition table.

**Suggested: A.** It turns "one `espflash read-flash` command shows the
password" into "write and flash your own firmware". It costs one key block
of six, and it doesn't restrict USB flashing. B keeps the NVS-image tooling,
but adds a secret to keep and a manual eFuse command that's easy to get
wrong. C still fixes the main leak (the password in images on the LAN), and
stays the fallback if a bench test of A goes badly.

## 16. How does the password get into NVS?

Blocks step 7 and the first flash. Touches the flash layout (the meaning of
`spare`, not the table).

- **A. A mailbox in the first 4KB of `spare`.** `make firmware-provision`
  writes a checksummed record (`mqtt_password`, and optionally `modbus_host`
  and `sample_period`) with `espflash write-bin`. On the next boot the
  firmware copies it into NVS and erases the sector.
- B. The USB serial console: the firmware reads `set <key> <value>` lines.
  The console has to be on the USB port the board exposes (to be checked on
  the bench), and a thread reads it all the time.
- C. NVS images made on the Mac, as the README does now. Works only with
  Q15's B or C.

**Suggested: A.** It works with any of Q15's answers, needs only `espflash`,
and doesn't depend on which USB port the console is on. The plaintext is in
flash only until the next boot. Rotation is the same command and a reset.

## 17. Which of the evaluated items should be done now?

Blocks step 6, and the scope of step 7. Choose any.

- **TLS for Postgres's LAN listener**, for `analyst` from the Mac:
  `hostssl`, a certificate from the same CA, and `verify-full` in Grafana.
- **Signed OTA images**: RSA-3072, checked by the app on update. No eFuses,
  no bootloader change, and it can start in any later OTA.
- **HTTPS on the firmware server**: nginx TLS, `esp_https_ota`, and `https://`
  in `check_ota_url` and `FIRMWARE_BASE_URL`.
- **Client certificates (mTLS)** instead of device passwords.

**Suggested: Postgres TLS only.** It's the one remaining link that carries
real data over the LAN in clear, and it's cheap once the CA exists. Signed
images are worth doing after the bench, when `espflash`'s output has been
shown to sign and verify. HTTPS adds little, since the image will hold no
secret and its SHA-256 now arrives over TLS. mTLS gives the same protection
as a password inside TLS here, and a device certificate's expiry could lock
the device out.
