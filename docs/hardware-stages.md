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
| 2 | Bench checks on the spare board, part 1 (done 2026-12-31) | Agent, with you at the bench | Stage 1, the spare board, the bench network |
| 3 | Bench checks on the spare board, part 2 (done 2026-12-31) | Agent, with you at the bench | Stage 2 |
| 4 | Ready for the cutover (done 2027-01-01) | You and an agent | Stage 3, the production board, the SSD, the old Pi |
| 5 | The cutover (done 2027-01-01, but PoE) | You, with an agent on the Mac | Stage 4 |
| 6 | The AWS decommission | You, with an agent reviewing | A day or so of good data after stage 5, checked with SQL (part D's D0) |
| 7 | Afterwards | Agent, with you for the Pi | Stage 5 (the import can start before stage 6) |
| 8 | Backups, the replica and Grafana | Agent, with you for the Pi, the NAS and the Mac Studio | The NAS on the LAN |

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
- **Every USB step runs on the bench Mac**, the second Mac that has the
  board (stage 4, step 1), over SSH from the session's Mac, whose USB is
  restricted: flashing, provisioning, `espefuse`, the console, and the SSD.
  Secrets stay on the session's Mac (`docs/cutover.md`, "USB on another
  Mac").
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

- [x] **The parts**: the spare dev board (Waveshare ESP32-S3-ETH, SKU
  28972), the production board with its PoE module (SKU 28771), the SSD
  (Kingston A400 480GB) and its USB-to-SATA adapter (UGREEN), USB-C
  cables, two Ethernet patch cables (one for the bench, one for the PoE
  port), and a USB-C Ethernet adapter for the Mac if its own port is on the
  home LAN.
- [x] **The W5500 pinout** on both boards, against the documentation or
  silkscreen that came with them: the open task at the top of
  `docs/on-device-checks.md`. Write down any difference. Stage 2 changes
  the firmware before its first flash if there is one.
  Done 2026-12-31: no documentation came, and the bench confirmed the pins
  (`docs/on-device-checks.md`).
- [x] **The adapter's chip**: plug the SSD's adapter into the Mac and run
  `system_profiler SPUSBHostDataType` (`SPUSBDataType` before macOS 26).
  Note its vendor and product IDs (`docs/cutover.md`, step A2). ASMedia is
  good. JMicron needs the quirk in step A4.
  Done 2026-12-31: ASMedia (an ASM1153), so A4 needs no quirk. On the Mac
  it linked at 480Mb/s, which is the Mac's port or cable: C4's `lsusb -t`
  checks it runs at USB 3 speed on the Pi.
- [x] **The enclosure**: printed, with ventilation, for the production board.
  Done 2026-12-31.
- [x] **The Mac's tools**: `brew install socat mosquitto` on the Mac that
  runs the cutover, and Raspberry Pi Imager (`brew install --cask
  raspberry-pi-imager`) on the Mac that images the SSD. The ESP toolchain is
  already installed (`docs/toolchain.md`).
  Done 2026-12-31.

## Stage 2: bench checks on the spare board, part 1

**Done 2026-12-31**, with stage 3, in one day: every spare-board check in
`docs/on-device-checks.md` is ticked, with what was seen. The setup and the
prompt below are as first written. For another bench run, use stage 4's
setup and `docs/on-device-checks.md`'s bench section, which have what the
day taught.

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

**Done 2026-12-31** (see stage 2). Two results changed the design: the
signing key changes over USB only, and a retained command is refused only
after a reconnect (decision 72). The key change over USB and the memory
check were finished the same day.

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

**Done 2027-01-01**: part A of `docs/cutover.md`, and the production board's
checks in `docs/on-device-checks.md`. What changed on the way: the old Pi
boots from a USB stick, so A3 changed nothing; A13, A15 and A16 ran during
the bench run, while Colima was up; and the bench network came down before
A12 (decision 73). The setup and the prompt below are as first written.

**Hardware, set up before starting the session:**

1. **Two Macs**, unless yours has no endpoint security software. The **main
   Mac** keeps the repo, the dev stack (Colima), 1Password, the CA folder
   and the AWS login, and the session runs there. The **bench Mac** has no
   endpoint security software: on a Mac that has it, rediscovery's sweep
   looks like a port scan, and the stage 2 run had the board's connections
   blocked (`docs/on-device-checks.md`, "Bench network"). The bench Mac
   needs key-based SSH from the main Mac, `socat` and `espflash` (Homebrew),
   Python with `pyserial` and `esptool`, a `fake-modbus` built for it, and
   the replay day from the archive (`make archive-sync DAYS=20261018`).
   With one Mac, it does both, and the tunnel below isn't needed.
2. **The bench port**, on the bench Mac: an Ethernet port that isn't on the
   home LAN, with **IPv4 off** (System Settings → Network → the port →
   Details… → TCP/IP) and **IPv6 off**. The menu offers only Link-local
   only, so use `sudo networksetup -setv6off "<the port's service name>"`.
   Then **Internet Sharing** from Wi-Fi to it (`docs/on-device-checks.md`,
   "Bench network", step 1).
3. The **production board** (SKU 28771) on **USB-C** to the bench Mac, and
   its Ethernet cabled straight to the bench port, for its short bench run
   only. It's fresh from Waveshare, so its demo firmware stops `espflash`
   resetting it: be ready to hold BOOT, press and release RESET, then
   release BOOT. After its production flash, its Ethernet stays unplugged
   until the cutover.
4. The **SSD** in its adapter, plugged into the bench Mac (or any Mac
   whose restrictions don't get in the way of imaging a disk), with
   Raspberry Pi Imager installed there, for A4. In A4's customisation, the
   SSH key must be the **main Mac's** public key (`~/.ssh/id_*.pub` there),
   since the session's `scp` in C6 and C14 runs from it. Imager's "use my
   key" offers the bench Mac's own. Add both if you want SSH from either.
5. The **old Pi** running the old logger as usual, reachable from the main
   Mac over SSH, for steps A3 and A5. You run everything on it.
6. 1Password, the AWS login (`aws sso login --profile solar`) and the home
   router's admin page to hand: those steps are yours.
7. **Stage 1's open items**, if they're still open: the adapter's chip (A2),
   the printed enclosure, and Mosquitto's clients on the main Mac (`brew
   install mosquitto`, A15).
8. Stay nearby: the session needs you for the `sudo` commands on the bench
   Mac (`fake-modbus` on port 502, a packet capture if wanted), the buttons,
   the cables, and the go-ahead before the first flash.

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
before the cutover"), deploy/README.md, firmware/sigen-esp32/README.md,
docs/security.md, and decisions 65, 68 and 72 in docs/decisions.md.

The hardware is set up as the stage describes: the production board on
USB-C to the bench Mac (ssh <login on the bench Mac>), its Ethernet on the
bench port, with that port's IPv4 and IPv6 off and Internet Sharing on; the
SSD in its adapter on the bench Mac, for A4, which I do there with
Raspberry Pi Imager; and the old Pi reachable over SSH. Stage 1's
open items: <done / what's still open>.

Take me through A2 to A16 in the runbook's order. Run the steps that need no
secrets and don't touch the old Pi yourself: the production board's bench
run, `make image`, pulling and saving the images, the deploy bundle, and
checking the firmware builds. For everything that reads 1Password (A6 to
A11: the passwords, .env, the CA's key, the hub's certificates, the signing
key and the signed production image), and everything on the old Pi or the
router's admin page, give me the exact command or step, and wait while I do
it. Then check the result where you can without the secret (for example,
that the image is signed: espsecure signature_info_v2, and that its key
isn't the bench key).

The bench run, as "Bench network" says for a second Mac:
1. Start the dev stack here (colima start, make dev-up-router), with a
   broker certificate that names the bench address. Tunnel the broker to
   the bench Mac's loopback (ssh -N -R), and relay it there with socat from
   the bench address. Run anything long-lived on the bench Mac as
   `ssh -tt <bench Mac> 'exec …'`, so stopping it here stops it there.
2. fake-modbus and any packet capture need root on the bench Mac: give me
   the sudo commands, and wait. fake-modbus's control port is its bind port
   + 1, so 127.0.0.1:503 with --bind <bench address>:502.
3. Before the board's Ethernet goes in, show me `netstat -anp tcp | grep
   LISTEN` on the bench Mac (not lsof: without sudo it misses root's
   sockets). Every listener must be loopback or the bench address, never *.
4. Flash and provision it with the bench build and its throwaway key, as for
   the spare. Use `espflash --after hard-reset`, and open the console
   without a reset: a console that resets the board straight after an
   `--after no-reset` write can lock up the USB link until a power cycle.

The production flash is on the bench Mac too, with the board's Ethernet
unplugged: every USB step runs there, because this Mac's USB is
restricted. Follow docs/cutover.md, "USB on another Mac": copy A11's signed
image, bootloader.bin and partitions.bin over, and flash there. The
provisioning record holds the device's key and needs the CA's key from
1Password, so I make it here with scripts/provision --out; then you copy it
over, write it to the mailbox, and delete both copies. Decision 72: the
image signed with the vault's key, written at ota_0 with nvs and otadata
erased, is the only key the board trusts over the air from then on; a key
change, or a lost key, means a USB flash.

Rules: never connect to the real inverter. The production board's bench run
is on the bench network only, and after its production flash its Ethernet
stays unplugged. Its first boot burns an eFuse: show me espefuse.py summary
and wait for my go-ahead before its first flash. Don't use the real
1Password vault yourself. Don't run anything on the old Pi. Never publish a
retained message on cmd/ (decision 72). Leave the old repo alone. The repo
is public: real addresses, MACs, hostnames and IDs go in ../data/cutover/
and the ignored .env files, never in the repo. Tell me when you need me to
move a cable, press a button, power-cycle the board or type a sudo
password, and wait.

Tick the production board's boxes in docs/on-device-checks.md. Fix
docs/cutover.md wherever a step turns out wrong, run `make check`, commit,
and don't push. At the end, stop everything you started (the tunnel, the
bench Mac's relay and image server, Colima), tell me what to stop myself
and to turn Internet Sharing off, and list what's ready and what isn't,
checked against part A.
```

## Stage 5: the cutover

**Done 2027-01-01**, all but PoE: part C of `docs/cutover.md`, with a gap
of 35m 34s. The board got no power from its PoE switch port at C9, so it
runs from USB-C at a router port until that's fixed (an open task in
`docs/on-device-checks.md`). What changed on the way is in the runbook's
C steps and decision 74: the agent ran the commands on both Pis and the
USB Mac too, the new Pi's `sudo` needs a password, and the memory limits
needed `cgroup_enable=memory`. The setup and the prompt below are as
first written.

**Hardware, set up before starting the session:**

1. Everything from stage 4, ready: the SSD imaged and unplugged, the
   production board flashed, provisioned and unplugged, in its enclosure
   near the inverter with its patch cable run to the PoE port but not
   plugged in (that's C9), and the bundle,
   images and production image in `../data/cutover/`.
2. Time for the gap: about half an hour from C1 to C9, then an hour or so
   of checks. Start just before the old logger's hourly rotation (about :55
   local time on 2027-01-01, a little later each hour: `docs/cutover.md`,
   C1).
3. The main Mac where it can reach the Pi: it has 1Password, the CA folder
   and the `admin` certificate. The bench network and the tunnel aren't
   needed: from C9 the board is on the home LAN, with the Pi and the
   inverter.
4. For C11's fallback, and the console if C14's update is refused, the
   bench Mac, since every USB step runs there. It's a desktop, so the board
   goes to it: Ethernet out first (which powers it off), then USB-C at the
   bench Mac. The `--settings-only` record is made on the main Mac with
   `--out` and written there (`docs/cutover.md`, "USB on another Mac").
5. Expect that a Mac with endpoint security on the home LAN may raise an
   alert if the board ever loses the inverter for 120s: rediscovery then
   sweeps the LAN's /24 for port 502, which looks like a port scan (stage
   2). The board never needs that Mac, so the hub isn't affected, but a
   sweep means something's wrong, and the session treats it as a reason to
   stop.

**Covers** `docs/cutover.md` part C. You do the physical steps and everything
on the Pi, in AWS and in 1Password. The session runs the Mac-side steps,
reads output, and keeps track of the time and the order.

```text
Stage 5 of home-hub/docs/hardware-stages.md: the cutover, which is
docs/cutover.md part C. Part A is done (stage 4). I'm about to start C1.

Read docs/cutover.md (all of it, including the rollback), deploy/README.md
and docs/decisions.md (decisions 66, 67, 69, 71 and 72) first, then tell me
you're ready.

Keep track of where we are in C1 to C16 and of the gap's length, and tell
me the next step each time. Run the Mac-side commands yourself: C3's
archive sync and decode.py --last (TZ=UTC), scp in C6, and the C9 and C14
mosquitto_sub and mosquitto_pub as admin (the admin certificate is in
~/.config/home-hub/). I run everything on the old Pi and the new Pi, the
physical steps, and anything that reads 1Password (C10's counter-check
under op run). For those, give me the exact command and read back the
output I paste. My 1Password vault for the hub is <vault> (the runbook's
placeholder; the scripts take it as VAULT).

Decision 72 matters twice. C14's smoke-test update is signed with the
vault's key, the one the board trusts; if it's refused with a signature
error, only a USB flash fixes it, so stop and tell me rather than retry.
And never publish a retained message on cmd/ or ha/sigen_inverter/set:
a retained command published while the board is connected is acted on.

Every USB step (C11's fallback, and the console) runs on the bench Mac
(ssh <login on the bench Mac>), with the board taken to it: this Mac's USB
is restricted. Make any provisioning record here with --out, and follow
docs/cutover.md, "USB on another Mac".

Rules: the old logger and the ESP32 must never poll the inverter at the
same time. If we roll back, the ESP32's Ethernet comes out first. If the
board's log or health shows a rediscovery sweep (modbus_rediscoveries
counting), treat it as a stop condition. Don't run anything in AWS except
the archive sync, and leave the old repo alone (decode.py is read-only, and
runs with PYTHONDONTWRITEBYTECODE=1 from outside it). Real addresses and
the cutover time go in ../data/cutover/, not the repo.

If a step's output isn't what the runbook expects, stop, say so, and help me
choose: fix it, wait, or roll back. Afterwards, write the C15 docker stats
figures into docs/sizing.md under "On the Pi", fix anything in
docs/cutover.md that turned out wrong, run `make check`, commit and don't
push. Note the cutover time for part E's history import.
```

## Stage 6: the AWS decommission

**Hardware:** none new. Wait until C10 has passed and D0's check of a day
or so of data has (`docs/cutover.md` part D: SQL on the Pi, since Grafana
waits for stage 8). D0 passed on 2027-01-02. Until then, a rollback still gets the old setup back
whole.

**Covers** `docs/cutover.md` part D. You run every AWS and `cdk` command, from
the old repo's `cloud/infrastructure`. The session reads what you paste and
checks it against the runbook's stop conditions before each next step.

```text
Stage 6 of home-hub/docs/hardware-stages.md: the AWS decommission, which is
docs/cutover.md part D. The hub has run since <cutover date> and D0's
check passed.

Read docs/cutover.md part D (including "What the CDK code says") and
decisions 67, 69, 71 and 76 in docs/decisions.md first.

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

**Covers** `docs/cutover.md` part E: the history import, the real sizing
figures after a week, and later the PV energy block decision. Grafana isn't
here: it's stage 8.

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
2. Once there's a week of data: the real sizing figures from the router's
   db_* health metrics into docs/sizing.md beside WP6's, and the
   modbus_latency_p95_ms history for the decision on the PV energy block
   (the ESP32 note's TODO). Ask me to decide it.

Rules: don't connect to the inverter, don't use the real 1Password vault,
don't run anything on the Pi yourself, and leave the old repo alone. Keep
addresses and IDs out of the repo. Run `make check`, commit and don't push.
```

## Stage 8: backups, the replica and Grafana

**Hardware:** the NAS on the LAN, and the Mac Studio.

**Covers** decision 76, in this order, with each step working before the
next:

1. **Backups**: `pgBackRest` on the hub, to the NAS, with incremental
   backups and continuous WAL archiving, and Home Assistant's `/config`.
2. **A restore on the Mac Studio**: the latest backup plus the archived WAL,
   into a Postgres with the hub's TimescaleDB and PG versions. That's the
   replica, restored again whenever there's something to look at.
3. **Grafana on the Mac Studio**, reading the replica, with the provisioned
   dashboard (decision 44).
4. **Closing `analyst`'s LAN access on the Pi**: `pg_hba.conf`'s `hostssl`
   rule, `PG_HBA_ANALYST_ADDRESS` and the published `PG_PORT`.

Open question 21 comes first: its answers depend on the NAS, so settle them
with Zach before anything is written. This runbook gets a part for the steps
once they're known.
