pub mod audio;
pub mod frames;
pub mod io;
pub mod labels;
pub mod png;
pub(crate) mod preferences;
pub mod setup;
pub mod snap;
pub mod tray;
pub(crate) mod update;
pub mod window;

#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Guid(pub u32, pub u16, pub u16, pub [u8; 8]);

#[link(name = "ole32")]
unsafe extern "system" {
    fn CoCreateInstance(
        class: *const Guid,
        outer: *mut std::ffi::c_void,
        context: u32,
        iid: *const Guid,
        result: *mut *mut std::ffi::c_void,
    ) -> i32;
}
