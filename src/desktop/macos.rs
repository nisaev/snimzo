//! Native macOS integration. Only an explicit capture asks for screen access.
use super::Capture;
use std::{
    ffi::{c_char, CStr},
    fs::{self, File},
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

mod clipboard;
mod foundation;
mod image;
mod text;

pub use clipboard::copy_png;
pub use foundation::system_language;
pub use image::jpeg;
pub use text::text_mask;

#[cfg_attr(target_os = "macos", link(name = "CoreGraphics", kind = "framework"))]
unsafe extern "C" {
    fn CGPreflightScreenCaptureAccess() -> bool;
    fn CGRequestScreenCaptureAccess() -> bool;
}

unsafe extern "C" {
    fn mkdtemp(template: *mut c_char) -> *mut c_char;
}

const CAPTURE_FILE: &str = "frame.png";
const MAX_PIXELS: u64 = 64 * 1024 * 1024;
const MAX_FILE_BYTES: u64 = MAX_PIXELS * 4;

struct Scratch(PathBuf);

impl Scratch {
    fn create() -> Result<Self, String> {
        // Darwin's mkdtemp atomically creates a 0700 directory. Use a fixed
        // system parent, independent of the working directory and TMPDIR.
        let mut template = *b"/private/tmp/snimzo.XXXXXX\0";
        let path = unsafe { mkdtemp(template.as_mut_ptr().cast()) };
        if path.is_null() {
            let e = std::io::Error::last_os_error();
            return Err(trf!(
                "Не удалось создать временную папку для снимка. {e}",
                "Could not create a temporary screenshot folder. {e}"
            ));
        }
        // A successful call returns the NUL-terminated ASCII template itself.
        let path = unsafe { CStr::from_ptr(path) }.to_string_lossy();
        Ok(Self(PathBuf::from(path.into_owned())))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        // Remove only the two paths created for this invocation.
        let _ = fs::remove_file(self.0.join(CAPTURE_FILE));
        let _ = fs::remove_dir(&self.0);
    }
}

fn permission_error() -> &'static str {
    tr!(
        "Разрешите Snimzo запись экрана в системных настройках macOS, в разделе «Конфиденциальность и безопасность». Затем перезапустите Snimzo.",
        "Allow screen recording for Snimzo in macOS System Settings under Privacy & Security. Then restart Snimzo."
    )
}

// Bound both the compressed file and the subsequent decoded BGRA allocation.
fn valid_header(bytes: &[u8]) -> bool {
    if bytes.len() < 24 || !bytes.starts_with(b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR") {
        return false;
    }
    let width = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let height = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    (1..=65_535).contains(&width)
        && (1..=65_535).contains(&height)
        && u64::from(width) * u64::from(height) <= MAX_PIXELS
}

fn unlink_and_read_png(path: &Path) -> Result<Vec<u8>, String> {
    let read_error = |e| {
        trf!(
            "Не удалось прочитать снимок. {e}",
            "Could not read the screenshot. {e}"
        )
    };
    let mut options = File::options();
    options.read(true);
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        const O_NOFOLLOW: i32 = 0x100;
        options.custom_flags(O_NOFOLLOW);
    }
    let mut file = options.open(path).map_err(read_error)?;
    // On Darwin the descriptor stays valid after unlink. Even a crash while
    // reading or decoding the PNG cannot leave its name in the filesystem.
    fs::remove_file(path).map_err(|e| {
        trf!(
            "Не удалось удалить временный снимок. {e}",
            "Could not remove the temporary screenshot. {e}"
        )
    })?;
    let metadata = file.metadata().map_err(read_error)?;
    let size = metadata.len();
    if !metadata.is_file() || !(33..=MAX_FILE_BYTES).contains(&size) {
        return Err(tr!("Неверный размер снимка.", "Invalid screenshot size.").into());
    }
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(size as usize).map_err(|_| {
        tr!(
            "Недостаточно памяти для снимка.",
            "Not enough memory for the screenshot."
        )
    })?;
    bytes.resize(size as usize, 0);
    file.read_exact(&mut bytes).map_err(read_error)?;
    if !valid_header(&bytes) {
        return Err(tr!(
            "macOS не удалось создать снимок PNG.",
            "macOS could not create a PNG screenshot."
        )
        .into());
    }
    Ok(bytes)
}

/// Take the main display at its backing resolution. Region picking is done
/// by the app on this still frame. Do not start a system selection UI.
pub fn capture() -> Result<Option<Capture>, String> {
    if !unsafe { CGPreflightScreenCaptureAccess() } && !unsafe { CGRequestScreenCaptureAccess() } {
        return Err(permission_error().into());
    }
    let scratch = Scratch::create()?;
    let path = scratch.0.join(CAPTURE_FILE);
    let status = Command::new("/usr/sbin/screencapture")
        .args(["-m", "-x", "-t", "png"])
        .arg(&path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| {
            trf!(
                "Не удалось запустить захват экрана macOS. {e}",
                "Could not start macOS screen capture. {e}"
            )
        })?;
    #[cfg(unix)]
    if std::os::unix::process::ExitStatusExt::signal(&status) == Some(2) {
        return Ok(None); // SIGINT
    }
    if status.code() == Some(130) {
        return Ok(None);
    }
    if !status.success() || !unsafe { CGPreflightScreenCaptureAccess() } {
        let hint = permission_error();
        return Err(trf!(
            "macOS не удалось сделать снимок. {hint}",
            "macOS could not capture the screen. {hint}"
        ));
    }
    unlink_and_read_png(&path).map(|png| Some(Capture::Png(png)))
}

fn known_link(url: &str) -> bool {
    matches!(
        url,
        "https://github.com/nisaev/snimzo"
            | "https://github.com/nisaev"
            | "https://gpui.rs/"
            | "https://rust-lang.org/"
            | "https://ffmpeg.org/"
    )
}

pub fn open_url(url: &str) -> Result<(), String> {
    if !known_link(url) {
        return Err(tr!("Неизвестная ссылка.", "Unknown link.").into());
    }
    let status = Command::new("/usr/bin/open")
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| {
            trf!(
                "Не удалось открыть ссылку. {e}",
                "Could not open the link. {e}"
            )
        })?;
    if status.success() {
        Ok(())
    } else {
        Err(tr!("Не удалось открыть ссылку.", "Could not open the link.").into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screenshot_header_limits_reject_impossible_dimensions() {
        let header = |width: u32, height: u32| {
            let mut bytes = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
            bytes.extend_from_slice(&width.to_be_bytes());
            bytes.extend_from_slice(&height.to_be_bytes());
            bytes
        };
        assert!(valid_header(&header(7680, 4320)));
        assert!(!valid_header(&header(1920, 0)));
        assert!(!valid_header(&header(8192, 8193)));
        assert!(!valid_header(&header(4096, 4096)[..23]));
    }

    #[test]
    fn only_literal_about_links_are_accepted() {
        assert!(known_link("https://github.com/nisaev/snimzo"));
        for url in [
            "file:///tmp/test",
            "-a",
            "https://github.com/nisaev/snimzo?query",
            "https://gpui.rs.evil.example/",
            "https://rust-lang.org/\n",
        ] {
            assert!(!known_link(url));
        }
    }
}
