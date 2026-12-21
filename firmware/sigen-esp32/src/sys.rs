//! The few ESP-IDF calls `esp-idf-svc` doesn't wrap. Every `unsafe` block in
//! the firmware is here, each with its reason.

use std::ffi::c_void;
use std::ptr::NonNull;

use esp_idf_svc::handle::RawHandle;
use esp_idf_svc::mqtt::client::EspMqttClient;
use esp_idf_svc::partition::EspPartition;
use esp_idf_svc::sys::{self, EspError, esp};

/// Free heap in bytes, internal RAM and PSRAM together.
pub fn free_heap_bytes() -> u64 {
    // SAFETY: no arguments, and it only reads the heap's counters.
    u64::from(unsafe { sys::esp_get_free_heap_size() })
}

/// The MAC address ESP-IDF assigns to Ethernet, derived from the chip's
/// factory MAC in eFuse. The W5500 has none of its own.
pub fn ethernet_mac() -> Result<[u8; 6], EspError> {
    let mut mac = [0u8; 6];
    // SAFETY: `mac` is the 6 bytes the call writes.
    esp!(unsafe { sys::esp_read_mac(mac.as_mut_ptr(), sys::esp_mac_type_t_ESP_MAC_ETH) })?;
    Ok(mac)
}

/// The flash mailbox: the first sector of the `spare` partition, where
/// `scripts/provision` writes a provisioning record over USB.
pub struct Mailbox(EspPartition);

impl Mailbox {
    /// The `spare` partition, if the flashed table has it.
    pub fn open() -> Result<Option<Self>, EspError> {
        // SAFETY: `EspPartition::new` is unsafe because two handles on one
        // partition could write it at once. This is the only handle on
        // `spare`, opened once at boot, before any other task runs.
        Ok(unsafe { EspPartition::new("spare") }?.map(Self))
    }

    /// Reads the start of the sector into `buf`.
    pub fn read(&mut self, buf: &mut [u8]) -> Result<(), EspError> {
        self.0.read(0, buf)
    }

    /// Erases the sector, which leaves it `0xFF`: no record.
    pub fn erase(&mut self) -> Result<(), EspError> {
        self.0.erase(0, device_provision::SECTOR)
    }
}

/// A zeroed allocation in PSRAM, for the ring buffer. It's never freed in
/// practice: the buffer lives as long as the firmware.
pub struct PsramBuffer {
    ptr: NonNull<u8>,
    len: usize,
}

impl PsramBuffer {
    /// `len` bytes of PSRAM, or `None` if there isn't that much free.
    pub fn new(len: usize) -> Option<Self> {
        // SAFETY: a plain allocation. A null result is handled below, and
        // the memory is zeroed, so it's initialised as `u8`s.
        let raw = unsafe { sys::heap_caps_calloc(len, 1, sys::MALLOC_CAP_SPIRAM) };
        NonNull::new(raw.cast::<u8>()).map(|ptr| Self { ptr, len })
    }
}

impl AsRef<[u8]> for PsramBuffer {
    fn as_ref(&self) -> &[u8] {
        // SAFETY: `ptr` is a live allocation of `len` initialised bytes,
        // owned by `self`, and this borrow is tied to `&self`.
        unsafe { std::slice::from_raw_parts(self.ptr.as_ptr(), self.len) }
    }
}

impl AsMut<[u8]> for PsramBuffer {
    fn as_mut(&mut self) -> &mut [u8] {
        // SAFETY: as above, and `&mut self` makes this the only borrow.
        unsafe { std::slice::from_raw_parts_mut(self.ptr.as_ptr(), self.len) }
    }
}

impl Drop for PsramBuffer {
    fn drop(&mut self) {
        // SAFETY: `ptr` came from `heap_caps_calloc` and is freed once.
        unsafe { sys::heap_caps_free(self.ptr.as_ptr().cast()) }
    }
}

/// The OTA state of the running image and the other slot, read straight
/// from ESP-IDF.
///
/// `esp-idf-svc`'s `EspOta::get_running_slot` also reads each image's
/// description into a `FirmwareInfo` whose version holds at most 24
/// characters, and fails on a longer one. Start-up must never fail on that,
/// so this reads only the states.
#[derive(Debug)]
pub struct OtaSlots {
    /// The running partition's label, such as `ota_0`.
    pub running: String,
    /// The running image is new and hasn't been marked valid.
    pub pending_verify: bool,
    /// The other slot holds an image that was rolled back or failed to
    /// verify.
    pub other_invalid: bool,
}

/// Reads [`OtaSlots`].
pub fn ota_slots() -> OtaSlots {
    // SAFETY: these return pointers into ESP-IDF's static partition table, or
    // null. The running partition always exists, but it's checked anyway.
    let (running, invalid) = unsafe {
        (
            sys::esp_ota_get_running_partition().as_ref(),
            sys::esp_ota_get_last_invalid_partition(),
        )
    };
    let mut state: sys::esp_ota_img_states_t = 0;
    let pending_verify = running.is_some_and(|partition| {
        // SAFETY: `partition` is a live table entry and `state` is written.
        let err = unsafe { sys::esp_ota_get_state_partition(partition, &mut state) };
        err == sys::ESP_OK
            && (state == sys::esp_ota_img_states_t_ESP_OTA_IMG_PENDING_VERIFY
                || state == sys::esp_ota_img_states_t_ESP_OTA_IMG_NEW)
    });
    let label = running.map_or_else(
        || "unknown".to_owned(),
        |partition| c_string(&partition.label),
    );
    OtaSlots {
        running: label,
        pending_verify,
        other_invalid: !invalid.is_null(),
    }
}

/// A NUL-terminated C string field.
pub fn c_string(field: &[core::ffi::c_char]) -> String {
    // `c_char` is `u8` on the Xtensa ESP32-S3, but `i8` on most targets.
    #[allow(clippy::unnecessary_cast)]
    let bytes: Vec<u8> = field
        .iter()
        .map(|&c| c as u8)
        .take_while(|&b| b != 0)
        .collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

/// A message that arrived on a subscription.
#[derive(Debug)]
pub struct Incoming {
    /// Its topic.
    pub topic: String,
    /// Its payload.
    pub payload: Vec<u8>,
    /// Whether the broker sent it as a retained message.
    pub retained: bool,
}

/// What [`on_mqtt_data`] calls for each message, on the MQTT client's task.
pub type IncomingSink = Box<dyn Fn(Incoming) + Send>;

/// Calls `sink` with every message the client receives, and its retain
/// flag.
///
/// `esp-idf-svc`'s event type doesn't expose the retain flag, and the
/// firmware must drop retained commands (spec: *Topic layout*), so this
/// registers a second handler for `MQTT_EVENT_DATA` that reads it from
/// ESP-IDF's event directly. Register it before subscribing to anything, so
/// it can't miss a message. A message split over several events (bigger
/// than the client's buffer) is dropped: commands are far smaller.
pub fn on_mqtt_data(client: &EspMqttClient<'static>, sink: IncomingSink) -> Result<(), EspError> {
    // Lives as long as the client, which is as long as the firmware.
    let arg = Box::into_raw(Box::new(sink)).cast::<c_void>();
    // SAFETY: the handle is the live client's. `arg` is a leaked `Box`, so it
    // stays valid for every call of the handler, which only reads it.
    esp!(unsafe {
        sys::esp_mqtt_client_register_event(
            client.handle(),
            sys::esp_mqtt_event_id_t_MQTT_EVENT_DATA,
            Some(mqtt_data_handler),
            arg,
        )
    })
}

extern "C" fn mqtt_data_handler(
    arg: *mut c_void,
    _base: sys::esp_event_base_t,
    _id: i32,
    data: *mut c_void,
) {
    // SAFETY: `arg` is the sink leaked in `on_mqtt_data`, never freed, and
    // only this handler, on the client's one task, uses it.
    // `data` is the event ESP-IDF is dispatching, valid for this call.
    let (sink, event) = unsafe {
        let Some(event) = data.cast::<sys::esp_mqtt_event_t>().as_ref() else {
            return;
        };
        (&*arg.cast::<IncomingSink>(), event)
    };
    let len = |n: i32| usize::try_from(n).unwrap_or(0);
    if event.data_len < event.total_data_len || event.current_data_offset != 0 {
        log::warn!(
            "dropped a {}-byte MQTT message: too big for the client's buffer",
            event.total_data_len
        );
        return;
    }
    if event.topic.is_null() {
        return;
    }
    // SAFETY: ESP-IDF gives the topic and payload as pointer and length,
    // valid for this call. They're copied before it returns.
    let (topic, payload) = unsafe {
        let topic = std::slice::from_raw_parts(event.topic.cast::<u8>(), len(event.topic_len));
        let payload = if event.data.is_null() {
            &[][..]
        } else {
            std::slice::from_raw_parts(event.data.cast::<u8>(), len(event.data_len))
        };
        (topic.to_vec(), payload.to_vec())
    };
    sink(Incoming {
        topic: String::from_utf8_lossy(&topic).into_owned(),
        payload,
        retained: event.retain,
    });
}
