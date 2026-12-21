//! OTA updates, rollback, and the board's `System`.
//!
//! **An update** (note: *Firmware*, "OTA: triggered by a command") runs on
//! its own thread, so the main loop keeps polling and publishing, and keeps
//! feeding the watchdog, while it downloads:
//!
//! 1. The engine has already checked the command: not retained, the spec's
//!    `{"ota": …}`, and a URL in this device's folder on the firmware server.
//! 2. Refuse if the running image isn't valid yet (writing the other slot
//!    would overwrite the image it would roll back to), or if an update is
//!    already running.
//! 3. Download over plain HTTP. The response must be 200 with a
//!    `Content-Length`, and the body exactly that long.
//! 4. Check the image's header as soon as it arrives: it must be this
//!    firmware (`sigen-esp32`) at the version the command names.
//! 5. Write it to the inactive slot as it arrives, hashing it on the way.
//! 6. Check the SHA-256 against the command's. Only then let ESP-IDF check
//!    the image (`esp_ota_end`) and make it the boot slot.
//! 7. Ask the main loop to reboot, which says `offline` first. The new image
//!    boots "pending verify".
//!
//! Any failure leaves the boot slot as it was, and the running image carries
//! on.
//!
//! **Rollback.** A pending-verify image is checked by
//! [`ImageCheck`](sigen_core::validate::ImageCheck) on every pass of the main
//! loop (decision 49): valid after 5 healthy minutes, rolled back if it isn't
//! 30 minutes after boot. Short of that, the bootloader rolls it back if it
//! resets first, from the watchdog or a panic.

use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use anyhow::{Context, bail, ensure};
use esp_idf_svc::hal::reset::ResetReason;
use esp_idf_svc::http::Method;
use esp_idf_svc::http::client::{Configuration, EspHttpConnection, FollowRedirectsPolicy};
use esp_idf_svc::ota::{EspFirmwareInfoLoad, EspOta};
use sha2::{Digest, Sha256};
use sigen_core::io::{OtaState, System};
use telemetry_spec::OtaCommand;

use crate::sys;

/// How long the download waits on the server before giving up.
const HTTP_TIMEOUT: Duration = Duration::from_secs(10);

/// Bytes read from the server at a time.
const CHUNK: usize = 4096;

/// Enough of the image for its header, segment header and app description
/// (288 bytes).
const HEADER_BYTES: usize = 512;

/// The update thread's stack.
const STACK: usize = 12 * 1024;

/// OTA state shared by the engine's `System`, the update thread and the main
/// loop.
#[derive(Clone)]
pub struct Ota {
    ota: Arc<Mutex<EspOta>>,
    state: Arc<AtomicU8>,
    running: Arc<AtomicBool>,
    reboot: Arc<AtomicBool>,
}

fn encode(state: OtaState) -> u8 {
    match state {
        OtaState::Ok => 0,
        OtaState::PendingVerify => 1,
        OtaState::RolledBack => 2,
    }
}

fn decode(raw: u8) -> OtaState {
    match raw {
        1 => OtaState::PendingVerify,
        2 => OtaState::RolledBack,
        _ => OtaState::Ok,
    }
}

impl Ota {
    /// Reads the running image's state from `otadata`.
    ///
    /// - **Pending verify**: the image is new since the last update and
    ///   hasn't marked itself valid.
    /// - **Rolled back**: it's valid, and the other slot holds an image the
    ///   bootloader reverted (or one that failed to verify). That lasts until
    ///   the next update overwrites the other slot, so `ota_state` says the
    ///   last update was rolled back.
    /// - **Ok** otherwise, including the image written over USB, which the
    ///   bootloader marks valid on its first boot.
    pub fn open() -> anyhow::Result<Self> {
        let ota = EspOta::new()?;
        let slots = sys::ota_slots();
        let state = if slots.pending_verify {
            OtaState::PendingVerify
        } else if slots.other_invalid {
            OtaState::RolledBack
        } else {
            OtaState::Ok
        };
        log::info!("running from {}: {}", slots.running, state.as_str());
        Ok(Self {
            ota: Arc::new(Mutex::new(ota)),
            state: Arc::new(AtomicU8::new(encode(state))),
            running: Arc::new(AtomicBool::new(false)),
            reboot: Arc::new(AtomicBool::new(false)),
        })
    }

    /// The running image's state.
    pub fn state(&self) -> OtaState {
        decode(self.state.load(Ordering::SeqCst))
    }

    /// Whether a downloaded image is waiting for the reboot that starts it.
    pub fn reboot_requested(&self) -> bool {
        self.reboot.load(Ordering::SeqCst)
    }

    /// Marks the running image valid, so the bootloader keeps it. Returns
    /// whether it worked: if not, the caller tries again.
    pub fn mark_valid(&self) -> bool {
        let result = self
            .ota
            .lock()
            .map_err(|_| anyhow::anyhow!("the OTA lock is poisoned"))
            .and_then(|mut ota| Ok(ota.mark_running_slot_valid()?));
        match result {
            Ok(()) => {
                log::warn!("the new image has proved itself: marked valid");
                self.state.store(encode(OtaState::Ok), Ordering::SeqCst);
                true
            }
            // It stays pending until a retry works, or a reset rolls it back.
            Err(error) => {
                log::error!("couldn't mark the new image valid: {error}");
                false
            }
        }
    }

    /// Marks the running image invalid and reboots into the previous one.
    /// Only returns if that isn't possible.
    pub fn roll_back(&self) {
        log::error!("the new image didn't prove itself in time: rolling back");
        if let Ok(mut ota) = self.ota.lock() {
            let error = ota.mark_running_slot_invalid_and_reboot();
            log::error!("couldn't roll back: {error}");
        }
    }

    fn start(&self, command: &OtaCommand) -> Result<(), String> {
        if self.state() == OtaState::PendingVerify {
            return Err(
                "the running image hasn't been marked valid yet, and an update would overwrite \
                 the image it rolls back to"
                    .to_owned(),
            );
        }
        if self.reboot_requested() {
            return Err("an update is already waiting for its reboot".to_owned());
        }
        if self.running.swap(true, Ordering::SeqCst) {
            return Err("an update is already running".to_owned());
        }
        let this = self.clone();
        let command = command.clone();
        let spawned = thread::Builder::new()
            .name("ota".to_owned())
            .stack_size(STACK)
            .spawn(move || {
                match this.install(&command) {
                    Ok(()) => {
                        log::warn!(
                            "version {} is installed: rebooting into it",
                            command.version
                        );
                        this.reboot.store(true, Ordering::SeqCst);
                    }
                    Err(error) => {
                        log::error!("the update to {} failed: {error:#}", command.version)
                    }
                }
                this.running.store(false, Ordering::SeqCst);
            });
        if let Err(error) = spawned {
            self.running.store(false, Ordering::SeqCst);
            return Err(format!("couldn't start the update thread: {error}"));
        }
        Ok(())
    }

    /// Steps 3 to 6 of the module docs.
    fn install(&self, command: &OtaCommand) -> anyhow::Result<()> {
        let mut http = EspHttpConnection::new(&Configuration {
            timeout: Some(HTTP_TIMEOUT),
            buffer_size: Some(CHUNK),
            // A redirect could lead outside the folder the command was
            // checked against (decision 30).
            follow_redirects_policy: FollowRedirectsPolicy::FollowNone,
            ..Default::default()
        })?;
        http.initiate_request(Method::Get, &command.url, &[])?;
        http.initiate_response()?;
        let status = http.status();
        ensure!(status == 200, "the firmware server answered {status}");
        let length: usize = http
            .header("Content-Length")
            .context("the response has no Content-Length")?
            .trim()
            .parse()
            .context("the response's Content-Length isn't a number")?;

        let mut ota = self
            .ota
            .lock()
            .map_err(|_| anyhow::anyhow!("the OTA lock is poisoned"))?;
        // Erases only what the image needs. ESP-IDF refuses an image bigger
        // than the slot.
        let mut update = ota
            .initiate_update_with_known_size(length)
            .context("couldn't start writing the inactive slot")?;
        let mut hasher = Sha256::new();
        let mut header = Vec::with_capacity(HEADER_BYTES);
        let mut header_checked = false;
        let mut received = 0usize;
        let mut buf = vec![0u8; CHUNK];
        loop {
            let n = http.read(&mut buf)?;
            if n == 0 {
                break;
            }
            let chunk = &buf[..n];
            received += n;
            ensure!(
                received <= length,
                "the server sent more than its Content-Length"
            );
            if !header_checked {
                let room = HEADER_BYTES.saturating_sub(header.len());
                header.extend_from_slice(&chunk[..chunk.len().min(room)]);
                if let Some(info) = EspFirmwareInfoLoad.fetch_native(&header) {
                    check_header(
                        sys::c_string(&info.app_desc.project_name),
                        sys::c_string(&info.app_desc.version),
                        command,
                    )?;
                    header_checked = true;
                }
            }
            hasher.update(chunk);
            update.write(chunk)?;
        }
        ensure!(
            received == length,
            "the download stopped after {received} of {length} bytes"
        );
        ensure!(header_checked, "the image is too short to have a header");
        let digest = hex(&hasher.finalize());
        // `Sha256Hex` is always lowercase, like `hex`.
        if digest != command.sha256.as_str() {
            bail!("the image's SHA-256 doesn't match the command's");
        }
        // Dropping `update` on any error above aborts it and leaves the boot
        // slot alone. Now ESP-IDF checks the image itself, then boots it.
        update
            .finish()
            .context("ESP-IDF rejected the image")?
            .activate()
            .context("couldn't make the new image the boot slot")?;
        Ok(())
    }
}

/// The image must be this firmware, at the version the command names, so a
/// file put in the wrong folder or under the wrong name is refused.
fn check_header(project: String, version: String, command: &OtaCommand) -> anyhow::Result<()> {
    let ours = env!("CARGO_PKG_NAME");
    ensure!(project == ours, "the image is `{project}`, not `{ours}`");
    ensure!(
        version == command.version,
        "the image is version {version}, but the command says {}",
        command.version
    );
    Ok(())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The board, for the engine.
pub struct EspSystem {
    ota: Ota,
}

impl EspSystem {
    /// Reports `ota`'s state and starts its updates.
    pub fn new(ota: Ota) -> Self {
        Self { ota }
    }
}

impl System for EspSystem {
    fn free_heap_bytes(&self) -> u64 {
        sys::free_heap_bytes()
    }

    /// ESP-IDF's reason in snake case: `power_on`, `software`, `panic`,
    /// `task_watchdog`, `brownout` and so on.
    fn reset_reason(&self) -> String {
        snake_case(&format!("{:?}", ResetReason::get()))
    }

    fn ota_state(&self) -> OtaState {
        self.ota.state()
    }

    fn start_ota(&mut self, command: &OtaCommand) -> Result<(), String> {
        self.ota.start(command)
    }
}

/// `PowerOn` → `power_on`, `TaskWatchdog` → `task_watchdog`, and an
/// acronym stays one word: `USBPeripheral` → `usb_peripheral`, `JTAG` →
/// `jtag`.
fn snake_case(name: &str) -> String {
    let chars: Vec<char> = name.chars().collect();
    let mut out = String::with_capacity(name.len() + 4);
    for (i, &c) in chars.iter().enumerate() {
        if c.is_ascii_uppercase() && i > 0 {
            let after_lower = chars[i - 1].is_ascii_lowercase();
            let ends_acronym = chars[i - 1].is_ascii_uppercase()
                && chars.get(i + 1).is_some_and(char::is_ascii_lowercase);
            if after_lower || ends_acronym {
                out.push('_');
            }
        }
        out.push(c.to_ascii_lowercase());
    }
    out
}
