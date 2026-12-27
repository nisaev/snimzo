//! Win32 capture, image clipboard and native file and folder pickers.
//! HWND, HDC and other opaque handles use the native pointer-sized ABI.

mod dialog;

use super::Guid;
use crate::bitmap::Bitmap;
use crate::preferences::{ImageFormat, Preferences};
use std::ffi::{c_void, OsString};
use std::mem::{self, size_of};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::{ptr, slice, thread, time::Duration};

#[repr(C)]
#[derive(Default)]
struct DibHeader {
    size: u32,
    width: i32,
    height: i32,
    planes: u16,
    bit_count: u16,
    compression: u32,
    image_size: u32,
    x_ppm: i32,
    y_ppm: i32,
    colors_used: u32,
    colors_important: u32,
}

const HEADER_SIZE: usize = size_of::<DibHeader>();
const _: [(); 40] = [(); HEADER_SIZE];

impl DibHeader {
    // BI_RGB, scan lines rounded up to a whole DWORD.
    fn new(width: i32, height: i32, bit_count: u16) -> Result<Self, String> {
        if width <= 0 || height == 0 || height == i32::MIN {
            return Err(tr!(
                "Некорректный размер снимка.",
                "Invalid screenshot dimensions."
            )
            .into());
        }
        let image_size = (width as u32)
            .checked_mul(u32::from(bit_count) / 8)
            .and_then(|n| n.checked_add(3))
            .and_then(|n| (n & !3).checked_mul(height.unsigned_abs()))
            .filter(|&n| (n as usize) <= isize::MAX as usize - HEADER_SIZE)
            .ok_or(tr!(
                "Снимок слишком большой для Windows DIB.",
                "The screenshot exceeds the Windows DIB size limit."
            ))?;
        Ok(Self {
            size: HEADER_SIZE as u32,
            width,
            height,
            planes: 1,
            bit_count,
            image_size,
            ..Self::default()
        })
    }
}

#[repr(C)]
pub(super) struct BitmapInfo {
    header: DibHeader,
    colors: [u32; 1],
}

impl BitmapInfo {
    /// Top-down 32-bit BI_RGB shared by screenshots and video frames.
    pub(super) fn bgrx(width: i32, height: i32) -> Result<Self, String> {
        if height <= 0 {
            return Err(tr!("Некорректная высота снимка.", "Invalid screenshot height.").into());
        }
        Ok(Self {
            header: DibHeader::new(width, -height, 32)?,
            colors: [0],
        })
    }
}

#[link(name = "user32")]
unsafe extern "system" {
    fn GetSystemMetrics(index: i32) -> i32;
    fn GetDC(hwnd: isize) -> isize;
    fn ReleaseDC(hwnd: isize, dc: isize) -> i32;
    fn OpenClipboard(hwnd: isize) -> i32;
    fn EmptyClipboard() -> i32;
    fn SetClipboardData(format: u32, data: isize) -> isize;
    fn CloseClipboard() -> i32;
}

#[link(name = "gdi32")]
unsafe extern "system" {
    fn CreateCompatibleDC(dc: isize) -> isize;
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

#[link(name = "dwmapi")]
unsafe extern "system" {
    fn DwmFlush() -> i32;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GlobalAlloc(flags: u32, bytes: usize) -> isize;
    fn GlobalLock(mem: isize) -> *mut c_void;
    fn GlobalUnlock(mem: isize) -> i32;
    fn GlobalFree(mem: isize) -> isize;
    fn GetLocalTime(time: *mut LocalTime);
    fn lstrlenW(value: *const u16) -> i32;
}

fn last_error(context: &str) -> String {
    let err = std::io::Error::last_os_error();
    if err.raw_os_error() == Some(0) {
        context.to_owned()
    } else {
        format!("{context} ({err})")
    }
}

struct ScreenDc(isize);
impl Drop for ScreenDc {
    fn drop(&mut self) {
        unsafe { ReleaseDC(0, self.0) };
    }
}

struct MemoryDc(isize);
impl Drop for MemoryDc {
    fn drop(&mut self) {
        unsafe { DeleteDC(self.0) };
    }
}

struct DibSection(isize);
impl Drop for DibSection {
    fn drop(&mut self) {
        unsafe { DeleteObject(self.0) };
    }
}

struct RestoreBitmap {
    dc: isize,
    previous: isize,
}
impl Drop for RestoreBitmap {
    fn drop(&mut self) {
        unsafe { SelectObject(self.dc, self.previous) };
    }
}

/// Caller sets per-monitor DPI awareness before creating windows. Coordinates
/// are physical pixels and the virtual desktop origin may be negative.
pub fn capture() -> Result<(i32, i32, Bitmap), String> {
    const SM_XVIRTUALSCREEN: i32 = 76;
    const SM_YVIRTUALSCREEN: i32 = 77;
    const SM_CXVIRTUALSCREEN: i32 = 78;
    const SM_CYVIRTUALSCREEN: i32 = 79;
    // Let the compositor present any pending hide of our own UI.
    unsafe { DwmFlush() };
    let x = unsafe { GetSystemMetrics(SM_XVIRTUALSCREEN) };
    let y = unsafe { GetSystemMetrics(SM_YVIRTUALSCREEN) };
    let w = unsafe { GetSystemMetrics(SM_CXVIRTUALSCREEN) };
    let h = unsafe { GetSystemMetrics(SM_CYVIRTUALSCREEN) };
    if w <= 0 || h <= 0 {
        return Err(tr!(
            "Не удалось определить размеры рабочего стола.",
            "Could not determine the size of the desktop."
        )
        .into());
    }
    let screen = unsafe { GetDC(0) };
    if screen == 0 {
        return Err(tr!(
            "Не удалось получить доступ к экрану.",
            "Could not access the display."
        )
        .into());
    }
    let screen = ScreenDc(screen);
    let bitmap = read_dc(screen.0, x, y, w, h)?;
    Ok((x, y, bitmap))
}

// Keep acquisition separate from pixel transfer to exercise the exact GDI
// path on an in-memory source without inspecting anything on the desktop.
fn read_dc(source: isize, x: i32, y: i32, w: i32, h: i32) -> Result<Bitmap, String> {
    const SRCCOPY: u32 = 0x00cc_0020;
    const CAPTUREBLT: u32 = 0x4000_0000;
    const NOMIRRORBITMAP: u32 = 0x8000_0000;
    let info = BitmapInfo::bgrx(w, h)?;
    let len = info.header.image_size as usize;
    let mut pixels = Vec::new();
    pixels.try_reserve_exact(len).map_err(|_| {
        tr!(
            "Недостаточно памяти для снимка.",
            "Not enough memory for the screenshot."
        )
    })?;

    // Each guard owns a distinct resource. Restore the original selection
    // before deleting the bitmap, even on a failed transfer.
    unsafe {
        let dc = CreateCompatibleDC(source);
        if dc == 0 {
            return Err(tr!(
                "Не удалось создать контекст захвата.",
                "Could not create the screen capture context."
            )
            .into());
        }
        let dc = MemoryDc(dc);
        let mut bits = ptr::null_mut();
        let section = CreateDIBSection(source, &info, 0, &mut bits, 0, 0);
        if section == 0 {
            return Err(last_error(tr!(
                "Не удалось создать буфер снимка.",
                "Could not create the screenshot buffer."
            )));
        }
        let section = DibSection(section);
        if bits.is_null() {
            return Err(tr!(
                "Нет доступа к пикселям снимка.",
                "Could not access the captured pixels."
            )
            .into());
        }
        // Also initialize gaps between monitors with different resolutions.
        let bits = bits.cast::<u8>();
        ptr::write_bytes(bits, 0, len);
        let previous = SelectObject(dc.0, section.0);
        if previous == 0 || previous == -1 {
            return Err(tr!(
                "Не удалось подключить буфер снимка.",
                "Could not prepare the screenshot buffer for capture."
            )
            .into());
        }
        let _restore = RestoreBitmap { dc: dc.0, previous };
        let op = SRCCOPY | CAPTUREBLT | NOMIRRORBITMAP;
        if BitBlt(dc.0, 0, 0, w, h, source, x, y, op) == 0 {
            return Err(last_error(tr!(
                "Не удалось захватить экран.",
                "Could not capture the screen."
            )));
        }
        if GdiFlush() == 0 {
            return Err(tr!(
                "Не удалось завершить захват экрана.",
                "Could not finish capturing the screen."
            )
            .into());
        }
        // The initialized DIB stays alive and GDI is idle during this copy.
        pixels.extend_from_slice(slice::from_raw_parts(bits, len));
    }
    // The fourth byte of a BI_RGB pixel is reserved, not an alpha channel.
    for pixel in pixels.chunks_exact_mut(4) {
        pixel[3] = 255;
    }
    Ok(Bitmap {
        width: w as u32,
        height: h as u32,
        pixels,
    })
}

struct GlobalBlock(isize);
impl Drop for GlobalBlock {
    fn drop(&mut self) {
        unsafe { GlobalFree(self.0) };
    }
}

struct Clipboard;
impl Drop for Clipboard {
    fn drop(&mut self) {
        unsafe { CloseClipboard() };
    }
}

impl Clipboard {
    fn open(owner: isize) -> Result<Self, String> {
        // A clipboard watcher may hold a short-lived lock.
        for attempt in 0..=6 {
            if unsafe { OpenClipboard(owner) } != 0 {
                return Ok(Self);
            }
            if attempt < 6 {
                thread::sleep(Duration::from_millis(10));
            }
        }
        Err(last_error(tr!(
            "Буфер обмена занят. Повторите копирование.",
            "The clipboard is busy. Try copying again."
        )))
    }
}

fn clipboard_header(bitmap: &Bitmap) -> Result<DibHeader, String> {
    let width = bitmap.width as i32;
    let height = bitmap.height as i32;
    if width <= 0
        || height <= 0
        || (bitmap.width as usize)
            .checked_mul(bitmap.height as usize)
            .and_then(|n| n.checked_mul(4))
            != Some(bitmap.pixels.len())
    {
        return Err(tr!(
            "Повреждены данные снимка.",
            "The screenshot data is invalid."
        )
        .into());
    }
    DibHeader::new(width, height, 24)
}

// CF_DIB has no file header. A bottom-up 24-bit BGR image with zero padding
// also works in programs that wrongly interpret the reserved byte as alpha.
fn write_dib(bitmap: &Bitmap, header: DibHeader, out: &mut [u8]) {
    let stride = header.image_size as usize / bitmap.height as usize;
    let (meta, data) = out.split_at_mut(HEADER_SIZE);
    // DibHeader is repr(C), contains only integers and has no padding.
    unsafe { ptr::write_unaligned(meta.as_mut_ptr().cast::<DibHeader>(), header) };
    let row_len = bitmap.width as usize * 4;
    let rows = bitmap.pixels.chunks_exact(row_len).rev();
    for (src, dst) in rows.zip(data.chunks_exact_mut(stride)) {
        write_bgr_row(src, dst);
    }
}

// Both destinations start zeroed. Leave the DWORD padding untouched and
// never serialize the reserved fourth byte, even if a caller set it.
fn write_bgr_row(src: &[u8], dst: &mut [u8]) {
    for (bgra, bgr) in src.chunks_exact(4).zip(dst.chunks_exact_mut(3)) {
        bgr.copy_from_slice(&bgra[..3]);
    }
}

/// A BMP is the same 24-bit DIB as CF_DIB with a packed 14-byte file
/// header. Reuse one padded row to avoid allocating a second full image.
pub(super) fn write_bmp(
    bitmap: &Bitmap,
    mut write: impl FnMut(&[u8]) -> Result<(), String>,
) -> Result<(), String> {
    const OFFSET: usize = 14 + HEADER_SIZE;
    let header = clipboard_header(bitmap)?;
    let size = header.image_size.checked_add(OFFSET as u32).ok_or(tr!(
        "Снимок слишком большой для BMP.",
        "The screenshot exceeds the BMP size limit."
    ))?;
    let stride = header.image_size as usize / bitmap.height as usize;
    let mut meta = [0; OFFSET];
    meta[..2].copy_from_slice(b"BM");
    meta[2..6].copy_from_slice(&size.to_le_bytes());
    meta[10..14].copy_from_slice(&(OFFSET as u32).to_le_bytes());
    // The DIB header starts at an unaligned file offset. It has no padding.
    unsafe { ptr::write_unaligned(meta[14..].as_mut_ptr().cast::<DibHeader>(), header) };
    write(&meta)?;
    let mut row = Vec::new();
    row.try_reserve_exact(stride).map_err(|_| {
        tr!(
            "Недостаточно памяти для записи BMP.",
            "Not enough memory to write the BMP file."
        )
    })?;
    row.resize(stride, 0);
    for src in bitmap.pixels.chunks_exact(bitmap.width as usize * 4).rev() {
        write_bgr_row(src, &mut row);
        write(&row)?;
    }
    Ok(())
}

/// The HWND must belong to this application. OpenClipboard(NULL) would
/// leave no owner after EmptyClipboard and make SetClipboardData fail.
pub fn copy(owner: isize, bitmap: &Bitmap) -> Result<(), String> {
    const GMEM_MOVEABLE: u32 = 0x0002;
    const GMEM_ZEROINIT: u32 = 0x0040;
    const CF_DIB: u32 = 8;

    if owner == 0 {
        return Err(tr!(
            "Не найдено окно для копирования снимка.",
            "Could not copy the screenshot because its window is unavailable."
        )
        .into());
    }
    let header = clipboard_header(bitmap)?;
    let len = HEADER_SIZE + header.image_size as usize;
    // Finish format conversion before touching the user's clipboard. Zeroing
    // keeps row padding and any extra bytes returned by GlobalAlloc private.
    unsafe {
        let block = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, len);
        if block == 0 {
            return Err(last_error(tr!(
                "Не удалось выделить память для копирования.",
                "Could not allocate memory for the clipboard."
            )));
        }
        let block = GlobalBlock(block);
        let data = GlobalLock(block.0).cast::<u8>();
        if data.is_null() {
            return Err(last_error(tr!(
                "Не удалось подготовить буфер обмена.",
                "Could not prepare the clipboard."
            )));
        }
        write_dib(bitmap, header, slice::from_raw_parts_mut(data, len));
        GlobalUnlock(block.0);

        let _clipboard = Clipboard::open(owner)?;
        if EmptyClipboard() == 0 {
            return Err(last_error(tr!(
                "Не удалось очистить буфер обмена.",
                "Could not clear the clipboard."
            )));
        }
        if SetClipboardData(CF_DIB, block.0) == 0 {
            return Err(last_error(tr!(
                "Не удалось скопировать снимок.",
                "Could not copy the screenshot."
            )));
        }
        // From here the OS owns HGLOBAL.
        mem::forget(block);
    }
    Ok(())
}

#[repr(C)]
#[derive(Default)]
struct LocalTime {
    year: u16,
    month: u16,
    day_of_week: u16,
    day: u16,
    hour: u16,
    minute: u16,
    second: u16,
    millis: u16,
}

const _: [(); 16] = [(); size_of::<LocalTime>()];

#[link(name = "shell32")]
unsafe extern "system" {
    fn SHGetKnownFolderPath(
        folder: *const Guid,
        flags: u32,
        token: isize,
        path: *mut *mut u16,
    ) -> i32;
}

#[link(name = "ole32")]
unsafe extern "system" {
    fn CoTaskMemFree(memory: *mut c_void);
}

struct ShellPath(*mut u16);

impl Drop for ShellPath {
    fn drop(&mut self) {
        // The shell can allocate a path even on failure. NULL is accepted.
        unsafe { CoTaskMemFree(self.0.cast()) };
    }
}

impl ShellPath {
    fn absolute(&self) -> Result<PathBuf, String> {
        if !self.0.is_null() {
            // The shell allocates a terminated UTF-16 string with CoTaskMemAlloc.
            let len = unsafe { lstrlenW(self.0) };
            if len > 0 {
                let units = unsafe { slice::from_raw_parts(self.0, len as usize) };
                let path = PathBuf::from(OsString::from_wide(units));
                if path.is_absolute() {
                    return Ok(path);
                }
            }
        }
        Err(tr!(
            "Windows не вернула полный путь.",
            "Windows did not return an absolute path."
        )
        .into())
    }
}

// The built-in library is independent of the UI language and any folders
// created by earlier releases. A user-selected path bypasses this entirely.
fn built_in_library(documents: &Path) -> PathBuf {
    documents.join("Snimzo")
}

/// Resolve the built-in location without loading the user's folder override
/// or creating anything. Respect folder redirection configured in Windows.
pub fn documents_directory() -> Result<PathBuf, String> {
    const FOLDERID_DOCUMENTS: Guid = Guid(
        0xfdd3_9ad0,
        0x238f,
        0x46af,
        [0xad, 0xb4, 0x6c, 0x85, 0x48, 0x03, 0x69, 0xc7],
    );
    const KF_FLAG_DONT_VERIFY: u32 = 0x4000;
    let mut path = ShellPath(ptr::null_mut());
    let hr =
        unsafe { SHGetKnownFolderPath(&FOLDERID_DOCUMENTS, KF_FLAG_DONT_VERIFY, 0, &mut path.0) };
    if hr < 0 {
        return Err(trf!(
            "Не удалось найти папку «Документы» (0x{hr:08X}).",
            "Could not locate the Documents folder (0x{hr:08X})."
        ));
    }
    Ok(built_in_library(&path.absolute()?))
}

// Keep using an existing video folder across language changes. If both
// localized folders exist, prefer the one matching the current language.
pub fn video_directory(library: &Path) -> PathBuf {
    let (preferred, alternate) = tr!(("Видео", "Videos"), ("Videos", "Видео"));
    let path = library.join(preferred);
    if !path.is_dir() {
        let existing = library.join(alternate);
        if existing.is_dir() {
            return existing;
        }
    }
    path
}

pub(super) fn library_directory(folder: Option<PathBuf>) -> Result<PathBuf, String> {
    match folder {
        Some(path) if path.is_absolute() && !path.as_os_str().encode_wide().any(|u| u == 0) => {
            Ok(path)
        }
        Some(_) => Err(tr!(
            "Укажите полный путь к папке сохранения.",
            "Enter the full path to the save folder."
        )
        .into()),
        None => documents_directory(),
    }
}

pub fn default_directory() -> Result<PathBuf, String> {
    library_directory(Preferences::load_or_default().folder)
}

fn name_stem(t: &LocalTime) -> String {
    format!(
        "Snimzo_{:04}-{:02}-{:02}_{:02}-{:02}-{:02}-{:03}",
        t.year, t.month, t.day, t.hour, t.minute, t.second, t.millis
    )
}

pub(crate) fn timestamped_stem() -> String {
    let mut now = LocalTime::default();
    unsafe { GetLocalTime(&mut now) };
    name_stem(&now)
}

fn initial_directory(folder: &Path) -> Option<&Path> {
    folder.ancestors().find(|p| p.is_absolute() && p.is_dir())
}

/// Never append or replace an extension after Windows has checked whether
/// the exact destination already exists. The final path selects the encoder.
pub(super) fn image_format(path: &Path) -> Result<ImageFormat, String> {
    if !path.is_absolute() || path.as_os_str().encode_wide().any(|c| c == 0) {
        return Err(tr!("Некорректный путь для сохранения.", "Invalid save path.").into());
    }
    path.extension()
        .and_then(ImageFormat::from_extension)
        .ok_or_else(|| {
            tr!(
                "Укажите расширение .png, .jpg, .jpeg или .bmp.",
                "Use the .png, .jpg, .jpeg, or .bmp file extension."
            )
            .into()
        })
}

/// The native dialog owns extension changes and overwrite confirmation.
pub fn choose_save_path(owner: isize) -> Result<Option<PathBuf>, String> {
    let settings = Preferences::load_or_default();
    // Save As remains available if a configured folder has gone offline.
    let folder = library_directory(settings.folder).ok();
    let result = dialog::show(owner, folder.as_deref(), Some(settings.format))?;
    if let Some(path) = &result {
        image_format(path)?;
    }
    Ok(result)
}

pub fn choose_directory(owner: isize, initial: &Path) -> Result<Option<PathBuf>, String> {
    dialog::show(owner, Some(initial), None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gdi_capture_from_memory_preserves_pixels_and_removes_spurious_alpha() {
        let mut sample = Bitmap::sample(21, 13);
        let expected = sample
            .crop(crate::bitmap::Region {
                x: 2,
                y: 1,
                width: 15,
                height: 9,
            })
            .unwrap();
        for pixel in sample.pixels.chunks_exact_mut(4) {
            pixel[3] = 0;
        }
        let info = BitmapInfo {
            header: DibHeader::new(21, -13, 32).unwrap(),
            colors: [0],
        };
        unsafe {
            let source = MemoryDc(CreateCompatibleDC(0));
            assert_ne!(source.0, 0);
            let mut raw = ptr::null_mut();
            let section = DibSection(CreateDIBSection(source.0, &info, 0, &mut raw, 0, 0));
            assert_ne!(section.0, 0);
            assert!(!raw.is_null());
            ptr::copy_nonoverlapping(sample.pixels.as_ptr(), raw.cast(), sample.pixels.len());
            let previous = SelectObject(source.0, section.0);
            assert!(!matches!(previous, 0 | -1));
            let _restore = RestoreBitmap {
                dc: source.0,
                previous,
            };
            assert_eq!(read_dc(source.0, 2, 1, 15, 9).unwrap(), expected);
        }
    }

    #[test]
    fn clipboard_rows_are_bottom_up_without_alpha_and_dword_aligned() {
        let bitmap = Bitmap {
            width: 2,
            height: 2,
            pixels: vec![1, 2, 3, 0, 4, 5, 6, 255, 7, 8, 9, 0, 10, 11, 12, 127],
        };
        let header = clipboard_header(&bitmap).unwrap();
        assert_eq!(header.image_size, 16);
        let mut out = vec![0; HEADER_SIZE + 16];
        write_dib(&bitmap, header, &mut out);
        assert_eq!(&out[..4], &40u32.to_le_bytes());
        assert_eq!(&out[8..12], &2i32.to_le_bytes());
        assert_eq!(&out[14..16], &24u16.to_le_bytes());
        assert_eq!(
            &out[40..],
            &[7, 8, 9, 10, 11, 12, 0, 0, 1, 2, 3, 4, 5, 6, 0, 0]
        );
    }

    #[test]
    fn redaction_removes_private_pixels_from_every_export_format() {
        use crate::document::Document;
        use crate::ink::{Point, Tool};
        use crate::windows::png;
        use std::{fs, time::SystemTime};

        fn output(private: u8, path: &std::path::Path) -> (Vec<u8>, Vec<u8>) {
            let mut original = Bitmap::sample(47, 21);
            for y in 3..=17 {
                for x in 7..=32 {
                    let start = (y * 47 + x) * 4;
                    original.pixels[start..start + 3].fill(private);
                }
            }
            let mut document = Document::new(original);
            document.tool = Tool::Redact;
            document.color = 7;
            document.start(Point::new(32, 3));
            document.extend(Point::new(7, 17), false);
            assert!(document.commit());
            assert!(document.undo());
            assert!(document.redo());
            let image = document.image();
            let header = clipboard_header(image).unwrap();
            let mut dib = vec![0; HEADER_SIZE + header.image_size as usize];
            write_dib(image, header, &mut dib);
            png::save(path, image).unwrap();
            let bytes = fs::read(path).unwrap();
            fs::remove_file(path).unwrap();
            (dib, bytes)
        }

        let id = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("snimzo-redact-{}-{id}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        for ext in ["png", "jpg", "bmp"] {
            let path = dir.join(format!("flattened.{ext}"));
            let black = output(0, &path);
            let white = output(255, &path);
            assert_eq!(black.0, white.0, "redacted DIB varied with hidden pixels");
            assert_eq!(black.1, white.1, "redacted {ext} varied with hidden pixels");
        }
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn clipboard_padding_for_each_possible_pixel_alignment() {
        for width in 1..=4usize {
            let bitmap = Bitmap {
                width: width as u32,
                height: 1,
                pixels: [1, 2, 3, 253].repeat(width),
            };
            let header = clipboard_header(&bitmap).unwrap();
            let stride = [4, 8, 12, 12][width - 1];
            assert_eq!(header.image_size as usize, stride);
            let mut out = vec![0; HEADER_SIZE + stride];
            write_dib(&bitmap, header, &mut out);
            let (rgb, padding) = out[HEADER_SIZE..].split_at(width * 3);
            assert_eq!(rgb, [1, 2, 3].repeat(width));
            assert!(padding.iter().all(|&b| b == 0));
        }
    }

    #[test]
    fn dib_dimensions_are_checked_before_writing() {
        assert_eq!(DibHeader::new(1, -3, 32).unwrap().image_size, 12);
        assert!(DibHeader::new(0, 1, 32).is_err());
        assert!(DibHeader::new(i32::MAX, 10, 32).is_err());
        assert!(DibHeader::new(65_536, 65_536, 32).is_err());
        let bitmap = Bitmap {
            width: 2,
            height: 2,
            pixels: vec![1; 15],
        };
        assert!(clipboard_header(&bitmap).is_err());
    }

    #[test]
    fn save_path_preserves_unicode_and_never_switches_target() {
        for (ext, expected) in [
            ("PnG", ImageFormat::Png),
            ("jpg", ImageFormat::Jpeg),
            ("JPEG", ImageFormat::Jpeg),
            ("BmP", ImageFormat::Bmp),
        ] {
            let name = format!(r"D:\Фото\Snimzo 🐈.{ext}");
            assert_eq!(image_format(Path::new(&name)).unwrap(), expected);
        }
        for name in [r"D:\Фото\a", r"D:\a.webp", "photo.jpg", "D:\\a\0.png"] {
            assert!(image_format(Path::new(name)).is_err());
        }
    }

    #[test]
    fn default_library_is_language_independent_and_respects_user_overrides() {
        use crate::i18n::{self, Language};
        let documents = Path::new(r"D:\Личные документы");
        let custom = PathBuf::from(r"\\server\shared\Кадры 🌷");
        for language in [Language::Russian, Language::English, Language::System] {
            i18n::set(language);
            assert_eq!(built_in_library(documents), documents.join("Snimzo"));
            assert_eq!(library_directory(Some(custom.clone())).unwrap(), custom);
        }
    }

    #[test]
    fn save_as_starts_in_existing_directory_without_creating_it() {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let docs = std::env::temp_dir().join(format!("Документы-{}-{stamp}", std::process::id()));
        std::fs::create_dir(&docs).unwrap();
        let folder = built_in_library(&docs);
        assert_eq!(library_directory(Some(folder.clone())).unwrap(), folder);
        assert_eq!(initial_directory(&folder), Some(docs.as_path()));
        assert!(!folder.exists());
        std::fs::create_dir(&folder).unwrap();
        assert_eq!(initial_directory(&folder), Some(folder.as_path()));
        let videos = folder.join("Videos");
        assert_eq!(video_directory(&folder), folder.join("Видео"));
        std::fs::create_dir(&videos).unwrap();
        assert_eq!(video_directory(&folder), videos);
        std::fs::create_dir(folder.join("Видео")).unwrap();
        assert_eq!(video_directory(&folder), folder.join("Видео"));
        crate::i18n::set(crate::i18n::Language::English);
        assert_eq!(video_directory(&folder), videos);
        crate::i18n::set(crate::i18n::Language::System);
        std::fs::remove_dir(folder.join("Видео")).unwrap();
        std::fs::remove_dir(videos).unwrap();
        std::fs::remove_dir(&folder).unwrap();
        std::fs::remove_dir(&docs).unwrap();
    }

    #[test]
    fn name_sorts_chronologically_and_uses_legal_characters() {
        let t = LocalTime {
            year: 2026,
            month: 3,
            day: 8,
            hour: 9,
            minute: 5,
            second: 42,
            millis: 7,
            ..LocalTime::default()
        };
        use crate::i18n::{self, Language};
        for language in [Language::Russian, Language::English, Language::System] {
            i18n::set(language);
            assert_eq!(name_stem(&t), "Snimzo_2026-03-08_09-05-42-007");
        }
    }
}
