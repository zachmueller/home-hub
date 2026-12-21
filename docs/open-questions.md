# Open questions

Places where the design notes contradict each other or leave a gap. Each entry
names the work package it blocks and a suggested default. Remove an entry once
it's answered, and record the answer in `decisions.md`.

The first seven were answered on 2026-12-21 (decision 18), the eighth on
2026-12-21 too (decision 37), the ninth on 2026-12-21 as well (decision 45),
the tenth on 2026-12-22 (decision 56), and the eleventh, twelfth, thirteenth
and seventeenth on 2026-12-22 (decision 57).

Questions 11 to 19 come from the credential and TLS work in `security.md`,
which isn't a work package in the build plan. Each one blocks the step of
that document's "Order of the work" named in it. They're in dependency
order. Since answer 17 chose client certificates, the device's credential is
its key and certificate rather than a password: read "the password" in 14–16
as "the device's credential".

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

## 16. How does the device's credential get into NVS?

Blocks step 7 and the first flash. Touches the flash layout (the meaning of
`spare`, not the table).

- **A. A mailbox in the first 4KB of `spare`.** `make firmware-provision`
  writes a checksummed record (the device's key and certificate, and
  optionally `modbus_host` and `sample_period`) with `espflash write-bin`. On the next boot the
  firmware copies it into NVS and erases the sector.
- B. The USB serial console: the firmware reads `set <key> <value>` lines.
  The console has to be on the USB port the board exposes (to be checked on
  the bench), and a thread reads it all the time.
- C. NVS images made on the Mac, as the README does now. Works only with
  Q15's B or C.

**Suggested: A.** It works with any of Q15's answers, needs only `espflash`,
and doesn't depend on which USB port the console is on. The plaintext is in
flash only until the next boot. Rotation is the same command and a reset.

## 18. With client certificates, how do the services log in?

Blocks steps 2–5 (`make-certs`, the dev stack, the ACL tests, `deploy/`).
Comes from answer 17 (mTLS). Mosquitto 2.0 has no "optional" client
certificate: on a listener with `require_certificate true`, every client
must present one.

- **A. Every client gets a certificate: the router, Home Assistant, `admin`
  and each device.** One listener (8883), `require_certificate true`,
  `use_identity_as_username true` (the certificate's CN is the login, and the
  ACL's `%u` patterns work unchanged). No `password_file`, and no MQTT
  passwords at all. `make-certs client <login>` issues them, and refuses a
  login that isn't in `acl-gen --logins`. Home Assistant takes its
  certificate and key in its MQTT UI.
- B. Two listeners with `per_listener_settings true`: 8883 with certificates,
  for devices; 8884 with passwords, for the router, Home Assistant and
  `admin`. Both on the LAN address, since HA and `admin` connect to it.
- C. Devices present a certificate **and** a password (`require_certificate
  true`, `use_identity_as_username false`), and services do the same.

**Suggested: A.** One listener and one way to log in, so there's one path
to test. The `password_file` and `make-password-file` go, and 1Password
holds only the CA key (and the OTA signing key). B keeps the password
tooling but has two listeners, each with its own auth, on the LAN. C isn't
"instead of passwords". What A costs: the broker checks client certificates'
dates, so each one's expiry is an outage for that client (question 19), and
Home Assistant has one more UI step (upload a certificate and key).

## 19. Device certificates: where the key is made, how long it lasts, and revocation

Blocks steps 2 and 7. Touches OTA (an expired device certificate keeps the
device off the broker, so out of reach of OTA) and the flash layout (what
the provisioning mailbox carries).

- **A. The key is made on the Mac by `make-certs client`, delivered by the
  provisioning mailbox (question 16) into encrypted NVS, and not kept
  anywhere else.** Replacing it means issuing a new one. Client certificates
  last 20 years (the CA's life). Revocation is a CRL that Mosquitto reads
  (`crlfile`), made with a 20-year `nextUpdate`, since OpenSSL refuses every
  client once a CRL is out of date.
- B. As A, but client certificates last 5 years, with the Home Assistant
  expiry alert covering them too.
- C. The key is made on the device. It prints a certificate request on its
  USB console, the Mac signs it, and the certificate goes back through the
  mailbox. The key never leaves the board. Needs the console on the board's
  USB port (a bench check), and two USB steps.

**Suggested: A.** An expired device certificate needs USB to fix, so its
life should outlast the board. The key passes through a 0600 temp file on
the Mac once. That's the same exposure the password had, and much less than
being in every image. C is stronger, but its gain is only against a
compromised Mac, which holds the CA key anyway. The S3's Digital Signature
peripheral, which keeps the key unreadable even to the firmware, isn't
proposed: it burns its own eFuse key block, and needs Espressif's
provisioning tools.

