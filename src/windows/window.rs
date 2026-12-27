//! Placement and activation of our own GPUI windows. All coordinates crossing
//! the Win32 boundary are physical screen pixels. These calls can dispatch
//! synchronous window messages, so run them outside a GPUI entity update.
use std::mem::size_of;

mod chrome;
#[cfg(test)]
pub use chrome::check_chrome;
pub use chrome::drag_area;

#[repr(C)]
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Rect {
    pub fn width(self) -> i32 {
        self.right - self.left
    }
    pub fn height(self) -> i32 {
        self.bottom - self.top
    }
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct Point {
    x: i32,
    y: i32,
}

#[repr(C)]
#[derive(Default)]
struct MonitorInfo {
    size: u32,
    screen: Rect,
    work: Rect,
    flags: u32,
}

#[derive(Clone, Copy, Debug)]
pub struct Monitor {
    pub work: Rect,
    pub dpi: u32,
}

impl Monitor {
    pub fn at_pointer() -> Self {
        unsafe {
            let mut cursor = Point::default();
            GetCursorPos(&mut cursor);
            Self::for_monitor(MonitorFromPoint(cursor, 2))
        }
    }

    pub fn for_window(hwnd: isize) -> Self {
        Self::for_monitor(unsafe { MonitorFromWindow(hwnd, 2) })
    }

    fn for_monitor(hmon: isize) -> Self {
        let mut info = MonitorInfo {
            size: size_of::<MonitorInfo>() as u32,
            ..Default::default()
        };
        let (mut dpi, mut vertical) = (96, 96);
        unsafe {
            if GetMonitorInfoW(hmon, &mut info) == 0 {
                info.work = Rect {
                    left: 0,
                    top: 0,
                    right: GetSystemMetrics(0),
                    bottom: GetSystemMetrics(1),
                };
            }
            if GetDpiForMonitor(hmon, 0, &mut dpi, &mut vertical) < 0 {
                dpi = 96;
            }
        }
        Self {
            work: info.work,
            dpi: dpi.max(96),
        }
    }

    pub fn centered(self, editing: bool) -> Rect {
        let area = self.work;
        let scale = self.dpi as f32 / 96.0;
        let (w, h) = if editing { (1050., 720.) } else { (566., 356.) };
        let margin = if editing { 48 } else { 16 };
        let width = ((w * scale).round() as i32).min((area.width() - margin).max(1));
        let height = ((h * scale).round() as i32).min((area.height() - margin).max(1));
        let left = area.left + (area.width() - width) / 2;
        let top = area.top + (area.height() - height) / 2;
        Rect {
            left,
            top,
            right: left + width,
            bottom: top + height,
        }
    }
}

#[link(name = "user32")]
unsafe extern "system" {
    fn SetProcessDpiAwarenessContext(value: isize) -> i32;
    fn GetCursorPos(point: *mut Point) -> i32;
    fn GetSystemMetrics(index: i32) -> i32;
    fn MonitorFromPoint(point: Point, flags: u32) -> isize;
    fn MonitorFromWindow(hwnd: isize, flags: u32) -> isize;
    fn GetMonitorInfoW(hmon: isize, info: *mut MonitorInfo) -> i32;
    fn EnumThreadWindows(
        thread: u32,
        callback: unsafe extern "system" fn(isize, isize) -> i32,
        param: isize,
    ) -> i32;
    fn GetWindowTextW(hwnd: isize, title: *mut u16, count: i32) -> i32;
    fn GetWindowThreadProcessId(hwnd: isize, pid: *mut u32) -> u32;
    fn SetWindowPos(hwnd: isize, z: isize, x: i32, y: i32, w: i32, h: i32, flags: u32) -> i32;
    fn GetWindowLongPtrW(hwnd: isize, index: i32) -> isize;
    fn SetWindowLongPtrW(hwnd: isize, index: i32, value: isize) -> isize;
    fn GetClientRect(hwnd: isize, rect: *mut Rect) -> i32;
    fn ClientToScreen(hwnd: isize, point: *mut Point) -> i32;
    fn GetWindowRect(hwnd: isize, rect: *mut Rect) -> i32;
    fn IsIconic(hwnd: isize) -> i32;
    fn IsZoomed(hwnd: isize) -> i32;
    fn ShowWindow(hwnd: isize, how: i32) -> i32;
    fn SetForegroundWindow(hwnd: isize) -> i32;
    fn AllowSetForegroundWindow(pid: u32) -> i32;
    fn SetWindowDisplayAffinity(hwnd: isize, affinity: u32) -> i32;
    fn SetFocus(hwnd: isize) -> isize;
    fn MessageBoxW(owner: isize, message: *const u16, title: *const u16, flags: u32) -> i32;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetCurrentThreadId() -> u32;
    fn SetLastError(error: u32);
    fn GetLastError() -> u32;
}

#[link(name = "shcore")]
unsafe extern "system" {
    fn GetDpiForMonitor(monitor: isize, kind: u32, x: *mut u32, y: *mut u32) -> i32;
}

#[link(name = "dwmapi")]
unsafe extern "system" {
    fn DwmSetWindowAttribute(hwnd: isize, attr: u32, value: *const i32, size: u32) -> i32;
}

pub fn enable_dpi() {
    // The embedded manifest usually establishes PerMonitorV2 first.
    unsafe { SetProcessDpiAwarenessContext(-4) };
}

pub fn allow_foreground(pid: u32) {
    unsafe { AllowSetForegroundWindow(pid) };
}

pub fn error(owner: isize, message: &str) {
    message_box(owner, message, 0x10);
}

pub fn discard(owner: isize) -> bool {
    // MB_YESNO | MB_ICONQUESTION | MB_DEFBUTTON2. Never discard by accident.
    message_box(
        owner,
        tr!(
            "Закрыть снимок и потерять несохранённую разметку?",
            "Close the screenshot and discard unsaved annotations?"
        ),
        0x124,
    ) == 6
}

fn message_box(owner: isize, message: &str, flags: u32) -> i32 {
    let title: Vec<_> = "Snimzo".encode_utf16().chain([0]).collect();
    let message: Vec<_> = message.encode_utf16().chain([0]).collect();
    unsafe { MessageBoxW(owner, message.as_ptr(), title.as_ptr(), flags) }
}

struct Search {
    title: Vec<u16>,
    result: isize,
}

/// GPUI 0.2 does not re-export raw-window-handle. Restrict lookup to windows
/// created by our own UI thread and the specific title just assigned by GPUI.
pub fn by_title(title: &str) -> Option<isize> {
    unsafe extern "system" fn visit(hwnd: isize, param: isize) -> i32 {
        // EnumThreadWindows is synchronous and the caller owns this Search.
        let search = unsafe { &mut *(param as *mut Search) };
        let mut text = [0u16; 128];
        let count = unsafe { GetWindowTextW(hwnd, text.as_mut_ptr(), text.len() as i32) };
        if count > 0 && text[..count as usize] == *search.title {
            search.result = hwnd;
            return 0;
        }
        1
    }
    let mut search = Search {
        title: title.encode_utf16().collect(),
        result: 0,
    };
    unsafe {
        EnumThreadWindows(
            GetCurrentThreadId(),
            visit,
            (&mut search as *mut Search) as isize,
        )
    };
    (search.result != 0).then_some(search.result)
}

pub fn ours(hwnd: isize) -> bool {
    hwnd != 0
        && unsafe { GetWindowThreadProcessId(hwnd, std::ptr::null_mut()) == GetCurrentThreadId() }
}

pub fn hide(hwnd: isize) {
    if ours(hwnd) {
        unsafe { ShowWindow(hwnd, 0) };
    }
}

/// Keep our recording controls out of the selected pixels on supported
/// Windows versions. The tray remains available when this is unsupported.
pub fn exclude_controls(hwnd: isize, exclude: bool) -> bool {
    ours(hwnd) && unsafe { SetWindowDisplayAffinity(hwnd, if exclude { 0x11 } else { 0 }) != 0 }
}

pub fn show_without_focus(hwnd: isize) {
    if ours(hwnd) {
        unsafe {
            ShowWindow(hwnd, 4);
        }
    }
}

pub fn reveal(hwnd: isize) {
    if !ours(hwnd) {
        return;
    }
    unsafe {
        ShowWindow(hwnd, if IsIconic(hwnd) != 0 { 9 } else { 5 });
        SetForegroundWindow(hwnd);
        SetFocus(hwnd);
    }
}

/// Actual screen bounds, including the invisible resize frame. Never persist
/// the off-screen placeholder rectangle of a minimized window.
pub fn outer_rect(hwnd: isize) -> Option<Rect> {
    let mut rect = Rect::default();
    (ours(hwnd) && unsafe { IsIconic(hwnd) == 0 && GetWindowRect(hwnd, &mut rect) != 0 })
        .then_some(rect)
}

pub fn maximized(hwnd: isize) -> bool {
    ours(hwnd) && unsafe { IsZoomed(hwnd) != 0 }
}

pub fn minimized(hwnd: isize) -> bool {
    ours(hwnd) && unsafe { IsIconic(hwnd) != 0 }
}

pub fn client_rect(hwnd: isize) -> Option<Rect> {
    let mut area = Rect::default();
    let mut origin = Point::default();
    unsafe {
        if GetClientRect(hwnd, &mut area) == 0 || ClientToScreen(hwnd, &mut origin) == 0 {
            return None;
        }
    }
    Some(Rect {
        left: origin.x,
        top: origin.y,
        right: origin.x + area.width(),
        bottom: origin.y + area.height(),
    })
}

/// Use an actual popup for the overlay. GPUI's default placement is constrained
/// to one monitor, whereas a selection may cross physical display boundaries.
pub fn place(hwnd: isize, target: Rect, overlay: bool) -> Result<(), String> {
    place_window(
        hwnd,
        target,
        if overlay { Kind::Overlay } else { Kind::Editor },
    )
}

/// Reuse the settings HWND as a fixed-size, movable recording toolbar.
pub fn place_panel(hwnd: isize, target: Rect, compact: bool) -> Result<(), String> {
    place_window(
        hwnd,
        target,
        if compact { Kind::Compact } else { Kind::Panel },
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Editor,
    Overlay,
    Panel,
    Compact,
}

fn set_style(hwnd: isize, index: i32, style: isize) -> Result<(), String> {
    // A GPUI popup can legitimately have a previous style of zero.
    unsafe {
        SetLastError(0);
        if SetWindowLongPtrW(hwnd, index, style) == 0 {
            let code = GetLastError();
            if code != 0 {
                let e = std::io::Error::from_raw_os_error(code as i32);
                return Err(trf!(
                    "Не удалось настроить окно. {e}",
                    "Could not set the window style. {e}"
                ));
            }
        }
    }
    Ok(())
}

fn panel_ex_style(style: isize, compact: bool) -> isize {
    const WS_EX_TOOLWINDOW: isize = 0x80;
    const WS_EX_APPWINDOW: isize = 0x0004_0000;
    if compact {
        (style & !WS_EX_APPWINDOW) | WS_EX_TOOLWINDOW
    } else {
        (style & !WS_EX_TOOLWINDOW) | WS_EX_APPWINDOW
    }
}

fn place_window(hwnd: isize, target: Rect, kind: Kind) -> Result<(), String> {
    const SWP_NOACTIVATE: u32 = 0x10;
    const SWP_FRAMECHANGED: u32 = 0x20;
    const WS_POPUP: isize = 0x8000_0000u32 as isize;
    const WS_VISIBLE: isize = 0x1000_0000;
    const WS_SYSMENU: isize = 0x0008_0000;
    const WS_THICKFRAME: isize = 0x0004_0000;
    const WS_MINIMIZEBOX: isize = 0x0002_0000;
    const WS_MAXIMIZEBOX: isize = 0x0001_0000;
    const GWL_STYLE: i32 = -16;
    const GWL_EXSTYLE: i32 = -20;
    const HWND_TOPMOST: isize = -1;
    const HWND_NOTOPMOST: isize = -2;
    if !ours(hwnd) {
        return Err(tr!(
            "Не найдено окно Snimzo.",
            "Could not find the Snimzo window."
        )
        .into());
    }
    if kind != Kind::Overlay {
        chrome::install(hwnd, kind)?;
    }
    let popup = kind != Kind::Editor;
    let topmost = matches!(kind, Kind::Overlay | Kind::Compact);
    unsafe {
        if popup {
            // WS_THICKFRAME enables the native sizing loop. The panel subclass
            // keeps the entire popup client-drawn, including these borders.
            let mut style = WS_POPUP | (GetWindowLongPtrW(hwnd, GWL_STYLE) & WS_VISIBLE);
            if kind == Kind::Panel {
                style |= WS_THICKFRAME | WS_SYSMENU | WS_MINIMIZEBOX | WS_MAXIMIZEBOX;
            }
            set_style(hwnd, GWL_STYLE, style)?;
            if matches!(kind, Kind::Panel | Kind::Compact) {
                // Change taskbar presence while hidden. Keep the GPUI renderer's
                // WS_EX_NOREDIRECTIONBITMAP and all unrelated extended styles.
                let current = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
                let desired = panel_ex_style(current, kind == Kind::Compact);
                if current != desired {
                    set_style(hwnd, GWL_EXSTYLE, desired)?;
                }
            }
            DwmSetWindowAttribute(hwnd, 3, &1, 4); // no transition animation
            DwmSetWindowAttribute(hwnd, 33, &1, 4); // square corners on Windows 11
        } else if IsZoomed(hwnd) != 0 || IsIconic(hwnd) != 0 {
            ShowWindow(hwnd, 9);
        }
        let mut r = target;
        for _ in 0..3 {
            if SetWindowPos(
                hwnd,
                if topmost {
                    HWND_TOPMOST
                } else {
                    HWND_NOTOPMOST
                },
                r.left,
                r.top,
                r.width(),
                r.height(),
                SWP_NOACTIVATE | SWP_FRAMECHANGED,
            ) == 0
            {
                let e = std::io::Error::last_os_error();
                return Err(trf!(
                    "Не удалось расположить окно. {e}",
                    "Could not position the window. {e}"
                ));
            }
            // Moving to a monitor of a different DPI can trigger WM_DPICHANGED
            // and an immediate OS resize. Reconcile against the actual rect.
            let mut actual = Rect::default();
            if popup {
                actual = client_rect(hwnd).ok_or(tr!(
                    "Не удалось измерить рабочую область.",
                    "Could not measure the client area."
                ))?;
            } else if GetWindowRect(hwnd, &mut actual) == 0 {
                break;
            }
            if actual == target {
                return Ok(());
            }
            let mut outer = Rect::default();
            if GetWindowRect(hwnd, &mut outer) == 0 {
                break;
            }
            r = Rect {
                left: outer.left + target.left - actual.left,
                top: outer.top + target.top - actual.top,
                right: outer.right + target.right - actual.right,
                bottom: outer.bottom + target.bottom - actual.bottom,
            };
        }
    }
    if kind == Kind::Overlay {
        Err(tr!(
            "Windows не удалось совместить границы выделения с рабочим столом.",
            "Windows could not align the selection area with the desktop."
        )
        .into())
    } else if kind == Kind::Compact {
        Err(tr!(
            "Не удалось разместить панель записи.",
            "Could not position the recording toolbar."
        )
        .into())
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn taskbar_button_is_reversible_and_keeps_renderer_flags() {
        let flags = 0x0020_0000 | 0x8;
        let tool = flags | 0x80;
        let settings = flags | 0x0004_0000;
        assert_eq!(panel_ex_style(tool, false), settings);
        assert_eq!(panel_ex_style(settings, false), settings);
        assert_eq!(panel_ex_style(settings, true), tool);
    }

    #[test]
    fn windows_fit_even_on_negative_and_high_dpi_monitors() {
        for dpi in [96, 120, 144, 192, 240] {
            let m = Monitor {
                work: Rect {
                    left: -1920,
                    top: -300,
                    right: 0,
                    bottom: 740,
                },
                dpi,
            };
            for editing in [false, true] {
                let r = m.centered(editing);
                assert!(r.left >= m.work.left && r.top >= m.work.top);
                assert!(r.right <= m.work.right && r.bottom <= m.work.bottom);
                assert_eq!(
                    r.width(),
                    (((if editing { 1050 } else { 566 }) * dpi as i32 + 48) / 96)
                        .min(1920 - if editing { 48 } else { 16 })
                );
            }
        }
    }
}
