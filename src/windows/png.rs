//! Export the flattened pixels only, through Windows' built-in PNG and
//! JPEG codecs or a streaming 24-bit BMP writer. All three use the same
//! exclusive temporary stream and atomic publish in the target directory.

use super::io::{image_format, library_directory, timestamped_stem, write_bmp};
use super::Guid;
use crate::bitmap::Bitmap;
use crate::preferences::{ImageFormat, Preferences};
use std::ffi::c_void;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom};
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::atomic::{AtomicU64, Ordering};

#[repr(C)]
struct StartupInput {
    version: u32,
    callback: *const c_void,
    suppress_background_thread: i32,
    suppress_external_codecs: i32,
}

#[repr(C)]
struct EncoderParameter {
    guid: Guid,
    count: u32,
    kind: u32,
    value: *const c_void,
}

#[repr(C)]
struct EncoderParameters {
    count: u32,
    items: [EncoderParameter; 1],
}

const _: [(); 16] = [(); size_of::<Guid>()];
#[cfg(target_pointer_width = "64")]
const _: [(); 24] = [(); size_of::<StartupInput>()];
#[cfg(target_pointer_width = "64")]
const _: [(); 32] = [(); size_of::<EncoderParameter>()];
#[cfg(target_pointer_width = "64")]
const _: [(); 40] = [(); size_of::<EncoderParameters>()];

// GDI+ encoder CLSIDs, distinct from the image format GUIDs.
const PNG_ENCODER: Guid = Guid(
    0x557c_f406,
    0x1a04,
    0x11d3,
    [0x9a, 0x73, 0x00, 0x00, 0xf8, 0x1e, 0xf3, 0x2e],
);
const JPEG_ENCODER: Guid = Guid(0x557c_f401, PNG_ENCODER.1, PNG_ENCODER.2, PNG_ENCODER.3);
const ENCODER_QUALITY: Guid = Guid(
    0x1d5b_e4b5,
    0xfa4a,
    0x452d,
    [0x9c, 0xdd, 0x5d, 0xb3, 0x51, 0x05, 0xe7, 0xeb],
);

// IStream starts with IUnknown and ISequentialStream.
#[repr(C)]
struct IStream {
    vtable: *const StreamVTable,
}

#[repr(C)]
struct StreamVTable {
    query_interface: *const c_void,
    add_ref: *const c_void,
    release: unsafe extern "system" fn(*mut IStream) -> u32,
    read: *const c_void,
    write: unsafe extern "system" fn(*mut IStream, *const c_void, u32, *mut u32) -> i32,
}

#[link(name = "shlwapi")]
unsafe extern "system" {
    fn SHCreateStreamOnFileEx(
        name: *const u16,
        mode: u32,
        attributes: u32,
        create: i32,
        template: *mut IStream,
        stream: *mut *mut IStream,
    ) -> i32;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn MoveFileExW(source: *const u16, destination: *const u16, flags: u32) -> i32;
}

#[link(name = "gdiplus")]
unsafe extern "system" {
    fn GdiplusStartup(token: *mut usize, input: *const StartupInput, output: *mut c_void) -> i32;
    fn GdiplusShutdown(token: usize);
    fn GdipCreateBitmapFromScan0(
        width: i32,
        height: i32,
        stride: i32,
        format: i32,
        pixels: *const u8,
        bitmap: *mut *mut c_void,
    ) -> i32;
    fn GdipDisposeImage(image: *mut c_void) -> i32;
    fn GdipSaveImageToStream(
        image: *mut c_void,
        stream: *mut IStream,
        encoder: *const Guid,
        parameters: *const EncoderParameters,
    ) -> i32;
}

struct GdiPlus(usize);

impl GdiPlus {
    fn start() -> Result<Self, String> {
        let input = StartupInput {
            version: 1,
            callback: ptr::null(),
            suppress_background_thread: 0,
            suppress_external_codecs: 1,
        };
        let mut token = 0;
        let status = unsafe { GdiplusStartup(&mut token, &input, ptr::null_mut()) };
        if status != 0 {
            return Err(trf!(
                "Не удалось запустить GDI+ (код {status}).",
                "Could not start GDI+ (code {status})."
            ));
        }
        Ok(Self(token))
    }
}

impl Drop for GdiPlus {
    fn drop(&mut self) {
        unsafe { GdiplusShutdown(self.0) };
    }
}

struct Image(*mut c_void);

impl Drop for Image {
    fn drop(&mut self) {
        unsafe { GdipDisposeImage(self.0) };
    }
}

struct Stream(*mut IStream);

impl Stream {
    // Both the packed header and each individual DIB row fit in a ULONG.
    fn write(&self, bytes: &[u8]) -> Result<(), String> {
        let mut written = 0;
        let hr = unsafe {
            ((*(*self.0).vtable).write)(
                self.0,
                bytes.as_ptr().cast(),
                bytes.len() as u32,
                &mut written,
            )
        };
        if hr < 0 || written as usize != bytes.len() {
            return Err(trf!(
                "Не удалось записать BMP (0x{hr:08X}). Проверьте свободное место.",
                "Could not write the BMP file (0x{hr:08X}). Check the available disk space."
            ));
        }
        Ok(())
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        // SHCreateStreamOnFileEx returned one owned reference.
        unsafe { ((*(*self.0).vtable).release)(self.0) };
    }
}

struct PendingFile {
    path: PathBuf,
    committed: bool,
}

impl PendingFile {
    fn create(folder: &Path) -> Result<(Self, Stream), String> {
        const STGM_READWRITE: u32 = 2;
        const STGM_SHARE_EXCLUSIVE: u32 = 0x10;
        const FILE_ATTRIBUTE_NORMAL: u32 = 0x80;
        static NEXT: AtomicU64 = AtomicU64::new(0);

        for _ in 0..64 {
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = folder.join(format!(".snimzo-{:x}-{id:x}.tmp", std::process::id()));
            let name: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
            let mut raw = ptr::null_mut();
            // STGM_FAILIFTHERE (zero) plus fCreate=TRUE gives CREATE_NEW.
            // The encoder writes through this same exclusively held stream.
            let hr = unsafe {
                SHCreateStreamOnFileEx(
                    name.as_ptr(),
                    STGM_READWRITE | STGM_SHARE_EXCLUSIVE,
                    FILE_ATTRIBUTE_NORMAL,
                    1,
                    ptr::null_mut(),
                    &mut raw,
                )
            };
            match hr as u32 {
                0 if !raw.is_null() => {
                    return Ok((
                        Self {
                            path,
                            committed: false,
                        },
                        Stream(raw),
                    ));
                }
                0x8003_0050 | 0x8007_0050 | 0x8007_00b7 => continue, // File already exists.
                _ => {
                    return Err(trf!(
                        "Не удалось создать файл в этой папке (0x{hr:08X}).",
                        "Could not create a file in this folder (0x{hr:08X})."
                    ))
                }
            }
        }
        Err(tr!(
            "Не удалось выбрать свободное имя временного файла.",
            "Could not find a unique name for the temporary file."
        )
        .into())
    }

    fn verify(&self, format: ImageFormat, bitmap: &Bitmap) -> io::Result<()> {
        // Check the final markers or exact BMP length and surface delayed
        // write failures before touching an existing destination.
        let mut file = OpenOptions::new().read(true).write(true).open(&self.path)?;
        let mut header = [0; 26];
        file.read_exact(&mut header)?;
        let complete = match format {
            ImageFormat::Png => {
                let mut end = [0; 12];
                file.seek(SeekFrom::End(-12))?;
                file.read_exact(&mut end)?;
                &header[..8] == b"\x89PNG\r\n\x1a\n"
                    && &header[12..16] == b"IHDR"
                    && header[16..20] == bitmap.width.to_be_bytes()
                    && header[20..24] == bitmap.height.to_be_bytes()
                    && &end == b"\0\0\0\0IEND\xaeB\x60\x82"
            }
            ImageFormat::Jpeg => {
                let mut end = [0; 2];
                file.seek(SeekFrom::End(-2))?;
                file.read_exact(&mut end)?;
                header[..2] == [0xff, 0xd8] && end == [0xff, 0xd9]
            }
            ImageFormat::Bmp => {
                let size = 54
                    + (u64::from(bitmap.width) * 3).next_multiple_of(4) * u64::from(bitmap.height);
                &header[..2] == b"BM"
                    && file.metadata()?.len() == size
                    && header[2..6] == (size as u32).to_le_bytes()
                    && header[18..22] == bitmap.width.to_le_bytes()
                    && header[22..26] == bitmap.height.to_le_bytes()
            }
        };
        if !complete {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                tr!(
                    "Файл изображения записан не полностью.",
                    "The image file is incomplete."
                ),
            ));
        }
        file.sync_all()
    }

    fn publish_new(
        mut self,
        folder: &Path,
        stem: &str,
        format: ImageFormat,
    ) -> Result<PathBuf, String> {
        let source: Vec<_> = self.path.as_os_str().encode_wide().chain([0]).collect();
        let ext = format.extension();
        for suffix in 0..10_000 {
            let target = if suffix == 0 {
                folder.join(format!("{stem}.{ext}"))
            } else {
                folder.join(format!("{stem} ({suffix}).{ext}"))
            };
            let destination: Vec<_> = target.as_os_str().encode_wide().chain([0]).collect();
            // Same directory, no MOVEFILE_REPLACE_EXISTING or COPY_ALLOWED.
            // Let the filesystem arbitrate simultaneous saves. A collision
            // only retries the rename, not the encoding.
            if unsafe { MoveFileExW(source.as_ptr(), destination.as_ptr(), 0) } != 0 {
                self.committed = true;
                return Ok(target);
            }
            let err = io::Error::last_os_error();
            if err.kind() != io::ErrorKind::AlreadyExists {
                return Err(trf!(
                    "Не удалось сохранить снимок ({err}).",
                    "Could not save the screenshot ({err})."
                ));
            }
        }
        Err(tr!(
            "Не нашлось свободного имени. Выберите «Сохранить как».",
            "Could not find a unique file name. Choose Save As."
        )
        .into())
    }
}

impl Drop for PendingFile {
    fn drop(&mut self) {
        if !self.committed {
            let _ = fs::remove_file(&self.path);
        }
    }
}

fn encode(
    folder: &Path,
    bitmap: &Bitmap,
    format: ImageFormat,
    quality: u32,
) -> Result<PendingFile, String> {
    let stride = bitmap
        .width
        .checked_mul(4)
        .filter(|&n| n > 0 && n <= i32::MAX as u32)
        .ok_or(tr!(
            "Некорректная ширина снимка.",
            "Invalid screenshot width."
        ))?;
    if bitmap.height == 0
        || bitmap.height > i32::MAX as u32
        || stride.checked_mul(bitmap.height).map(|n| n as usize) != Some(bitmap.pixels.len())
    {
        return Err(tr!(
            "Повреждены данные снимка.",
            "The screenshot data is invalid."
        )
        .into());
    }
    if format == ImageFormat::Jpeg && bitmap.width.max(bitmap.height) > u16::MAX as u32 {
        return Err(tr!(
            "Размер снимка превышает предел JPEG. Выберите PNG или BMP.",
            "The screenshot exceeds the JPEG size limit. Choose PNG or BMP."
        )
        .into());
    }
    let (pending, stream) = PendingFile::create(folder)?;
    let result = match format {
        ImageFormat::Bmp => write_bmp(bitmap, |bytes| stream.write(bytes)),
        ImageFormat::Png => encode_gdi(&stream, bitmap, stride as i32, None),
        ImageFormat::Jpeg => encode_gdi(&stream, bitmap, stride as i32, Some(quality)),
    };
    // Close the exclusive stream even on errors before PendingFile cleanup.
    drop(stream);
    result?;
    pending.verify(format, bitmap).map_err(|err| {
        trf!(
            "Не удалось записать снимок ({err}).",
            "Could not write the screenshot ({err})."
        )
    })?;
    Ok(pending)
}

fn encode_gdi(
    stream: &Stream,
    bitmap: &Bitmap,
    stride: i32,
    jpeg_quality: Option<u32>,
) -> Result<(), String> {
    // PixelFormat32bppRGB is BGRX in memory. Ignore the reserved fourth
    // byte and avoid introducing transparency in the exported image.
    const RGB32: i32 = 0x0002_2009;
    const VALUE_TYPE_LONG: u32 = 4;
    let _session = GdiPlus::start()?;
    let mut raw = ptr::null_mut();
    // The positive stride describes top-down rows. The image only borrows
    // the pixels for synchronous encoding and is disposed before shutdown.
    let status = unsafe {
        GdipCreateBitmapFromScan0(
            bitmap.width as i32,
            bitmap.height as i32,
            stride,
            RGB32,
            bitmap.pixels.as_ptr(),
            &mut raw,
        )
    };
    if status != 0 || raw.is_null() {
        return Err(trf!(
            "Не удалось подготовить снимок (GDI+ {status}).",
            "Could not prepare the screenshot (GDI+ {status})."
        ));
    }
    let image = Image(raw);
    let status = if let Some(quality) = jpeg_quality {
        // GDI+ reads a Windows ULONG by pointer during this synchronous call.
        let quality = quality.clamp(50, 100);
        let params = EncoderParameters {
            count: 1,
            items: [EncoderParameter {
                guid: ENCODER_QUALITY,
                count: 1,
                kind: VALUE_TYPE_LONG,
                value: ptr::addr_of!(quality).cast(),
            }],
        };
        unsafe { GdipSaveImageToStream(image.0, stream.0, &JPEG_ENCODER, &params) }
    } else {
        unsafe { GdipSaveImageToStream(image.0, stream.0, &PNG_ENCODER, ptr::null()) }
    };
    if status != 0 {
        let kind = if jpeg_quality.is_some() {
            "JPEG"
        } else {
            "PNG"
        };
        return Err(trf!(
            "Не удалось записать {kind} (GDI+ {status}).",
            "Could not write the {kind} file (GDI+ {status})."
        ));
    }
    Ok(())
}

/// Save exactly the destination confirmed in the native save dialog.
pub fn save(path: &Path, bitmap: &Bitmap) -> Result<(), String> {
    let format = image_format(path)?;
    let folder = path
        .parent()
        .ok_or(tr!("Не указано имя файла.", "A file name is required."))?;
    let quality = if format == ImageFormat::Jpeg {
        Preferences::load_or_default().jpeg_quality
    } else {
        Preferences::default().jpeg_quality
    };
    let mut pending = encode(folder, bitmap, format, quality)?;
    fs::rename(&pending.path, path).map_err(|err| {
        trf!(
            "Не удалось сохранить снимок ({err}).",
            "Could not save the screenshot ({err})."
        )
    })?;
    pending.committed = true;
    Ok(())
}

fn save_new(
    folder: &Path,
    stem: &str,
    bitmap: &Bitmap,
    format: ImageFormat,
    quality: u32,
) -> Result<PathBuf, String> {
    // Only create the final directory, never recreate the user's
    // Documents hierarchy if, for example, a redirected drive is offline.
    if !folder.is_dir() {
        match fs::create_dir(folder) {
            Ok(()) => {}
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists && folder.is_dir() => {}
            Err(err) => {
                return Err(trf!(
                    "Не удалось создать папку для снимков ({err}).",
                    "Could not create the screenshot folder ({err})."
                ))
            }
        }
    }
    encode(folder, bitmap, format, quality)?.publish_new(folder, stem, format)
}

/// Quick save is only called on an explicit user request.
pub fn save_default(bitmap: &Bitmap) -> Result<PathBuf, String> {
    let settings = Preferences::load_or_default();
    save_new(
        &library_directory(settings.folder)?,
        &timestamped_stem(),
        bitmap,
        settings.format,
        settings.jpeg_quality,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::windows::fs::OpenOptionsExt;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[link(name = "gdiplus")]
    unsafe extern "system" {
        fn GdipCreateBitmapFromFile(path: *const u16, image: *mut *mut c_void) -> i32;
        fn GdipBitmapGetPixel(image: *mut c_void, x: i32, y: i32, argb: *mut u32) -> i32;
        fn GdipGetImageWidth(image: *mut c_void, width: *mut u32) -> i32;
        fn GdipGetImageHeight(image: *mut c_void, height: *mut u32) -> i32;
    }

    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let stamp = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let dir =
                std::env::temp_dir().join(format!("snimzo-{}-{stamp}-{id}", std::process::id()));
            fs::create_dir(&dir).unwrap();
            Self(dir.join("Snimzo — отчёт 🌷.png"))
        }

        fn assert_no_side_files(&self) {
            assert_eq!(fs::read_dir(self.0.parent().unwrap()).unwrap().count(), 1);
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.0);
            let _ = fs::remove_dir(self.0.parent().unwrap());
        }
    }

    fn sample() -> Bitmap {
        Bitmap {
            width: 2,
            height: 3,
            pixels: vec![
                0, 0, 255, 255, 0, 255, 0, 255, 255, 0, 0, 255, 0, 0, 0, 255, 255, 255, 255, 255,
                17, 34, 51, 255,
            ],
        }
    }

    fn check_pixels(
        path: &Path,
        dimensions: (u32, u32),
        points: &[(i32, i32, u32)],
        tolerance: u8,
    ) {
        let _session = GdiPlus::start().unwrap();
        let name: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
        let mut raw = ptr::null_mut();
        assert_eq!(
            unsafe { GdipCreateBitmapFromFile(name.as_ptr(), &mut raw) },
            0
        );
        assert!(!raw.is_null());
        let image = Image(raw);
        let (mut width, mut height) = (0, 0);
        assert_eq!(unsafe { GdipGetImageWidth(image.0, &mut width) }, 0);
        assert_eq!(unsafe { GdipGetImageHeight(image.0, &mut height) }, 0);
        assert_eq!((width, height), dimensions);
        for &(x, y, expected) in points {
            let mut pixel = 0;
            assert_eq!(unsafe { GdipBitmapGetPixel(image.0, x, y, &mut pixel) }, 0);
            for (actual, target) in pixel.to_be_bytes().into_iter().zip(expected.to_be_bytes()) {
                assert!(
                    actual.abs_diff(target) <= tolerance,
                    "{x}, {y}: {pixel:08x} vs {expected:08x}"
                );
            }
        }
    }

    const EXACT: [(i32, i32, u32); 4] = [
        (0, 0, 0xffff_0000),
        (1, 0, 0xff00_ff00),
        (0, 1, 0xff00_00ff),
        (1, 2, 0xff33_2211),
    ];

    #[test]
    fn png_roundtrip_preserves_dimensions_orientation_and_rgb() {
        let output = Fixture::new();
        fs::write(&output.0, b"old image").unwrap();
        save(&output.0, &sample()).unwrap();
        output.assert_no_side_files();
        let bytes = fs::read(&output.0).unwrap();
        assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n");
        assert_eq!(&bytes[12..16], b"IHDR");
        assert_eq!(&bytes[16..20], &2u32.to_be_bytes());
        assert_eq!(&bytes[20..24], &3u32.to_be_bytes());

        check_pixels(&output.0, (2, 3), &EXACT, 0);
    }

    #[test]
    fn bmp_is_lossless_bottom_up_with_zero_padding_and_no_reserved_channel() {
        let mut output = Fixture::new();
        output.0.set_extension("BmP");
        let mut bitmap = sample();
        for (i, p) in bitmap.pixels.chunks_exact_mut(4).enumerate() {
            p[3] = i as u8;
        }
        save(&output.0, &bitmap).unwrap();
        output.assert_no_side_files();
        let bytes = fs::read(&output.0).unwrap();
        assert_eq!(bytes.len(), 54 + 3 * 8);
        assert_eq!(&bytes[..2], b"BM");
        assert_eq!(bytes[10..14], 54_u32.to_le_bytes());
        assert_eq!(bytes[28..30], 24_u16.to_le_bytes());
        assert_eq!(&bytes[54..62], &[255, 255, 255, 17, 34, 51, 0, 0]);
        assert_eq!(&bytes[70..], &[0, 0, 255, 0, 255, 0, 0, 0]);
        check_pixels(&output.0, (2, 3), &EXACT, 0);
    }

    #[test]
    fn jpeg_uses_confirmed_unicode_name_and_full_dimensions() {
        let mut output = Fixture::new();
        output.0.set_extension("JPEG");
        let mut image = Bitmap::sample(53, 47);
        for (index, p) in image.pixels.chunks_exact_mut(4).enumerate() {
            p.copy_from_slice(if index / 53 < 24 {
                &[0, 0, 255, 0]
            } else {
                &[255, 0, 0, 5]
            });
        }
        save(&output.0, &image).unwrap();
        output.assert_no_side_files();
        let bytes = fs::read(&output.0).unwrap();
        assert!(bytes.starts_with(&[0xff, 0xd8]));
        assert!(bytes.ends_with(&[0xff, 0xd9]));
        check_pixels(
            &output.0,
            (53, 47),
            &[(4, 4, 0xffff_0000), (49, 42, 0xff00_00ff)],
            10,
        );
    }

    #[test]
    fn jpeg_quality_changes_output_and_collisions_preserve_both_files() {
        let output = Fixture::new();
        let dir = output.0.parent().unwrap();
        let mut image = Bitmap::sample(128, 128);
        for (i, p) in image.pixels.chunks_exact_mut(4).enumerate() {
            p[..3].fill((i * 193 + (i / 128) * 67) as u8);
        }
        let a = save_new(dir, "test", &image, ImageFormat::Jpeg, 50).unwrap();
        let b = save_new(dir, "test", &image, ImageFormat::Jpeg, 100).unwrap();
        assert_eq!(a, dir.join("test.jpg"));
        assert_eq!(b, dir.join("test (1).jpg"));
        assert!(fs::metadata(&b).unwrap().len() > fs::metadata(&a).unwrap().len());
        fs::remove_file(a).unwrap();
        fs::remove_file(b).unwrap();
    }

    #[test]
    fn unsupported_extension_and_oversize_jpeg_leave_existing_files_intact() {
        let mut output = Fixture::new();
        for (ext, image) in [("webp", sample()), ("jpg", Bitmap::sample(65_536, 1))] {
            output.0.set_extension(ext);
            fs::write(&output.0, b"old image").unwrap();
            assert!(save(&output.0, &image).is_err());
            assert_eq!(fs::read(&output.0).unwrap(), b"old image");
            output.assert_no_side_files();
            fs::remove_file(&output.0).unwrap();
        }
    }

    #[test]
    fn solid_pixels_are_compressed_and_the_input_is_unmodified() {
        let output = Fixture::new();
        let bitmap = Bitmap {
            width: 256,
            height: 128,
            pixels: [80, 57, 14, 255].repeat(256 * 128),
        };
        save(&output.0, &bitmap).unwrap();
        let size = fs::metadata(&output.0).unwrap().len();
        assert!(size < bitmap.pixels.len() as u64 / 8);
        assert!(bitmap
            .pixels
            .chunks_exact(4)
            .all(|p| p == [80, 57, 14, 255]));
        output.assert_no_side_files();
    }

    #[test]
    fn failed_replacement_keeps_old_file_and_cleans_up() {
        for extension in ["png", "jpg", "bmp"] {
            let mut output = Fixture::new();
            output.0.set_extension(extension);
            fs::write(&output.0, b"untouched").unwrap();
            let lock = OpenOptions::new()
                .read(true)
                .share_mode(0)
                .open(&output.0)
                .unwrap();
            assert!(save(&output.0, &sample()).is_err());
            drop(lock);
            assert_eq!(fs::read(&output.0).unwrap(), b"untouched");
            output.assert_no_side_files();
        }
    }

    #[test]
    fn incomplete_streams_are_detected_and_never_published() {
        let output = Fixture::new();
        let folder = output.0.parent().unwrap();
        let image = sample();
        for format in [ImageFormat::Png, ImageFormat::Jpeg, ImageFormat::Bmp] {
            let pending = encode(folder, &image, format, 90).unwrap();
            let file = OpenOptions::new().write(true).open(&pending.path).unwrap();
            file.set_len(file.metadata().unwrap().len() - 1).unwrap();
            drop(file);
            assert!(pending.verify(format, &image).is_err());
            drop(pending);
            assert_eq!(fs::read_dir(folder).unwrap().count(), 0);
        }
    }

    #[test]
    fn invalid_pixels_and_dimensions_never_replace_destination() {
        let output = Fixture::new();
        fs::write(&output.0, b"original").unwrap();
        for (width, height) in [(0, 1), (2, 0), (1, 1), (u32::MAX, 1), (65_536, 65_536)] {
            let bitmap = Bitmap {
                width,
                height,
                pixels: vec![],
            };
            assert!(save(&output.0, &bitmap).is_err());
        }
        assert_eq!(fs::read(&output.0).unwrap(), b"original");
        output.assert_no_side_files();
    }

    #[test]
    fn quick_save_creates_folder_and_never_replaces_existing_files() {
        let output = Fixture::new();
        let folder = output.0.with_file_name("Snimzo");
        let stem = "Snimzo_2026-03-08_09-05-42-007";
        assert!(!folder.exists());
        let first = save_new(&folder, stem, &sample(), ImageFormat::Png, 90).unwrap();
        assert_eq!(first, folder.join(format!("{stem}.png")));
        assert!(fs::read(&first).unwrap().starts_with(b"\x89PNG\r\n\x1a\n"));
        fs::write(&first, b"keep original").unwrap();
        let other = folder.join(format!("{stem} (1).png"));
        fs::write(&other, b"keep other").unwrap();
        let last = save_new(&folder, stem, &sample(), ImageFormat::Png, 90).unwrap();
        assert_eq!(last, folder.join(format!("{stem} (2).png")));
        assert_eq!(fs::read(&first).unwrap(), b"keep original");
        assert_eq!(fs::read(&other).unwrap(), b"keep other");
        assert!(fs::read(&last).unwrap().starts_with(b"\x89PNG\r\n\x1a\n"));
        for path in [first, other, last] {
            fs::remove_file(path).unwrap();
        }
        fs::remove_dir(folder).unwrap();
    }

    #[test]
    fn quick_save_uses_custom_folder_format_and_quality_from_test_profile() {
        // Preferences uses its in-memory test backend. Verify the isolated
        // temporary destination before calling the production save route.
        let output = Fixture::new();
        let dir = output.0.with_file_name("Экспорт 🌷");
        let image = Bitmap::sample(67, 45);
        for format in [ImageFormat::Png, ImageFormat::Jpeg, ImageFormat::Bmp] {
            let settings = Preferences {
                folder: Some(dir.clone()),
                format,
                jpeg_quality: 73,
                ..Preferences::default()
            };
            settings.save_with(Default::default()).unwrap();
            assert_eq!(Preferences::load().unwrap(), settings);
            assert_eq!(crate::windows::io::default_directory().unwrap(), dir);
            let path = save_default(&image).unwrap();
            assert_eq!(path.parent(), Some(dir.as_path()));
            assert!(path
                .file_stem()
                .unwrap()
                .to_string_lossy()
                .starts_with("Snimzo_"));
            assert_eq!(path.extension().unwrap(), format.extension());
            let expected = encode(&dir, &image, format, 73).unwrap();
            assert_eq!(fs::read(&path).unwrap(), fs::read(&expected.path).unwrap());
            fs::remove_file(path).unwrap();
        }
        Preferences::default()
            .save_with(Default::default())
            .unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn simultaneous_quick_saves_produce_distinct_paths() {
        let output = Fixture::new();
        let folder = output.0.with_file_name("Snimzo");
        let start = std::sync::Barrier::new(4);
        let mut results = std::thread::scope(|scope| {
            let jobs: Vec<_> = (0..4)
                .map(|_| {
                    scope.spawn(|| {
                        start.wait();
                        save_new(&folder, "Совпадение", &sample(), ImageFormat::Png, 90).unwrap()
                    })
                })
                .collect();
            jobs.into_iter()
                .map(|j| j.join().unwrap())
                .collect::<Vec<_>>()
        });
        results.sort();
        results.dedup();
        assert_eq!(results.len(), 4);
        for path in results {
            assert!(fs::read(&path).unwrap().starts_with(b"\x89PNG\r\n\x1a\n"));
            fs::remove_file(path).unwrap();
        }
        fs::remove_dir(folder).unwrap();
    }

    #[test]
    fn quick_save_reports_unavailable_directory() {
        let output = Fixture::new();
        fs::write(&output.0, b"not a directory").unwrap();
        assert!(save_new(&output.0, "test", &sample(), ImageFormat::Png, 90).is_err());
        assert_eq!(fs::read(&output.0).unwrap(), b"not a directory");
        output.assert_no_side_files();
    }
}
