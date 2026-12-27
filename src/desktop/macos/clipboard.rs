//! AppKit image export. Only the flattened PNG reaches the pasteboard.
use super::foundation::{Owned, Ref};
use std::{
    ffi::{c_char, c_int, CStr},
    mem::transmute,
    ptr,
};

// Objective-C BOOL is a C bool on Apple silicon and a signed char on Intel.
#[cfg(target_arch = "aarch64")]
type Bool = bool;
#[cfg(not(target_arch = "aarch64"))]
type Bool = std::ffi::c_schar;

#[cfg_attr(target_os = "macos", link(name = "AppKit", kind = "framework"))]
unsafe extern "C" {
    static NSPasteboardTypePNG: Ref;
}

#[cfg_attr(target_os = "macos", link(name = "CoreFoundation", kind = "framework"))]
unsafe extern "C" {
    fn CFDataCreate(allocator: Ref, bytes: *const u8, length: isize) -> Ref;
}

#[link(name = "objc")]
unsafe extern "C" {
    fn objc_getClass(name: *const c_char) -> Ref;
    fn sel_registerName(name: *const c_char) -> Ref;
    fn objc_msgSend();
}

unsafe extern "C" {
    fn pthread_main_np() -> c_int;
}

// objc_msgSend must use the exact non-variadic ABI of each selector,
// particularly on arm64. The first two arguments are always self and _cmd.
type Dispatch = unsafe extern "C" fn();
type Object = unsafe extern "C" fn(Ref, Ref) -> Ref;
type ArrayWithObject = unsafe extern "C" fn(Ref, Ref, Ref) -> Ref;
type SetData = unsafe extern "C" fn(Ref, Ref, Ref, Ref) -> Bool;
type ClearContents = unsafe extern "C" fn(Ref, Ref) -> isize;
type WriteObjects = unsafe extern "C" fn(Ref, Ref, Ref) -> Bool;
type Drain = unsafe extern "C" fn(Ref, Ref);

unsafe fn object(receiver: Ref, selector: &CStr) -> Ref {
    unsafe {
        transmute::<Dispatch, Object>(objc_msgSend)(receiver, sel_registerName(selector.as_ptr()))
    }
}

// Bound the lifetime of the temporary array and item even on early return.
struct Pool(Ref);

impl Drop for Pool {
    fn drop(&mut self) {
        unsafe {
            transmute::<Dispatch, Drain>(objc_msgSend)(self.0, sel_registerName(c"drain".as_ptr()));
        }
    }
}

fn failed() -> String {
    tr!(
        "Не удалось скопировать снимок в буфер macOS. Повторите попытку или сохраните файл.",
        "Could not copy the screenshot to the macOS clipboard. Try again or save it to a file."
    )
    .into()
}

pub fn copy_png(bytes: &[u8]) -> Result<(), String> {
    if cfg!(test) || !bytes.starts_with(b"\x89PNG\r\n\x1a\n") || unsafe { pthread_main_np() } != 1 {
        return Err(failed());
    }
    unsafe {
        let pool = object(objc_getClass(c"NSAutoreleasePool".as_ptr()), c"new");
        if pool.is_null() {
            return Err(failed());
        }
        let _pool = Pool(pool);
        if NSPasteboardTypePNG.is_null() {
            return Err(failed());
        }
        // CFData is toll-free bridged to NSData. Copy the bytes so AppKit may
        // retain the data independently of the caller's Rust allocation.
        let data = Owned::take(CFDataCreate(
            ptr::null(),
            bytes.as_ptr(),
            bytes.len() as isize,
        ))?;
        let item = object(objc_getClass(c"NSPasteboardItem".as_ptr()), c"new");
        let item = object(item, c"autorelease");
        let set_data = transmute::<Dispatch, SetData>(objc_msgSend);
        if item.is_null()
            || set_data(
                item,
                sel_registerName(c"setData:forType:".as_ptr()),
                data.raw(),
                NSPasteboardTypePNG,
            ) as u8
                == 0
        {
            return Err(failed());
        }
        let array = transmute::<Dispatch, ArrayWithObject>(objc_msgSend)(
            objc_getClass(c"NSArray".as_ptr()),
            sel_registerName(c"arrayWithObject:".as_ptr()),
            item,
        );
        let board = object(
            objc_getClass(c"NSPasteboard".as_ptr()),
            c"generalPasteboard",
        );
        if array.is_null() || board.is_null() {
            return Err(failed());
        }

        // Do not clear the previous contents until the complete offer is ready.
        // AppKit still may reject publication, in which case the editor stays open.
        let clear = transmute::<Dispatch, ClearContents>(objc_msgSend);
        let write = transmute::<Dispatch, WriteObjects>(objc_msgSend);
        clear(board, sel_registerName(c"clearContents".as_ptr()));
        if write(board, sel_registerName(c"writeObjects:".as_ptr()), array) as u8 == 0 {
            return Err(failed());
        }
    }
    Ok(())
}
