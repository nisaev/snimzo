//! Export the final, full-resolution pixels. PNG and BMP stream directly
//! into a private file, and PNG can also be encoded in memory for GPUI.
//! Neither path serializes alpha, history, layer data or hidden originals.

use crate::bitmap::Bitmap;
use crate::desktop::{default_directory, host, timestamped_stem};
use crate::preferences::{ImageFormat, Preferences};
use std::ffi::{c_char, c_int, c_uint, c_ulong, c_void};
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufWriter, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

fn memory_error() -> &'static str {
    tr!(
        "Недостаточно памяти для сохранения снимка.",
        "Not enough memory to save the screenshot."
    )
}

fn write_error(e: io::Error) -> String {
    trf!(
        "Не удалось сохранить снимок ({e}).",
        "Could not save the screenshot ({e})."
    )
}

fn stride(bitmap: &Bitmap) -> Result<usize, String> {
    let bytes = bitmap.width.checked_mul(4);
    if bitmap.width == 0
        || bitmap.height == 0
        || bitmap.height > i32::MAX as u32
        || bytes.and_then(|n| (n as usize).checked_mul(bitmap.height as usize))
            != Some(bitmap.pixels.len())
    {
        return Err(tr!(
            "Повреждены данные снимка.",
            "The screenshot data is invalid."
        )
        .into());
    }
    Ok(bitmap.width as usize * 4)
}

fn blank(len: usize) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(len).map_err(|_| memory_error())?;
    bytes.resize(len, 0);
    Ok(bytes)
}

// z_stream from the system zlib ABI. zalloc, zfree and opaque stay NULL
// so the library provides its own allocator. The library checks our size.
#[repr(C)]
struct ZStream {
    next_in: *const u8,
    avail_in: c_uint,
    total_in: c_ulong,
    next_out: *mut u8,
    avail_out: c_uint,
    total_out: c_ulong,
    message: *const c_char,
    state: *mut c_void,
    alloc: *const c_void,
    free: *const c_void,
    opaque: *mut c_void,
    data_type: c_int,
    adler: c_ulong,
    reserved: c_ulong,
}

#[cfg(target_pointer_width = "64")]
const _: [(); 112] = [(); size_of::<ZStream>()];

#[link(name = "z")]
unsafe extern "C" {
    fn zlibVersion() -> *const c_char;
    fn deflateInit_(
        stream: *mut ZStream,
        level: c_int,
        version: *const c_char,
        size: c_int,
    ) -> c_int;
    fn deflate(stream: *mut ZStream, flush: c_int) -> c_int;
    fn deflateEnd(stream: *mut ZStream) -> c_int;
    fn crc32(crc: c_ulong, bytes: *const u8, len: c_uint) -> c_ulong;
    #[cfg(test)]
    fn uncompress(dst: *mut u8, size: *mut c_ulong, src: *const u8, len: c_ulong) -> c_int;
}

// zlib keeps the stream's address internally. Borrow it in place until
// deflateEnd, including early exits caused by failed writes.
struct Compressor<'a>(&'a mut ZStream);
impl Drop for Compressor<'_> {
    fn drop(&mut self) {
        unsafe { deflateEnd(self.0) };
    }
}

fn compression_error(code: c_int) -> String {
    trf!(
        "Не удалось сжать PNG (zlib, код {code}).",
        "Could not compress the PNG (zlib code {code})."
    )
}

type Sink<'a> = dyn FnMut(&[u8]) -> Result<(), String> + 'a;

fn chunk(emit: &mut Sink<'_>, kind: &[u8; 4], bytes: &[u8]) -> Result<(), String> {
    // Chunks are limited to the 64 KiB output buffer below. The checksum
    // covers the type and payload, excluding the big-endian length field.
    let len = bytes.len() as u32;
    let crc = unsafe {
        let seed = crc32(0, kind.as_ptr(), 4);
        crc32(seed, bytes.as_ptr(), len) as u32
    };
    emit(&len.to_be_bytes())?;
    emit(kind)?;
    emit(bytes)?;
    emit(&crc.to_be_bytes())
}

fn write_png(bitmap: &Bitmap, emit: &mut Sink<'_>) -> Result<(), String> {
    const Z_OK: c_int = 0;
    const Z_STREAM_END: c_int = 1;
    const Z_NO_FLUSH: c_int = 0;
    const Z_FINISH: c_int = 4;
    let stride = stride(bitmap)?;
    let mut row = blank(1 + bitmap.width as usize * 3)?;
    let mut output = blank(64 * 1024)?;
    // All fields are native integers or nullable pointers.
    let mut state: ZStream = unsafe { std::mem::zeroed() };
    let code = unsafe { deflateInit_(&mut state, 3, zlibVersion(), size_of::<ZStream>() as c_int) };
    if code != Z_OK {
        return Err(compression_error(code));
    }
    let stream = Compressor(&mut state);
    let mut header = [0; 13];
    header[..4].copy_from_slice(&bitmap.width.to_be_bytes());
    header[4..8].copy_from_slice(&bitmap.height.to_be_bytes());
    header[8..10].copy_from_slice(&[8, 2]); // 8-bit RGB, non-interlaced.
    emit(b"\x89PNG\r\n\x1a\n")?;
    chunk(emit, b"IHDR", &header)?;

    // A PNG Sub filter predicts each color from the pixel on its left.
    // Convert BGRA directly into the filtered RGB row, ignoring byte four.
    row[0] = 1;
    let mut filled = 0;
    for (y, src) in bitmap.pixels.chunks_exact(stride).enumerate() {
        let mut left = [0; 3];
        for (bgra, rgb) in src.chunks_exact(4).zip(row[1..].chunks_exact_mut(3)) {
            rgb[0] = bgra[2].wrapping_sub(left[0]);
            rgb[1] = bgra[1].wrapping_sub(left[1]);
            rgb[2] = bgra[0].wrapping_sub(left[2]);
            left = [bgra[2], bgra[1], bgra[0]];
        }
        let last = y + 1 == bitmap.height as usize;
        let flush = if last { Z_FINISH } else { Z_NO_FLUSH };
        stream.0.next_in = row.as_ptr();
        stream.0.avail_in = row.len() as c_uint;
        loop {
            stream.0.next_out = output[filled..].as_mut_ptr();
            stream.0.avail_out = (output.len() - filled) as c_uint;
            // Both buffers stay live and fixed until the call returns.
            let code = unsafe { deflate(stream.0, flush) };
            if code != Z_OK && code != Z_STREAM_END {
                return Err(compression_error(code));
            }
            filled = output.len() - stream.0.avail_out as usize;
            if filled == output.len() || (code == Z_STREAM_END && filled != 0) {
                chunk(emit, b"IDAT", &output[..filled])?;
                filled = 0;
            }
            if code == Z_STREAM_END || (!last && stream.0.avail_in == 0) {
                break;
            }
        }
    }
    chunk(emit, b"IEND", &[])
}

/// Clipboard encoding does not open files or load preferences.
pub fn encode_png(bitmap: &Bitmap) -> Result<Vec<u8>, String> {
    let mut png = Vec::new();
    write_png(bitmap, &mut |bytes| {
        png.try_reserve(bytes.len()).map_err(|_| memory_error())?;
        png.extend_from_slice(bytes);
        Ok(())
    })?;
    Ok(png)
}

fn write_bmp(bitmap: &Bitmap, emit: &mut Sink<'_>) -> Result<(), String> {
    let stride = stride(bitmap)?;
    let pitch = (bitmap.width * 3).next_multiple_of(4);
    let size = pitch
        .checked_mul(bitmap.height)
        .and_then(|n| n.checked_add(54))
        .ok_or(tr!(
            "Снимок слишком большой для BMP.",
            "The screenshot exceeds the BMP size limit."
        ))?;
    let mut header = [0; 54];
    header[..2].copy_from_slice(b"BM");
    header[2..6].copy_from_slice(&size.to_le_bytes());
    header[10..14].copy_from_slice(&54u32.to_le_bytes());
    header[14..18].copy_from_slice(&40u32.to_le_bytes());
    header[18..22].copy_from_slice(&bitmap.width.to_le_bytes());
    header[22..26].copy_from_slice(&bitmap.height.to_le_bytes());
    header[26..28].copy_from_slice(&1u16.to_le_bytes());
    header[28..30].copy_from_slice(&24u16.to_le_bytes());
    header[34..38].copy_from_slice(&(size - 54).to_le_bytes());
    emit(&header)?;
    // A conventional bottom-up, 24-bit DIB with zero-filled row padding.
    let mut row = blank(pitch as usize)?;
    for src in bitmap.pixels.chunks_exact(stride).rev() {
        for (bgra, bgr) in src.chunks_exact(4).zip(row.chunks_exact_mut(3)) {
            bgr.copy_from_slice(&bgra[..3]);
        }
        emit(&row)?;
    }
    Ok(())
}

fn write_jpeg(bitmap: &Bitmap, quality: u32, emit: &mut Sink<'_>) -> Result<(), String> {
    stride(bitmap)?;
    if bitmap.width.max(bitmap.height) > u16::MAX as u32 {
        return Err(tr!(
            "Размер снимка превышает предел JPEG. Выберите PNG или BMP.",
            "The screenshot exceeds the JPEG size limit. Choose PNG or BMP."
        )
        .into());
    }
    let bytes = host::jpeg(bitmap, quality.clamp(50, 100))?;
    if bytes.len() < 26 || !bytes.starts_with(&[0xff, 0xd8]) || !bytes.ends_with(&[0xff, 0xd9]) {
        return Err(tr!(
            "Получен неполный файл JPEG.",
            "The JPEG encoder returned an incomplete file."
        )
        .into());
    }
    emit(&bytes)
}

// Keep the temporary file in the destination directory. Readers only see
// the published name after all writes, flushes and the file sync succeeded.
struct PendingFile {
    path: PathBuf,
    renamed: bool,
}

impl Drop for PendingFile {
    fn drop(&mut self) {
        if !self.renamed {
            let _ = fs::remove_file(&self.path);
        }
    }
}

impl PendingFile {
    fn create(folder: &Path) -> Result<(Self, File), String> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        for _ in 0..128 {
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = folder.join(format!(".snimzo-{:x}-{id:x}.tmp", std::process::id()));
            let result = OpenOptions::new()
                .create_new(true)
                .write(true)
                .mode(0o600)
                .open(&path);
            match result {
                Ok(file) => {
                    return Ok((
                        Self {
                            path,
                            renamed: false,
                        },
                        file,
                    ))
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(write_error(e)),
            }
        }
        Err(tr!(
            "Не удалось выбрать свободное имя временного файла.",
            "No temporary file name was available."
        )
        .into())
    }

    fn encode(
        folder: &Path,
        image: &Bitmap,
        format: ImageFormat,
        quality: u32,
    ) -> Result<Self, String> {
        let (pending, file) = Self::create(folder)?;
        let mut output = BufWriter::with_capacity(64 * 1024, file);
        let mut emit = |bytes: &[u8]| output.write_all(bytes).map_err(write_error);
        match format {
            ImageFormat::Png => write_png(image, &mut emit)?,
            ImageFormat::Bmp => write_bmp(image, &mut emit)?,
            ImageFormat::Jpeg => write_jpeg(image, quality, &mut emit)?,
        }
        output.flush().map_err(write_error)?;
        output.get_ref().sync_all().map_err(write_error)?;
        Ok(pending)
    }

    fn publish_new(&mut self, target: &Path) -> io::Result<()> {
        // Exclusive rename also works on volumes without hard links. Some
        // filesystems lack the flag, in which case link is still atomic.
        #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
        {
            use std::ffi::CString;
            use std::os::unix::ffi::OsStrExt;
            let old = CString::new(self.path.as_os_str().as_bytes())?;
            let new = CString::new(target.as_os_str().as_bytes())?;
            #[cfg(target_os = "macos")]
            let status = {
                const RENAME_EXCL: c_uint = 4;
                unsafe extern "C" {
                    fn renamex_np(from: *const c_char, to: *const c_char, flags: c_uint) -> c_int;
                }
                unsafe { renamex_np(old.as_ptr(), new.as_ptr(), RENAME_EXCL) }
            };
            #[cfg(target_os = "linux")]
            let status = {
                const AT_FDCWD: c_int = -100;
                const RENAME_NOREPLACE: c_uint = 1;
                unsafe extern "C" {
                    fn renameat2(
                        old_dir: c_int,
                        old: *const c_char,
                        new_dir: c_int,
                        new: *const c_char,
                        flags: c_uint,
                    ) -> c_int;
                }
                unsafe {
                    renameat2(
                        AT_FDCWD,
                        old.as_ptr(),
                        AT_FDCWD,
                        new.as_ptr(),
                        RENAME_NOREPLACE,
                    )
                }
            };
            if status == 0 {
                self.renamed = true;
                return Ok(());
            }
            let e = io::Error::last_os_error();
            if !matches!(
                e.kind(),
                io::ErrorKind::Unsupported | io::ErrorKind::InvalidInput
            ) {
                return Err(e);
            }
        }
        // A successful link leaves two names for the same completed file.
        // Drop removes only the private temporary name.
        fs::hard_link(&self.path, target)
    }
}

/// Never add or replace an extension after the native save dialog checks
/// for an existing file. The exact confirmed path selects the encoder.
pub fn save(path: &Path, bitmap: &Bitmap) -> Result<(), String> {
    if !path.is_absolute() || path.as_os_str().as_encoded_bytes().contains(&0) {
        return Err(tr!("Некорректный путь для сохранения.", "Invalid save path.").into());
    }
    let format = path
        .extension()
        .and_then(ImageFormat::from_extension)
        .ok_or(tr!(
            "Укажите расширение .png, .jpg, .jpeg или .bmp.",
            "Use a .png, .jpg, .jpeg or .bmp extension."
        ))?;
    let folder = path
        .parent()
        .ok_or(tr!("Не указано имя файла.", "A file name is required."))?;
    let quality = if format == ImageFormat::Jpeg {
        Preferences::load_or_default().jpeg_quality
    } else {
        Preferences::default().jpeg_quality
    };
    let mut pending = PendingFile::encode(folder, bitmap, format, quality)?;
    fs::rename(&pending.path, path).map_err(write_error)?;
    pending.renamed = true;
    Ok(())
}

fn save_new(
    folder: &Path,
    stem: &str,
    bitmap: &Bitmap,
    format: ImageFormat,
    quality: u32,
) -> Result<PathBuf, String> {
    if !folder.is_absolute() {
        return Err(tr!(
            "Укажите полный путь к папке сохранения.",
            "Choose an absolute path for the save folder."
        )
        .into());
    }
    if !folder.is_dir() {
        match fs::create_dir(folder) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists && folder.is_dir() => {}
            Err(e) => {
                return Err(trf!(
                    "Не удалось создать папку для снимков ({e}).",
                    "Could not create the screenshot folder ({e})."
                ))
            }
        }
    }
    let mut pending = PendingFile::encode(folder, bitmap, format, quality)?;
    let ext = format.extension();
    for suffix in 0..10_000 {
        let target = if suffix == 0 {
            folder.join(format!("{stem}.{ext}"))
        } else {
            folder.join(format!("{stem} ({suffix}).{ext}"))
        };
        match pending.publish_new(&target) {
            Ok(()) => return Ok(target),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => {
                return Err(trf!(
                    "Не удалось сохранить снимок ({e}). Выберите «Сохранить как».",
                    "Could not save the screenshot ({e}). Choose Save As."
                ))
            }
        }
    }
    Err(tr!(
        "Не нашлось свободного имени. Выберите «Сохранить как».",
        "No file name was available. Choose Save As."
    )
    .into())
}

pub fn save_default(bitmap: &Bitmap) -> Result<PathBuf, String> {
    let prefs = Preferences::load_or_default();
    save_new(
        &default_directory()?,
        &timestamped_stem(),
        bitmap,
        prefs.format,
        prefs.jpeg_quality,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};

    struct Scratch(PathBuf);
    impl Scratch {
        fn new() -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let time = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let path =
                std::env::temp_dir().join(format!("snimzo-{}-{time}-{id}", std::process::id()));
            fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir(&self.0);
        }
    }

    fn check_png(image: &Bitmap, png: &[u8]) -> usize {
        let word = |bytes: &[u8]| u32::from_be_bytes(bytes[..4].try_into().unwrap());
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
        assert_eq!(&png[png.len() - 12..], b"\0\0\0\0IEND\xaeB\x60\x82");
        let mut data = Vec::new();
        let mut chunks = 0;
        let mut part = &png[8..];
        while !part.is_empty() {
            let n = word(part) as usize;
            let payload = &part[8..n + 8];
            let crc = unsafe { crc32(0, part[4..].as_ptr(), (n + 4) as c_uint) };
            assert_eq!(word(&part[n + 8..]), crc as u32);
            match &part[4..8] {
                b"IHDR" => {
                    assert_eq!(word(payload), image.width);
                    assert_eq!(word(&payload[4..]), image.height);
                    assert_eq!(&payload[8..], &[8, 2, 0, 0, 0]);
                }
                b"IDAT" => {
                    data.extend_from_slice(payload);
                    chunks += 1;
                }
                b"IEND" => assert_eq!(n, 0),
                _ => panic!("unexpected image metadata"),
            }
            part = &part[n + 12..];
        }
        let pitch = image.width as usize * 3 + 1;
        let mut raw = vec![0; pitch * image.height as usize];
        let mut len = raw.len() as c_ulong;
        let result = unsafe {
            uncompress(
                raw.as_mut_ptr(),
                &mut len,
                data.as_ptr(),
                data.len() as c_ulong,
            )
        };
        assert_eq!(result, 0);
        assert_eq!(len as usize, raw.len());
        for (row, src) in raw
            .chunks_exact_mut(pitch)
            .zip(image.pixels.chunks_exact(image.width as usize * 4))
        {
            assert_eq!(row[0], 1);
            for i in 4..row.len() {
                row[i] = row[i].wrapping_add(row[i - 3]);
            }
            for (rgb, bgra) in row[1..].chunks_exact(3).zip(src.chunks_exact(4)) {
                assert_eq!(rgb, [bgra[2], bgra[1], bgra[0]]);
            }
        }
        chunks
    }

    #[test]
    fn png_roundtrip_checks_crc_rgb_orientation_and_splits_large_rows() {
        let mut image = Bitmap::sample(30_001, 3);
        // Deterministic noisy rows exceed both the preview limit and IDAT size.
        let mut seed = 0x1234_5678u32;
        for v in &mut image.pixels {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            *v = (seed >> 24) as u8;
        }
        let png = encode_png(&image).unwrap();
        assert!(check_png(&image, &png) >= 3);
        for p in image.pixels.chunks_exact_mut(4) {
            p[3] = 0;
        }
        assert_eq!(encode_png(&image).unwrap(), png);
        let tiny = Bitmap::sample(1, 1);
        assert_eq!(check_png(&tiny, &encode_png(&tiny).unwrap()), 1);
    }

    #[test]
    fn png_compresses_solid_content_and_reports_write_failure() {
        let image = Bitmap {
            width: 256,
            height: 128,
            pixels: [80, 57, 14, 255].repeat(256 * 128),
        };
        assert!(encode_png(&image).unwrap().len() < image.pixels.len() / 8);
        let error = write_png(&image, &mut |bytes| {
            if bytes == b"IDAT" {
                Err("full".into())
            } else {
                Ok(())
            }
        })
        .unwrap_err();
        assert_eq!(error, "full");
        assert_eq!(check_png(&image, &encode_png(&image).unwrap()), 1);
    }

    #[test]
    fn bmp_has_full_resolution_bottom_up_rows_and_no_reserved_channel() {
        for w in [1u32, 2, 3, 4, 17_001] {
            let image = Bitmap::sample(w, 2);
            let mut bytes = Vec::new();
            write_bmp(&image, &mut |buf| {
                bytes.extend_from_slice(buf);
                Ok(())
            })
            .unwrap();
            let rgb = w as usize * 3;
            let pitch = rgb.next_multiple_of(4);
            assert_eq!(bytes.len(), 54 + pitch * 2);
            assert_eq!(&bytes[..2], b"BM");
            assert_eq!(bytes[2..6], (bytes.len() as u32).to_le_bytes());
            assert_eq!(bytes[18..22], w.to_le_bytes());
            assert_eq!(bytes[28..30], 24u16.to_le_bytes());
            for (i, row) in bytes[54..].chunks_exact(pitch).enumerate() {
                assert!(row[rgb..].iter().all(|&b| b == 0));
                for (x, pixel) in row[..rgb].chunks_exact(3).enumerate() {
                    assert_eq!(pixel, [x as u8, 1 - i as u8, 77]);
                }
            }
        }
    }

    #[test]
    fn save_as_preserves_exact_unicode_name_and_file_on_failure() {
        let dir = Scratch::new();
        let image = Bitmap::sample(23, 7);
        let mut broken = image.clone();
        broken.pixels.pop();
        for ext in ["PnG", "BmP", "jpg", "JPEG"] {
            let path = dir.0.join(format!("Снимок 🌷.{ext}"));
            fs::write(&path, b"old image").unwrap();
            assert!(save(&path, &broken).is_err());
            assert_eq!(fs::read(&path).unwrap(), b"old image");
            save(&path, &image).unwrap();
            let bytes = fs::read(&path).unwrap();
            match ext {
                "PnG" => assert_eq!(bytes, encode_png(&image).unwrap()),
                "BmP" => assert!(bytes.starts_with(b"BM")),
                _ => assert!(bytes.starts_with(&[0xff, 0xd8]) && bytes.ends_with(&[0xff, 0xd9])),
            }
            assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o077, 0);
            fs::remove_file(path).unwrap();
        }
        assert!(save(&dir.0.join("no-extension"), &image).is_err());
        assert!(save(&dir.0.join("file.xyz"), &image).is_err());
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 0);
    }

    #[test]
    fn quick_saves_never_replace_a_file_or_each_other() {
        let dir = Scratch::new();
        let folder = dir.0.join("Snimzo");
        let image = Bitmap::sample(37, 19);
        let write = || save_new(&folder, "sample", &image, ImageFormat::Png, 90).unwrap();
        let first = write();
        assert_eq!(first, folder.join("sample.png"));
        fs::write(&first, b"preserve me").unwrap();
        let mut paths = std::thread::scope(|scope| {
            let one = scope.spawn(write);
            let two = scope.spawn(write);
            [one.join().unwrap(), two.join().unwrap()]
        });
        paths.sort();
        assert_eq!(
            paths,
            [folder.join("sample (1).png"), folder.join("sample (2).png")]
        );
        assert_eq!(fs::read(&first).unwrap(), b"preserve me");
        for path in paths {
            check_png(&image, &fs::read(&path).unwrap());
            fs::remove_file(path).unwrap();
        }
        fs::remove_file(first).unwrap();
        fs::remove_dir(folder).unwrap();
    }
}
