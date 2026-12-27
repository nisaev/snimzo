//! One interactive org.freedesktop.portal.Screenshot call. Drive only our
//! worker's private GLib context while the system owns the consent dialog.
use super::{png, Error, Memory, Object, Raw};
use std::{
    cell::OnceCell,
    ffi::{c_char, c_int, CStr, CString},
    ptr::{null, null_mut},
};

const SESSION: i32 = 2;
const SERVICE: &CStr = c"org.freedesktop.portal.Desktop";
const DESKTOP: &CStr = c"/org/freedesktop/portal/desktop";
const SCREENSHOT: &CStr = c"org.freedesktop.portal.Screenshot";
const REQUEST: &CStr = c"org.freedesktop.portal.Request";
type Str = *const c_char;
type Signal = unsafe extern "C" fn(Raw, Str, Str, Str, Str, Raw, Raw);
type Destroy = Option<unsafe extern "C" fn(Raw)>;

#[link(name = "gio-2.0")]
unsafe extern "C" {
    fn g_bus_get_sync(kind: c_int, cancel: Raw, error: *mut Raw) -> Raw;
    fn g_dbus_proxy_new_sync(
        bus: Raw,
        flags: c_int,
        info: Raw,
        name: Str,
        path: Str,
        interface: Str,
        cancel: Raw,
        error: *mut Raw,
    ) -> Raw;
    fn g_dbus_proxy_get_name_owner(proxy: Raw) -> *mut c_char;
    fn g_dbus_proxy_get_cached_property(proxy: Raw, name: Str) -> Raw;
    fn g_dbus_connection_call_sync(
        bus: Raw,
        name: Str,
        path: Str,
        interface: Str,
        method: Str,
        args: Raw,
        reply_type: Str,
        flags: c_int,
        timeout_ms: c_int,
        cancel: Raw,
        error: *mut Raw,
    ) -> Raw;
    fn g_dbus_connection_signal_subscribe(
        bus: Raw,
        sender: Str,
        interface: Str,
        member: Str,
        path: Str,
        arg0: Str,
        flags: c_int,
        callback: Signal,
        data: Raw,
        destroy: Destroy,
    ) -> u32;
    fn g_dbus_connection_signal_unsubscribe(bus: Raw, id: u32);
}

#[link(name = "glib-2.0")]
unsafe extern "C" {
    fn g_main_context_new() -> Raw;
    fn g_main_context_unref(context: Raw);
    fn g_main_context_push_thread_default(context: Raw);
    fn g_main_context_pop_thread_default(context: Raw);
    fn g_main_context_iteration(context: Raw, block: c_int) -> c_int;
    fn g_timeout_source_new_seconds(seconds: u32) -> Raw;
    fn g_source_set_callback(
        source: Raw,
        callback: extern "C" fn(Raw) -> c_int,
        data: Raw,
        destroy: Destroy,
    );
    fn g_source_attach(source: Raw, context: Raw) -> u32;
    fn g_source_is_destroyed(source: Raw) -> c_int;
    fn g_source_destroy(source: Raw);
    fn g_source_unref(source: Raw);
    fn g_uuid_string_random() -> *mut c_char;
    fn g_variant_new_string(value: Str) -> Raw;
    fn g_variant_new_boolean(value: c_int) -> Raw;
    fn g_variant_new_uint32(value: u32) -> Raw;
    fn g_variant_new_variant(value: Raw) -> Raw;
    fn g_variant_new_dict_entry(key: Raw, value: Raw) -> Raw;
    fn g_variant_new_array(element_type: Str, children: *const Raw, count: usize) -> Raw;
    fn g_variant_new_tuple(children: *const Raw, count: usize) -> Raw;
    fn g_variant_is_of_type(value: Raw, ty: Str) -> c_int;
    fn g_variant_get_child_value(value: Raw, index: usize) -> Raw;
    fn g_variant_get_uint32(value: Raw) -> u32;
    fn g_variant_get_string(value: Raw, len: *mut usize) -> Str;
    fn g_variant_lookup_value(value: Raw, key: Str, expected: Str) -> Raw;
    fn g_variant_unref(value: Raw);
}

struct Context(Raw);

impl Context {
    fn new() -> Self {
        unsafe {
            let context = g_main_context_new();
            g_main_context_push_thread_default(context);
            Self(context)
        }
    }
}

impl Drop for Context {
    fn drop(&mut self) {
        unsafe {
            g_main_context_pop_thread_default(self.0);
            g_main_context_unref(self.0);
        }
    }
}

struct Timer(Raw);
impl Timer {
    fn new(context: &Context) -> Self {
        extern "C" fn expire(_: Raw) -> c_int {
            0 // G_SOURCE_REMOVE
        }
        unsafe {
            let timer = g_timeout_source_new_seconds(180);
            g_source_set_callback(timer, expire, null_mut(), None);
            g_source_attach(timer, context.0);
            Self(timer)
        }
    }
}

impl Drop for Timer {
    fn drop(&mut self) {
        unsafe {
            g_source_destroy(self.0);
            g_source_unref(self.0);
        }
    }
}

struct Variant(Raw);
impl Drop for Variant {
    fn drop(&mut self) {
        unsafe { g_variant_unref(self.0) }
    }
}

impl Variant {
    /// Only call on a checked string or object path variant.
    unsafe fn string(&self) -> &CStr {
        CStr::from_ptr(g_variant_get_string(self.0, null_mut()))
    }
}

fn failed() -> &'static str {
    tr!(
        "Не удалось получить снимок через системный портал. Проверьте службу xdg-desktop-portal.",
        "Could not capture the screen through the desktop portal. Check xdg-desktop-portal."
    )
}

// Resolve the portal's unique bus name before subscribing. A restart cannot
// redirect a running request or its Close call to a different process.
fn portal_info(bus: &Object) -> Result<(CString, bool), String> {
    let mut error = Error::default();
    let proxy = unsafe {
        Object::take(g_dbus_proxy_new_sync(
            bus.raw(),
            2, // G_DBUS_PROXY_FLAGS_DO_NOT_CONNECT_SIGNALS
            null_mut(),
            SERVICE.as_ptr(),
            DESKTOP.as_ptr(),
            SCREENSHOT.as_ptr(),
            null_mut(),
            &mut error.0,
        ))
    }
    .ok_or_else(|| error.describe(failed()))?;
    let owner = Memory(unsafe { g_dbus_proxy_get_name_owner(proxy.raw()).cast() });
    if owner.0.is_null() {
        return Err(failed().into());
    }
    let owner = unsafe { CStr::from_ptr(owner.0.cast()) }.to_owned();
    // Only v3 and later advertise AvailableTargets. Keep the v2 request
    // unchanged on desktops that only implement the interactive picker.
    let targets =
        unsafe { g_dbus_proxy_get_cached_property(proxy.raw(), c"AvailableTargets".as_ptr()) };
    let fullscreen = if targets.is_null() {
        false
    } else {
        let value = Variant(targets);
        unsafe {
            g_variant_is_of_type(value.0, c"u".as_ptr()) != 0
                && g_variant_get_uint32(value.0) & 1 != 0
        }
    };
    Ok((owner, fullscreen))
}

// Each variant constructor consumes the floating references of its children.
// The final (sa{sv}) tuple is consumed by g_dbus_connection_call_sync.
fn parameters(fullscreen: bool) -> Result<Raw, String> {
    unsafe {
        let uuid = Memory(g_uuid_string_random().cast());
        if uuid.0.is_null() {
            return Err(failed().into());
        }
        let uuid = CStr::from_ptr(uuid.0.cast())
            .to_string_lossy()
            .replace('-', "_");
        let token = CString::new(format!("snimzo_{uuid}")).map_err(|_| failed())?;
        let option = |key: &CStr, value| {
            g_variant_new_dict_entry(
                g_variant_new_string(key.as_ptr()),
                g_variant_new_variant(value),
            )
        };
        let mut options = [
            option(c"handle_token", g_variant_new_string(token.as_ptr())),
            option(c"interactive", g_variant_new_boolean(1)),
            null_mut(),
        ];
        let count = if fullscreen {
            options[2] = option(c"target", g_variant_new_uint32(1));
            3
        } else {
            2
        };
        let dict = g_variant_new_array(c"{sv}".as_ptr(), options.as_ptr(), count);
        let args = [g_variant_new_string(c"".as_ptr()), dict];
        Ok(g_variant_new_tuple(args.as_ptr(), args.len()))
    }
}

type Reply = Result<Option<String>, String>;

struct Pending {
    owner: CString,
    handle: OnceCell<CString>,
    reply: OnceCell<Reply>,
}

unsafe fn parse_response(params: Raw) -> Reply {
    if g_variant_is_of_type(params, c"(ua{sv})".as_ptr()) == 0 {
        return Err(failed().into());
    }
    let response = Variant(g_variant_get_child_value(params, 0));
    match g_variant_get_uint32(response.0) {
        0 => {
            let results = Variant(g_variant_get_child_value(params, 1));
            let uri = g_variant_lookup_value(results.0, c"uri".as_ptr(), c"s".as_ptr());
            if uri.is_null() {
                return Err(failed().into());
            }
            let uri = Variant(uri);
            let uri = uri.string().to_str().map_err(|_| failed())?;
            if uri.len() > 16_384 {
                return Err(failed().into());
            }
            Ok(Some(uri.to_owned()))
        }
        1 => Ok(None), // The user dismissed the portal.
        _ => Err(failed().into()),
    }
}

unsafe extern "C" fn response(
    _: Raw,
    sender: Str,
    path: Str,
    _: Str,
    _: Str,
    params: Raw,
    data: Raw,
) {
    let pending = &*data.cast::<Pending>();
    let Some(handle) = pending.handle.get() else {
        return;
    };
    if !sender.is_null()
        && CStr::from_ptr(sender) == pending.owner.as_c_str()
        && !path.is_null()
        && CStr::from_ptr(path) == handle.as_c_str()
        && pending.reply.get().is_none()
    {
        let _ = pending.reply.set(parse_response(params));
    }
}

struct Subscription<'a> {
    bus: &'a Object,
    _pending: &'a Pending,
    id: u32,
}

impl<'a> Subscription<'a> {
    fn new(bus: &'a Object, pending: &'a Pending) -> Self {
        // Subscribe first. The private context is not dispatched until the
        // synchronous call has returned the exact request path to match.
        let id = unsafe {
            g_dbus_connection_signal_subscribe(
                bus.raw(),
                pending.owner.as_ptr(),
                REQUEST.as_ptr(),
                c"Response".as_ptr(),
                null(),
                null(),
                0,
                response,
                std::ptr::from_ref(pending).cast_mut().cast(),
                None,
            )
        };
        Self {
            bus,
            _pending: pending,
            id,
        }
    }
}

impl Drop for Subscription<'_> {
    fn drop(&mut self) {
        // Unsubscribe on the same thread: GIO guarantees no callbacks after
        // return, so Pending can safely be released by its owner.
        unsafe { g_dbus_connection_signal_unsubscribe(self.bus.raw(), self.id) }
    }
}

fn request() -> Reply {
    let context = Context::new();
    let mut error = Error::default();
    let bus = unsafe { Object::take(g_bus_get_sync(SESSION, null_mut(), &mut error.0)) }
        .ok_or_else(|| error.describe(failed()))?;
    let (owner, fullscreen) = portal_info(&bus)?;
    let mut pending = Pending {
        owner,
        handle: OnceCell::new(),
        reply: OnceCell::new(),
    };
    let subscription = Subscription::new(&bus, &pending);
    let reply = unsafe {
        g_dbus_connection_call_sync(
            bus.raw(),
            pending.owner.as_ptr(),
            DESKTOP.as_ptr(),
            SCREENSHOT.as_ptr(),
            c"Screenshot".as_ptr(),
            parameters(fullscreen)?,
            c"(o)".as_ptr(),
            0,
            30_000,
            null_mut(),
            &mut error.0,
        )
    };
    if reply.is_null() {
        return Err(error.describe(failed()));
    }
    let reply = Variant(reply);
    let handle = Variant(unsafe { g_variant_get_child_value(reply.0, 0) });
    let path = unsafe { handle.string() };
    if !path
        .to_bytes()
        .starts_with(b"/org/freedesktop/portal/desktop/request/")
    {
        return Err(failed().into());
    }
    let _ = pending.handle.set(path.to_owned());
    let timer = Timer::new(&context);
    while pending.reply.get().is_none() {
        unsafe {
            g_main_context_iteration(context.0, 1);
            if g_source_is_destroyed(timer.0) != 0 && pending.reply.get().is_none() {
                // Close this request only. Never terminate the shared session bus.
                let result = g_dbus_connection_call_sync(
                    bus.raw(),
                    pending.owner.as_ptr(),
                    path.as_ptr(),
                    REQUEST.as_ptr(),
                    c"Close".as_ptr(),
                    null_mut(),
                    null(),
                    1,
                    1000,
                    null_mut(),
                    null_mut(),
                );
                if !result.is_null() {
                    g_variant_unref(result);
                }
                return Err(tr!(
                    "Портал не ответил вовремя.",
                    "The screenshot portal timed out."
                )
                .into());
            }
        }
    }
    drop(subscription);
    pending.reply.take().ok_or_else(failed)?
}

pub(super) fn capture() -> Result<Option<Vec<u8>>, String> {
    request()?.as_deref().map(png::read).transpose()
}

#[cfg(test)]
mod tests {
    use super::*;

    // Exercise the GVariant wire format without opening D-Bus or a display.
    fn synthetic(code: u32) -> Variant {
        unsafe {
            let entry = g_variant_new_dict_entry(
                g_variant_new_string(c"uri".as_ptr()),
                g_variant_new_variant(g_variant_new_string(c"file:///tmp/test.png".as_ptr())),
            );
            let dict = g_variant_new_array(c"{sv}".as_ptr(), &entry, 1);
            let values = [g_variant_new_uint32(code), dict];
            Variant(g_variant_new_tuple(values.as_ptr(), values.len()))
        }
    }

    #[test]
    fn cancellation_and_other_requests_do_not_deliver_an_image() {
        let pending = Pending {
            owner: c":1.123".to_owned(),
            handle: OnceCell::new(),
            reply: OnceCell::new(),
        };
        pending.handle.set(c"/request/ours".to_owned()).unwrap();
        let image = synthetic(0);
        let send = |sender: &CStr, handle: &CStr| unsafe {
            response(
                null_mut(),
                sender.as_ptr(),
                handle.as_ptr(),
                null(),
                null(),
                image.0,
                std::ptr::from_ref(&pending).cast_mut().cast(),
            );
        };
        send(c":1.456", c"/request/ours");
        send(c":1.123", c"/request/other");
        assert!(pending.reply.get().is_none());
        send(c":1.123", c"/request/ours");
        assert_eq!(
            pending.reply.get(),
            Some(&Ok(Some("file:///tmp/test.png".to_owned())))
        );
        assert_eq!(unsafe { parse_response(synthetic(1).0) }, Ok(None));
        assert!(unsafe { parse_response(synthetic(2).0) }.is_err());
    }
}
