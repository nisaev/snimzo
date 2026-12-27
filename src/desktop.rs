//! macOS and Linux adapters. The editor and screenshot model are shared.
#[cfg(target_os = "linux")]
mod clipboard;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "linux")]
pub use clipboard::{copy_png, handle_helper};
pub use host::capture;
#[cfg(target_os = "linux")]
use linux as host;
#[cfg(target_os = "macos")]
use macos as host;
#[cfg(target_os = "macos")]
pub use macos::copy_png;
pub mod labels;
pub mod png;
pub mod preferences;
pub mod recorder;
pub mod snap;
pub use preferences as setup;

use crate::{bitmap::Bitmap, preferences::Preferences};
use std::{
    path::PathBuf,
    sync::OnceLock,
    time::{SystemTime, UNIX_EPOCH},
};

pub enum Capture {
    Pixels(Bitmap),
    Png(Vec<u8>),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Microphone {
    pub id: String,
    pub name: String,
}

pub mod audio {
    pub use super::{
        recorder::{default_microphone, microphones, monitor_microphone},
        Microphone,
    };
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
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

pub mod window {
    pub use super::Rect;
    #[derive(Clone, Copy, Debug)]
    pub struct Monitor {
        pub work: Rect,
    }
}

pub mod tray {
    pub use super::host::open_url;
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Event {
        Region,
        Full,
        Video,
        Preferences,
    }
    pub fn open_folder(path: &std::path::Path) -> Result<(), String> {
        if !path.is_absolute() || !path.is_dir() {
            return Err(tr!("Папка не найдена.", "Folder not found.").into());
        }
        #[cfg(target_os = "linux")]
        let program = "/usr/bin/xdg-open";
        #[cfg(target_os = "macos")]
        let program = "/usr/bin/open";
        let result = std::process::Command::new(program)
            .arg(path)
            .status()
            .map_err(|e| e.to_string())?;
        if result.success() {
            Ok(())
        } else {
            Err(tr!("Не удалось открыть папку.", "Could not open folder.").into())
        }
    }
}

#[cfg(target_os = "linux")]
pub fn supports_snap() -> bool {
    !linux::portal_session()
}

pub fn can_record() -> bool {
    static AVAILABLE: OnceLock<bool> = OnceLock::new();
    *AVAILABLE.get_or_init(recorder::can_record)
}

#[cfg(not(test))]
pub fn system_language() -> Option<String> {
    #[cfg(target_os = "macos")]
    if let Some(value) = macos::system_language() {
        return Some(value);
    }
    ["LC_ALL", "LC_MESSAGES", "LANGUAGE", "LANG"]
        .into_iter()
        .find_map(|key| std::env::var(key).ok().filter(|s| !s.is_empty()))
}

fn home() -> Result<PathBuf, String> {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .ok_or_else(|| {
            tr!(
                "Не удалось найти домашнюю папку.",
                "Home directory not found."
            )
            .to_owned()
        })
}

pub mod io {
    use super::*;
    pub fn documents_directory() -> Result<PathBuf, String> {
        let home = home()?;
        let root = home.join(if cfg!(target_os = "macos") {
            "Documents"
        } else {
            "Pictures"
        });
        Ok(if root.is_dir() { root } else { home }.join("Snimzo"))
    }
    pub fn video_directory(folder: &std::path::Path) -> PathBuf {
        folder.join("Videos")
    }
}

pub fn default_directory() -> Result<PathBuf, String> {
    match Preferences::load()?.folder {
        Some(folder) => Ok(folder),
        None => io::documents_directory(),
    }
}

#[cfg(target_os = "linux")]
pub fn video_directory() -> Result<PathBuf, String> {
    let dir = default_directory()?;
    if !dir.is_dir() {
        std::fs::create_dir(&dir).map_err(|e| e.to_string())?;
    }
    Ok(io::video_directory(&dir))
}

pub fn timestamped_stem() -> String {
    let time = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    utc_stem(time.as_secs(), time.subsec_millis())
}

// Gregorian dates in UTC keep file ordering stable across time zone changes.
fn utc_stem(seconds: u64, millis: u32) -> String {
    let t = seconds % 86400;
    let days = (seconds / 86400).min(2_932_896);
    let z = days + 719468;
    let era = z / 146097;
    let day = z % 146097;
    let y = (day - day / 1460 + day / 36524 - day / 146096) / 365;
    let ordinal = day - (365 * y + y / 4 - y / 100);
    let m = (5 * ordinal + 2) / 153;
    let d = ordinal - (153 * m + 2) / 5 + 1;
    let month = if m < 10 { m + 3 } else { m - 9 };
    let year = y + 400 * era + u64::from(month <= 2);
    format!(
        "Snimzo_{year:04}-{month:02}-{d:02}_{:02}-{:02}-{:02}-{millis:03}",
        t / 3600,
        t / 60 % 60,
        t % 60
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn stable_dates_and_leap_day() {
        assert_eq!(super::utc_stem(0, 0), "Snimzo_1970-01-01_00-00-00-000");
        assert_eq!(
            super::utc_stem(1709164800, 123),
            "Snimzo_2024-02-29_00-00-00-123"
        );
    }
}
