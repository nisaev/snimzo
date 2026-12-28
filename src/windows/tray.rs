//! A hidden *top-level* window receives Explorer's TaskbarCreated broadcast.
//! The UI callback runs outside WndProc and outside the menu's modal loop.

use crate::preferences::{Preferences, TrayClick};
use std::cell::Cell;
use std::ffi::{c_void, OsStr};
use std::fs::OpenOptions;
use std::mem::{size_of, zeroed};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::OpenOptionsExt;
use std::path::Path;
use std::ptr::null;
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    Region,
    Full,
    Video,
    Preferences,
    CheckUpdates,
    Stop,
    Quit,
}

pub struct Tray {
    hwnd: isize,
    thread: Option<JoinHandle<()>>,
}

impl Tray {
    pub fn hwnd(&self) -> isize {
        self.hwnd
    }
}

/// The resident forwards only scalar signals to its own window. A late
/// reader must not post to another process that reused the window handle.
pub fn indicate_recording(hwnd: isize, active: bool) {
    post_update(hwnd, WM_RECORDING, usize::from(active));
}

pub fn refresh_preferences(hwnd: isize) {
    post_update(hwnd, WM_PREFERENCES, 0);
}

fn post_update(hwnd: isize, message: u32, value: usize) {
    let mut pid = 0;
    unsafe {
        if hwnd != 0
            && GetWindowThreadProcessId(hwnd, &mut pid) != 0
            && pid == GetCurrentProcessId()
        {
            PostMessageW(hwnd, message, value, 0);
        }
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        let Some(worker) = self.thread.take() else {
            return;
        };
        if !worker.is_finished() {
            // Cancel a possibly open popup before asking its owner to exit.
            unsafe {
                PostMessageW(self.hwnd, WM_CANCELMODE, 0, 0);
                PostMessageW(self.hwnd, WM_CLOSE, 0, 0);
            }
        }
        if worker.thread().id() != thread::current().id() {
            let _ = worker.join();
        }
    }
}

pub fn start(send: impl Fn(Event) + Send + 'static) -> Result<Tray, String> {
    let (ready, receive) = mpsc::sync_channel(1);
    let worker = thread::Builder::new()
        .name("snimzo-tray".into())
        .spawn(move || {
            STATE.with(|state| {
                let _session = match Session::open(state) {
                    Ok(session) => session,
                    Err(error) => {
                        let _ = ready.send(Err(error));
                        return;
                    }
                };
                if ready.send(Ok(state.window.get())).is_err() {
                    return;
                }
                // GetMessage blocks indefinitely while idle. Only tray actions
                // or an unavailable Explorer need a temporary window timer.
                let mut msg: Msg = unsafe { zeroed() };
                loop {
                    let result = unsafe { GetMessageW(&mut msg, 0, 0, 0) };
                    if result <= 0 {
                        if result < 0 {
                            send(Event::Quit);
                        }
                        break;
                    }
                    unsafe {
                        TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                    if let Some(event) = state.queued.take() {
                        send(event);
                    }
                }
            });
        })
        .map_err(|e| {
            trf!(
                "Не удалось создать поток трея. {e}",
                "Could not start the tray thread. {e}"
            )
        })?;

    let result = receive.recv().unwrap_or_else(|_| {
        Err(tr!(
            "Поток трея неожиданно завершился.",
            "The tray thread stopped unexpectedly."
        )
        .to_owned())
    });
    match result {
        Ok(hwnd) => Ok(Tray {
            hwnd,
            thread: Some(worker),
        }),
        Err(error) => {
            let _ = worker.join();
            Err(error)
        }
    }
}

// Only the tray thread can access this state. Cell keeps nested deliveries
// (e.g. TrackPopupMenu calling WndProc) free of overlapping mutable borrows.
thread_local! {
    static STATE: State = State::default();
}

#[derive(Default)]
struct State {
    window: Cell<isize>,
    icon: Cell<isize>,
    recording_icon: Cell<isize>,
    mode: Cell<Mode>,
    click: Cell<TrayClick>,
    last_stop: Cell<Option<Instant>>,
    taskbar_created: Cell<u32>,
    version4: Cell<bool>,
    hotkeys: Cell<Hotkeys>,
    in_menu: Cell<bool>,
    pending: Cell<Option<Event>>,
    queued: Cell<Option<Event>>,
}

const CLASS: &str = "Snimzo.Tray.Window";
const MUTEX: &str = r"Local\Snimzo.Tray.Lock";

struct Session<'a> {
    state: &'a State,
    mutex: isize,
    module: isize,
    registered: bool,
}

impl<'a> Session<'a> {
    fn open(state: &'a State) -> Result<Self, String> {
        unsafe {
            // Keep the UTF-16 allocation alive through GetLastError. Freeing a
            // temporary buffer is itself allowed to overwrite the error code.
            let mutex_name = wide(MUTEX);
            let mut session = Self {
                state,
                mutex: CreateMutexW(null(), 0, mutex_name.as_ptr()),
                module: 0,
                registered: false,
            };
            if session.mutex == 0 {
                return Err(last_error(tr!(
                    "Не удалось проверить запуск приложения",
                    "Could not check whether Snimzo is already running"
                )));
            }
            if GetLastError() == ERROR_ALREADY_EXISTS {
                return Err(tr!(
                    "Приложение Snimzo уже запущено. Найдите его значок в трее.",
                    "Snimzo is already running. Look for its icon in the system tray."
                )
                .into());
            }

            session.module = GetModuleHandleW(null());
            if session.module == 0 {
                return Err(last_error(tr!(
                    "Не удалось получить модуль приложения",
                    "Could not get the application module"
                )));
            }
            let class_name = wide(CLASS);
            let class = WndClass {
                style: 0,
                proc: wnd_proc,
                class_extra: 0,
                window_extra: 0,
                instance: session.module,
                icon: 0,
                cursor: 0,
                background: 0,
                menu_name: null(),
                class_name: class_name.as_ptr(),
            };
            if RegisterClassW(&class) == 0 {
                return Err(last_error(tr!(
                    "Не удалось зарегистрировать окно трея",
                    "Could not register the tray window"
                )));
            }
            session.registered = true;
            let message_name = wide("TaskbarCreated");
            let taskbar_created = RegisterWindowMessageW(message_name.as_ptr());
            if taskbar_created == 0 {
                return Err(last_error(tr!(
                    "Не удалось подписаться на перезапуск Проводника",
                    "Could not register for Windows Explorer restart notifications"
                )));
            }
            state.taskbar_created.set(taskbar_created);
            state.icon.set(make_icon(session.module)?);
            let title = wide("Snimzo");
            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW,
                class_name.as_ptr(),
                title.as_ptr(),
                WS_POPUP,
                0,
                0,
                0,
                0,
                0,
                0,
                session.module,
                null(),
            );
            if hwnd == 0 {
                return Err(last_error(tr!(
                    "Не удалось создать окно трея",
                    "Could not create the tray window"
                )));
            }
            state.window.set(hwnd);
            state.click.set(Preferences::load_or_default().tray_click);
            state.register_keys();
            if !state.restore_icon() {
                return Err(tr!(
                    "Не удалось добавить значок в область уведомлений Windows.",
                    "Could not add the Snimzo icon to the system tray."
                )
                .into());
            }
            Ok(session)
        }
    }
}

impl Drop for Session<'_> {
    fn drop(&mut self) {
        unsafe {
            let hwnd = self.state.window.get();
            if hwnd != 0 {
                DestroyWindow(hwnd);
            }
            for icon in [self.state.icon.take(), self.state.recording_icon.take()] {
                if icon != 0 {
                    DestroyIcon(icon);
                }
            }
            if self.registered {
                UnregisterClassW(wide(CLASS).as_ptr(), self.module);
            }
            if self.mutex != 0 {
                CloseHandle(self.mutex);
            }
        }
    }
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
struct Hotkeys {
    region: bool,
    full: bool,
}

impl Hotkeys {
    fn complete(self) -> bool {
        self.region && self.full
    }

    fn missing(self) -> &'static str {
        match (self.region, self.full) {
            (true, true) => "",
            (false, true) => "Print Screen",
            (true, false) => "Ctrl+Print Screen",
            (false, false) => tr!(
                "Print Screen и Ctrl+Print Screen",
                "Print Screen and Ctrl+Print Screen"
            ),
        }
    }

    fn event(self, id: usize) -> Option<Event> {
        match id as i32 {
            REGION if self.region => Some(Event::Region),
            FULL if self.full => Some(Event::Full),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
enum Mode {
    #[default]
    Idle,
    Recording {
        stop_key: bool,
    },
}

impl Mode {
    fn recording(self) -> bool {
        matches!(self, Self::Recording { .. })
    }

    fn has_stop_key(self) -> bool {
        matches!(self, Self::Recording { stop_key: true })
    }

    fn hotkey(self, keys: Hotkeys, id: usize) -> Option<Event> {
        // Keep ownership of Print Screen during recording, without starting
        // a screenshot or letting another tool cover the recorded area.
        if self.recording() {
            return (self.has_stop_key() && id == VIDEO as usize).then_some(Event::Stop);
        }
        keys.event(id)
    }

    fn video_label(self) -> &'static str {
        match self {
            Self::Idle => tr!("&Запись экрана (видео)…", "&Record screen (video)…"),
            Self::Recording { stop_key: false } => tr!("&Остановить запись", "&Stop recording"),
            Self::Recording { stop_key: true } => tr!(
                "&Остановить запись\tCtrl+Shift+F11",
                "&Stop recording\tCtrl+Shift+F11"
            ),
        }
    }

    // Keep the advertised action and the actual click target in sync.
    fn activation(self, click: TrayClick) -> (Event, &'static str) {
        if self.recording() {
            return (Event::Stop, tr!("остановить запись", "stop recording"));
        }
        match click {
            TrayClick::Region => (Event::Region, tr!("выделить область", "capture a region")),
            TrayClick::Full => (
                Event::Full,
                tr!("снять весь экран", "capture the full screen"),
            ),
            TrayClick::Video => (Event::Video, tr!("записать видео", "record the screen")),
        }
    }

    fn tooltip(self, keys: Hotkeys, click: TrayClick) -> String {
        let (_, action) = self.activation(click);
        let version = crate::brand::VERSION;
        match self {
            Self::Recording { stop_key } => {
                let mut tip = trf!(
                    "Snimzo {version} · Идёт запись…\nЛевый щелчок — {action}",
                    "Snimzo {version} · Recording…\nLeft-click to {action}"
                );
                if stop_key {
                    tip.push_str(tr!("\nГорячая клавиша — Ctrl+Shift+F11", "\nShortcut — Ctrl+Shift+F11"));
                }
                tip
            }
            Self::Idle if keys.complete() => trf!(
                "Snimzo {version}\nЛевый щелчок — {action}\nОбласть — Print Screen\nВесь экран — Ctrl+Print Screen",
                "Snimzo {version}\nLeft-click to {action}\nRegion — Print Screen\nFull screen — Ctrl+Print Screen"
            ),
            Self::Idle => trf!(
                "Snimzo {version} · Конфликт клавиш\n{}\nЛевый щелчок — {action}\nПравый щелчок — меню",
                "Snimzo {version} · Keys in use\n{}\nLeft-click to {action}\nRight-click for menu",
                keys.missing()
            ),
        }
    }
}

impl State {
    fn set_recording(&self, active: bool) {
        let previous = self.mode.get();
        if previous.recording() == active {
            return;
        }
        let hwnd = self.window.get();
        // The menu and pending click belong to the previous mode. In
        // particular a delayed stop must never open a new selection.
        unsafe {
            if self.in_menu.get() {
                EndMenu();
            }
            KillTimer(hwnd, CAPTURE);
        }
        self.pending.take();
        if self.queued.get() != Some(Event::Quit) {
            self.queued.take();
        }
        if active {
            self.last_stop.set(None);
            if self.recording_icon.get() == 0 {
                self.recording_icon.set(make_recording_icon());
            }
            let stop_key = unsafe {
                KillTimer(hwnd, RETRY_KEYS);
                RegisterHotKey(hwnd, VIDEO, MOD_NOREPEAT | MOD_CONTROL | MOD_SHIFT, VK_F11) != 0
            };
            self.mode.set(Mode::Recording { stop_key });
        } else {
            if previous.has_stop_key() {
                unsafe { UnregisterHotKey(hwnd, VIDEO) };
            }
            self.mode.set(Mode::Idle);
            if !self.hotkeys.get().complete() {
                self.register_keys();
            }
        }
        self.restore_icon();
    }

    fn recently_stopped(&self) -> bool {
        self.last_stop
            .get()
            .is_some_and(|sent| sent.elapsed() < Duration::from_millis(350))
    }

    fn stop_recording(&self) {
        // NIN_SELECT and WM_LBUTTONUP can represent the same activation.
        // Stop immediately, coalescing any duplicate even if the child has
        // already acknowledged the end of the recording.
        if self.mode.get().recording() && !self.recently_stopped() {
            self.last_stop.set(Some(Instant::now()));
            self.queued.set(Some(Event::Stop));
        }
    }

    fn register_keys(&self) {
        let hwnd = self.window.get();
        let mut keys = self.hotkeys.get();
        // Re-registering an existing combination can leave two registrations.
        unsafe {
            if !keys.region {
                keys.region = RegisterHotKey(hwnd, REGION, MOD_NOREPEAT, VK_SNAPSHOT) != 0;
            }
            if !keys.full {
                keys.full =
                    RegisterHotKey(hwnd, FULL, MOD_NOREPEAT | MOD_CONTROL, VK_SNAPSHOT) != 0;
            }
            if keys.complete() {
                KillTimer(hwnd, RETRY_KEYS);
            } else {
                // Only wake while another application owns a shortcut. Never
                // replace a registration or modify the system's preferences.
                SetTimer(hwnd, RETRY_KEYS, 5000, null());
            }
        }
        self.hotkeys.set(keys);
    }

    fn icon_data(&self) -> NotifyIconData {
        // All fields are integers. Unused flags, buffers and handles stay zero.
        let mut data: NotifyIconData = unsafe { zeroed() };
        data.size = size_of::<NotifyIconData>() as u32;
        data.hwnd = self.window.get();
        data.id = 1;
        data
    }

    fn icon_with_tip(&self) -> NotifyIconData {
        let mut data = self.icon_data();
        data.flags = NIF_TIP | NIF_SHOWTIP;
        let mode = self.mode.get();
        text(
            &mut data.tip,
            &mode.tooltip(self.hotkeys.get(), self.click.get()),
        );
        data
    }

    fn reload_preferences(&self) {
        // Keep registry reads off the IPC reader. Only update the tooltip so the
        // recording icon, active hotkeys and pending actions stay intact.
        crate::preferences::refresh_language();
        self.click.set(Preferences::load_or_default().tray_click);
        if self.in_menu.get() {
            unsafe { EndMenu() };
        }
        if unsafe { Shell_NotifyIconW(NIM_MODIFY, &self.icon_with_tip()) } == 0 {
            self.restore_icon();
        }
    }

    fn install_icon(&self) -> bool {
        let mut data = self.icon_with_tip();
        let mode = self.mode.get();
        data.icon = if mode.recording() && self.recording_icon.get() != 0 {
            self.recording_icon.get()
        } else {
            self.icon.get()
        };
        data.flags |= NIF_ICON | NIF_MESSAGE;
        data.callback = WM_TRAY;
        unsafe {
            // Mode changes and DPI updates normally target an existing icon.
            // At launch or after Explorer restarts we need to add it first.
            if Shell_NotifyIconW(NIM_MODIFY, &data) == 0 && Shell_NotifyIconW(NIM_ADD, &data) == 0 {
                return false;
            }
            data.version = 4;
            self.version4
                .set(Shell_NotifyIconW(NIM_SETVERSION, &data) != 0);
            KillTimer(data.hwnd, RETRY_ICON);
        }
        true
    }

    fn restore_icon(&self) -> bool {
        // Explorer can still be starting at logon or after a shell restart.
        // Keep the timer only until a taskbar accepts the icon.
        if !self.install_icon() {
            return unsafe { SetTimer(self.window.get(), RETRY_ICON, 2000, null()) != 0 };
        }
        if !self.mode.get().recording() && !self.hotkeys.get().complete() {
            self.notify_hotkeys();
        }
        true
    }

    fn notify_hotkeys(&self) {
        // Native tests exercise both conflict and recovery without displaying
        // a real warning or success notification on the developer's desktop.
        if cfg!(test) {
            return;
        }
        let keys = self.hotkeys.get();
        let mut data = self.icon_data();
        data.flags = NIF_INFO;
        if keys.complete() {
            data.info_flags = NIIF_INFO;
            text(
                &mut data.info_title,
                tr!(
                    "Snimzo · Горячие клавиши работают",
                    "Snimzo · Shortcuts are available"
                ),
            );
            text(
                &mut data.info,
                tr!(
                    "Print Screen — область. Ctrl+Print Screen — весь экран.",
                    "Print Screen captures a region. Ctrl+Print Screen captures the full screen."
                ),
            );
        } else {
            data.info_flags = NIIF_WARNING;
            text(
                &mut data.info_title,
                tr!(
                    "Snimzo · Конфликт горячих клавиш",
                    "Snimzo · Shortcut conflict"
                ),
            );
            text(&mut data.info, &trf!(
                "Не удалось включить {}. Закройте другую программу для снимков или отключите вызов «Ножниц» \
                 в параметрах клавиатуры Windows. Snimzo повторит попытку автоматически.",
                "Could not enable {}. Close other screenshot apps or turn off the Print Screen shortcut for \
                 Snipping Tool in Windows keyboard settings. Snimzo will try again automatically.",
                keys.missing()
            ));
        }
        unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) };
    }

    fn delayed_capture(&self, event: Event) {
        // A one-shot delay lets Explorer dismiss its flyout and the menu fade
        // finish before the UI thread reads the desktop. Hotkeys have no delay.
        self.pending.set(Some(event));
        if unsafe { SetTimer(self.window.get(), CAPTURE, 180, null()) } == 0 {
            self.queued.set(self.pending.take());
        }
    }

    fn show_folder(&self, folder: &Path) {
        if cfg!(test) || shell_open_folder(self.window.get(), folder) {
            return;
        }
        let mut data = self.icon_data();
        data.flags = NIF_INFO;
        data.info_flags = NIIF_WARNING;
        text(&mut data.info_title, "Snimzo");
        text(
            &mut data.info,
            tr!(
                "Не удалось открыть папку снимков. Проверьте доступ к ней.",
                "Could not open the screenshots folder. Check that you have access to it."
            ),
        );
        unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) };
    }

    fn menu(&self, mut point: Point) {
        if self.in_menu.replace(true) {
            return;
        }
        let hwnd = self.window.get();
        let keys = self.hotkeys.get();
        let mode = self.mode.get();
        // Resolve on demand. Opening the tray must not create any folders.
        // Avoid filesystem access on the stop path.
        let folder = if mode.recording() {
            None
        } else {
            super::io::default_directory().ok().filter(|p| p.is_dir())
        };
        let choice = unsafe {
            let menu = CreatePopupMenu();
            if menu == 0 {
                self.in_menu.set(false);
                return;
            }
            let item = |id: i32, label: &str| {
                AppendMenuW(menu, 0, id as usize, wide(label).as_ptr());
            };
            let shortcut = |active, keys: &str| {
                if active {
                    keys.to_owned()
                } else {
                    trf!("{keys} (занято)", "{keys} (in use)")
                }
            };
            if !mode.recording() {
                item(
                    REGION,
                    &trf!(
                        "&Область\t{}",
                        "&Capture region\t{}",
                        shortcut(keys.region, "Print Screen")
                    ),
                );
                item(
                    FULL,
                    &trf!(
                        "&Весь экран\t{}",
                        "Capture &full screen\t{}",
                        shortcut(keys.full, "Ctrl+Print Screen")
                    ),
                );
            }
            item(VIDEO, mode.video_label());
            if !mode.recording() {
                item(PREFERENCES, tr!("&Настройки…", "&Settings…"));
                item(
                    UPDATES,
                    tr!("Проверить &обновления…", "Check for &updates…"),
                );
                if !keys.complete() {
                    AppendMenuW(menu, MF_SEPARATOR, 0, null());
                    item(
                        RETRY,
                        tr!("&Повторить регистрацию", "Retry &hotkey registration"),
                    );
                }
                AppendMenuW(menu, MF_SEPARATOR, 0, null());
                AppendMenuW(
                    menu,
                    if folder.is_some() { 0 } else { MF_GRAYED },
                    OPEN_FOLDER as usize,
                    wide(tr!("Открыть папку &снимков", "&Open screenshots folder")).as_ptr(),
                );
            }
            AppendMenuW(menu, MF_SEPARATOR, 0, null());
            item(QUIT, tr!("Вы&ход", "E&xit"));
            if point.x == -1 && point.y == -1 {
                GetCursorPos(&mut point);
            }
            SetForegroundWindow(hwnd);
            let choice = TrackPopupMenu(
                menu,
                TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON | TPM_NOANIMATION,
                point.x,
                point.y,
                0,
                hwnd,
                null(),
            );
            PostMessageW(hwnd, WM_NULL, 0, 0);
            DestroyMenu(menu);
            choice
        };
        self.in_menu.set(false);
        if self.window.get() == 0 || self.mode.get() != mode {
            return;
        }
        match choice {
            VIDEO if mode.recording() => self.stop_recording(),
            VIDEO => self.delayed_capture(Event::Video),
            PREFERENCES if !mode.recording() => self.queued.set(Some(Event::Preferences)),
            UPDATES if !mode.recording() => self.queued.set(Some(Event::CheckUpdates)),
            REGION if !mode.recording() => self.delayed_capture(Event::Region),
            FULL if !mode.recording() => self.delayed_capture(Event::Full),
            OPEN_FOLDER => {
                if let Some(folder) = folder {
                    self.show_folder(&folder);
                }
            }
            QUIT => self.queued.set(Some(Event::Quit)),
            RETRY if !mode.recording() => {
                self.register_keys();
                if self.restore_icon() && self.hotkeys.get().complete() {
                    self.notify_hotkeys();
                }
            }
            _ => unsafe {
                Shell_NotifyIconW(NIM_SETFOCUS, &self.icon_data());
            },
        }
    }

    fn handle_icon(&self, wp: usize, lp: isize) {
        let modern = self.version4.get();
        let code = lp as u32 & 0xffff;
        match (modern, code) {
            (true, NIN_SELECT | NIN_KEYSELECT) | (_, WM_LBUTTONUP) => {
                let (event, _) = self.mode.get().activation(self.click.get());
                if event == Event::Stop {
                    self.stop_recording();
                } else if !self.recently_stopped() {
                    // Coalesce duplicate notifications for one activation.
                    unsafe { SetForegroundWindow(self.window.get()) };
                    self.delayed_capture(event);
                }
            }
            (true, WM_CONTEXTMENU) | (false, WM_RBUTTONUP) => {
                let point = if modern {
                    Point {
                        x: wp as i16 as i32,
                        y: (wp >> 16) as i16 as i32,
                    }
                } else {
                    Point { x: -1, y: -1 }
                };
                self.menu(point);
            }
            _ => {}
        }
    }
}

/// Only the literal destinations shown by the About page are allowed.
/// Reject changes to a URL before UTF-16 conversion, including embedded NULs.
pub fn open_url(url: &str) -> Result<(), String> {
    if !matches!(
        url,
        "https://github.com/nisaev/snimzo"
            | "https://github.com/nisaev/snimzo/releases/latest"
            | "https://github.com/nisaev"
            | "https://gpui.rs/"
            | "https://rust-lang.org/"
            | "https://ffmpeg.org/"
            | crate::brand::ENCODER_NOTICES
    ) {
        return Err(tr!(
            "Этой ссылки нет в списке разрешённых адресов.",
            "This link is not on the list of allowed addresses."
        )
        .into());
    }

    #[cfg(test)]
    return Ok(());

    #[cfg(not(test))]
    {
        let url = url.to_owned();
        shell_request(
            tr!(
                "Не удалось открыть ссылку. Проверьте браузер по умолчанию.",
                "Could not open the link. Check your default browser settings."
            ),
            move || shell_open(0, OsStr::new(&url)),
        )
    }
}

/// Open the directory selected for the finished recording.
pub fn open_folder(path: &Path) -> Result<(), String> {
    if !path.is_absolute() {
        return Err(tr!(
            "Для открытия папки нужен полный путь.",
            "An absolute path is required to open a folder."
        )
        .into());
    }
    let folder = path.to_owned();
    shell_request(
        tr!(
            "Не удалось открыть папку записи. Проверьте доступ к ней.",
            "Could not open the recording folder. Check that you have access to it."
        ),
        move || shell_open_folder(0, &folder),
    )
}

// Use a short-lived STA so the caller's COM apartment (e.g. GPUI) does
// not constrain the shell. Report a launch failure back to the caller.
fn shell_request(
    failure: &'static str,
    request: impl FnOnce() -> bool + Send + 'static,
) -> Result<(), String> {
    let opened = thread::Builder::new()
        .name("snimzo-shell".into())
        .spawn(request)
        .map_err(|error| format!("{failure} {error}"))?
        .join()
        .unwrap_or(false);
    if opened {
        Ok(())
    } else {
        Err(failure.into())
    }
}

fn shell_open_folder(hwnd: isize, folder: &Path) -> bool {
    const FILE_READ_ATTRIBUTES: u32 = 0x80;
    const FILE_SHARE_READ_WRITE: u32 = 3;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;

    // The path could have changed since the menu was displayed. Verify the
    // actual directory handle and deny delete/rename while invoking the shell.
    let Ok(handle) = OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .share_mode(FILE_SHARE_READ_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(folder)
    else {
        return false;
    };
    if !folder.is_absolute() || !handle.metadata().is_ok_and(|m| m.is_dir()) {
        return false;
    }
    shell_open(hwnd, folder.as_os_str())
}

// Called only for a checked directory or an exact About link. Pass the
// target directly to the system handler, without a command line or arguments.
fn shell_open(hwnd: isize, target: &OsStr) -> bool {
    const COINIT_APARTMENTTHREADED: u32 = 2;
    const COINIT_DISABLE_OLE1DDE: u32 = 4;
    const SW_SHOWNORMAL: i32 = 1;

    let path: Vec<_> = target.encode_wide().chain([0]).collect();
    let verb = wide("open");
    unsafe {
        // Shell handlers may require a COM single-threaded apartment.
        if CoInitializeEx(null(), COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) < 0 {
            return false;
        }
        let result = ShellExecuteW(
            hwnd,
            verb.as_ptr(),
            path.as_ptr(),
            null(),
            null(),
            SW_SHOWNORMAL,
        );
        CoUninitialize();
        result > 32
    }
}

unsafe extern "system" fn wnd_proc(hwnd: isize, msg: u32, wp: usize, lp: isize) -> isize {
    STATE.with(|state| unsafe {
        if hwnd != state.window.get() {
            return DefWindowProcW(hwnd, msg, wp, lp);
        }
        match msg {
            WM_TRAY => state.handle_icon(wp, lp),
            WM_RECORDING if wp <= 1 && lp == 0 => state.set_recording(wp == 1),
            WM_PREFERENCES if wp == 0 && lp == 0 => state.reload_preferences(),
            WM_HOTKEY => {
                let Some(event) = state.mode.get().hotkey(state.hotkeys.get(), wp) else {
                    return 0;
                };
                let in_menu = state.in_menu.get();
                if in_menu {
                    EndMenu();
                }
                if event == Event::Stop {
                    state.stop_recording();
                } else if in_menu {
                    state.delayed_capture(event);
                } else {
                    KillTimer(hwnd, CAPTURE);
                    state.pending.set(None);
                    state.queued.set(Some(event));
                }
            }
            WM_TIMER if wp == CAPTURE => {
                KillTimer(hwnd, CAPTURE);
                if let Some(event) = state
                    .pending
                    .take()
                    .filter(|_| !state.mode.get().recording())
                {
                    state.queued.set(Some(event));
                }
            }
            WM_TIMER if wp == RETRY_KEYS && !state.mode.get().recording() => {
                let old = state.hotkeys.get();
                state.register_keys();
                let new = state.hotkeys.get();
                if old != new && state.restore_icon() && new.complete() {
                    state.notify_hotkeys();
                }
            }
            id if id == state.taskbar_created.get() || (id == WM_TIMER && wp == RETRY_ICON) => {
                state.restore_icon();
            }
            WM_DESTROY => {
                KillTimer(hwnd, CAPTURE);
                KillTimer(hwnd, RETRY_ICON);
                KillTimer(hwnd, RETRY_KEYS);
                let keys = state.hotkeys.take();
                if keys.region {
                    UnregisterHotKey(hwnd, REGION);
                }
                if keys.full {
                    UnregisterHotKey(hwnd, FULL);
                }
                if state.mode.take().has_stop_key() {
                    UnregisterHotKey(hwnd, VIDEO);
                }
                state.last_stop.take();
                state.pending.take();
                Shell_NotifyIconW(NIM_DELETE, &state.icon_data());
                state.window.set(0);
                PostQuitMessage(0);
            }
            _ => return DefWindowProcW(hwnd, msg, wp, lp),
        }
        0
    })
}

fn last_error(action: &str) -> String {
    format!("{action}. {}", std::io::Error::last_os_error())
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

fn text(buffer: &mut [u16], s: &str) {
    let mut used = 0;
    for ch in s.chars() {
        if used + ch.len_utf16() >= buffer.len() {
            break;
        }
        used += ch.encode_utf16(&mut buffer[used..]).len();
    }
    if let Some(end) = buffer.get_mut(used) {
        *end = 0;
    }
}

// The same multi-resolution resource is used by Explorer and GPUI.
// Without LR_SHARED this handle is owned by Session and needs DestroyIcon.
fn make_icon(module: isize) -> Result<isize, String> {
    const IMAGE_ICON: u32 = 1;
    let side = unsafe { GetSystemMetrics(SM_CXSMICON) }.max(16);
    let icon = unsafe { LoadImageW(module, 1usize as *const u16, IMAGE_ICON, side, side, 0) };
    if icon == 0 {
        return Err(last_error(tr!(
            "Не удалось загрузить значок трея",
            "Could not load the tray icon"
        )));
    }
    Ok(icon)
}

// A red recording disk with a white stop square. Use a DWORD-aligned
// RT_ICON DIB, including the bottom-up 1-bit AND mask for transparent pixels.
fn recording_resource(side: usize) -> Vec<u32> {
    let n = side as u32;
    let mask_stride = side.div_ceil(32);
    let mask = 10 + side * side;
    let mut image = vec![40, n, 2 * n, 0x0020_0001, 0, 0, 0, 0, 0, 0];
    image.resize(mask + mask_stride * side, 0);
    let size = side as f32;
    for y in 0..side {
        for x in 0..side {
            let dx = (x as f32 + 0.5 - size * 0.5).abs();
            let dy = (y as f32 + 0.5 - size * 0.5).abs();
            let distance = dx.hypot(dy);
            let alpha = (size * 0.49 + 0.5 - distance).clamp(0.0, 1.0);
            if alpha == 0.0 {
                let bit = (0x80_u32 >> (x % 8)) << ((x / 8 % 4) * 8);
                image[mask + y * mask_stride + x / 32] |= bit;
                continue;
            }
            let circle = (size * 0.43 + 0.5 - distance).clamp(0.0, 1.0);
            let square = (size * 0.18 + 0.5 - dx.max(dy)).clamp(0.0, 1.0);
            let red = circle * (1.0 - square);
            let channel = |value: u8| (255.0 - (255 - value) as f32 * red).round() as u8;
            image[10 + y * side + x] = u32::from_le_bytes([
                channel(0x43),
                channel(0x32),
                channel(0xf1),
                (255.0 * alpha).round() as u8,
            ]);
        }
    }
    image
}

fn make_recording_icon() -> isize {
    let side = unsafe { GetSystemMetrics(SM_CXSMICON) }.clamp(16, 256);
    let image = recording_resource(side as usize);
    // A non-shared icon belongs to Session. Failure leaves the existing
    // application icon available with the recording tooltip and stop menu.
    unsafe {
        CreateIconFromResourceEx(
            image.as_ptr().cast(),
            (image.len() * 4) as u32,
            1,
            0x0003_0000,
            side,
            side,
            0,
        )
    }
}

const REGION: i32 = 1;
const FULL: i32 = 2;
const QUIT: i32 = 3;
const RETRY: i32 = 4;
const OPEN_FOLDER: i32 = 5;
const VIDEO: i32 = 6;
const PREFERENCES: i32 = 7;
const UPDATES: i32 = 8;
const SM_CXSMICON: i32 = 49;
const CAPTURE: usize = 1;
const RETRY_ICON: usize = 2;
const RETRY_KEYS: usize = 3;
const ERROR_ALREADY_EXISTS: u32 = 183;
const WS_EX_TOOLWINDOW: u32 = 0x80;
const WS_POPUP: u32 = 0x8000_0000;
const WM_NULL: u32 = 0;
const WM_DESTROY: u32 = 2;
const WM_CLOSE: u32 = 0x10;
const WM_CANCELMODE: u32 = 0x1f;
const WM_CONTEXTMENU: u32 = 0x7b;
const WM_TIMER: u32 = 0x113;
const WM_LBUTTONUP: u32 = 0x202;
const WM_RBUTTONUP: u32 = 0x205;
const WM_HOTKEY: u32 = 0x312;
const WM_TRAY: u32 = 0x8001;
const WM_RECORDING: u32 = 0x8002;
const WM_PREFERENCES: u32 = 0x8003;
const MOD_NOREPEAT: u32 = 0x4000;
const MOD_CONTROL: u32 = 2;
const MOD_SHIFT: u32 = 4;
const VK_SNAPSHOT: u32 = 0x2c;
const VK_F11: u32 = 0x7a;
const MF_GRAYED: u32 = 1;
const MF_SEPARATOR: u32 = 0x800;
const TPM_RETURNCMD: u32 = 0x100;
const TPM_NONOTIFY: u32 = 0x80;
const TPM_RIGHTBUTTON: u32 = 2;
const TPM_NOANIMATION: u32 = 0x4000;
const NIF_MESSAGE: u32 = 1;
const NIF_ICON: u32 = 2;
const NIF_TIP: u32 = 4;
const NIF_INFO: u32 = 0x10;
const NIF_SHOWTIP: u32 = 0x80;
const NIM_ADD: u32 = 0;
const NIM_MODIFY: u32 = 1;
const NIM_DELETE: u32 = 2;
const NIM_SETFOCUS: u32 = 3;
const NIM_SETVERSION: u32 = 4;
const NIN_SELECT: u32 = 0x400;
const NIN_KEYSELECT: u32 = 0x401;
const NIIF_INFO: u32 = 1;
const NIIF_WARNING: u32 = 2;

#[repr(C)]
struct Point {
    x: i32,
    y: i32,
}

#[repr(C)]
struct Msg {
    hwnd: isize,
    message: u32,
    wp: usize,
    lp: isize,
    time: u32,
    point: Point,
    private: u32,
}

#[repr(C)]
struct WndClass {
    style: u32,
    proc: unsafe extern "system" fn(isize, u32, usize, isize) -> isize,
    class_extra: i32,
    window_extra: i32,
    instance: isize,
    icon: isize,
    cursor: isize,
    background: isize,
    menu_name: *const u16,
    class_name: *const u16,
}

#[repr(C)]
struct NotifyIconData {
    size: u32,
    hwnd: isize,
    id: u32,
    flags: u32,
    callback: u32,
    icon: isize,
    tip: [u16; 128],
    state: u32,
    state_mask: u32,
    info: [u16; 256],
    version: u32,
    info_title: [u16; 64],
    info_flags: u32,
    guid: [u32; 4],
    balloon_icon: isize,
}

#[cfg(target_pointer_width = "64")]
const _: () = {
    use std::mem::offset_of;
    assert!(size_of::<Msg>() == 48);
    assert!(offset_of!(Msg, wp) == 16);
    assert!(size_of::<WndClass>() == 72);
    assert!(offset_of!(WndClass, instance) == 24);
    assert!(size_of::<NotifyIconData>() == 976);
    assert!(offset_of!(NotifyIconData, tip) == 40);
    assert!(offset_of!(NotifyIconData, version) == 816);
    assert!(offset_of!(NotifyIconData, balloon_icon) == 968);
};

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetModuleHandleW(name: *const u16) -> isize;
    fn GetCurrentProcessId() -> u32;
    fn CreateMutexW(attrs: *const c_void, initial_owner: i32, name: *const u16) -> isize;
    fn GetLastError() -> u32;
    fn CloseHandle(handle: isize) -> i32;
}

#[link(name = "shell32")]
unsafe extern "system" {
    fn Shell_NotifyIconW(command: u32, data: *const NotifyIconData) -> i32;
    fn ShellExecuteW(
        hwnd: isize,
        verb: *const u16,
        file: *const u16,
        parameters: *const u16,
        working_directory: *const u16,
        show: i32,
    ) -> isize;
}

#[link(name = "ole32")]
unsafe extern "system" {
    fn CoInitializeEx(reserved: *const c_void, flags: u32) -> i32;
    fn CoUninitialize();
}

#[link(name = "user32")]
unsafe extern "system" {
    fn RegisterClassW(class: *const WndClass) -> u16;
    fn GetWindowThreadProcessId(hwnd: isize, pid: *mut u32) -> u32;
    fn UnregisterClassW(class: *const u16, instance: isize) -> i32;
    fn CreateWindowExW(
        ex_style: u32,
        class: *const u16,
        title: *const u16,
        style: u32,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        parent: isize,
        menu: isize,
        module: isize,
        param: *const c_void,
    ) -> isize;
    fn DestroyWindow(hwnd: isize) -> i32;
    fn DefWindowProcW(hwnd: isize, msg: u32, wp: usize, lp: isize) -> isize;
    fn PostMessageW(hwnd: isize, msg: u32, wp: usize, lp: isize) -> i32;
    fn PostQuitMessage(code: i32);
    fn RegisterWindowMessageW(name: *const u16) -> u32;
    fn GetMessageW(msg: *mut Msg, hwnd: isize, min: u32, max: u32) -> i32;
    fn TranslateMessage(msg: *const Msg) -> i32;
    fn DispatchMessageW(msg: *const Msg) -> isize;
    fn RegisterHotKey(hwnd: isize, id: i32, modifiers: u32, key: u32) -> i32;
    fn UnregisterHotKey(hwnd: isize, id: i32) -> i32;
    fn SetTimer(hwnd: isize, id: usize, delay: u32, proc: *const c_void) -> usize;
    fn KillTimer(hwnd: isize, id: usize) -> i32;
    fn GetSystemMetrics(index: i32) -> i32;
    fn LoadImageW(
        module: isize,
        name: *const u16,
        kind: u32,
        width: i32,
        height: i32,
        flags: u32,
    ) -> isize;
    fn CreateIconFromResourceEx(
        bits: *const u8,
        size: u32,
        icon: i32,
        version: u32,
        width: i32,
        height: i32,
        flags: u32,
    ) -> isize;
    fn DestroyIcon(icon: isize) -> i32;
    fn CreatePopupMenu() -> isize;
    fn AppendMenuW(menu: isize, flags: u32, id: usize, label: *const u16) -> i32;
    fn GetCursorPos(point: *mut Point) -> i32;
    fn SetForegroundWindow(hwnd: isize) -> i32;
    fn TrackPopupMenu(
        menu: isize,
        flags: u32,
        x: i32,
        y: i32,
        reserved: i32,
        hwnd: isize,
        rect: *const c_void,
    ) -> i32;
    fn EndMenu() -> i32;
    fn DestroyMenu(menu: isize) -> i32;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{self, Language};

    #[test]
    fn tray_activation_and_tooltip_follow_preferences_until_recording_starts() {
        assert_eq!(TrayClick::default(), TrayClick::Region);
        let title = format!("Snimzo {}", crate::brand::VERSION);
        for (click, expected, ru, en) in [
            (
                TrayClick::Region,
                Event::Region,
                "выделить область",
                "capture a region",
            ),
            (
                TrayClick::Full,
                Event::Full,
                "снять весь экран",
                "capture the full screen",
            ),
            (
                TrayClick::Video,
                Event::Video,
                "записать видео",
                "record the screen",
            ),
        ] {
            for (lang, description, stop) in [
                (Language::English, en, "stop recording"),
                (Language::Russian, ru, "остановить запись"),
            ] {
                i18n::set(lang);
                assert_eq!(Mode::Idle.activation(click), (expected, description));
                for region in [false, true] {
                    for full in [false, true] {
                        let tip = Mode::Idle.tooltip(Hotkeys { region, full }, click);
                        assert!(tip.starts_with(&title));
                        assert!(tip.contains(description));
                        assert!(tip.encode_utf16().count() < 128);
                    }
                }
                for stop_key in [false, true] {
                    let mode = Mode::Recording { stop_key };
                    assert_eq!(mode.activation(click).0, Event::Stop);
                    let tip = mode.tooltip(Hotkeys::default(), click);
                    assert!(tip.starts_with(&title));
                    assert!(tip.encode_utf16().count() < 128);
                    assert!(tip.contains(stop));
                    assert!(!tip.contains(description));
                }
            }
        }
    }

    #[test]
    fn recording_disables_capture_and_advertises_only_a_registered_shortcut() {
        let keys = Hotkeys {
            region: true,
            full: true,
        };
        assert_eq!(
            Mode::Idle.hotkey(keys, REGION as usize),
            Some(Event::Region)
        );
        assert_eq!(Mode::Idle.hotkey(keys, FULL as usize), Some(Event::Full));
        assert_eq!(Mode::Idle.hotkey(keys, VIDEO as usize), None);
        assert!(Mode::Idle.video_label().contains("Запись экрана (видео)…"));
        for stop_key in [false, true] {
            let mode = Mode::Recording { stop_key };
            assert_eq!(mode.hotkey(keys, REGION as usize), None);
            assert_eq!(mode.hotkey(keys, FULL as usize), None);
            assert_eq!(
                mode.hotkey(keys, VIDEO as usize),
                stop_key.then_some(Event::Stop)
            );
            let label = mode.video_label();
            let tip = mode.tooltip(Hotkeys::default(), TrayClick::Region);
            assert!(label.contains("Остановить запись"));
            assert!(tip.contains("Левый щелчок — остановить"));
            assert!(!tip.contains("Print Screen"));
            for text in [label, tip.as_str()] {
                assert_eq!(text.contains("Ctrl+Shift+F11"), stop_key);
                assert!(text.encode_utf16().count() < 128);
            }
        }
    }

    #[test]
    fn stop_is_immediate_and_coalesces_duplicate_activations() {
        let state = State::default();
        state.mode.set(Mode::Recording { stop_key: false });
        state.stop_recording();
        assert_eq!(state.queued.take(), Some(Event::Stop));
        assert_eq!(state.pending.get(), None);
        state.stop_recording();
        assert_eq!(state.queued.take(), None);
        state.mode.set(Mode::Idle);
        state.last_stop.set(None);
        state.stop_recording();
        assert_eq!(state.queued.take(), None);
    }

    #[test]
    fn recording_resource_includes_a_full_color_plane_and_aligned_mask() {
        for side in [16, 20, 24, 32, 48, 64, 96] {
            let image = recording_resource(side);
            let header = [40, side as u32, side as u32 * 2, 0x0020_0001];
            assert_eq!(image[..4], header);
            let mask = 10 + side * side;
            assert_eq!(image.len(), mask + side * side.div_ceil(32));
            assert_eq!(image[10], 0);
            assert_ne!(image[mask] & 0x80, 0);
            let center = 10 + (side + 1) * (side / 2);
            assert_eq!(image[center], u32::MAX);
            assert_eq!(
                image[center + side / 4].to_le_bytes(),
                [0x43, 0x32, 0xf1, 255]
            );
        }
    }

    #[test]
    fn about_links_require_an_exact_match_without_opening_a_browser() {
        for url in [
            "https://github.com/nisaev/snimzo",
            "https://github.com/nisaev/snimzo/releases/latest",
            "https://github.com/nisaev",
            "https://gpui.rs/",
            "https://rust-lang.org/",
            "https://ffmpeg.org/",
            crate::brand::ENCODER_NOTICES,
        ] {
            assert_eq!(open_url(url), Ok(()));
            for suffix in ["/", "?extra=1", "#fragment", "\0", " ", "\n"] {
                assert!(open_url(&format!("{url}{suffix}")).is_err());
            }
        }
        for rejected in [
            "",
            "https://github.com/nisaev/another-project",
            "https://github.com/nisaev/snimzo/releases",
            "https://gpui.rs",
            "https://gpui.rs.example.org/",
            "https://rust-lang.org@example.org/",
            "http://ffmpeg.org/",
            "file:///C:/Documents/",
        ] {
            assert!(open_url(rejected).is_err());
        }
    }

    #[test]
    fn relative_directory_is_rejected_before_consulting_the_shell() {
        assert!(open_folder(Path::new("recordings")).is_err());
    }

    #[test]
    #[ignore = "requires Explorer and both hotkeys to be free. Temporarily installs the tray icon"]
    fn native_tray_roundtrip() {
        STATE.with(|state| {
            // Hold Print Screen under a different owner. Ctrl+Print Screen
            // must still register. Release the competing key and run the
            // same timer handler that Explorer's message loop would call.
            const COMPETITOR: i32 = 95;
            unsafe {
                assert_ne!(
                    RegisterHotKey(0, COMPETITOR, MOD_NOREPEAT, VK_SNAPSHOT),
                    0,
                    "Print Screen is already in use"
                );
            }
            let session = Session::open(state).expect("initialize tray");
            let partial = state.hotkeys.get();
            unsafe {
                assert_ne!(UnregisterHotKey(0, COMPETITOR), 0);
                wnd_proc(state.window.get(), WM_TIMER, RETRY_KEYS, 0);
            }
            assert!(!partial.region, "captured a conflicting registration");
            assert!(partial.full, "Ctrl+Print Screen is already in use");
            let keys = state.hotkeys.get();
            assert!(keys.complete(), "hotkeys unavailable: {}", keys.missing());
            for (id, expected) in [(REGION, Event::Region), (FULL, Event::Full)] {
                unsafe { wnd_proc(state.window.get(), WM_HOTKEY, id as usize, 0) };
                assert_eq!(state.queued.take(), Some(expected));
            }
            assert!(
                state.install_icon(),
                "Explorer did not accept the tray icon"
            );
            assert!(matches!(start(|_| {}), Err(message) if message.contains("уже запущен")));
            drop(session);
            assert_eq!(state.window.get(), 0);
            assert_eq!(state.icon.get(), 0);
            for (id, flags) in [(REGION, 0), (FULL, MOD_CONTROL)] {
                unsafe {
                    assert_ne!(RegisterHotKey(0, id, MOD_NOREPEAT | flags, VK_SNAPSHOT), 0);
                    assert_ne!(UnregisterHotKey(0, id), 0);
                }
            }
        });
    }

    #[test]
    fn hotkeys_route_independently_when_another_program_owns_one() {
        for region in [false, true] {
            for full in [false, true] {
                let keys = Hotkeys { region, full };
                assert_eq!(keys.event(REGION as usize), region.then_some(Event::Region));
                assert_eq!(keys.event(FULL as usize), full.then_some(Event::Full));
                assert_eq!(keys.event(QUIT as usize), None);
                assert_eq!(keys.event(OPEN_FOLDER as usize), None);
                assert_eq!(keys.missing().is_empty(), keys.complete());
                assert_eq!(keys.missing().contains("Ctrl"), !full);
            }
        }
    }

    #[test]
    fn shell_buffers_are_terminated_without_splitting_surrogate_pairs() {
        let mut buffer = [1u16; 5];
        text(&mut buffer, "Я📷Ф!");
        assert_eq!(String::from_utf16(&buffer[..4]).unwrap(), "Я📷Ф");
        assert_eq!(buffer[4], 0);
        text(&mut buffer, "123📷");
        assert_eq!(buffer[3], 0);
        text(&mut buffer, "");
        assert_eq!(buffer[0], 0);
    }
}
