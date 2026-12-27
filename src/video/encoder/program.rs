//! Prefer the bundled FFmpeg, then the pinned WinGet package. Never
//! launch an executable found by searching the current directory or PATH.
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

// Both supported locations must match the verified Windows package.
// A file next to the executable is subject to the same checks as WinGet.
const GYAN_91_FULL_BYTES: u64 = 231_078_400;
const GYAN_91_FULL: [u8; 32] = [
    0x3a, 0xb4, 0xa9, 0xc4, 0x04, 0x50, 0x4e, 0xbf, 0xf6, 0x66, 0x2d, 0x6a, 0x48, 0x66, 0x1d, 0xb9,
    0x52, 0xf8, 0x8e, 0xe7, 0xfb, 0x7d, 0x59, 0x49, 0xa7, 0x11, 0xca, 0xd7, 0xa7, 0x63, 0xb2, 0xcf,
];

fn allowed(path: &Path) -> bool {
    path.is_absolute()
        && matches!(path.components().next(),Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
        && !path
            .components()
            .any(|c| c.as_os_str().eq_ignore_ascii_case("0_SBX_FOLDER"))
}

pub(super) struct Program {
    pub(super) path: PathBuf,
    // Prevent deletion or modification between verification and CreateProcess.
    _guard: File,
}

pub(crate) fn verified_ffmpeg(path: &Path) -> bool {
    Program::check(path, GYAN_91_FULL_BYTES, GYAN_91_FULL).is_some()
}

pub(super) fn installation_hint() -> &'static str {
    tr!(
        "Переустановите Snimzo из полного комплекта. Для переносимой версии поместите рядом со snimzo.exe проверенный ffmpeg.exe из Gyan FFmpeg 9.1 Full для Windows.",
        "Reinstall Snimzo using the full installer. For the portable version, place the verified ffmpeg.exe from Gyan FFmpeg 9.1 Full for Windows next to snimzo.exe."
    )
}

fn candidates() -> impl Iterator<Item = PathBuf> {
    locations(std::env::current_exe().ok(), || {
        crate::windows::setup::local_app_data().ok()
    })
}

fn locations(
    app: Option<PathBuf>,
    local_app_data: impl FnOnce() -> Option<PathBuf>,
) -> impl Iterator<Item = PathBuf> {
    let adjacent = app.map(|exe| exe.with_file_name("ffmpeg.exe"));
    let installed = std::iter::once_with(|| local_app_data().map(|local| local.join(WINGET)));
    adjacent.into_iter().chain(installed.flatten())
}

impl Program {
    pub(super) fn find() -> Result<Self, String> {
        candidates()
            .find_map(|path| Self::check(&path, GYAN_91_FULL_BYTES, GYAN_91_FULL))
            .ok_or_else(|| {
                trf!(
                    "Не найден проверенный ffmpeg.exe. {}",
                    "No verified ffmpeg.exe was found. {}",
                    installation_hint()
                )
            })
    }

    fn check(requested: &Path, length: u64, digest: [u8; 32]) -> Option<Self> {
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
            .open(&path)
            .ok()?;
        let meta = file.metadata().ok()?;
        if !meta.is_file() || meta.len() != length {
            return None;
        }
        if sha256(&mut file)? != digest {
            return None;
        }
        Some(Self { path, _guard: file })
    }

    #[cfg(test)]
    pub(super) fn probe() -> Self {
        let digest = [
            0xff, 0x18, 0x1a, 0x5b, 0x52, 0x66, 0x4a, 0xae, 0x7a, 0x9f, 0x67, 0x3c, 0x3a, 0x71,
            0x84, 0x40, 0x70, 0x6b, 0x33, 0x51, 0x1e, 0x8a, 0x3e, 0x38, 0x06, 0x4f, 0xf4, 0xf2,
            0x1f, 0x1a, 0x7b, 0xed,
        ];
        // The installer only bundles ffmpeg.exe. For integration tests an
        // independently verified ffprobe from the same WinGet build is fine.
        candidates()
            .find_map(|path| Self::check(&path.with_file_name("ffprobe.exe"), 230_862_848, digest))
            .expect("ffprobe.exe from Gyan FFmpeg 9.1 Full is required for the video test")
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
        assert_eq!(paths.next(), Some(bundled));
        assert_eq!(paths.next(), Some(local.join(WINGET)));
        assert_eq!(paths.next(), None);
        assert_eq!(locations(None, || None).next(), None);
    }

    #[test]
    fn rejects_relative_paths_and_shared_folders() {
        assert!(!allowed(Path::new("ffmpeg.exe")));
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
