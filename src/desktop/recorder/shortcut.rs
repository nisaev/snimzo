//! A passive Ctrl+Shift+F11 grab on a private XCB connection. The recorder
//! polls only that connection between FFmpeg status reads. No event mask,
//! global error handler or keyboard hook is installed.

use std::{
    ffi::{c_char, c_int, c_void, CString},
    ptr::{null_mut, NonNull},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
};

const F11: u32 = 0xffc8;
const SHIFT_CONTROL: u8 = 1 | 4;
const ASYNC: u8 = 1;
const KEY_PRESS: u8 = 2;
const MAPPING_NOTIFY: u8 = 34;

// Associate the availability indication with this recording, including
// while the previous window is still processing its last status update.
static OWNER: Mutex<Option<Arc<AtomicBool>>> = Mutex::new(None);

pub fn stop_shortcut_available(stop: &Arc<AtomicBool>) -> bool {
    !stop.load(Ordering::Acquire)
        && OWNER
            .lock()
            .is_ok_and(|owner| owner.as_ref().is_some_and(|s| Arc::ptr_eq(s, stop)))
}

type Raw = *mut c_void;

#[repr(C)]
struct Cookie {
    sequence: u32,
}

// The X11 setup record stores its core keycode range after the first 34
// bytes. The screen iterator below follows xcb_screen_iterator_t.
#[repr(C)]
struct Setup {
    prefix: [u8; 34],
    min_keycode: u8,
    max_keycode: u8,
}

#[repr(C)]
struct Screens {
    data: *const Screen,
    remaining: c_int,
    index: c_int,
}

#[repr(C)]
struct Screen {
    root: u32,
    fields: [u32; 4],
    width: u16,
    height: u16,
}

#[repr(C)]
struct MapReply {
    response: u8,
    stride: u8,
    sequence: u16,
    words: u32,
    padding: [u8; 24],
}

#[repr(C)]
struct Event {
    response: u8,
    detail: u8,
    sequence: u16,
    time_or_mapping: [u8; 4],
    root: u32,
    event: u32,
    child: u32,
    positions: [i16; 4],
    state: u16,
    same_screen: u8,
    padding: u8,
}

const _: [(); 32] = [(); size_of::<MapReply>()];
const _: [(); 32] = [(); size_of::<Event>()];

#[link(name = "xcb")]
unsafe extern "C" {
    fn xcb_connect(name: *const c_char, screen: *mut c_int) -> Raw;
    fn xcb_connection_has_error(connection: Raw) -> c_int;
    fn xcb_disconnect(connection: Raw);
    fn xcb_get_setup(connection: Raw) -> Raw;
    fn xcb_setup_roots_iterator(setup: Raw) -> Screens;
    fn xcb_screen_next(screens: *mut Screens);
    fn xcb_get_keyboard_mapping(connection: Raw, first: u8, count: u8) -> Cookie;
    fn xcb_get_modifier_mapping(connection: Raw) -> Cookie;
    fn xcb_wait_for_reply(connection: Raw, sequence: u32, error: *mut Raw) -> Raw;
    fn xcb_grab_key_checked(
        connection: Raw,
        owner_events: u8,
        window: u32,
        modifiers: u16,
        key: u8,
        pointer_mode: u8,
        keyboard_mode: u8,
    ) -> Cookie;
    fn xcb_request_check(connection: Raw, cookie: Cookie) -> Raw;
    fn xcb_poll_for_event(connection: Raw) -> Raw;
}

unsafe extern "C" {
    fn free(memory: Raw);
}

// XCB transfers ownership of replies, events and protocol errors to us.
struct Owned(NonNull<c_void>);

impl Drop for Owned {
    fn drop(&mut self) {
        unsafe { free(self.0.as_ptr()) }
    }
}

struct Connection(Raw);

impl Drop for Connection {
    fn drop(&mut self) {
        // Closing this dedicated connection releases every passive grab,
        // including a partial set when another client reserved a variant.
        unsafe { xcb_disconnect(self.0) }
    }
}

impl Connection {
    fn healthy(&self) -> bool {
        unsafe { xcb_connection_has_error(self.0) == 0 }
    }

    fn reply(&self, cookie: Cookie) -> Option<Owned> {
        let ptr = unsafe { xcb_wait_for_reply(self.0, cookie.sequence, null_mut()) };
        NonNull::new(ptr).map(Owned)
    }

    fn binding(&self, first: u8, last: u8) -> Option<Binding> {
        if first < 8 || first > last {
            return None;
        }
        let count = last - first + 1;
        let keys = unsafe { xcb_get_keyboard_mapping(self.0, first, count) };
        let mods = unsafe { xcb_get_modifier_mapping(self.0) };
        let keys = self.reply(keys)?;
        let mods = self.reply(mods)?;
        let table = unsafe { keys.0.cast::<MapReply>().as_ref() };
        let modifiers = unsafe { mods.0.cast::<MapReply>().as_ref() };
        let width = usize::from(table.stride);
        let per_mod = usize::from(modifiers.stride);
        if width == 0
            || per_mod == 0
            || table.words as usize != usize::from(count) * width
            || modifiers.words as usize != 2 * per_mod
        {
            return None;
        }
        // Each reply has a 32-byte fixed header followed by exactly the
        // validated number of 4-byte words. Both allocations outlive lookup.
        let symbols = unsafe {
            std::slice::from_raw_parts(
                keys.0.as_ptr().byte_add(32).cast::<u32>(),
                table.words as usize,
            )
        };
        let codes = unsafe {
            std::slice::from_raw_parts(mods.0.as_ptr().byte_add(32).cast::<u8>(), per_mod * 8)
        };
        Binding::find(first, width, symbols, codes)
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Binding {
    key: u8,
    locks: u8,
}

impl Binding {
    fn find(first: u8, width: usize, symbols: &[u32], codes: &[u8]) -> Option<Self> {
        if first < 8
            || width == 0
            || !symbols.len().is_multiple_of(width)
            || codes.is_empty()
            || !codes.len().is_multiple_of(8)
        {
            return None;
        }
        // Only accept F11 as the main symbol. Do not steal a letter key
        // merely because an alternate layout maps a level of it to F11.
        let index = symbols.chunks_exact(width).position(|row| {
            row[0] == F11 && matches!(row.get(1).copied(), None | Some(0) | Some(F11))
        })?;
        let key = first.checked_add(u8::try_from(index).ok()?)?;
        if codes.contains(&key) {
            return None;
        }
        let mut locks = 0;
        for (i, row) in codes.chunks_exact(codes.len() / 8).enumerate() {
            let mask = 1u8 << i;
            if mask & SHIFT_CONTROL != 0 || row.iter().all(|&code| code == 0) {
                continue;
            }
            // Resolve actual lock modifiers. Mod2, for example, may instead
            // belong to Alt or Super on a customized keyboard.
            if row.iter().copied().filter(|&code| code != 0).all(|code| {
                let sym = code
                    .checked_sub(first)
                    .and_then(|n| symbols.get(usize::from(n) * width));
                matches!(sym.copied(), Some(0xffe5 | 0xffe6 | 0xff7f | 0xff14))
            }) {
                locks |= mask;
            }
        }
        Some(Self { key, locks })
    }

    fn modifiers(&self) -> impl Iterator<Item = u16> + '_ {
        (0..=u8::MAX)
            .filter(|mask| *mask & !self.locks == 0)
            .map(|mask| u16::from(mask | SHIFT_CONTROL))
    }

    fn matches(&self, key: u8, state: u16) -> bool {
        key == self.key && state as u8 & !self.locks == SHIFT_CONTROL
    }
}

pub(super) struct StopShortcut {
    connection: Connection,
    binding: Binding,
}

impl Drop for StopShortcut {
    fn drop(&mut self) {
        if let Ok(mut owner) = OWNER.lock() {
            *owner = None;
        }
    }
}

impl StopShortcut {
    pub(super) fn register(address: &str, stop: &Arc<AtomicBool>) -> Option<Self> {
        if stop.load(Ordering::Acquire) {
            return None;
        }
        let address = CString::new(address).ok()?;
        let mut number = 0;
        let raw = unsafe { xcb_connect(address.as_ptr(), &mut number) };
        if raw.is_null() {
            return None;
        }
        let connection = Connection(raw);
        if !connection.healthy() {
            return None;
        }
        let setup = unsafe { xcb_get_setup(raw) };
        let range = unsafe { setup.cast::<Setup>().as_ref()? };
        let mut screens = unsafe { xcb_setup_roots_iterator(setup) };
        if !(0..screens.remaining).contains(&number) {
            return None;
        }
        for _ in 0..number {
            unsafe { xcb_screen_next(&mut screens) }
        }
        let root = unsafe { screens.data.as_ref()?.root };
        let binding = connection.binding(range.min_keycode, range.max_keycode)?;
        for modifiers in binding.modifiers() {
            let request =
                unsafe { xcb_grab_key_checked(raw, 0, root, modifiers, binding.key, ASYNC, ASYNC) };
            let error = unsafe { xcb_request_check(raw, request) };
            if let Some(error) = NonNull::new(error) {
                drop(Owned(error));
                return None;
            }
            if !connection.healthy() || stop.load(Ordering::Acquire) {
                return None;
            }
        }
        let mut owner = OWNER.lock().ok()?;
        if owner.is_some() {
            return None;
        }
        *owner = Some(stop.clone());
        Some(Self {
            connection,
            binding,
        })
    }

    /// None invalidates this binding without stopping the recording.
    pub(super) fn pressed(&self) -> Option<bool> {
        for _ in 0..16 {
            let raw = unsafe { xcb_poll_for_event(self.connection.0) };
            let Some(event) = NonNull::new(raw).map(Owned) else {
                break;
            };
            let event = unsafe { event.0.cast::<Event>().as_ref() };
            match event.response {
                KEY_PRESS if self.binding.matches(event.detail, event.state) => return Some(true),
                // A keyboard or modifier remap may invalidate the keycode.
                // Ignore pointer-only remaps and synthetic SendEvent events.
                MAPPING_NOTIFY if event.time_or_mapping[0] <= 1 => return None,
                0 => return None,
                _ => {}
            }
        }
        self.connection.healthy().then_some(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_f11_with_ctrl_shift_and_known_locks() {
        // Keycodes 8..12 are F11, CapsLock, NumLock, Alt, and ScrollLock.
        let symbols = [F11, F11, 0xffe5, 0, 0xff7f, 0, 0xffe9, 0, 0xff14, 0];
        let binding = Binding::find(8, 2, &symbols, &[0, 9, 0, 11, 10, 12, 0, 0]).unwrap();
        let masks: Vec<_> = binding.modifiers().collect();
        assert_eq!(masks, [5, 7, 21, 23, 37, 39, 53, 55]);
        for mask in masks {
            assert!(binding.matches(8, mask));
            assert!(!binding.matches(9, mask));
            assert!(!binding.matches(8, mask | 8));
            assert!(!binding.matches(8, mask | 64));
            assert!(!binding.matches(8, mask & !1));
            assert!(!binding.matches(8, mask & !4));
        }
    }

    #[test]
    fn no_wildcards_or_alternate_level_grabs() {
        assert!(Binding::find(8, 2, &[b'a' as u32, F11], &[0; 8]).is_none());
        assert!(Binding::find(8, 2, &[F11, 0xffc9], &[0; 8]).is_none());
        assert!(Binding::find(0, 1, &[F11], &[0; 8]).is_none());
        let mut modifiers = [0; 16];
        modifiers[8..10].copy_from_slice(&[9, 10]);
        let binding = Binding::find(8, 1, &[F11, 0xff7f, 0xffe9], &modifiers).unwrap();
        assert_eq!(binding.modifiers().collect::<Vec<_>>(), [5]);
    }
}
