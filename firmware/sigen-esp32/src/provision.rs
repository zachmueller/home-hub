//! The flash mailbox, read once at boot (decisions 58 and 63).
//!
//! `scripts/provision` writes a provisioning record over USB into the first
//! sector of `spare`: the device's client certificate and key, and perhaps
//! its Modbus host and sample period. NVS is encrypted with a key only the
//! chip knows, so this is the only way in. Here the record's values are
//! written to NVS and read back, and only then is the sector erased, so the
//! plaintext stays in flash until the next boot at most, and a failed write
//! is tried again on the boot after. A record that's damaged or unreadable
//! is erased straight away: it can't be used, and it may hold a key.
//!
//! The log says which keys were set, never their values.

use device_provision::{Key, Record, SECTOR};

use crate::store::NvsStore;
use crate::sys::Mailbox;

/// Applies the record in the mailbox, if there is one.
pub fn apply(store: &mut NvsStore) {
    let mut mailbox = match Mailbox::open() {
        Ok(Some(mailbox)) => mailbox,
        Ok(None) => {
            log::error!("the partition table has no `spare`, so no mailbox to provision from");
            return;
        }
        Err(error) => {
            log::error!("couldn't open the provisioning mailbox: {error}");
            return;
        }
    };
    let mut sector = vec![0u8; SECTOR];
    if let Err(error) = mailbox.read(&mut sector) {
        log::error!("couldn't read the provisioning mailbox: {error}");
        return;
    }
    let outcome = Record::decode(&sector);
    // Clear the copy in RAM as soon as it's been parsed.
    sector.fill(0);
    match outcome {
        Ok(None) => {}
        Ok(Some(record)) => {
            let keys: Vec<&str> = record.keys().map(Key::name).collect();
            match store.apply(&record) {
                Ok(()) => {
                    log::warn!("provisioned from the mailbox: {}", keys.join(", "));
                    erase(&mut mailbox);
                }
                Err(error) => {
                    log::error!("provisioning failed, will try again on the next boot: {error}");
                }
            }
        }
        Err(error) => {
            log::error!("{error}: erasing it. Provision the board again");
            erase(&mut mailbox);
        }
    }
}

fn erase(mailbox: &mut Mailbox) {
    if let Err(error) = mailbox.erase() {
        log::error!("couldn't erase the provisioning mailbox: {error}");
    }
}
