//! Native setup dialogs. TaskDialogIndirect is provided by Common Controls
//! version 6 through the installer's application manifest.
use super::VERSION;
use std::{
    ffi::c_void,
    io,
    mem::size_of,
    ptr::{null, null_mut, NonNull},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    Full { keep: bool },
    Screenshots,
    Offline,
    Cancel,
}

const FULL: i32 = 101;
const SHOTS: i32 = 102;
const OFFLINE: i32 = 103;
const IDCANCEL: i32 = 2;
const ICON_ID: usize = 1;
const TDF_ALLOW_DIALOG_CANCELLATION: i32 = 0x0008;
const TDF_USE_COMMAND_LINKS: i32 = 0x0010;
const TDF_CAN_BE_MINIMIZED: i32 = 0x8000;
const TDCBF_OK_BUTTON: i32 = 0x0001;
const TDCBF_CANCEL_BUTTON: i32 = 0x0008;

// CommCtrl.h wraps both structures in pshpack1.h, including on Win64.
#[repr(C, packed)]
struct Button {
    id: i32,
    text: *const u16,
}

#[repr(C, packed)]
#[derive(Default)]
struct TaskConfig {
    size: u32,
    owner: isize,
    instance: isize,
    flags: i32,
    common_buttons: i32,
    title: *const u16,
    main_icon: usize,
    instruction: *const u16,
    content: *const u16,
    button_count: u32,
    buttons: *const Button,
    default_button: i32,
    radio_count: u32,
    radios: *const Button,
    default_radio: i32,
    verification: *const u16,
    expanded: *const u16,
    expand_text: *const u16,
    collapse_text: *const u16,
    footer_icon: usize,
    footer: *const u16,
    callback: usize,
    callback_data: isize,
    width: u32,
}

const _: [(); 4 + size_of::<usize>()] = [(); size_of::<Button>()];
const _: [(); 32 + 16 * size_of::<usize>()] = [(); size_of::<TaskConfig>()];

#[link(name = "comctl32")]
unsafe extern "system" {
    fn TaskDialogIndirect(
        config: *const TaskConfig,
        button: *mut i32,
        radio: *mut i32,
        checked: *mut i32,
    ) -> i32;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetModuleHandleW(name: *const u16) -> isize;
}

#[link(name = "user32")]
unsafe extern "system" {
    fn MessageBoxW(owner: isize, text: *const u16, title: *const u16, flags: u32) -> i32;
}

fn wide(s: &str) -> Box<[u16]> {
    s.encode_utf16()
        .map(|unit| if unit == 0 { 0xfffd } else { unit })
        .chain([0])
        .collect()
}

fn title() -> Box<[u16]> {
    wide(&format!(
        "{} {VERSION} · DD",
        tr!("Установка Snimzo", "Snimzo Setup")
    ))
}

fn interrupted() -> io::Error {
    io::Error::new(
        io::ErrorKind::Interrupted,
        tr!("Операция отменена.", "Operation cancelled."),
    )
}

fn check(hr: i32) -> io::Result<()> {
    match hr as u32 {
        0x8007_04c7 | 0x8000_4004 => Err(interrupted()), // ERROR_CANCELLED / E_ABORT
        _ if hr < 0 => Err(io::Error::other(format!(
            "{} (0x{hr:08X}).",
            tr!(
                "Не удалось отобразить окно установки",
                "Could not display the setup dialog"
            )
        ))),
        _ => Ok(()),
    }
}

fn selection(id: i32, checked: i32) -> Choice {
    match id {
        FULL => Choice::Full { keep: checked != 0 },
        SHOTS => Choice::Screenshots,
        OFFLINE => Choice::Offline,
        _ => Choice::Cancel,
    }
}

pub fn choose() -> io::Result<Choice> {
    let instance = unsafe { GetModuleHandleW(null()) };
    if instance == 0 {
        return Err(io::Error::last_os_error());
    }
    let title = title();
    let heading = wide(tr!("Выберите действие", "What would you like to do?"));
    let content = wide(tr!(
        "Установка для текущего пользователя добавит ярлык в меню «Пуск», включит автозапуск при входе и назначит клавишу Print Screen для Snimzo. При удалении прежняя настройка клавиши восстановится.",
        "Setup adds Snimzo to your Start menu, starts it at sign-in and assigns Print Screen to Snimzo for your account. Uninstalling restores the previous Print Screen setting."
    ));
    let full = wide(tr!(
        "Установить Snimzo с записью экрана\nСкачать с GitHub и проверить FFmpeg 9.1 Full от Gyan (GPLv3, около 75 МБ).",
        "Install Snimzo with screen recording\nDownload and verify Gyan’s FFmpeg 9.1 Full from GitHub (GPLv3, about 75 MB)."
    ));
    let shots = wide(tr!(
        "Установить только снимки экрана\nБез подключения к сети и без записи видео.",
        "Install screenshots only\nWorks offline. No network access or video recording."
    ));
    let offline = wide(tr!(
        "Только сохранить автономный установщик\nСкачать FFmpeg и сохранить полный установщик в папке «Загрузки» для другого компьютера. Без установки на этом ПК.",
        "Save the offline installer only\nDownload FFmpeg and save the full installer in Downloads for another computer. Nothing is installed here."
    ));
    let keep = wide(tr!(
        "При полной установке оставить автономный установщик в папке «Загрузки»",
        "Keep an offline installer in Downloads (full installation only)"
    ));
    // The UTF-16 buffers and button array stay alive for the entire modal call.
    let buttons = [
        Button {
            id: FULL,
            text: full.as_ptr(),
        },
        Button {
            id: SHOTS,
            text: shots.as_ptr(),
        },
        Button {
            id: OFFLINE,
            text: offline.as_ptr(),
        },
    ];
    let config = TaskConfig {
        size: size_of::<TaskConfig>() as u32,
        instance,
        flags: TDF_ALLOW_DIALOG_CANCELLATION | TDF_CAN_BE_MINIMIZED | TDF_USE_COMMAND_LINKS,
        common_buttons: TDCBF_CANCEL_BUTTON,
        title: title.as_ptr(),
        main_icon: ICON_ID, // MAKEINTRESOURCEW, not an owned HICON
        instruction: heading.as_ptr(),
        content: content.as_ptr(),
        button_count: buttons.len() as u32,
        buttons: buttons.as_ptr(),
        default_button: IDCANCEL,
        verification: keep.as_ptr(),
        width: 300, // dialog units, scaled by the system font and DPI
        ..Default::default()
    };
    let (mut id, mut checked) = (IDCANCEL, 0);
    check(unsafe { TaskDialogIndirect(&config, &mut id, null_mut(), &mut checked) })?;
    Ok(selection(id, checked))
}

pub fn message(text: &str, error: bool) {
    const TD_ERROR_ICON: usize = 0xfffe;
    let title = title();
    let text = wide(text);
    let config = TaskConfig {
        size: size_of::<TaskConfig>() as u32,
        instance: unsafe { GetModuleHandleW(null()) },
        flags: TDF_ALLOW_DIALOG_CANCELLATION,
        common_buttons: TDCBF_OK_BUTTON,
        title: title.as_ptr(),
        main_icon: if error { TD_ERROR_ICON } else { ICON_ID },
        content: text.as_ptr(),
        ..Default::default()
    };
    if unsafe { TaskDialogIndirect(&config, null_mut(), null_mut(), null_mut()) } < 0 {
        unsafe {
            MessageBoxW(
                0,
                text.as_ptr(),
                title.as_ptr(),
                if error { 0x10 } else { 0x40 },
            )
        };
    }
}

#[repr(C)]
struct Guid(u32, u16, u16, [u8; 8]);

const PROGRESS_CLASS: Guid = Guid(
    0xf838_3852,
    0xfcd3,
    0x11d1,
    [0xa6, 0xb9, 0x00, 0x60, 0x97, 0xdf, 0x5b, 0xd4],
);
const PROGRESS_IID: Guid = Guid(
    0xebbc_7c04,
    0x315e,
    0x11d2,
    [0xb6, 0x2f, 0x00, 0x60, 0x97, 0xdf, 0x5b, 0xd4],
);

#[link(name = "ole32")]
unsafe extern "system" {
    fn CoInitializeEx(reserved: *const c_void, flags: u32) -> i32;
    fn CoUninitialize();
    fn CoCreateInstance(
        class: *const Guid,
        outer: *mut c_void,
        context: u32,
        iid: *const Guid,
        object: *mut *mut c_void,
    ) -> i32;
}

struct Apartment(bool);

impl Apartment {
    fn enter() -> io::Result<Self> {
        const COINIT_APARTMENTTHREADED: u32 = 2;
        const COINIT_DISABLE_OLE1DDE: u32 = 4;
        const RPC_E_CHANGED_MODE: i32 = 0x8001_0106u32 as i32;
        let hr =
            unsafe { CoInitializeEx(null(), COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
        if hr == RPC_E_CHANGED_MODE {
            // The caller already initialized COM in another apartment mode.
            return Ok(Self(false));
        }
        check(hr)?;
        Ok(Self(true)) // Both S_OK and S_FALSE need CoUninitialize.
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}

#[repr(C)]
struct Dialog {
    methods: *const Methods,
}

// IUnknown followed by IProgressDialog in ShlObj_core.h order. Unused
// function pointers occupy a single slot each in the Windows COM ABI.
#[repr(C)]
struct Methods {
    query_interface: usize,
    add_ref: usize,
    release: unsafe extern "system" fn(*mut Dialog) -> u32,
    start: unsafe extern "system" fn(*mut Dialog, isize, *mut c_void, u32, *const c_void) -> i32,
    stop: unsafe extern "system" fn(*mut Dialog) -> i32,
    title: unsafe extern "system" fn(*mut Dialog, *const u16) -> i32,
    animation: usize,
    cancelled: unsafe extern "system" fn(*mut Dialog) -> i32,
    progress: unsafe extern "system" fn(*mut Dialog, u32, u32) -> i32,
    progress64: usize,
    line: unsafe extern "system" fn(*mut Dialog, u32, *const u16, i32, *const c_void) -> i32,
    cancel_message: unsafe extern "system" fn(*mut Dialog, *const u16, *const c_void) -> i32,
    timer: usize,
}

const _: [(); 13 * size_of::<usize>()] = [(); size_of::<Methods>()];

/// The shell handles this modeless dialog on its own UI thread. The COM
/// interface stays on the calling thread, enforced by the NonNull field.
pub struct Progress {
    dialog: NonNull<Dialog>,
    started: bool,
    title: Box<[u16]>,
    cancel: Box<[u16]>,
    line: Box<[u16]>,
    percent: Option<u32>,
    _apartment: Apartment,
}

impl Progress {
    fn methods(&self) -> &Methods {
        // The interface and its vtable remain valid until our final Release.
        unsafe { &*self.dialog.as_ref().methods }
    }

    pub fn open() -> io::Result<Self> {
        const CLSCTX_INPROC_SERVER: u32 = 1;
        const PROGDLG_NOTIME: u32 = 4;
        let apartment = Apartment::enter()?;
        let mut object = null_mut();
        check(unsafe {
            CoCreateInstance(
                &PROGRESS_CLASS,
                null_mut(),
                CLSCTX_INPROC_SERVER,
                &PROGRESS_IID,
                &mut object,
            )
        })?;
        let dialog = NonNull::new(object.cast::<Dialog>()).ok_or_else(|| {
            io::Error::other(tr!(
                "Не удалось создать окно прогресса.",
                "Could not create the progress dialog."
            ))
        })?;
        let mut window = Self {
            dialog,
            started: false,
            title: title(),
            cancel: wide(tr!("Отмена операции…", "Cancelling…")),
            line: Box::default(),
            percent: None,
            _apartment: apartment,
        };
        let raw = dialog.as_ptr();
        unsafe {
            check((window.methods().title)(raw, window.title.as_ptr()))?;
            check((window.methods().start)(
                raw,
                0,
                null_mut(),
                PROGDLG_NOTIME,
                null(),
            ))?;
            window.started = true;
            check((window.methods().cancel_message)(
                raw,
                window.cancel.as_ptr(),
                null(),
            ))?;
        }
        window.update(0, tr!("Подготовка файлов…", "Preparing files…"))?;
        Ok(window)
    }

    fn check_cancelled(&self) -> io::Result<()> {
        if unsafe { (self.methods().cancelled)(self.dialog.as_ptr()) } != 0 {
            return Err(interrupted());
        }
        Ok(())
    }

    pub fn update(&mut self, percent: u32, text: &str) -> io::Result<()> {
        self.check_cancelled()?;
        let raw = self.dialog.as_ptr();
        let percent = percent.min(100);
        // Poll cancellation even on repeated download chunks, but only
        // submit changed values to the shell. Keep UTF-16 buffers stable
        // until the associated text has been replaced or the dialog closes.
        if !self.line.iter().copied().eq(text.encode_utf16().chain([0])) {
            let line = wide(text);
            check(unsafe { (self.methods().line)(raw, 1, line.as_ptr(), 0, null()) })?;
            self.line = line;
        }
        if self.percent != Some(percent) {
            check(unsafe { (self.methods().progress)(raw, percent, 100) })?;
            self.percent = Some(percent);
        }
        self.check_cancelled()
    }
}

impl Drop for Progress {
    fn drop(&mut self) {
        let raw = self.dialog.as_ptr();
        unsafe {
            if self.started {
                (self.methods().stop)(raw);
            }
            (self.methods().release)(raw);
        }
        // The strings and apartment guard are dropped after Stop and Release.
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_full_installation_uses_the_optional_checkbox() {
        assert_eq!(selection(FULL, 0), Choice::Full { keep: false });
        assert_eq!(selection(FULL, 1), Choice::Full { keep: true });
        for checked in [0, 1] {
            assert_eq!(selection(SHOTS, checked), Choice::Screenshots);
            assert_eq!(selection(OFFLINE, checked), Choice::Offline);
            for other in [IDCANCEL, 0, -1, 999] {
                assert_eq!(selection(other, checked), Choice::Cancel);
            }
        }
    }

    #[test]
    fn native_cancellation_is_distinct_from_a_dialog_error() {
        assert!(check(0).is_ok() && check(1).is_ok());
        for hr in [0x8007_04c7u32, 0x8000_4004] {
            assert_eq!(
                check(hr as i32).unwrap_err().kind(),
                io::ErrorKind::Interrupted
            );
        }
        assert_eq!(
            check(0x8000_4005u32 as i32).unwrap_err().kind(),
            io::ErrorKind::Other
        );
    }

    #[test]
    fn utf16_preserves_non_bmp_text_and_has_one_terminator() {
        let text = wide("Тест\0📷");
        assert_eq!(text.last(), Some(&0));
        assert_eq!(
            String::from_utf16(&text[..text.len() - 1]).unwrap(),
            "Тест�📷"
        );
    }
}
