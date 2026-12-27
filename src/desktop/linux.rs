//! Linux desktop integration. All native handles stay on the calling thread.
//! Run capture on a worker because a portal may wait for user confirmation.

mod image;
mod png;
mod portal;
mod text;
mod windows;
mod x11;

use super::{Capture, Rect};
pub use image::jpeg;
use std::{
    env,
    ffi::{c_char, c_int, c_void, CStr, CString},
    ptr::{null_mut, NonNull},
};
pub use text::text_mask;

type Raw = *mut c_void;

#[link(name = "gio-2.0")]
unsafe extern "C" {
    fn g_app_info_launch_default_for_uri(
        uri: *const c_char,
        context: Raw,
        error: *mut Raw,
    ) -> c_int;
}

#[link(name = "gobject-2.0")]
unsafe extern "C" {
    fn g_object_unref(object: Raw);
}

#[link(name = "glib-2.0")]
unsafe extern "C" {
    fn g_free(memory: Raw);
    fn g_error_free(error: Raw);
}

struct Object(NonNull<c_void>);

impl Object {
    /// Accept a full, non-floating reference to a GObject.
    unsafe fn take(ptr: Raw) -> Option<Self> {
        NonNull::new(ptr).map(Self)
    }

    fn raw(&self) -> Raw {
        self.0.as_ptr()
    }
}

impl Drop for Object {
    fn drop(&mut self) {
        unsafe { g_object_unref(self.raw()) }
    }
}

struct Memory(Raw);

impl Drop for Memory {
    fn drop(&mut self) {
        unsafe { g_free(self.0) }
    }
}

#[derive(Default)]
struct Error(Raw);

impl Error {
    fn describe(&self, message: &str) -> String {
        #[repr(C)]
        struct GError {
            domain: u32,
            code: c_int,
            message: *const c_char,
        }
        unsafe {
            if let Some(err) = self.0.cast::<GError>().as_ref() {
                if !err.message.is_null() {
                    return format!(
                        "{message} {}",
                        CStr::from_ptr(err.message).to_string_lossy()
                    );
                }
            }
        }
        message.to_owned()
    }
}

impl Drop for Error {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { g_error_free(self.0) }
        }
    }
}

// Bound both the compressed portal file and the subsequent BGRA allocation.
const MAX_PIXELS: usize = 64 * 1024 * 1024;
const MAX_BYTES: usize = MAX_PIXELS * 4;

fn pixel_count(width: u32, height: u32) -> Result<usize, String> {
    (width as usize)
        .checked_mul(height as usize)
        .filter(|&n| n > 0 && n <= MAX_PIXELS && width <= 65535 && height <= 65535)
        .ok_or_else(|| {
            tr!(
                "Недопустимый размер изображения.",
                "Invalid image dimensions."
            )
            .into()
        })
}

fn memory_error() -> &'static str {
    tr!(
        "Недостаточно памяти для изображения.",
        "Not enough memory for the image."
    )
}

fn use_portal(wayland: bool, session: Option<&str>, xdisplay: bool) -> bool {
    // Wayland sessions commonly export DISPLAY for XWayland as well.
    wayland || session.is_some_and(|s| s.eq_ignore_ascii_case("wayland")) || !xdisplay
}

pub(super) fn portal_session() -> bool {
    let set = |key| env::var_os(key).is_some_and(|value| !value.is_empty());
    use_portal(
        set("WAYLAND_DISPLAY") || set("WAYLAND_SOCKET"),
        env::var("XDG_SESSION_TYPE").ok().as_deref(),
        set("DISPLAY"),
    )
}

pub fn capture() -> Result<Option<Capture>, String> {
    if portal_session() {
        portal::capture().map(|png| png.map(Capture::Png))
    } else {
        x11::capture().map(|bitmap| Some(Capture::Pixels(bitmap)))
    }
}

type WindowFrames = (Option<(i32, i32)>, Vec<(Rect, Option<Rect>)>);

pub fn window_frames() -> WindowFrames {
    // The portal owns its picker. Do not query XWayland for other windows.
    if portal_session() {
        return WindowFrames::default();
    }
    windows::snapshot().unwrap_or_default()
}

fn allowed(url: &str) -> bool {
    matches!(
        url,
        "https://github.com/nisaev/snimzo"
            | "https://github.com/nisaev"
            | "https://gpui.rs/"
            | "https://rust-lang.org/"
            | "https://ffmpeg.org/"
    )
}

pub fn open_url(url: &str) -> Result<(), String> {
    let invalid = tr!("Эта ссылка недоступна.", "This link is not allowed.");
    if !allowed(url) {
        return Err(invalid.into());
    }
    let uri = CString::new(url).map_err(|_| invalid)?;
    let mut error = Error::default();
    if unsafe { g_app_info_launch_default_for_uri(uri.as_ptr(), null_mut(), &mut error.0) } == 0 {
        Err(error.describe(tr!(
            "Не удалось открыть ссылку.",
            "Could not open the link."
        )))
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wayland_never_falls_back_to_xwayland() {
        assert!(use_portal(true, Some("x11"), true));
        assert!(use_portal(false, Some("Wayland"), true));
        assert!(use_portal(true, None, true));
        assert!(!use_portal(false, Some("x11"), true));
        assert!(!use_portal(false, None, true));
    }

    #[test]
    fn about_links_use_exact_equality() {
        assert!(allowed("https://github.com/nisaev/snimzo"));
        assert!(!allowed(
            "https://github.com/nisaev/snimzo?redirect=another"
        ));
        assert!(!allowed("https://gpui.rs.example/"));
        assert!(!allowed("file:///tmp/test"));
    }
}
