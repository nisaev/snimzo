//! A single-thread, fixed-region video source. The encoder borrows the
//! top-down BGRX DIB directly until the next frame, without a staging copy.
use super::{io::BitmapInfo, window::Rect};
use std::{
    ffi::c_void,
    mem::size_of,
    ptr, slice,
    time::{Duration, Instant},
};

fn bad_area() -> &'static str {
    tr!(
        "Некорректный размер или координаты области записи.",
        "The recording area has an invalid size or position."
    )
}

fn outside() -> &'static str {
    tr!(
        "Область записи выходит за границы рабочего стола.",
        "The recording area extends beyond the desktop."
    )
}

fn no_screen() -> &'static str {
    tr!(
        "Рабочий стол недоступен. Проверьте подключение монитора и блокировку Windows.",
        "The desktop is unavailable. Check that the monitor is connected and Windows is unlocked."
    )
}

fn no_buffer() -> &'static str {
    tr!(
        "Не удалось создать видеобуфер. Выберите область меньшего размера.",
        "Could not allocate a video buffer. Select a smaller area."
    )
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetCurrentThreadId() -> u32;
}

#[link(name = "user32")]
unsafe extern "system" {
    fn GetDC(hwnd: isize) -> isize;
    fn ReleaseDC(hwnd: isize, dc: isize) -> i32;
    fn GetThreadDesktop(thread: u32) -> isize;
    fn GetUserObjectInformationW(
        object: isize,
        index: i32,
        info: *mut c_void,
        len: u32,
        needed: *mut u32,
    ) -> i32;
    fn EnumDisplayMonitors(
        dc: isize,
        clip: *const Rect,
        callback: unsafe extern "system" fn(isize, isize, *mut Rect, isize) -> i32,
        param: isize,
    ) -> i32;
    fn GetCursorInfo(info: *mut CursorInfo) -> i32;
    fn GetIconInfo(icon: isize, info: *mut IconInfo) -> i32;
    fn DrawIconEx(
        dc: isize,
        x: i32,
        y: i32,
        icon: isize,
        width: i32,
        height: i32,
        frame: u32,
        brush: isize,
        flags: u32,
    ) -> i32;
}

#[link(name = "gdi32")]
unsafe extern "system" {
    fn CreateCompatibleDC(source: isize) -> isize;
    fn DeleteDC(dc: isize) -> i32;
    fn CreateDIBSection(
        dc: isize,
        info: *const BitmapInfo,
        usage: u32,
        bits: *mut *mut c_void,
        section: isize,
        offset: u32,
    ) -> isize;
    fn SelectObject(dc: isize, object: isize) -> isize;
    fn DeleteObject(object: isize) -> i32;
    fn GetObjectW(object: isize, size: i32, out: *mut c_void) -> i32;
    fn CreateRectRgn(left: i32, top: i32, right: i32, bottom: i32) -> isize;
    fn ExtSelectClipRgn(dc: isize, region: isize, mode: i32) -> i32;
    fn BitBlt(
        dst: isize,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        src: isize,
        src_x: i32,
        src_y: i32,
        op: u32,
    ) -> i32;
    fn GdiFlush() -> i32;
}

fn region(x: i32, y: i32, width: u32, height: u32) -> Result<Rect, String> {
    let w = i32::try_from(width).map_err(|_| bad_area())?;
    let h = i32::try_from(height).map_err(|_| bad_area())?;
    if w == 0 || h == 0 {
        return Err(bad_area().into());
    }
    Ok(Rect {
        left: x,
        top: y,
        right: x.checked_add(w).ok_or_else(bad_area)?,
        bottom: y.checked_add(h).ok_or_else(bad_area)?,
    })
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Display {
    handle: isize,
    bounds: Rect,
}

// GetThreadDesktop returns a borrowed handle. UOI_IO checks that the
// worker's own desktop is still the input desktop, e.g. after a lock.
fn check_desktop(desktop: isize) -> Result<(), String> {
    const UOI_IO: i32 = 6;
    let mut active = 0i32;
    let mut needed = 0;
    let ok = unsafe {
        GetUserObjectInformationW(
            desktop,
            UOI_IO,
            ptr::addr_of_mut!(active).cast(),
            size_of::<i32>() as u32,
            &mut needed,
        )
    };
    if ok == 0 || active == 0 {
        return Err(no_screen().into());
    }
    Ok(())
}

fn displays(list: &mut Vec<Display>) -> Result<(), String> {
    unsafe extern "system" fn collect(
        handle: isize,
        _: isize,
        bounds: *mut Rect,
        param: isize,
    ) -> i32 {
        // Synchronous enumeration, no references retained by the callback.
        let list = unsafe { &mut *(param as *mut Vec<Display>) };
        if bounds.is_null() || list.try_reserve(1).is_err() {
            return 0;
        }
        let bounds = unsafe { *bounds };
        if bounds.right <= bounds.left || bounds.bottom <= bounds.top {
            return 0;
        }
        list.push(Display { handle, bounds });
        1
    }

    list.clear();
    let ok = unsafe { EnumDisplayMonitors(0, ptr::null(), collect, ptr::from_mut(list) as isize) };
    if ok == 0 || list.is_empty() {
        return Err(no_screen().into());
    }
    list.sort_unstable_by_key(|display| display.handle);
    Ok(())
}

// Keep real monitor intersections in frame coordinates. Exclude holes in
// L-shaped desktops from both BitBlt and cursor drawing.
fn clips(area: Rect, monitors: &[Display]) -> Result<Vec<Rect>, String> {
    let mut desktop = monitors.first().ok_or_else(no_screen)?.bounds;
    let mut parts = Vec::new();
    for display in monitors {
        let r = display.bounds;
        desktop.left = desktop.left.min(r.left);
        desktop.top = desktop.top.min(r.top);
        desktop.right = desktop.right.max(r.right);
        desktop.bottom = desktop.bottom.max(r.bottom);
        let left = area.left.max(r.left);
        let top = area.top.max(r.top);
        let right = area.right.min(r.right);
        let bottom = area.bottom.min(r.bottom);
        if left < right && top < bottom {
            parts.push(Rect {
                left: left - area.left,
                top: top - area.top,
                right: right - area.left,
                bottom: bottom - area.top,
            });
        }
    }
    if area.left < desktop.left
        || area.top < desktop.top
        || area.right > desktop.right
        || area.bottom > desktop.bottom
        || parts.is_empty()
    {
        return Err(outside().into());
    }
    Ok(parts)
}

struct Screen(isize);

impl Drop for Screen {
    fn drop(&mut self) {
        unsafe { ReleaseDC(0, self.0) };
    }
}

struct Surface {
    dc: isize,
    bitmap: isize,
    previous: isize,
    area: Rect,
    // The DIB belongs to this DC. Its raw pointer also makes the owning
    // Frames !Send + !Sync, so ReleaseDC runs on the acquiring thread.
    bits: *mut c_void,
    len: usize,
}

impl Drop for Surface {
    fn drop(&mut self) {
        unsafe {
            if self.previous != 0 {
                SelectObject(self.dc, self.previous);
            }
            if self.bitmap != 0 {
                DeleteObject(self.bitmap);
            }
            DeleteDC(self.dc);
        }
    }
}

impl Surface {
    fn new(source: isize, area: Rect) -> Result<Self, String> {
        let (w, h) = (area.width(), area.height());
        let info = BitmapInfo::bgrx(w, h).map_err(|_| no_buffer())?;
        let dc = unsafe { CreateCompatibleDC(source) };
        if dc == 0 {
            return Err(no_buffer().into());
        }
        let mut result = Self {
            dc,
            bitmap: 0,
            previous: 0,
            area,
            bits: ptr::null_mut(),
            // bgrx validates the complete allocation including overflow.
            len: w as usize * h as usize * 4,
        };
        unsafe {
            result.bitmap = CreateDIBSection(dc, &info, 0, &mut result.bits, 0, 0);
            if result.bitmap == 0 || result.bits.is_null() {
                return Err(no_buffer().into());
            }
            // Only uncovered gaps stay black. No full-size clear per frame.
            ptr::write_bytes(result.bits.cast::<u8>(), 0, result.len);
            let previous = SelectObject(dc, result.bitmap);
            if previous == 0 || previous == -1 {
                return Err(no_buffer().into());
            }
            result.previous = previous;
        }
        Ok(result)
    }

    fn set_clip(&mut self, parts: &[Rect]) -> Result<(), String> {
        const RGN_COPY: i32 = 5;
        const RGN_OR: i32 = 2;
        if parts
            .iter()
            .any(|r| r.width() == self.area.width() && r.height() == self.area.height())
        {
            return Ok(());
        }
        for (i, r) in parts.iter().enumerate() {
            let region = unsafe { CreateRectRgn(r.left, r.top, r.right, r.bottom) };
            if region == 0 {
                return Err(no_buffer().into());
            }
            let mode = if i == 0 { RGN_COPY } else { RGN_OR };
            // ExtSelectClipRgn makes its own copy, even on a memory DC.
            let ok = unsafe { ExtSelectClipRgn(self.dc, region, mode) };
            unsafe { DeleteObject(region) };
            if ok == 0 {
                return Err(no_buffer().into());
            }
        }
        Ok(())
    }

    fn capture(&mut self, source: isize) -> Result<(), String> {
        const SRCCOPY: u32 = 0x00cc_0020;
        const CAPTUREBLT: u32 = 0x4000_0000;
        const NOMIRRORBITMAP: u32 = 0x8000_0000;
        let r = self.area;
        // Always request the chosen rectangle, never the whole desktop.
        let ok = unsafe {
            BitBlt(
                self.dc,
                0,
                0,
                r.width(),
                r.height(),
                source,
                r.left,
                r.top,
                SRCCOPY | CAPTUREBLT | NOMIRRORBITMAP,
            )
        };
        if ok == 0 {
            return Err(tr!(
                "Не удалось получить видеокадр. Проверьте доступ к экрану.",
                "Could not capture a video frame. Check screen access."
            )
            .into());
        }
        // Commit the required pixels separately. GdiFlush reports failures
        // for the whole batch, so optional cursor work must come later.
        if unsafe { GdiFlush() } == 0 {
            return Err(tr!(
                "Windows не удалось завершить захват видеокадра.",
                "Windows could not finish capturing the video frame."
            )
            .into());
        }
        Ok(())
    }

    fn bytes(&self) -> &[u8] {
        // Initialized at construction and synchronized before reading. Rust's
        // borrow prevents either a new transfer or destruction while read.
        unsafe { slice::from_raw_parts(self.bits.cast::<u8>(), self.len) }
    }
}

/// Open and consume on one recording thread with PerMonitorV2 enabled.
pub struct Frames {
    transfer: Transfer,
    surface: Surface,
    source: Screen,
    desktop: isize,
    initial: Vec<Display>,
    current: Vec<Display>,
    cursor: Option<Cursor>,
}

/// Skip partially written frames. Desktop checks never share this grace.
#[derive(Default)]
struct Transfer {
    started: bool,
    missing_since: Option<Instant>,
}

impl Transfer {
    fn accept(&mut self, now: Instant, result: Result<(), String>) -> Result<bool, String> {
        match result {
            Ok(()) => {
                self.started = true;
                self.missing_since = None;
                Ok(true)
            }
            Err(_)
                if self.started
                    && now.duration_since(*self.missing_since.get_or_insert(now))
                        < Duration::from_secs(5) =>
            {
                Ok(false)
            }
            Err(error) => Err(error),
        }
    }
}

impl Frames {
    pub fn open(x: i32, y: i32, width: u32, height: u32, cursor: bool) -> Result<Self, String> {
        let area = region(x, y, width, height)?;
        let desktop = unsafe { GetThreadDesktop(GetCurrentThreadId()) };
        check_desktop(desktop)?;
        let mut initial = Vec::new();
        displays(&mut initial)?;
        let parts = clips(area, &initial)?;
        let screen = unsafe { GetDC(0) };
        if screen == 0 {
            return Err(no_screen().into());
        }
        let source = Screen(screen);
        let mut surface = Surface::new(source.0, area)?;
        surface.set_clip(&parts)?;
        Ok(Self {
            transfer: Transfer::default(),
            surface,
            source,
            desktop,
            current: Vec::with_capacity(initial.len()),
            initial,
            cursor: cursor.then(Cursor::default),
        })
    }

    fn verify(&mut self) -> Result<(), String> {
        check_desktop(self.desktop)?;
        displays(&mut self.current)?;
        if self.current != self.initial {
            return Err(tr!(
                "Изменилась конфигурация мониторов. Выберите область записи заново.",
                "The display configuration changed. Select the recording area again."
            )
            .into());
        }
        Ok(())
    }

    /// Returns exactly width * height * 4 bytes, valid until the next call.
    /// The fourth byte is reserved and must be ignored by the encoder.
    pub fn next(&mut self) -> Result<Option<&[u8]>, String> {
        self.verify()?;
        let captured = self.surface.capture(self.source.0);
        if !self.transfer.accept(Instant::now(), captured)? {
            self.verify()?;
            return Ok(None);
        }
        if let Some(cursor) = &mut self.cursor {
            cursor.draw(&mut self.surface, CursorInfo::current());
        }
        // Discard the frame if the desktop changed during the transfer.
        self.verify()?;
        Ok(Some(self.surface.bytes()))
    }
}

#[repr(C)]
#[derive(Default)]
struct CursorInfo {
    size: u32,
    flags: u32,
    handle: isize,
    x: i32,
    y: i32,
}

impl CursorInfo {
    fn current() -> Option<Self> {
        let mut info = Self {
            size: size_of::<Self>() as u32,
            ..Self::default()
        };
        (unsafe { GetCursorInfo(&mut info) } != 0).then_some(info)
    }
}

#[repr(C)]
#[derive(Default)]
struct IconInfo {
    is_icon: i32,
    hot_x: u32,
    hot_y: u32,
    mask: isize,
    color: isize,
}

impl Drop for IconInfo {
    fn drop(&mut self) {
        // GetIconInfo allocates both bitmaps for the caller. By contrast
        // GetCursorInfo's system cursor is borrowed and never destroyed.
        for object in [self.mask, self.color] {
            if object != 0 {
                unsafe { DeleteObject(object) };
            }
        }
    }
}

#[repr(C)]
#[derive(Default)]
struct NativeBitmap {
    kind: i32,
    width: i32,
    height: i32,
    stride: i32,
    planes: u16,
    bits_per_pixel: u16,
    data: isize,
}

#[cfg(target_pointer_width = "64")]
const _: [(); 24] = [(); size_of::<CursorInfo>()];
#[cfg(target_pointer_width = "64")]
const _: [(); 32] = [(); size_of::<IconInfo>()];
#[cfg(target_pointer_width = "64")]
const _: [(); 32] = [(); size_of::<NativeBitmap>()];

#[derive(Clone, Copy)]
struct Shape {
    handle: isize,
    width: i32,
    height: i32,
    hot_x: u32,
    hot_y: u32,
}

impl Shape {
    fn read(handle: isize) -> Option<Self> {
        let mut info = IconInfo::default();
        if unsafe { GetIconInfo(handle, &mut info) } == 0 {
            return None;
        }
        let mono = info.color == 0;
        let bitmap = if mono { info.mask } else { info.color };
        let mut data = NativeBitmap::default();
        let len = size_of::<NativeBitmap>() as i32;
        if unsafe { GetObjectW(bitmap, len, ptr::addr_of_mut!(data).cast()) } != len {
            return None;
        }
        // Monochrome cursors stack the AND and XOR masks vertically.
        let height = if mono { data.height / 2 } else { data.height };
        if data.width <= 0 || height <= 0 {
            return None;
        }
        Some(Self {
            handle,
            width: data.width,
            height,
            hot_x: info.hot_x,
            hot_y: info.hot_y,
        })
    }

    fn position(self, x: i32, y: i32, area: Rect) -> Option<(i32, i32)> {
        let left = i64::from(x) - i64::from(area.left) - i64::from(self.hot_x);
        let top = i64::from(y) - i64::from(area.top) - i64::from(self.hot_y);
        if left >= i64::from(area.width())
            || top >= i64::from(area.height())
            || left + i64::from(self.width) <= 0
            || top + i64::from(self.height) <= 0
        {
            return None;
        }
        // The intersecting image can start outside the frame. Let the
        // destination DC clip it without shifting its hotspot.
        Some((left as i32, top as i32))
    }
}

#[derive(Default)]
struct Cursor {
    // Cache only geometry, not an owned bitmap or cursor. Drawing uses the
    // current handle from GetCursorInfo on every frame.
    shape: Option<Shape>,
}

impl Cursor {
    // A VM can take ownership of the pointer or replace its handle between
    // calls. A missed overlay must never interrupt the video or audio stream.
    fn draw(&mut self, surface: &mut Surface, info: Option<CursorInfo>) {
        const DI_NORMAL: u32 = 3;
        const DI_NOMIRROR: u32 = 16;
        self.overlay(surface.area, info, Shape::read, |shape, x, y| unsafe {
            DrawIconEx(
                surface.dc,
                x,
                y,
                shape.handle,
                shape.width,
                shape.height,
                0,
                0,
                DI_NORMAL | DI_NOMIRROR,
            ) != 0
        });
        // Drain even a failed draw before the encoder reads the DIB or the
        // next frame starts. Only the cursor used GDI since capture().
        if unsafe { GdiFlush() } == 0 {
            self.shape = None;
        }
    }

    fn overlay(
        &mut self,
        area: Rect,
        info: Option<CursorInfo>,
        read: impl FnOnce(isize) -> Option<Shape>,
        paint: impl FnOnce(Shape, i32, i32) -> bool,
    ) {
        const CURSOR_SHOWING: u32 = 1;
        const CURSOR_SUPPRESSED: u32 = 2;
        let Some(info) = info.filter(|i| {
            i.handle != 0 && i.flags & (CURSOR_SHOWING | CURSOR_SUPPRESSED) == CURSOR_SHOWING
        }) else {
            self.shape = None;
            return;
        };
        if self.shape.map(|s| s.handle) != Some(info.handle) {
            self.shape = read(info.handle);
        }
        let Some(shape) = self.shape else { return };
        let Some((x, y)) = shape.position(info.x, info.y, area) else {
            return;
        };
        if !paint(shape, x, y) {
            self.shape = None;
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn failed_transfers_skip_only_transient_gaps_after_a_real_first_frame() {
        let mut transfer = Transfer::default();
        let start = Instant::now();
        let transient = || Err("transfer".to_string());
        assert!(transfer.accept(start, transient()).is_err());
        assert!(transfer.accept(start, Ok(())).unwrap());
        assert!(!transfer.accept(start, transient()).unwrap());
        let later = start + Duration::from_secs(4);
        assert!(!transfer.accept(later, transient()).unwrap());
        assert!(transfer.accept(later, Ok(())).unwrap());
        assert!(!transfer.accept(later, transient()).unwrap());
        assert!(transfer
            .accept(later + Duration::from_secs(5), transient())
            .is_err());
    }

    fn display(handle: isize, x: i32, y: i32, w: u32, h: u32) -> Display {
        Display {
            handle,
            bounds: region(x, y, w, h).unwrap(),
        }
    }

    #[test]
    fn invalid_dimensions_and_overflow_are_rejected_without_opening_a_dc() {
        assert!(region(0, 0, 0, 4).is_err());
        assert!(region(0, 0, 4, 0).is_err());
        assert!(region(-1, -1, u32::MAX, 1).is_err());
        assert!(region(i32::MAX, 0, 1, 1).is_err());
        assert!(region(0, i32::MAX - 2, 1, 3).is_err());
        assert!(BitmapInfo::bgrx(65_536, 65_536).is_err());
        assert!(BitmapInfo::bgrx(1, i32::MIN).is_err());
    }

    #[test]
    fn negative_coordinates_and_monitor_gaps_use_frame_relative_clipping() {
        let monitors = [display(1, -100, -20, 100, 80), display(2, 0, -60, 100, 120)];
        let area = region(-50, -40, 70, 80).unwrap();
        assert_eq!(
            clips(area, &monitors).unwrap(),
            [
                region(0, 20, 50, 60).unwrap(),
                region(50, 0, 20, 80).unwrap()
            ]
        );
        assert!(clips(area, &[]).is_err());
        assert!(clips(area, &monitors[..1]).is_err());
        for invalid in [
            region(-50, -60, 10, 10).unwrap(),
            region(-101, 0, 2, 2).unwrap(),
            region(99, 0, 2, 2).unwrap(),
            region(0, -61, 2, 2).unwrap(),
            region(0, 59, 2, 2).unwrap(),
        ] {
            assert_eq!(clips(invalid, &monitors).unwrap_err(), outside());
        }
    }

    #[test]
    fn hotspot_outside_the_frame_keeps_partial_cursor_images_at_all_edges() {
        let shape = Shape {
            handle: 0,
            width: 16,
            height: 24,
            hot_x: 5,
            hot_y: 9,
        };
        let area = region(-300, -160, 100, 80).unwrap();
        assert_eq!(shape.position(-310, -161, area), Some((-15, -10)));
        assert_eq!(shape.position(-196, -72, area), Some((99, 79)));
        assert_eq!(shape.position(-295, -151, area), Some((0, 0)));
        for (x, y) in [
            (-311, -160),
            (-300, -175),
            (-195, -100),
            (-240, -71),
            (i32::MAX, i32::MIN),
        ] {
            assert_eq!(shape.position(x, y, area), None);
        }
    }

    fn pointer(handle: isize, flags: u32) -> CursorInfo {
        CursorInfo {
            flags,
            handle,
            x: 8,
            y: 9,
            ..Default::default()
        }
    }

    #[test]
    fn missing_hidden_suppressed_or_null_pointer_forgets_the_cached_shape() {
        let area = region(0, 0, 64, 64).unwrap();
        let mut cursor = Cursor::default();
        for unavailable in [
            None,
            Some(pointer(3, 0)),
            Some(pointer(3, 3)),
            Some(pointer(0, 1)),
        ] {
            cursor.shape = Some(Shape {
                handle: 3,
                width: 16,
                height: 16,
                hot_x: 0,
                hot_y: 0,
            });
            cursor.overlay(
                area,
                unavailable,
                |_| panic!("unexpected lookup"),
                |_, _, _| panic!("stale pointer"),
            );
            assert!(cursor.shape.is_none());
        }
    }

    #[test]
    fn cursor_read_and_draw_failures_retry_with_fresh_geometry_next_frame() {
        let area = region(0, 0, 64, 64).unwrap();
        let mut cursor = Cursor::default();
        let visible = || Some(pointer(7, 1));
        let shape = |hot_x| Shape {
            handle: 7,
            width: 16,
            height: 16,
            hot_x,
            hot_y: 2,
        };
        let mut painted = Vec::new();
        for _ in 0..300 {
            cursor.overlay(area, visible(), |_| None, |_, _, _| panic!("missing image"));
        }
        cursor.overlay(
            area,
            visible(),
            |_| Some(shape(1)),
            |_, x, y| {
                painted.push((x, y));
                true
            },
        );
        cursor.overlay(
            area,
            visible(),
            |_| panic!("expected cache hit"),
            |_, _, _| false,
        );
        assert!(cursor.shape.is_none());
        cursor.overlay(
            area,
            visible(),
            |_| Some(shape(4)),
            |_, x, y| {
                painted.push((x, y));
                true
            },
        );
        assert_eq!(painted, [(7, 7), (4, 7)]);
    }

    // Both source and destination below are synthetic memory DCs. These
    // tests do not acquire a screen DC, inspect displays or query a cursor.
    fn pattern(surface: &mut Surface, seed: u8) {
        let pixels = unsafe { slice::from_raw_parts_mut(surface.bits.cast::<u8>(), surface.len) };
        let w = surface.area.width() as usize;
        for (index, p) in pixels.chunks_exact_mut(4).enumerate() {
            p.copy_from_slice(&[(index % w) as u8, (index / w) as u8, seed, 0]);
        }
    }

    #[test]
    fn video_pixels_keep_changing_through_pointer_loss_and_recovery() {
        cursor_sequence(|_| {});
    }

    pub(crate) fn cursor_sequence(mut consume: impl FnMut(&[u8])) {
        #[link(name = "user32")]
        unsafe extern "system" {
            fn CreateCursor(
                instance: isize,
                x: i32,
                y: i32,
                w: i32,
                h: i32,
                and: *const u8,
                xor: *const u8,
            ) -> isize;
            fn DestroyCursor(handle: isize) -> i32;
        }
        struct TestCursor(isize);
        impl Drop for TestCursor {
            fn drop(&mut self) {
                unsafe { DestroyCursor(self.0) };
            }
        }
        // A private white square, never installed as the system pointer.
        let icon = TestCursor(unsafe {
            CreateCursor(0, 0, 0, 32, 32, [0u8; 128].as_ptr(), [255u8; 128].as_ptr())
        });
        assert_ne!(icon.0, 0);
        let mut cursor = Cursor::default();
        let area = region(0, 0, 64, 64).unwrap();
        let mut source = Surface::new(0, area).unwrap();
        let mut target = Surface::new(source.dc, area).unwrap();
        for seed in 0..=200 {
            let visible = matches!(seed, 1 | 199 | 200);
            pattern(&mut source, seed);
            target.capture(source.dc).unwrap();
            cursor.draw(&mut target, visible.then(|| pointer(icon.0, 1)));
            let pixels = target.bytes();
            assert_eq!(pixels[2], seed);
            let p = (9 * 64 + 8) * 4;
            let expected = if visible { [255; 3] } else { [8, 9, seed] };
            assert_eq!(&pixels[p..p + 3], &expected, "frame {seed}");
            consume(pixels);
        }
    }

    #[test]
    fn synthetic_frames_are_top_down_cropped_and_reuse_the_same_buffer() {
        let mut source = Surface::new(0, region(0, 0, 9, 6).unwrap()).unwrap();
        let mut target = Surface::new(source.dc, region(3, 1, 5, 3).unwrap()).unwrap();
        let address = target.bytes().as_ptr();
        for seed in [42, 196, 128] {
            pattern(&mut source, seed);
            target.capture(source.dc).unwrap();
            let frame = target.bytes();
            assert_eq!(frame.as_ptr(), address);
            assert_eq!(frame.len(), 5 * 3 * 4);
            for (i, p) in frame.chunks_exact(4).enumerate() {
                assert_eq!(&p[..3], &[3 + (i % 5) as u8, 1 + (i / 5) as u8, seed]);
            }
        }
    }

    #[test]
    fn synthetic_gap_stays_black_over_successive_transfers() {
        let area = region(0, 0, 4, 4).unwrap();
        let monitors = [display(1, 0, 0, 2, 4), display(2, 2, 2, 2, 2)];
        let mut source = Surface::new(0, area).unwrap();
        let mut target = Surface::new(source.dc, area).unwrap();
        target.set_clip(&clips(area, &monitors).unwrap()).unwrap();
        for seed in [7, 180] {
            pattern(&mut source, seed);
            target.capture(source.dc).unwrap();
            for (i, p) in target.bytes().chunks_exact(4).enumerate() {
                let expected = if i % 4 >= 2 && i / 4 < 2 { 0 } else { seed };
                assert_eq!(p[2], expected);
            }
        }
    }
}
