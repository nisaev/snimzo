//! IMMNotificationClient callbacks may run on another thread. Never wait,
//! re-enter the audio engine or attempt to activate a new microphone here.

use super::{
    endpoints::{PropertyKey, DEVICE_STATE_ACTIVE},
    guid, Com, Devices, Endpoint, Guid, Hr, Raw, ROLE_CONSOLE,
};
use std::sync::atomic::{AtomicU32, Ordering};

const IUNKNOWN: Guid = guid(0x00000000_0000_0000_c000_000000000046);
const NOTIFICATION: Guid = guid(0x7991eec9_7e89_4d85_8390_6c703cec60c0);

#[repr(C)]
struct Methods {
    query: unsafe extern "system" fn(*mut Observer, *const Guid, *mut Raw) -> Hr,
    add_ref: unsafe extern "system" fn(*mut Observer) -> u32,
    release: unsafe extern "system" fn(*mut Observer) -> u32,
    state: unsafe extern "system" fn(*mut Observer, *const u16, u32) -> Hr,
    added: extern "system" fn(*mut Observer, *const u16) -> Hr,
    removed: unsafe extern "system" fn(*mut Observer, *const u16) -> Hr,
    default: unsafe extern "system" fn(*mut Observer, i32, i32, *const u16) -> Hr,
    property: extern "system" fn(*mut Observer, *const u16, PropertyKey) -> Hr,
}

#[repr(C)]
pub(super) struct Observer {
    methods: &'static Methods,
    refs: AtomicU32,
    changed: AtomicU32,
    selected: Option<Box<[u16]>>,
}

impl Observer {
    fn new(id: Option<&str>) -> Self {
        Self {
            methods: &METHODS,
            refs: AtomicU32::new(1),
            changed: AtomicU32::new(0),
            selected: id.map(|id| id.encode_utf16().chain([0]).collect()),
        }
    }

    pub fn changed(&self, kind: Endpoint) -> bool {
        self.changed.load(Ordering::Relaxed) & (1 << kind as i32) != 0
    }
}

static METHODS: Methods = Methods {
    query,
    add_ref,
    release,
    state,
    added: ignored,
    removed,
    default,
    property,
};

unsafe extern "system" fn query(this: *mut Observer, iid: *const Guid, out: *mut Raw) -> Hr {
    if out.is_null() || iid.is_null() {
        return 0x8000_4003u32 as i32; // E_POINTER
    }
    if *iid != IUNKNOWN && *iid != NOTIFICATION {
        *out = std::ptr::null_mut();
        return 0x8000_4002u32 as i32; // E_NOINTERFACE
    }
    *out = this.cast();
    add_ref(this);
    0
}

unsafe extern "system" fn add_ref(this: *mut Observer) -> u32 {
    (*this).refs.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe extern "system" fn release(this: *mut Observer) -> u32 {
    let remaining = (*this).refs.fetch_sub(1, Ordering::AcqRel) - 1;
    if remaining == 0 {
        drop(Box::from_raw(this));
    }
    remaining
}

unsafe extern "system" fn default(this: *mut Observer, flow: i32, role: i32, _: *const u16) -> Hr {
    let observer = &*this;
    if role == ROLE_CONSOLE && (flow == 0 || (flow == 1 && observer.selected.is_none())) {
        observer.changed.fetch_or(1 << flow, Ordering::Relaxed);
    }
    0
}

unsafe extern "system" fn state(this: *mut Observer, id: *const u16, state: u32) -> Hr {
    if state != DEVICE_STATE_ACTIVE {
        return removed(this, id);
    }
    0
}

unsafe extern "system" fn removed(this: *mut Observer, id: *const u16) -> Hr {
    let observer = &*this;
    if let Some(selected) = &observer.selected {
        // Stop at the first mismatch or either terminator. The notification
        // may be shorter, and the selected ID has not yet been validated.
        if !id.is_null()
            && selected
                .iter()
                .enumerate()
                .all(|(i, &unit)| unit == *id.add(i) && (unit != 0 || i + 1 == selected.len()))
        {
            observer
                .changed
                .fetch_or(1 << Endpoint::Mic as i32, Ordering::Relaxed);
        }
    }
    0
}
extern "system" fn ignored(_: *mut Observer, _: *const u16) -> Hr {
    0
}
extern "system" fn property(_: *mut Observer, _: *const u16, _: PropertyKey) -> Hr {
    0
}

pub(super) fn register(
    devices: &Com<Devices>,
    microphone_id: Option<&str>,
) -> Result<*mut Observer, String> {
    // RegisterEndpointNotificationCallback does not AddRef. Retain the
    // initial reference until UnregisterEndpointNotificationCallback.
    let observer = Box::into_raw(Box::new(Observer::new(microphone_id)));
    let hr = unsafe { (devices.methods().register)(devices.raw(), observer) };
    if hr < 0 {
        unsafe {
            release(observer);
        }
        return Err(trf!(
            "Не удалось отслеживать смену звуковых устройств (0x{hr:08X}).",
            "Could not monitor audio device changes (0x{hr:08X})."
        ));
    }
    Ok(observer)
}

pub(super) unsafe fn unregister(devices: &Com<Devices>, observer: *mut Observer) {
    // If the server cannot confirm removal, keep this small standalone
    // object alive. It contains no reference to the recorder or audio data.
    if (devices.methods().unregister)(devices.raw(), observer) >= 0 {
        release(observer);
    }
}

#[test]
fn callback_filters_roles_and_tracks_only_the_changed_endpoint() {
    let observer = Box::into_raw(Box::new(Observer::new(None)));
    unsafe {
        let mut iface = std::ptr::null_mut();
        assert_eq!((METHODS.query)(observer, &NOTIFICATION, &mut iface), 0);
        assert_eq!(iface, observer.cast());
        assert_eq!((METHODS.release)(iface.cast()), 1);
        (METHODS.default)(observer, 0, 2, std::ptr::null());
        (METHODS.default)(observer, 1, ROLE_CONSOLE, std::ptr::null());
        assert!((*observer).changed(Endpoint::Mic));
        assert!(!(*observer).changed(Endpoint::System));
        (METHODS.default)(observer, 0, ROLE_CONSOLE, std::ptr::null());
        assert!((*observer).changed(Endpoint::System));
        assert_eq!((METHODS.release)(observer), 0);
    }
}

#[test]
fn selected_input_ignores_new_defaults_but_detects_its_own_removal() {
    let mut observer = Observer::new(Some("input-A"));
    let id = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<_>>();
    unsafe {
        (METHODS.default)(&mut observer, 1, ROLE_CONSOLE, id("input-B").as_ptr());
        (METHODS.removed)(&mut observer, id("input").as_ptr());
        (METHODS.removed)(&mut observer, id("input-A1").as_ptr());
        (METHODS.state)(&mut observer, id("input-A").as_ptr(), DEVICE_STATE_ACTIVE);
        assert!(!observer.changed(Endpoint::Mic));
        (METHODS.state)(&mut observer, id("input-A").as_ptr(), 2);
        assert!(observer.changed(Endpoint::Mic));
        assert!(!observer.changed(Endpoint::System));
    }
}
