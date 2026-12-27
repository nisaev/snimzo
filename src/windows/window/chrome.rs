//! Native move / size loop for the client-drawn GPUI title bars.
//!
//! GPUI 0.2.2 tests WindowControlArea against the last dispatched mouse
//! event. On Windows the non-client hit test arrives *before* that event.
//! Use the current screen point and the actual last layout instead.
use super::{
    client_rect, ours, GetMonitorInfoW, GetWindowRect, IsZoomed, Kind, MonitorFromWindow,
    MonitorInfo, Point, Rect, ShowWindow,
};
use std::{cell::RefCell, collections::BTreeMap, mem::size_of};

#[cfg(test)]
mod tests;
#[cfg(test)]
pub use tests::check_chrome;

const WM_SETCURSOR: u32 = 0x20;
const WM_GETMINMAXINFO: u32 = 0x24;
const WM_NCDESTROY: u32 = 0x82;
const WM_NCCALCSIZE: u32 = 0x83;
const WM_NCHITTEST: u32 = 0x84;
const WM_NCLBUTTONDOWN: u32 = 0xa1;
const WM_NCLBUTTONDBLCLK: u32 = 0xa3;
const HTNOWHERE: isize = 0;
const HTCLIENT: isize = 1;
const HTCAPTION: isize = 2;
const HTLEFT: isize = 10;
const HTRIGHT: isize = 11;
const HTTOP: isize = 12;
const HTTOPLEFT: isize = 13;
const HTTOPRIGHT: isize = 14;
const HTBOTTOM: isize = 15;
const HTBOTTOMLEFT: isize = 16;
const HTBOTTOMRIGHT: isize = 17;

#[repr(C)]
struct MinMaxInfo {
    reserved: Point,
    max_size: Point,
    max_position: Point,
    min_track: Point,
    max_track: Point,
}

type SubclassProc = unsafe extern "system" fn(isize, u32, usize, isize, usize, usize) -> isize;

#[link(name = "comctl32")]
unsafe extern "system" {
    fn SetWindowSubclass(hwnd: isize, proc: SubclassProc, id: usize, data: usize) -> i32;
    fn RemoveWindowSubclass(hwnd: isize, proc: SubclassProc, id: usize) -> i32;
    fn DefSubclassProc(hwnd: isize, msg: u32, wp: usize, lp: isize) -> isize;
}

#[link(name = "user32")]
unsafe extern "system" {
    fn DefWindowProcW(hwnd: isize, msg: u32, wp: usize, lp: isize) -> isize;
    fn GetDpiForWindow(hwnd: isize) -> u32;
    fn IsWindowEnabled(hwnd: isize) -> i32;
    fn LoadCursorW(instance: isize, name: *const u16) -> isize;
    fn SetCursor(cursor: isize) -> isize;
}

#[derive(Clone, Copy, Default)]
struct Area {
    x: f32,
    y: f32,
    width: f32,
    height: f32,
}

impl Area {
    fn contains(self, point: Point, client: Rect, dpi: u32) -> bool {
        let x = (point.x - client.left) as f32 * 96. / dpi as f32;
        let y = (point.y - client.top) as f32 * 96. / dpi as f32;
        x >= self.x && x < self.x + self.width && y >= self.y && y < self.y + self.height
    }
}

#[derive(Clone, Copy)]
struct Frame {
    kind: Kind,
    drag: Area,
}

// Each HWND belongs to the calling UI thread. Keep only copied geometry
// here, never a reference into GPUI or a pointer owned by a window callback.
thread_local! {
    static FRAMES: RefCell<BTreeMap<isize, Frame>> = const { RefCell::new(BTreeMap::new()) };
}

pub(super) fn install(hwnd: isize, kind: Kind) -> Result<(), String> {
    // A pure move does not necessarily trigger a GPUI redraw. Keep its header.
    if frame(hwnd).is_some_and(|f| f.kind == kind) {
        return Ok(());
    }
    // Same proc/id replaces an existing registration when switching modes.
    if unsafe { SetWindowSubclass(hwnd, subclass, 1, 0) } == 0 {
        return Err(tr!(
            "Не удалось включить перемещение и изменение размера окна.",
            "Could not enable dragging and resizing for this window."
        )
        .into());
    }
    FRAMES.with_borrow_mut(|frames| {
        frames.insert(
            hwnd,
            Frame {
                kind,
                drag: Area::default(),
            },
        );
    });
    Ok(())
}

/// Publish only the free portion of the header in logical GPUI coordinates.
/// Safe during prepaint, with no synchronous calls to the window procedure.
pub fn drag_area(hwnd: isize, x: f32, y: f32, width: f32, height: f32) {
    FRAMES.with_borrow_mut(|frames| {
        if let Some(frame) = frames.get_mut(&hwnd) {
            frame.drag = Area {
                x,
                y,
                width,
                height,
            };
        }
    });
}

fn frame(hwnd: isize) -> Option<Frame> {
    FRAMES.with_borrow(|frames| frames.get(&hwnd).copied())
}

fn screen_point(lp: isize) -> Point {
    // GET_X_LPARAM / GET_Y_LPARAM sign-extend both coordinates.
    Point {
        x: lp as i16 as i32,
        y: (lp >> 16) as i16 as i32,
    }
}

fn hit(frame: Frame, p: Point, outer: Rect, client: Rect, dpi: u32, maximized: bool) -> isize {
    if p.x < outer.left || p.x >= outer.right || p.y < outer.top || p.y >= outer.bottom {
        return HTNOWHERE;
    }
    if !maximized && matches!(frame.kind, Kind::Editor | Kind::Panel) {
        // Include the invisible frame outside the client area. Extend corners
        // along either edge only, leaving the nearby title buttons clickable.
        // The editor's 31-DIP buttons begin 4.5 DIPs below its top edge.
        let edge_dip = if frame.kind == Kind::Editor { 4 } else { 5 };
        let edge = (edge_dip * dpi / 96) as i32;
        let corner = (14 * dpi / 96) as i32;
        let l = p.x - client.left;
        let r = client.right - 1 - p.x;
        let t = p.y - client.top;
        let b = client.bottom - 1 - p.y;
        if l.min(r).min(t).min(b) < edge {
            return match (l < corner, r < corner, t < corner, b < corner) {
                (true, _, true, _) => HTTOPLEFT,
                (_, true, true, _) => HTTOPRIGHT,
                (true, _, _, true) => HTBOTTOMLEFT,
                (_, true, _, true) => HTBOTTOMRIGHT,
                _ if t < edge => HTTOP,
                _ if b < edge => HTBOTTOM,
                _ if l < edge => HTLEFT,
                _ => HTRIGHT,
            };
        }
    }
    if frame.kind != Kind::Overlay && frame.drag.contains(p, client, dpi) {
        HTCAPTION
    } else {
        HTCLIENT
    }
}

fn cursor_resource(hit: isize) -> Option<usize> {
    match hit {
        HTCAPTION => Some(32512),                 // IDC_ARROW
        HTLEFT | HTRIGHT => Some(32644),          // IDC_SIZEWE
        HTTOP | HTBOTTOM => Some(32645),          // IDC_SIZENS
        HTTOPLEFT | HTBOTTOMRIGHT => Some(32642), // IDC_SIZENWSE
        HTTOPRIGHT | HTBOTTOMLEFT => Some(32643), // IDC_SIZENESW
        _ => None,
    }
}

fn minimum(kind: Kind, dpi: u32, border: Point, work: Rect) -> Point {
    let (width, height) = match kind {
        Kind::Editor => (376, 300),
        Kind::Panel => (410, 330),
        Kind::Overlay | Kind::Compact => return Point::default(),
    };
    let scale = |n: u32| (n * dpi).div_ceil(96) as i32;
    Point {
        x: (scale(width) + border.x).min(work.width().max(1)),
        y: (scale(height) + border.y).min(work.height().max(1)),
    }
}

fn track_limits(hwnd: isize, kind: Kind, info: &mut MinMaxInfo) {
    let mut monitor = MonitorInfo {
        size: size_of::<MonitorInfo>() as u32,
        ..Default::default()
    };
    if unsafe { GetMonitorInfoW(MonitorFromWindow(hwnd, 2), &mut monitor) } == 0 {
        return;
    }
    let mut border = Point::default();
    if kind == Kind::Editor {
        let mut outer = Rect::default();
        if unsafe { GetWindowRect(hwnd, &mut outer) } != 0 {
            if let Some(client) = client_rect(hwnd) {
                border.x = (outer.width() - client.width()).max(0);
                border.y = (outer.height() - client.height()).max(0);
            }
        }
    } else {
        // This popup has no non-client frame, including when maximized.
        let work = monitor.work;
        info.max_position = Point {
            x: work.left - monitor.screen.left,
            y: work.top - monitor.screen.top,
        };
        info.max_size = Point {
            x: work.width(),
            y: work.height(),
        };
    }
    info.min_track = minimum(
        kind,
        unsafe { GetDpiForWindow(hwnd) }.max(96),
        border,
        monitor.work,
    );
}

unsafe extern "system" fn subclass(
    hwnd: isize,
    msg: u32,
    wp: usize,
    lp: isize,
    id: usize,
    _data: usize,
) -> isize {
    // Nothing here borrows GPUI. All TLS borrows end before any Win32 call
    // that may dispatch nested messages or even destroy the window.
    match msg {
        WM_NCDESTROY => {
            FRAMES.with_borrow_mut(|frames| {
                frames.remove(&hwnd);
            });
            unsafe { RemoveWindowSubclass(hwnd, subclass, id) };
        }
        WM_NCCALCSIZE if frame(hwnd).is_some_and(|f| f.kind == Kind::Panel) => {
            return 0;
        }
        WM_GETMINMAXINFO if lp != 0 => {
            if let Some(f) = frame(hwnd).filter(|f| matches!(f.kind, Kind::Editor | Kind::Panel)) {
                // Preserve GPUI / Windows maximization defaults for a normal window.
                let result = unsafe { DefSubclassProc(hwnd, msg, wp, lp) };
                if ours(hwnd) {
                    // WM_GETMINMAXINFO supplies a writable MINMAXINFO for the call.
                    track_limits(hwnd, f.kind, unsafe { &mut *(lp as *mut MinMaxInfo) });
                }
                return result;
            }
        }
        WM_NCHITTEST => {
            let mut outer = Rect::default();
            if let (Some(f), Some(client)) = (frame(hwnd), client_rect(hwnd)) {
                if unsafe { GetWindowRect(hwnd, &mut outer) } != 0 {
                    let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
                    return hit(f, screen_point(lp), outer, client, dpi, unsafe {
                        IsZoomed(hwnd) != 0
                    });
                }
            }
        }
        WM_SETCURSOR if wp as isize == hwnd && unsafe { IsWindowEnabled(hwnd) != 0 } => {
            if let Some(resource) = cursor_resource(lp as i16 as isize) {
                // The system owns these shared cursors. No DestroyCursor.
                let cursor = unsafe { LoadCursorW(0, resource as *const u16) };
                if cursor != 0 {
                    unsafe { SetCursor(cursor) };
                    return 1;
                }
            }
        }
        WM_NCLBUTTONDBLCLK if wp as isize == HTCAPTION => {
            if frame(hwnd).is_some_and(|f| matches!(f.kind, Kind::Editor | Kind::Panel)) {
                let command = if unsafe { IsZoomed(hwnd) } != 0 { 9 } else { 3 };
                unsafe { ShowWindow(hwnd, command) }; // SW_RESTORE / SW_MAXIMIZE
            }
            return 0;
        }
        WM_NCLBUTTONDOWN | WM_NCLBUTTONDBLCLK if cursor_resource(wp as isize).is_some() => {
            // GPUI would also dispatch a client MouseDown on the canvas.
            // DefWindowProc starts the native loop, forwarding resize, move
            // and DPI notifications normally through the subclass chain.
            return unsafe { DefWindowProcW(hwnd, msg, wp, lp) };
        }
        _ => {}
    }
    unsafe { DefSubclassProc(hwnd, msg, wp, lp) }
}
