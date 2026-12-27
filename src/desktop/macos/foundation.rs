//! Shared ownership for Core Foundation and its Core Text / Graphics types.
use std::{
    ffi::{c_char, c_void, CStr},
    ptr,
};

pub(super) type Ref = *const c_void;
const UTF8: u32 = 0x0800_0100;

#[cfg_attr(target_os = "macos", link(name = "CoreFoundation", kind = "framework"))]
unsafe extern "C" {
    fn CFRelease(value: Ref);
    fn CFStringCreateWithBytes(
        allocator: Ref,
        bytes: *const u8,
        length: isize,
        encoding: u32,
        external: u8,
    ) -> Ref;
    fn CFStringGetCString(string: Ref, buffer: *mut c_char, size: isize, encoding: u32) -> u8;
    fn CFDictionaryCreate(
        allocator: Ref,
        keys: *const Ref,
        values: *const Ref,
        count: isize,
        key_callbacks: Ref,
        value_callbacks: Ref,
    ) -> Ref;
    // Exported callback tables are opaque here. Only their addresses are used.
    static kCFTypeDictionaryKeyCallBacks: c_void;
    static kCFTypeDictionaryValueCallBacks: c_void;
    fn CFLocaleCopyPreferredLanguages() -> Ref;
    fn CFArrayGetCount(array: Ref) -> isize;
    fn CFArrayGetValueAtIndex(array: Ref, index: isize) -> Ref;
}

pub(super) struct Owned(Ref);

impl Owned {
    /// Take one Create/Copy reference. Never use this for a borrowed Get result.
    pub(super) unsafe fn take(raw: Ref) -> Result<Self, String> {
        if raw.is_null() {
            return Err(tr!(
                "macOS не удалось создать объект для обработки изображения.",
                "macOS could not create an image processing object."
            )
            .into());
        }
        Ok(Self(raw))
    }

    pub(super) fn raw(&self) -> Ref {
        self.0
    }

    pub(super) fn string(text: &str) -> Result<Self, String> {
        unsafe {
            Self::take(CFStringCreateWithBytes(
                ptr::null(),
                text.as_ptr(),
                text.len() as isize,
                UTF8,
                0,
            ))
        }
    }

    /// The caller supplies a valid system attribute key. The dictionary
    /// retains both objects, independently of the temporary pointer arrays.
    pub(super) unsafe fn property(key: Ref, value: &Self) -> Result<Self, String> {
        unsafe {
            Self::take(CFDictionaryCreate(
                ptr::null(),
                &key,
                &value.0,
                1,
                ptr::addr_of!(kCFTypeDictionaryKeyCallBacks),
                ptr::addr_of!(kCFTypeDictionaryValueCallBacks),
            ))
        }
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        unsafe { CFRelease(self.0) };
    }
}

pub fn system_language() -> Option<String> {
    let languages = unsafe { Owned::take(CFLocaleCopyPreferredLanguages()) }.ok()?;
    if unsafe { CFArrayGetCount(languages.raw()) } < 1 {
        return None;
    }
    let first = unsafe { CFArrayGetValueAtIndex(languages.raw(), 0) };
    let mut buffer = [0u8; 256];
    if first.is_null()
        || unsafe {
            CFStringGetCString(
                first,
                buffer.as_mut_ptr().cast(),
                buffer.len() as isize,
                UTF8,
            )
        } == 0
    {
        return None;
    }
    let tag = CStr::from_bytes_until_nul(&buffer).ok()?.to_str().ok()?;
    (!tag.is_empty()).then(|| tag.to_owned())
}
