# Once the hardware is here

Everything left of the home hub needs the hardware: the ESP32 boards, the
SSD and the Pi. This is the order to do it in. Each stage says what to set
up by hand first, what the stage covers, and, where an agent can help, the
prompt to start a fresh session with. The detail stays where it already is:
the board checks in `docs/on-device-checks.md`, and the cutover's steps in
`docs/cutover.md`. This file only says what comes when.

| Stage | What | Who | Needs |
|---|---|---|---|
| 0 | Review the cutover runbook | You | Nothing |
| 1 | Unpack and check the parts | You | The parts |
| 2 | Bench checks on the spare board, part 1 | Agent, with you at the bench | Stage 1, the spare board, the bench network |
| 3 | Bench checks on the spare board, part 2 | Agent, with you at the bench | Stage 2 |
| 4 | Ready for the cutover | You and an agent | Stage 3, the production board, the SSD, the old Pi |
| 5 | The cutover | You, with an agent on the Mac | Stage 4 |
| 6 | The AWS decommission | You, with an agent reviewing | A day or so of good data after stage 5 |
| 7 | Afterwards | Agent, with you for the Pi | Stage 5 (the import can start before stage 6) |

## How to run the agent sessions

- **One fresh session per stage**, started in the folder that holds
  `home-hub/` and `data/`, so it picks up its notes about this Mac.
- **The prompts are written to stand alone.** Paste one as it is, and add
  anything that's changed since. Each one names the docs to read first and
  where to stop.
- **The rules every session works under**, also in each prompt:
  - never connect to the real inverter, or put a bench board on the home
    LAN, before the cutover
  - leave the old repo (`sigen-modbus-logger`) alone: read only, and no git
    commands in it
  - in AWS, only `aws s3 sync` from the archive. Anything else in AWS is
    yours to run
  - never use the real 1Password vault: anything that reads it (the CA's
    key, the signing key, `.env`, `op run`) is yours to run
  - the repo is public: no addresses, hostnames, serials, IDs or secrets in
    it, and no push until you say
  - ask before anything irreversible: the first flash of each board burns
    an eFuse
- **What only you can do:** move cables, press buttons, power things on and
  off, type `sudo` passwords, use 1Password and the AWS console, and work
  the router's admin page and Home Assistant's UI. The agent says when it
  needs one of these, and waits.

## Stage 0: review the cutover runbook

**Hardware:** none.

Read `docs/cutover.md`. The build plan's WP8 is done when you have
(its last box). Note anything you want changed, and either fix it yourself
or start a session with:

```text
I've reviewed home-hub/docs/cutover.md, the cutover runbook from WP8 of the
build plan ("Home project - Home hub code build plan" in my notes vault).
Here's what I want changed: <your notes>.

Read the build plan's WP8 section, docs/cutover.md, docs/on-device-checks.md
and docs/decisions.md (decisions 66-71) first. Ask me about anything
ambiguous before editing. Keep every address, name and ID a placeholder: the
repo is public. Run `make check`, commit, and don't push. Then tick WP8's box
in the build plan's Progress list.
```

## Stage 1: unpack and check the parts

**Hardware:** everything that arrived.

No agent needed. Check:

- [ ] **The parts**: the spare dev board (Waveshare ESP32-S3-ETH, SKU
  28972), the production board with its PoE module (SKU 28771), the SSD
  (Kingston A400 480GB) and its USB-to-SATA adapter (UGREEN), USB-C
  cables, two Ethernet patch cables (one for the bench, one for the PoE
  port), and a USB-C Ethernet adapter for the Mac if its own port is on the
  home LAN.
- [ ] **The W5500 pinout** on both boards, against the documentation or
  silkscreen that came with them: the open task at the top of
  `docs/on-device-checks.md`. Write down any difference. Stage 2 changes
  the firmware before its first flash if there is one.
- [ ] **The adapter's chip**: plug the SSD's adapter into the Mac and run
  `system_profiler SPUSBDataType`. Note its vendor and product IDs
  (`docs/cutover.md`, step A2). ASMedia is good. JMicron needs the quirk in
  step A4.
- [ ] **The enclosure**: printed, with ventilation, for the production board.
- [ ] **The Mac's tools**: `brew install socat mosquitto`, and Raspberry Pi
  Imager. The ESP toolchain is already installed (`docs/toolchain.md`).

## Stage 2: bench checks on the spare board, part 1

**Hardware, set up before starting the session:**

1. The **spare board** (SKU 28972) connected to the Mac by **USB-C** (power,
   flashing and the console).
2. An **Ethernet cable from the board to the Mac**, into a port that isn't
   on the home LAN (the USB-C Ethernet adapter, if the Mac's own port is in
   use). Nothing else on that cable: no switch to the home network.
3. **Internet Sharing** on: System Settings → General → Sharing → Internet
   Sharing → ⓘ, share Wi-Fi to that Ethernet port
   (`docs/on-device-checks.md`, "Bench network", step 1).
4. Colima can be stopped: the session starts it.
5. Stay nearby: the session needs you for a `sudo` password (`fake-modbus`
   on port 502), resets, and to confirm the first flash.

**Covers** `docs/cutover.md` bench steps 1 to 6: the pinout result, the
bench network, the flash and layout checks (including the eFuse burn),
encrypted NVS and provisioning, the board checks, and TLS.

```text
Stage 2 of home-hub/docs/hardware-stages.md: the first half of the on-device
bench checks, on the spare ESP32 dev board (SKU 28972). Nothing has been
flashed yet.

Read these first: home-hub/docs/hardware-stages.md, docs/on-device-checks.md
(all of it), firmware/sigen-esp32/README.md, docs/security.md ("Fixed at the
first flash"), and decisions 49-65 and 68 in docs/decisions.md. The build
plan is "Home project - Home hub code build plan" in my notes vault (WP7 and
WP8).

The hardware is set up as the stage describes: the board on USB-C to the
Mac, its Ethernet cabled straight to the Mac, and Internet Sharing on.
W5500 pinout result from stage 1: <matches the docs / differs: details>.

Work through docs/cutover.md's bench steps 1 to 6, in order, using the
detailed checks in docs/on-device-checks.md:
1. If the pinout differs, fix src/net.rs and rebuild before any flash.
2. Set up the bench network exactly as on-device-checks.md says, and show me
   the lsof check before the board is used. Every listener must be loopback
   or the bench address, never every interface. Give me any sudo command to
   run myself.
3. Flash and layout, NVS and provisioning, Board, TLS.

Rules: never connect to the real inverter, and never put the board on the
home LAN. Bench builds use the dev CA and a throwaway signing key, never the
real vault. Leave the old repo alone. Before the first flash, show me
`espefuse.py summary` and wait for my go-ahead: the first boot burns an eFuse
and that can't be undone. Tell me when you need me to press reset, move a
cable or power-cycle the board, and wait.

As each check passes, tick its box in docs/on-device-checks.md and note what
you saw. If one fails, find out why and fix the firmware or the doc, with a
decision in docs/decisions.md if it's a choice. Ask me before changing
anything in docs/security.md's "Fixed at the first flash". Keep addresses,
MACs and serials out of the repo (they go in ../data/bench/). Run `make
check` (and `make firmware-build` after firmware changes), commit in small
steps, and don't push. Stop after the TLS checks and summarise.
```

## Stage 3: bench checks on the spare board, part 2

**Hardware:** as stage 2, still set up. Stay nearby: some checks need you
to pull and replace the Ethernet cable, or to power-cycle the board.

**Covers** `docs/cutover.md` bench steps 7 to 9: against `fake-modbus` and
the dev broker (the SNTP gate, payloads, the Last Will, buffer and replay,
degraded mode and more), the watchdog, and OTA with rollback.

```text
Stage 3 of home-hub/docs/hardware-stages.md: the second half of the
on-device bench checks, on the spare ESP32 dev board (SKU 28972). Stage 2
passed (see the ticked boxes in docs/on-device-checks.md and the git log).

Read these first: home-hub/docs/hardware-stages.md, docs/on-device-checks.md,
firmware/sigen-esp32/README.md, and decisions 49-56, 64, 65 and 68 in
docs/decisions.md.

The hardware is still set up as for stage 2: the board on USB-C and on the
bench network, which is <still running / needs starting again>.

Work through docs/cutover.md's bench steps 7 to 9, in order, using the
detailed checks in docs/on-device-checks.md: "Against fake-modbus and the
dev broker", "Watchdog", then "OTA and rollback". The OTA refusal checks
need a small image server that misbehaves on purpose (a truncated download,
no Content-Length, a redirect): write one, keep it out of the repo unless
it's worth keeping, and bind it to the bench address only. Debug builds for
the watchdog checks are throwaway: don't commit them as the default.

Rules: never connect to the real inverter, and never put the board on the
home LAN. The rediscovery sweep check runs only on the bench network. Bench
builds use the dev CA and a throwaway signing key, never the real vault.
Leave the old repo alone. Tell me when you need me to pull a cable, press
reset or power-cycle the board, and wait.

As each check passes, tick its box in docs/on-device-checks.md and note what
you saw. Fix what fails, with a decision in docs/decisions.md for any
choice. Keep addresses, MACs and serials out of the repo. Run `make check`
and `make firmware-build`, commit in small steps, and don't push. At the
end, take the bench network down as on-device-checks.md says, and list
anything still unchecked.
```

## Stage 4: ready for the cutover

**Hardware, set up before starting the session:**

1. The **production board** (SKU 28771) on USB-C to the Mac, and, for its
   short bench run only, on the bench network as in stage 2. After its
   production flash, its Ethernet stays unplugged until the cutover.
2. The **SSD** in its adapter, plugged into the Mac (for step A4).
3. The **old Pi** running the old logger as usual, reachable from the Mac
   over SSH, for steps A3 and A5. You run everything on it.
4. 1Password, the AWS login (`aws sso login --profile solar`) and the home
   router's admin page to hand: those steps are yours.

**Covers** `docs/cutover.md` part A (A2 to A16) and `docs/on-device-checks.md`,
"The production board, before the cutover". The order the runbook gives:
the bootloader and the SSD, the reservations, the passwords, `.env`, the
CA, the hub's certificates, the signing key, the production image, the
production board, then the images and the bundle.

```text
Stage 4 of home-hub/docs/hardware-stages.md: getting everything ready for
the cutover, which is docs/cutover.md part A, and the production ESP32
board's section of docs/on-device-checks.md. The spare board passed every
bench check (stages 2 and 3).

Read these first: home-hub/docs/hardware-stages.md, docs/cutover.md (all of
it), docs/on-device-checks.md ("Bench network" and "The production board,
before the cutover"), deploy/README.md, firmware/sigen-esp32/README.md and
docs/security.md.

The hardware is set up as the stage describes: the production board on
USB-C (on the bench network for its bench run), the SSD in its adapter on
the Mac, and the old Pi reachable over SSH.

Take me through A2 to A16 in the runbook's order. Run the steps that need no
secrets and don't touch the old Pi yourself: the production board's bench
run, `make image`, pulling and saving the images, the deploy bundle, and
checking the firmware builds. For everything that reads 1Password (A6 to
A11: the passwords, .env, the CA's key, the hub's certificates, the signing
key and the signed production image), and everything on the old Pi or the
router's admin page, give me the exact command or step, and wait while I do
it. Then check the result where you can without the secret (for example,
that the image is signed: espsecure signature_info_v2).

Rules: never connect to the real inverter. The production board's bench run
is on the bench network only, and after its production flash its Ethernet
stays unplugged. Its first boot burns an eFuse: show me espefuse.py summary
and wait for my go-ahead before its first flash. Don't use the real
1Password vault yourself. Don't run anything on the old Pi. Leave the old
repo alone. Real addresses, MACs and IDs go in ../data/cutover/ and the
ignored .env files, never in the repo.

Tick the production board's boxes in docs/on-device-checks.md. Fix
docs/cutover.md wherever a step turns out wrong, run `make check`, commit,
and don't push. Finish with a list of what's ready and what isn't, checked
against part A.
```

## Stage 5: the cutover

**Hardware, set up before starting the session:**

1. Everything from stage 4, ready: the SSD imaged and unplugged, the
   production board flashed, provisioned and unplugged, in its enclosure
   near the inverter with its patch cable run to the PoE port but not
   plugged in (that's C9), and the bundle,
   images and production image in `../data/cutover/`.
2. Time for the gap: about half an hour from C1 to C9, then an hour or so
   of checks. Start just before the old logger's hourly rotation (about :50
   local time).
3. The Mac where it can reach the Pi (and, for the fallback in C11, the
   board, by USB-C).

**Covers** `docs/cutover.md` part C. You do the physical steps and everything
on the Pi, in AWS and in 1Password. The session runs the Mac-side steps,
reads output, and keeps track of the time and the order.

```text
Stage 5 of home-hub/docs/hardware-stages.md: the cutover, which is
docs/cutover.md part C. Part A is done (stage 4). I'm about to start C1.

Read docs/cutover.md (all of it, including the rollback), deploy/README.md
and docs/decisions.md (decisions 66, 67, 69 and 71) first, then tell me
you're ready.

Keep track of where we are in C1 to C16 and of the gap's length, and tell
me the next step each time. Run the Mac-side commands yourself: C3's
archive sync and decode.py --last (TZ=UTC), scp in C6, and the C9 and C14
mosquitto_sub and mosquitto_pub as admin (the admin certificate is in
~/.config/home-hub/). I run everything on the old Pi and the new Pi, the
physical steps, and anything that reads 1Password (C10's counter-check
under op run). For those, give me the exact command and read back the
output I paste.

Rules: the old logger and the ESP32 must never poll the inverter at the
same time. If we roll back, the ESP32's Ethernet comes out first. Don't run
anything in AWS except the archive sync, and leave the old repo alone
(decode.py is read-only, and runs with PYTHONDONTWRITEBYTECODE=1 from
outside it). Real addresses and the cutover time go in ../data/cutover/,
not the repo.

If a step's output isn't what the runbook expects, stop, say so, and help me
choose: fix it, wait, or roll back. Afterwards, write the C15 docker stats
figures into docs/sizing.md under "On the Pi", fix anything in
docs/cutover.md that turned out wrong, run `make check`, commit and don't
push. Note the cutover time for part E's history import.
```

## Stage 6: the AWS decommission

**Hardware:** none new. Wait until C10 has passed and a day or so of data
looks right in Grafana. Until then, a rollback still gets the old setup
back whole.

**Covers** `docs/cutover.md` part D. You run every AWS and `cdk` command, from
the old repo's `cloud/infrastructure`. The session reads what you paste and
checks it against the runbook's stop conditions before each next step.

```text
Stage 6 of home-hub/docs/hardware-stages.md: the AWS decommission, which is
docs/cutover.md part D. The hub has run since <cutover date> and the data
looks right.

Read docs/cutover.md part D (including "What the CDK code says") and
decisions 67, 69 and 71 in docs/decisions.md first.

I'll run every command in the old repo's cloud/infrastructure and in AWS
myself, and paste the output. Before each next step, check what I pasted
against the runbook: D1's clean checkout and empty diff over every stack;
D4's stop conditions for the diff after setting live_region to ""; D5's
comparisons against D2's records. Say plainly whether to go on or stop, and
why. Remind me that D4 can be undone until D6, and nothing after D6 can.

Rules: don't run anything in AWS, and don't run git or anything else in the
old repo. You only read what I paste. Keep account IDs, ARNs, domains and
key IDs out of the repo and out of your summaries in it.

Afterwards, fix anything in docs/cutover.md part D that turned out wrong,
run `make check`, commit and don't push. Remind me of D12's certificate
renewal check, with the date from acm-before.json.
```

## Stage 7: afterwards

**Hardware:** the hub running. For the import, the Pi reachable over SSH.

**Covers** `docs/cutover.md` part E: the history import, Grafana on the Mac,
the real sizing figures after a week, and later the PV energy block
decision.

```text
Stage 7 of home-hub/docs/hardware-stages.md: docs/cutover.md part E. The
cutover was at <cutover time, UTC>, and counter-check passed.

Read docs/cutover.md part E, decisions 43, 45, 70 and 71, and docs/sizing.md
first.

1. The history import. On the Mac, sync the archive as part E says (aws s3
   sync from the archive is the one AWS call you may make) and run the dry
   run with --before one second after the cutover time and --from
   2026-08-13. Compare each day's records with part E's table of known
   short days, and tell me about any other short or missing day before
   anything is copied. Then give me the rsync and the commands for the Pi,
   which I run, and check the output I paste against the dry run, day by
   day.
2. Grafana on the Mac, reading the Pi's Postgres as analyst over TLS
   (verify-full with the hub's ca.pem), with the provisioned dashboard's
   data source UID (decision 44). The analyst password stays in 1Password:
   give me the step that needs it.
3. Once there's a week of data: the real sizing figures from the router's
   db_* health metrics into docs/sizing.md beside WP6's, and the
   modbus_latency_p95_ms history for the decision on the PV energy block
   (the ESP32 note's TODO). Ask me to decide it.

Rules: don't connect to the inverter, don't use the real 1Password vault,
don't run anything on the Pi yourself, and leave the old repo alone. Keep
addresses and IDs out of the repo. Run `make check`, commit and don't push.
```
