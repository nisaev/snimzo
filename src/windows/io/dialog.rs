//! Common Item Dialog (shobjidl_core.h). Both classes expose IFileDialog.
//! Only the prefix through SetDefaultExtension is needed for either picker.
use super::{initial_directory, timestamped_stem, ImageFormat, ShellPath};
use crate::windows::{CoCreateInstance, Guid};
use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut, NonNull};

type Raw = *mut c_void;
type Slot = *const c_void;
type Hr = i32;

const SAVE: Guid = Guid(
    0xc0b4e2f3,
    0xba21,
    0x4773,
    [0x8d, 0xba, 0x33, 0x5e, 0xc9, 0x46, 0xeb, 0x8b],
);
const OPEN: Guid = Guid(
    0xdc1c5a9c,
    0xe88a,
    0x4dde,
    [0xa5, 0xa1, 0x60, 0xf8, 0x2a, 0x20, 0xae, 0xf7],
);
const DIALOG: Guid = Guid(
    0x42f85136,
    0xdb7e,
    0x439c,
    [0x85, 0xf1, 0xe4, 0x07, 0x5d, 0x13, 0x5f, 0xc8],
);
const ITEM: Guid = Guid(
    0x43826d1e,
    0xe718,
    0x42ee,
    [0xbc, 0x55, 0xa1, 0xe2, 0x61, 0xc3, 0x7b, 0xfe],
);

#[link(name = "ole32")]
unsafe extern "system" {
    fn CoInitializeEx(reserved: *const c_void, flags: u32) -> Hr;
    fn CoUninitialize();
}

#[link(name = "shell32")]
unsafe extern "system" {
    fn SHCreateItemFromParsingName(
        path: *const u16,
        context: Raw,
        iid: *const Guid,
        out: *mut Raw,
    ) -> Hr;
}

#[repr(C)]
struct FilterSpec {
    name: *const u16,
    pattern: *const u16,
}

#[repr(C)]
struct Table<T> {
    query: Slot,
    add_ref: Slot,
    release: unsafe extern "system" fn(Raw) -> u32,
    methods: T,
}

#[repr(C)]
struct Dialog {
    show: unsafe extern "system" fn(Raw, isize) -> Hr,
    set_types: unsafe extern "system" fn(Raw, u32, *const FilterSpec) -> Hr,
    set_index: unsafe extern "system" fn(Raw, u32) -> Hr,
    get_index: Slot,
    advise: Slot,
    unadvise: Slot,
    set_options: unsafe extern "system" fn(Raw, u32) -> Hr,
    get_options: unsafe extern "system" fn(Raw, *mut u32) -> Hr,
    default_folder: Slot,
    set_folder: unsafe extern "system" fn(Raw, Raw) -> Hr,
    get_folder: Slot,
    selection: Slot,
    set_name: unsafe extern "system" fn(Raw, *const u16) -> Hr,
    get_name: Slot,
    title: unsafe extern "system" fn(Raw, *const u16) -> Hr,
    ok_label: Slot,
    name_label: Slot,
    result: unsafe extern "system" fn(Raw, *mut Raw) -> Hr,
    add_place: Slot,
    default_ext: unsafe extern "system" fn(Raw, *const u16) -> Hr,
}

#[repr(C)]
struct Item {
    bind_to_handler: Slot,
    parent: Slot,
    display_name: unsafe extern "system" fn(Raw, i32, *mut *mut u16) -> Hr,
}

const _: [(); 23 * size_of::<Slot>()] = [(); size_of::<Table<Dialog>>()];
const _: [(); 6 * size_of::<Slot>()] = [(); size_of::<Table<Item>>()];

fn check(hr: Hr) -> Result<(), String> {
    if hr < 0 {
        return Err(trf!(
            "Ошибка системного диалога (0x{hr:08X}).",
            "Windows file dialog error (0x{hr:08X})."
        ));
    }
    Ok(())
}

struct Apartment;
impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

struct Com<T>(NonNull<*const Table<T>>);
impl<T> Com<T> {
    /// The caller must request the interface matching T. Each successful
    /// out parameter owns a single reference in the current STA.
    unsafe fn acquire(call: impl FnOnce(*mut Raw) -> Hr) -> Result<Self, String> {
        let mut raw = null_mut();
        check(call(&mut raw))?;
        NonNull::new(raw.cast()).map(Self).ok_or_else(|| {
            tr!(
                "Не удалось получить объект Проводника.",
                "File Explorer did not return the requested item."
            )
            .into()
        })
    }

    fn raw(&self) -> Raw {
        self.0.as_ptr().cast()
    }

    fn methods(&self) -> &T {
        unsafe { &(**self.0.as_ptr()).methods }
    }
}
impl<T> Drop for Com<T> {
    fn drop(&mut self) {
        unsafe { ((**self.0.as_ptr()).release)(self.raw()) };
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

const FORMATS: [(ImageFormat, &str, &str); 3] = [
    (ImageFormat::Png, "PNG (*.png)", "*.png"),
    (ImageFormat::Jpeg, "JPEG (*.jpg, *.jpeg)", "*.jpg;*.jpeg"),
    (ImageFormat::Bmp, "BMP (*.bmp)", "*.bmp"),
];

fn filter_index(format: ImageFormat) -> u32 {
    // The Shell numbers file type filters starting at one.
    FORMATS
        .iter()
        .position(|&(item, _, _)| item == format)
        .unwrap_or(0) as u32
        + 1
}

/// Call on the GPUI thread outside an entity borrow. Show runs a modal
/// message loop owned by the supplied HWND. None means explicit cancellation.
pub(super) fn show(
    owner: isize,
    initial: Option<&Path>,
    save: Option<ImageFormat>,
) -> Result<Option<PathBuf>, String> {
    const COINIT_APARTMENTTHREADED: u32 = 2;
    const CLSCTX_INPROC_SERVER: u32 = 1;
    const FOS_OVERWRITEPROMPT: u32 = 2;
    const FOS_STRICTFILETYPES: u32 = 4;
    const FOS_NOCHANGEDIR: u32 = 8;
    const FOS_PICKFOLDERS: u32 = 0x20;
    const FOS_FORCEFILESYSTEM: u32 = 0x40;
    const FOS_PATHMUSTEXIST: u32 = 0x800;
    const FOS_DONTADDTORECENT: u32 = 0x0200_0000;
    const SIGDN_FILESYSPATH: i32 = 0x8005_8000u32 as i32;
    const CANCELLED: u32 = 0x8007_04c7;

    // GPUI normally already owns the STA. S_FALSE also needs CoUninitialize.
    check(unsafe { CoInitializeEx(null(), COINIT_APARTMENTTHREADED) })?;
    let _apartment = Apartment;
    let (class, title, mode) = if save.is_some() {
        (
            &SAVE,
            tr!("Сохранить как", "Save As"),
            FOS_OVERWRITEPROMPT | FOS_STRICTFILETYPES,
        )
    } else {
        (
            &OPEN,
            tr!(
                "Папка для снимков и записей",
                "Choose a folder for screenshots and recordings"
            ),
            FOS_PICKFOLDERS,
        )
    };
    let title = wide(title);
    // Keep the UTF-16 buffers and their pointer array alive until the dialog
    // releases its final COM reference, including on early return.
    let (strings, filters, extension, stem);
    let dialog = unsafe {
        Com::<Dialog>::acquire(|out| {
            CoCreateInstance(class, null_mut(), CLSCTX_INPROC_SERVER, &DIALOG, out)
        })?
    };
    let api = dialog.methods();
    let raw = dialog.raw();
    let mut flags = 0;
    unsafe {
        check((api.get_options)(raw, &mut flags))?;
        flags |=
            mode | FOS_NOCHANGEDIR | FOS_PATHMUSTEXIST | FOS_FORCEFILESYSTEM | FOS_DONTADDTORECENT;
        check((api.set_options)(raw, flags))?;
        check((api.title)(raw, title.as_ptr()))?;
    }
    if let Some(folder) = initial.and_then(initial_directory) {
        let path: Vec<_> = folder.as_os_str().encode_wide().chain([0]).collect();
        // A disappearing drive must not prevent choosing a different folder.
        unsafe {
            if let Ok(item) = Com::<Item>::acquire(|out| {
                SHCreateItemFromParsingName(path.as_ptr(), null_mut(), &ITEM, out)
            }) {
                (api.set_folder)(raw, item.raw());
            }
        }
    }
    if let Some(format) = save {
        strings = FORMATS.map(|(_, name, pattern)| (wide(name), wide(pattern)));
        filters = strings.each_ref().map(|(name, pattern)| FilterSpec {
            name: name.as_ptr(),
            pattern: pattern.as_ptr(),
        });
        // SetDefaultExtension makes the shell update the extension when
        // switching file types. A bare initial stem avoids a stale suffix.
        extension = wide(format.extension());
        stem = wide(&timestamped_stem());
        unsafe {
            check((api.set_types)(raw, filters.len() as u32, filters.as_ptr()))?;
            check((api.set_index)(raw, filter_index(format)))?;
            check((api.default_ext)(raw, extension.as_ptr()))?;
            check((api.set_name)(raw, stem.as_ptr()))?;
        }
    }
    let hr = unsafe { (api.show)(raw, owner) };
    if hr as u32 == CANCELLED {
        return Ok(None);
    }
    check(hr)?;
    let item = unsafe { Com::<Item>::acquire(|out| (api.result)(raw, out))? };
    let mut path = ShellPath(null_mut());
    check(unsafe { (item.methods().display_name)(item.raw(), SIGDN_FILESYSPATH, &mut path.0) })?;
    path.absolute().map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selected_format_and_each_allowed_extension_agree() {
        for (i, (format, _, patterns)) in FORMATS.iter().enumerate() {
            assert_eq!(filter_index(*format), i as u32 + 1);
            assert_eq!(
                patterns.split(';').next().unwrap(),
                format!("*.{}", format.extension())
            );
            for pattern in patterns.split(';') {
                let extension = std::ffi::OsStr::new(&pattern[2..]);
                assert_eq!(ImageFormat::from_extension(extension), Some(*format));
            }
        }
    }
}
