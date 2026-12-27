//! Prefer the bundled FFmpeg, then the pinned WinGet package. Never
//! launch an executable found by searching the current directory or PATH.
#[path = "../../ffmpeg_assets.rs"]
mod ffmpeg_assets;

use ffmpeg_assets::{Asset, ASSETS, GYAN_ASSETS, PINNED};
use std::{
    fs::{File, OpenOptions},
    io::Read,
    os::windows::{
        fs::{MetadataExt, OpenOptionsExt},
        process::CommandExt,
    },
    path::{Component, Path, PathBuf, Prefix},
    process::Command,
    ptr,
};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const WINGET: &str = r"Microsoft\WinGet\Packages\Gyan.FFmpeg_Microsoft.Winget.Source_8wekyb3d8bbwe\ffmpeg-9.1-full_build\bin\ffmpeg.exe";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Location {
    Adjacent,
    WinGet,
}

impl Location {
    fn encoders(self) -> &'static [Asset] {
        const LOCAL: [Asset; 2] = [ASSETS[0], GYAN_ASSETS[0]];
        const GYAN: [Asset; 1] = [GYAN_ASSETS[0]];
        match self {
            Self::Adjacent if PINNED => &LOCAL,
            _ => &GYAN,
        }
    }

    #[cfg(test)]
    fn probes(self) -> &'static [Asset] {
        use ffmpeg_assets::{FFPROBE, GYAN_FFPROBE};
        const LOCAL: [Asset; 2] = [FFPROBE, GYAN_FFPROBE];
        const GYAN: [Asset; 1] = [GYAN_FFPROBE];
        match self {
            Self::Adjacent if FFPROBE.2 != [0; 32] => &LOCAL,
            _ => &GYAN,
        }
    }
}

fn trusted(pins: &[Asset], size: u64, hash: [u8; 32]) -> bool {
    hash != [0; 32] && pins.iter().any(|asset| asset.1 == size && asset.2 == hash)
}

fn allowed(path: &Path) -> bool {
    path.is_absolute()
        && matches!(path.components().next(),Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
        && !path.components().any(|c| {
            c == Component::ParentDir || c.as_os_str().eq_ignore_ascii_case("0_SBX_FOLDER")
        })
}

pub(super) struct Program {
    pub(super) path: PathBuf,
    hash: [u8; 32],
    // Prevent deletion or modification between verification and CreateProcess.
    _guard: File,
}

pub(crate) fn verified_ffmpeg(path: &Path) -> Option<[u8; 32]> {
    Program::check(path, Location::Adjacent.encoders()).map(|file| file.hash)
}

pub(super) fn installation_hint() -> &'static str {
    tr!(
        "Переустановите Snimzo из автономного установщика. Для переносимой версии положите рядом со snimzo.exe проверенный ffmpeg.exe из комплекта Snimzo или Gyan FFmpeg 9.1 Full для Windows.",
        "Reinstall Snimzo using the offline installer. For the portable version, put the verified ffmpeg.exe from Snimzo or Gyan FFmpeg 9.1 Full for Windows next to snimzo.exe."
    )
}

fn candidates() -> impl Iterator<Item = (PathBuf, Location)> {
    locations(std::env::current_exe().ok(), || {
        crate::windows::setup::local_app_data().ok()
    })
}

fn locations(
    app: Option<PathBuf>,
    local_app_data: impl FnOnce() -> Option<PathBuf>,
) -> impl Iterator<Item = (PathBuf, Location)> {
    let adjacent = app.map(|exe| (exe.with_file_name("ffmpeg.exe"), Location::Adjacent));
    let installed = std::iter::once_with(|| {
        local_app_data().map(|local| (local.join(WINGET), Location::WinGet))
    });
    adjacent.into_iter().chain(installed.flatten())
}

impl Program {
    pub(super) fn find() -> Result<Self, String> {
        candidates()
            .find_map(|(path, location)| Self::check(&path, location.encoders()))
            .ok_or_else(|| {
                trf!(
                    "Не найден проверенный ffmpeg.exe. {}",
                    "No verified ffmpeg.exe was found. {}",
                    installation_hint()
                )
            })
    }

    fn check(requested: &Path, pins: &[Asset]) -> Option<Self> {
        if !allowed(requested) {
            return None;
        }
        // Check from the root down. A junction or symlink in the nominal
        // package tree must not redirect us to code selected elsewhere.
        const REPARSE_POINT: u32 = 0x400;
        for component in requested.ancestors().collect::<Vec<_>>().into_iter().rev() {
            if component.symlink_metadata().ok()?.file_attributes() & REPARSE_POINT != 0 {
                return None;
            }
        }
        let path = requested.canonicalize().ok()?;
        if !allowed(&path) {
            return None;
        }
        let mut file = OpenOptions::new()
            .read(true)
            .share_mode(1)
            .custom_flags(0x0020_0000) // FILE_FLAG_OPEN_REPARSE_POINT
            .open(&path)
            .ok()?;
        let meta = file.metadata().ok()?;
        if !meta.is_file()
            || meta.file_attributes() & REPARSE_POINT != 0
            || !pins.iter().any(|pin| pin.1 == meta.len())
        {
            return None;
        }
        let hash = sha256(&mut file)?;
        if !trusted(pins, meta.len(), hash) {
            return None;
        }
        Some(Self {
            path,
            hash,
            _guard: file,
        })
    }

    #[cfg(test)]
    pub(super) fn probe() -> Self {
        // The optional adjacent test tool is never part of the installer.
        candidates()
            .find_map(|(path, location)| {
                Self::check(&path.with_file_name("ffprobe.exe"), location.probes())
            })
            .expect("The video test requires a pinned Snimzo or Gyan FFmpeg 9.1 Full ffprobe.exe")
    }

    pub(super) fn base(&self) -> Command {
        let mut cmd = Command::new(&self.path);
        cmd.creation_flags(CREATE_NO_WINDOW)
            .current_dir(self.path.parent().unwrap())
            .env_remove("FFREPORT")
            .env_remove("AV_LOG_FORCE_COLOR")
            .env_remove("PATH");
        cmd
    }

    pub(super) fn command(&self) -> Command {
        let mut cmd = self.base();
        cmd.args([
            "-hide_banner",
            "-nostats",
            "-nostdin",
            "-loglevel",
            "error",
            "-xerror",
        ]);
        cmd
    }
}

#[link(name = "bcrypt")]
unsafe extern "system" {
    fn BCryptOpenAlgorithmProvider(
        out: *mut isize,
        alg: *const u16,
        provider: *const u16,
        flags: u32,
    ) -> i32;
    fn BCryptCloseAlgorithmProvider(alg: isize, flags: u32) -> i32;
    fn BCryptCreateHash(
        alg: isize,
        out: *mut isize,
        obj: *mut u8,
        size: u32,
        key: *const u8,
        key_size: u32,
        flags: u32,
    ) -> i32;
    fn BCryptHashData(hash: isize, data: *const u8, len: u32, flags: u32) -> i32;
    fn BCryptFinishHash(hash: isize, data: *mut u8, len: u32, flags: u32) -> i32;
    fn BCryptDestroyHash(hash: isize) -> i32;
}

struct Algorithm(isize);
impl Drop for Algorithm {
    fn drop(&mut self) {
        unsafe { BCryptCloseAlgorithmProvider(self.0, 0) };
    }
}

struct Hash(isize);
impl Drop for Hash {
    fn drop(&mut self) {
        unsafe { BCryptDestroyHash(self.0) };
    }
}

fn sha256(input: &mut impl Read) -> Option<[u8; 32]> {
    let name: Vec<_> = "SHA256\0".encode_utf16().collect();
    let mut provider = 0;
    if unsafe { BCryptOpenAlgorithmProvider(&mut provider, name.as_ptr(), ptr::null(), 0) } < 0 {
        return None;
    }
    let provider = Algorithm(provider);
    let mut hash = 0;
    // The Windows provider owns the hash object buffer until DestroyHash.
    if unsafe { BCryptCreateHash(provider.0, &mut hash, ptr::null_mut(), 0, ptr::null(), 0, 0) } < 0
    {
        return None;
    }
    let hash = Hash(hash);
    let mut block = vec![0; 256 * 1024];
    loop {
        let len = input.read(&mut block).ok()?;
        if len == 0 {
            break;
        }
        if unsafe { BCryptHashData(hash.0, block.as_ptr(), len as u32, 0) } < 0 {
            return None;
        }
    }
    let mut digest = [0; 32];
    (unsafe { BCryptFinishHash(hash.0, digest.as_mut_ptr(), 32, 0) } >= 0).then_some(digest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_encoder_precedes_the_only_winget_fallback() {
        let app = PathBuf::from(r"C:\Programs\Snimzo\snimzo.exe");
        let local = PathBuf::from(r"C:\Users\Example\AppData\Local");
        let bundled = app.with_file_name("ffmpeg.exe");
        let mut paths = locations(Some(app), || Some(local.clone()));
        assert_eq!(paths.next(), Some((bundled, Location::Adjacent)));
        assert_eq!(paths.next(), Some((local.join(WINGET), Location::WinGet)));
        assert_eq!(paths.next(), None);
        assert_eq!(locations(None, || None).next(), None);
    }

    #[test]
    fn adjacent_and_winget_use_distinct_encoder_allowlists() {
        let (_, full_size, full_hash) = GYAN_ASSETS[0];
        let (_, size, hash) = ASSETS[0];
        let local = Location::Adjacent.encoders();
        let installed = Location::WinGet.encoders();
        assert_eq!(installed, &[GYAN_ASSETS[0]]);
        assert!(trusted(local, full_size, full_hash));
        assert!(trusted(installed, full_size, full_hash));
        assert_eq!(trusted(local, size, hash), PINNED);
        assert!(!trusted(installed, size, hash));
        assert!(!trusted(local, full_size - 1, full_hash));
        let mut changed = full_hash;
        changed[31] ^= 1;
        assert!(!trusted(local, full_size, changed));
        assert!(!trusted(&ASSETS, size, [0; 32]));
    }

    #[test]
    fn a_size_and_a_digest_from_different_builds_are_not_a_match() {
        let pins = [("ffmpeg.exe", 100, [1; 32]), ("ffmpeg.exe", 200, [2; 32])];
        assert!(trusted(&pins, 100, [1; 32]));
        assert!(trusted(&pins, 200, [2; 32]));
        assert!(!trusted(&pins, 100, [2; 32]));
        assert!(!trusted(&pins, 200, [1; 32]));
    }

    #[test]
    fn test_probe_has_independent_pins_and_cannot_replace_the_encoder() {
        let (_, size, hash) = ffmpeg_assets::FFPROBE;
        let local = Location::Adjacent.probes();
        let installed = Location::WinGet.probes();
        assert_eq!(installed.len(), 1);
        let (_, full_size, full_hash) = installed[0];
        assert_eq!(full_size, 230_862_848);
        assert!(trusted(local, full_size, full_hash));
        assert_eq!(trusted(local, size, hash), hash != [0; 32]);
        assert!(!trusted(installed, size, hash));
        assert!(!trusted(Location::Adjacent.encoders(), size, hash));
        assert!(!trusted(local, GYAN_ASSETS[0].1, GYAN_ASSETS[0].2));
    }

    #[test]
    fn rejects_relative_paths_and_shared_folders() {
        assert!(!allowed(Path::new("ffmpeg.exe")));
        assert!(!allowed(Path::new(r"C:\Apps\..\ffmpeg.exe")));
        assert!(!allowed(Path::new(r"\\server\share\ffmpeg.exe")));
        assert!(!allowed(Path::new(r"D:\tmp\0_sbx_folder\bin\ffmpeg.exe")));
        assert!(allowed(Path::new(r"C:\Program Files\Snimzo\ffmpeg.exe")));
    }
    #[test]
    fn windows_hash_provider_matches_the_empty_digest() {
        assert_eq!(
            sha256(&mut &b""[..]),
            Some([
                0xe3, 0xb0, 0xc4, 0x42, 0x98, 0xfc, 0x1c, 0x14, 0x9a, 0xfb, 0xf4, 0xc8, 0x99, 0x6f,
                0xb9, 0x24, 0x27, 0xae, 0x41, 0xe4, 0x64, 0x9b, 0x93, 0x4c, 0xa4, 0x95, 0x99, 0x1b,
                0x78, 0x52, 0xb8, 0x55
            ])
        );
    }
}
