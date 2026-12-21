# Decisions

Things decided while building that the design notes don't cover. Newest last.
Each entry says what was decided, why, and which work package made it.

## 1. The firmware's logic lives in its own workspace crate (WP0)

`devices/sigen-core` holds the inverter firmware's logic and is a member of the
workspace. The ESP32 app in `firmware/sigen-esp32` stays outside the workspace,
because of its own target and toolchain, and depends on `sigen-core` and
`telemetry-spec` by path.

**Why:** the logic can be tested with plain `cargo test` on a desktop, and
`history-import` can use the same rename table as the firmware.

Future devices follow the same pattern: a `devices/<name>-core` and
`firmware/<name>` pair.

## 2. A Makefile, not a justfile (WP0)

The task runner is `make`. Where the build plan says `just <target>`, run
`make <target>`.

**Why:** `make` is already on every machine that will build this, and `just`
would be one more thing to install. The targets are short enough that `make`'s
quirks don't matter.

## 3. `make check` verifies formatting, and doesn't rewrite files (WP0)

`check` runs `cargo fmt --all --check`, so it fails on unformatted code and
never changes the tree. `make fmt` applies the formatting.

**Why:** a check that edits files can pass while leaving uncommitted changes
behind.

## 4. `unsafe_code` is forbidden across the workspace (WP0)

Set in `[workspace.lints]`. A crate opts in with `[lints] workspace = true`.

**Why:** nothing in the workspace needs it. The ESP32 app is outside the
workspace and sets its own lints, since it may need `unsafe` for ESP-IDF calls.
