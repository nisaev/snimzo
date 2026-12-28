//! Win32 resources used only by the explicit installer entry points.

use super::{wide, SetupResult};
use std::ffi::{c_void, OsString};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::process::{Child, ExitStatus};
use std::ptr::{null, null_mut};
use std::time::{Duration, Instant};

use crate::windows::{CoCreateInstance, Guid as FolderId};

const LOCAL_APP_DATA: FolderId = FolderId(
    0xf1b3_2785,
    0x6fba,
    0x4fcf,
    [0x9d, 0x55, 0x7b, 0x8e, 0x7f, 0x15, 0x70, 0x91],
);
const START_PROGRAMS: FolderId = FolderId(
    0xa77f_5d77,
    0x2e2b,
    0x44c3,
    [0xa6, 0xa2, 0xab, 0xa6, 0x01, 0x05, 0x4a, 0x51],
);

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateMutexW(attrs: *const c_void, initial_owner: i32, name: *const u16) -> isize;
    fn GetLastError() -> u32;
    fn CloseHandle(handle: isize) -> i32;
    fn lstrlenW(value: *const u16) -> i32;
    fn MoveFileExW(source: *const u16, destination: *const u16, flags: u32) -> i32;
    fn WaitForSingleObject(handle: isize, timeout: u32) -> u32;
    fn OpenProcess(access: u32, inherit: i32, pid: u32) -> isize;
}

#[link(name = "user32")]
unsafe extern "system" {
    fn MessageBoxW(owner: isize, message: *const u16, title: *const u16, flags: u32) -> i32;
    fn WaitForInputIdle(process: isize, timeout: u32) -> u32;
    fn FindWindowExW(parent: isize, after: isize, class: *const u16, title: *const u16) -> isize;
    fn GetWindowThreadProcessId(hwnd: isize, pid: *mut u32) -> u32;
    fn SendMessageTimeoutW(
        hwnd: isize,
        msg: u32,
        wp: usize,
        lp: isize,
        flags: u32,
        timeout: u32,
        result: *mut usize,
    ) -> isize;
}

#[link(name = "shell32")]
unsafe extern "system" {
    fn SHGetKnownFolderPath(
        folder: *const FolderId,
        flags: u32,
        token: isize,
        path: *mut *mut u16,
    ) -> i32;
}

#[link(name = "ole32")]
unsafe extern "system" {
    fn CoTaskMemFree(memory: *mut c_void);
    fn CoInitializeEx(reserved: *const c_void, flags: u32) -> i32;
    fn CoUninitialize();
}

fn check(status: i32, message: &str) -> SetupResult<()> {
    if status < 0 {
        return Err(format!("{message} (0x{status:08X})."));
    }
    Ok(())
}

pub(super) fn dialog(title: &str, message: &str, flags: u32) -> bool {
    let title = wide(title);
    unsafe { MessageBoxW(0, wide(message).as_ptr(), title.as_ptr(), flags) == 1 }
}

/// Never terminate the resident or take its tray lock while it is exiting.
pub(super) fn wait_for_exit(pid: u32) -> SetupResult<()> {
    const SYNCHRONIZE: u32 = 0x0010_0000;
    const ERROR_INVALID_PARAMETER: u32 = 87;
    let gone = unsafe {
        let process = OpenProcess(SYNCHRONIZE, 0, pid);
        if process == 0 {
            GetLastError() == ERROR_INVALID_PARAMETER
        } else {
            let result = WaitForSingleObject(process, 30_000);
            CloseHandle(process);
            result == 0
        }
    };
    gone.then_some(()).ok_or_else(|| {
        tr!(
            "Snimzo ещё работает. Повторите обновление позже.",
            "Snimzo is still running. Try updating again later."
        )
        .into()
    })
}

pub(super) fn keyboard_changed() {
    // Best effort only. Some Windows versions apply the setting at next sign-in.
    const HWND_BROADCAST: isize = 0xffff;
    const WM_SETTINGCHANGE: u32 = 0x001a;
    const SMTO_ABORTIFHUNG: u32 = 2;
    let key = wide(super::registry::KEYBOARD);
    unsafe {
        SendMessageTimeoutW(
            HWND_BROADCAST,
            WM_SETTINGCHANGE,
            0,
            key.as_ptr() as isize,
            SMTO_ABORTIFHUNG,
            300,
            null_mut(),
        );
    }
}

pub(super) struct TrayGuard(isize);

impl TrayGuard {
    pub fn acquire() -> SetupResult<Self> {
        Self::acquire_named(
            r"Local\Snimzo.Tray.Lock",
            tr!(
                "Snimzo уже работает. Сохраните изменения, завершите запись и выберите \
                 «Выход» в меню значка в трее. Затем повторите попытку.",
                "Snimzo is running. Save your changes, finish any recording and choose \
                 Exit from the tray icon menu. Then try again."
            ),
        )
    }

    pub fn serialize_setup() -> SetupResult<Self> {
        Self::acquire_named(
            r"Local\Snimzo.Setup.Lock",
            tr!(
                "Другая установка или удаление Snimzo уже выполняется.",
                "Another installation or removal of Snimzo is already in progress."
            ),
        )
    }

    pub(super) fn acquire_named(name: &str, busy: &str) -> SetupResult<Self> {
        const ERROR_ALREADY_EXISTS: u32 = 183;
        let name = wide(name);
        let guard = Self(unsafe { CreateMutexW(null(), 0, name.as_ptr()) });
        if guard.0 == 0 {
            return Err(tr!(
                "Не удалось проверить, запущен ли Snimzo.",
                "Could not check whether Snimzo is running."
            )
            .into());
        }
        if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
            return Err(busy.into());
        }
        Ok(guard)
    }
}

impl Drop for TrayGuard {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe { CloseHandle(self.0) };
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Startup {
    Ready,
    Stopped(String),
    Unconfirmed(String),
}

fn tray_responds(pid: u32, class: &[u16]) -> bool {
    const WM_NULL: u32 = 0;
    const SMTO_FLAGS: u32 = 0x01 | 0x02 | 0x20; // BLOCK | ABORTIFHUNG | ERRORONEXIT
    let mut hwnd = 0;
    unsafe {
        // Never accept another instance's window as proof of startup.
        // Bound enumeration even if windows are being created concurrently.
        for _ in 0..32 {
            hwnd = FindWindowExW(0, hwnd, class.as_ptr(), null());
            if hwnd == 0 {
                break;
            }
            let mut owner = 0;
            if GetWindowThreadProcessId(hwnd, &mut owner) != 0 && owner == pid {
                return SendMessageTimeoutW(hwnd, WM_NULL, 0, 0, SMTO_FLAGS, 100, null_mut()) != 0
                    && GetWindowThreadProcessId(hwnd, &mut owner) != 0
                    && owner == pid;
            }
        }
    }
    false
}

pub(super) fn startup_state(
    status: std::io::Result<Option<ExitStatus>>,
    responds: bool,
    expired: bool,
) -> Option<Startup> {
    match status {
        Ok(Some(exit)) => Some(Startup::Stopped(trf!(
            "Snimzo завершился до запуска значка в трее ({exit}).",
            "Snimzo exited before its tray icon was ready ({exit})."
        ))),
        Err(e) => Some(Startup::Unconfirmed(trf!(
            "Не удалось проверить процесс ({e}).",
            "Could not check the process ({e})."
        ))),
        Ok(None) if responds => Some(Startup::Ready),
        Ok(None) if expired => Some(Startup::Unconfirmed(
            tr!(
                "Процесс запущен, но окно трея пока не отвечает.",
                "Snimzo is running, but the tray icon is not responding yet."
            )
            .into(),
        )),
        Ok(None) => None,
    }
}

pub(super) fn wait_for_tray(child: &mut Child) -> Startup {
    let process = child.as_raw_handle() as isize;
    let class = wide("Snimzo.Tray.Window");
    let deadline = Instant::now() + Duration::from_secs(3);
    // This is a wakeup hint only. In multithreaded processes a different
    // thread can become idle before the tray is ready to handle messages.
    unsafe {
        WaitForInputIdle(process, 1000);
    }
    loop {
        let responds = tray_responds(child.id(), &class);
        if let Some(state) = startup_state(child.try_wait(), responds, Instant::now() >= deadline) {
            return state;
        }
        // Wake immediately on process exit. Do not retain, stop or join a
        // successfully started resident, which may run until the next logoff.
        if unsafe { WaitForSingleObject(process, 25) } == u32::MAX {
            return Startup::Unconfirmed(trf!(
                "Не удалось дождаться запуска ({}).",
                "Could not wait for startup ({}).",
                std::io::Error::last_os_error()
            ));
        }
    }
}

fn known_folder(id: &FolderId) -> SetupResult<PathBuf> {
    let mut path = null_mut();
    let status = unsafe { SHGetKnownFolderPath(id, 0, 0, &mut path) };
    // SHGetKnownFolderPath returns a NUL-terminated UTF-16 allocation.
    // The shell requires freeing it on both success and failure.
    let folder = unsafe {
        let name = if status >= 0 && !path.is_null() {
            let chars = std::slice::from_raw_parts(path, lstrlenW(path) as usize);
            Some(PathBuf::from(OsString::from_wide(chars)))
        } else {
            None
        };
        CoTaskMemFree(path.cast());
        name
    };
    folder.filter(|p| p.is_absolute()).ok_or_else(|| {
        trf!(
            "Не удалось определить системную папку (0x{status:08X}).",
            "Could not locate a Windows profile folder (0x{status:08X})."
        )
    })
}

pub(super) fn local_app_data() -> SetupResult<PathBuf> {
    known_folder(&LOCAL_APP_DATA)
}

pub(super) fn start_programs() -> SetupResult<PathBuf> {
    known_folder(&START_PROGRAMS)
}

fn wide_path(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain([0]).collect()
}

pub(super) fn move_new(source: &Path, target: &Path) -> SetupResult<()> {
    let from = wide_path(source);
    let to = wide_path(target);
    // Neither replace an existing file nor fall back to copying across volumes.
    if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), 0) } == 0 {
        let err = std::io::Error::last_os_error();
        return Err(trf!(
            "Не удалось переместить «{}» ({err}).",
            "Could not move “{}” ({err}).",
            source.display()
        ));
    }
    Ok(())
}

// Only the documented prefixes of the COM vtables are needed. Unused slots
// remain opaque pointer-sized fields. No external process creates the link.
#[repr(C)]
struct Object {
    vtable: *const Unknown,
}

#[repr(C)]
struct Unknown {
    query: unsafe extern "system" fn(*mut Object, *const FolderId, *mut *mut Object) -> i32,
    add_ref: usize,
    release: unsafe extern "system" fn(*mut Object) -> u32,
}

type SetText = unsafe extern "system" fn(*mut Object, *const u16) -> i32;

#[repr(C)]
struct ShellLink {
    base: Unknown,
    get_path_through_get_description: [usize; 4],
    set_description: SetText,
    get_working_directory: usize,
    set_working_directory: SetText,
    get_arguments_through_resolve: [usize; 10],
    set_path: SetText,
}

#[repr(C)]
struct PersistFile {
    base: Unknown,
    get_class_id_through_load: [usize; 3],
    save: unsafe extern "system" fn(*mut Object, *const u16, i32) -> i32,
}

const _: () = {
    use std::mem::{offset_of, size_of};
    assert!(size_of::<FolderId>() == 16);
    assert!(offset_of!(ShellLink, set_path) == 20 * size_of::<usize>());
    assert!(offset_of!(PersistFile, save) == 6 * size_of::<usize>());
};

struct Apartment;

impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

struct Owned(*mut Object);

impl Drop for Owned {
    fn drop(&mut self) {
        unsafe { ((*(*self.0).vtable).release)(self.0) };
    }
}

pub(super) fn write_shortcut(exe: &Path, file: &Path) -> SetupResult<()> {
    const GUID_TAIL: [u8; 8] = [0xc0, 0, 0, 0, 0, 0, 0, 0x46];
    const CLSID_SHELL_LINK: FolderId = FolderId(0x0002_1401, 0, 0, GUID_TAIL);
    const IID_SHELL_LINK_W: FolderId = FolderId(0x0002_14f9, 0, 0, GUID_TAIL);
    const IID_PERSIST_FILE: FolderId = FolderId(0x10b, 0, 0, GUID_TAIL);
    const CONTEXT_INPROC_SERVER: u32 = 1;
    const COINIT_APARTMENTTHREADED: u32 = 2;
    let error = tr!(
        "Не удалось создать ярлык в меню «Пуск»",
        "Could not create the Start menu shortcut"
    );
    let parent = exe.parent().ok_or(tr!(
        "Не указана папка приложения.",
        "The application folder is missing."
    ))?;
    // Both interfaces are released before CoUninitialize. The output path is
    // a new file in this transaction's own empty staging directory.
    unsafe {
        check(CoInitializeEx(null(), COINIT_APARTMENTTHREADED), error)?;
        let _apartment = Apartment;
        let mut raw = null_mut();
        check(
            CoCreateInstance(
                &CLSID_SHELL_LINK,
                null_mut(),
                CONTEXT_INPROC_SERVER,
                &IID_SHELL_LINK_W,
                &mut raw,
            ),
            error,
        )?;
        if raw.is_null() {
            return Err(error.into());
        }
        let link = Owned(raw.cast::<Object>());
        let vtable = &*(*link.0).vtable.cast::<ShellLink>();
        check((vtable.set_path)(link.0, wide_path(exe).as_ptr()), error)?;
        check(
            (vtable.set_working_directory)(link.0, wide_path(parent).as_ptr()),
            error,
        )?;
        check(
            (vtable.set_description)(
                link.0,
                wide(tr!("Snimzo — захват экрана", "Snimzo screen capture")).as_ptr(),
            ),
            error,
        )?;
        let mut raw_file = null_mut();
        check(
            (vtable.base.query)(link.0, &IID_PERSIST_FILE, &mut raw_file),
            error,
        )?;
        if raw_file.is_null() {
            return Err(error.into());
        }
        let persistence = Owned(raw_file);
        let vtable = &*(*persistence.0).vtable.cast::<PersistFile>();
        check(
            (vtable.save)(persistence.0, wide_path(file).as_ptr(), 1),
            error,
        )?;
    }
    Ok(())
}
