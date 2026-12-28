//! User choices shared between the tray and short-lived GPUI processes.
//! No image, capture region, device identifier or microphone switch is persisted.
use crate::{
    i18n::{self, Language},
    platform::preferences as storage,
    video::Settings,
};
use std::{
    ffi::{OsStr, OsString},
    path::{Component, Path, PathBuf},
};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
#[repr(u8)]
pub enum ImageFormat {
    #[default]
    Png = 0,
    Jpeg = 1,
    Bmp = 2,
}

impl ImageFormat {
    pub fn extension(&self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpg",
            Self::Bmp => "bmp",
        }
    }

    pub fn from_extension(ext: &OsStr) -> Option<Self> {
        if ext.eq_ignore_ascii_case("png") {
            Some(Self::Png)
        } else if ext.eq_ignore_ascii_case("jpg") || ext.eq_ignore_ascii_case("jpeg") {
            Some(Self::Jpeg)
        } else if ext.eq_ignore_ascii_case("bmp") {
            Some(Self::Bmp)
        } else {
            None
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
#[repr(u8)]
pub enum TrayClick {
    #[default]
    Region = 0,
    Full = 1,
    Video = 2,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Preferences {
    pub language: Language,
    pub tray_click: TrayClick,
    pub snap: bool,
    pub edit_immediately: bool,
    pub automatic_updates: bool,
    pub format: ImageFormat,
    pub jpeg_quality: u32,
    pub folder: Option<PathBuf>,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            language: Language::System,
            tray_click: TrayClick::Region,
            snap: true,
            edit_immediately: false,
            automatic_updates: true,
            format: ImageFormat::Png,
            jpeg_quality: 90,
            folder: None,
        }
    }
}

pub fn refresh_language() {
    i18n::set(Preferences::load_or_default().language);
}

#[cfg(windows)]
use std::{
    os::windows::ffi::{OsStrExt, OsStringExt},
    path::Prefix,
};

#[cfg(unix)]
fn ordinary_path(path: &Path) -> bool {
    path.is_absolute()
        && path.to_str().is_some_and(|s| !s.contains('\0'))
        && !path.components().any(|c| matches!(c, Component::ParentDir))
}

#[cfg(windows)]
fn ordinary_path(path: &Path) -> bool {
    path.is_absolute()
        && matches!(path.components().next(), Some(Component::Prefix(p))
            if matches!(p.kind(), Prefix::Disk(_) | Prefix::UNC(_, _)))
        && !path.components().any(|c| match c {
            Component::ParentDir => true,
            Component::Normal(name) => name.encode_wide().any(|c| c == b':' as u16 || c == 0),
            _ => false,
        })
}

impl Preferences {
    pub fn load_or_default() -> Self {
        Self::load().unwrap_or_default()
    }

    pub fn load() -> Result<Self, String> {
        match storage::load()? {
            Some(bytes) => Self::decode(&bytes).ok_or_else(|| {
                tr!(
                    "Не удалось прочитать параметры приложения. Используются исходные настройки.",
                    "Could not read the app preferences. Using defaults."
                )
                .into()
            }),
            None => Ok(Self::default()),
        }
    }

    pub fn save_with(&self, video: Settings) -> Result<(), String> {
        let data = self.encode();
        if Self::decode(&data).as_ref() != Some(self) {
            return Err(tr!(
                "Проверьте папку сохранения и качество изображения.",
                "Check the save folder and image quality."
            )
            .into());
        }
        let profile = (self != &Self::default()).then_some(data);
        storage::store(profile, video.defaults_payload()?)
    }

    // Fixed header followed by the exact UTF-16 folder from the system
    // picker, without a terminator. Decode also validates the full record.
    fn encode(&self) -> Vec<u8> {
        let mut bytes = b"SNP1".to_vec();
        bytes.extend([
            self.language as u8,
            self.tray_click as u8,
            // A clear bit also enables checks for pre-0.3.3 profiles.
            self.snap as u8
                | ((self.edit_immediately as u8) << 1)
                | ((!self.automatic_updates as u8) << 2),
            self.format as u8,
            self.jpeg_quality as u8,
            0,
        ]);
        if let Some(path) = &self.folder {
            #[cfg(windows)]
            bytes.extend(path.as_os_str().encode_wide().flat_map(u16::to_le_bytes));
            #[cfg(unix)]
            bytes.extend(
                path.to_string_lossy()
                    .encode_utf16()
                    .flat_map(u16::to_le_bytes),
            );
        }
        bytes
    }

    pub(crate) fn decode(bytes: &[u8]) -> Option<Self> {
        if !(10..=65_534).contains(&bytes.len())
            || !bytes.len().is_multiple_of(2)
            || !bytes.starts_with(b"SNP1")
            || bytes[6] & !7 != 0
            || !(50..=100).contains(&bytes[8])
            || bytes[9] != 0
        {
            return None;
        }
        let folder = if bytes.len() == 10 {
            None
        } else {
            let utf16: Vec<u16> = bytes[10..]
                .chunks_exact(2)
                .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
                .collect();
            #[cfg(windows)]
            let path = PathBuf::from(OsString::from_wide(&utf16));
            #[cfg(unix)]
            let path = PathBuf::from(OsString::from(String::from_utf16(&utf16).ok()?));
            if utf16.contains(&0) || !ordinary_path(&path) {
                return None;
            }
            Some(path)
        };
        Some(Self {
            language: match bytes[4] {
                0 => Language::System,
                1 => Language::Russian,
                2 => Language::English,
                _ => return None,
            },
            tray_click: match bytes[5] {
                0 => TrayClick::Region,
                1 => TrayClick::Full,
                2 => TrayClick::Video,
                _ => return None,
            },
            snap: bytes[6] & 1 != 0,
            edit_immediately: bytes[6] & 2 != 0,
            automatic_updates: bytes[6] & 4 == 0,
            format: match bytes[7] {
                0 => ImageFormat::Png,
                1 => ImageFormat::Jpeg,
                2 => ImageFormat::Bmp,
                _ => return None,
            },
            jpeg_quality: bytes[8] as u32,
            folder,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn one_save_handles_all_tabs_and_never_grants_microphone_access() {
        let p = Preferences {
            language: Language::English,
            tray_click: TrayClick::Video,
            snap: false,
            edit_immediately: true,
            automatic_updates: false,
            format: ImageFormat::Jpeg,
            jpeg_quality: 84,
            folder: Some(
                if cfg!(windows) {
                    r"D:\Материалы\🪟 capture"
                } else {
                    "/home/Материалы/🪟 capture"
                }
                .into(),
            ),
        };
        let video = Settings {
            scale: 25,
            microphone: true,
            system: true,
            ..Default::default()
        };
        p.save_with(video).unwrap();
        refresh_language();
        assert!(i18n::english());
        assert_eq!(Preferences::load().unwrap(), p);
        assert_eq!(
            Settings::load_defaults().unwrap(),
            Settings {
                scale: 25,
                ..Default::default()
            }
        );
        let other = Preferences {
            format: ImageFormat::Bmp,
            ..Default::default()
        };
        assert!(other
            .save_with(Settings {
                scale: 101,
                ..video
            })
            .is_err());
        assert_eq!(Preferences::load().unwrap(), p);
        Preferences::default()
            .save_with(Settings::default())
            .unwrap();
        refresh_language();
        assert!(!i18n::english());
        assert_eq!(storage::load().unwrap(), None);
        assert_eq!(Settings::load_defaults().unwrap(), Settings::default());
    }

    #[test]
    fn existing_profiles_enable_checks_and_opt_out_round_trips() {
        let data = b"SNP1\x02\x01\x03\x01\x54\x00";
        let mut profile = Preferences::decode(data).unwrap();
        assert!(profile.automatic_updates);
        assert_eq!(profile.encode(), data);
        profile.automatic_updates = false;
        assert_eq!(Preferences::decode(&profile.encode()).unwrap(), profile);
    }

    #[test]
    fn reject_bad_settings_and_non_folder_paths() {
        let original = Preferences::default().encode();
        for n in 0..original.len() {
            assert!(Preferences::decode(&original[..n]).is_none());
        }
        for (index, value) in [
            (0, 0),
            (3, b'2'),
            (4, 3),
            (5, 5),
            (6, 8),
            (7, 3),
            (8, 49),
            (8, 101),
            (9, 2),
        ] {
            let mut corrupted = original.clone();
            corrupted[index] = value;
            assert!(Preferences::decode(&corrupted).is_none());
        }
        for bad in [
            "subfolder",
            r"C:\a\..\b",
            r"\\.\physicaldrive0",
            r"C:\a:b",
            "C:\\a\0b",
        ] {
            let p = Preferences {
                folder: Some(bad.into()),
                ..Default::default()
            };
            assert!(Preferences::decode(&p.encode()).is_none());
        }
    }

    #[test]
    fn formats_round_trip_across_uppercase_extensions() {
        for fmt in [ImageFormat::Png, ImageFormat::Jpeg, ImageFormat::Bmp] {
            let ext = fmt.extension().to_uppercase();
            assert_eq!(ImageFormat::from_extension(OsStr::new(&ext)), Some(fmt));
        }
        assert_eq!(
            ImageFormat::from_extension(OsStr::new("jPeG")),
            Some(ImageFormat::Jpeg)
        );
        assert_eq!(ImageFormat::from_extension(OsStr::new("gif")), None);
    }
}
