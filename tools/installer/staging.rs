//! Per-invocation working directory and optional offline installer export.
//! Neither temp paths from the environment nor archive paths are trusted.
use super::{pack, VERSION};
use std::ffi::{c_void, OsString};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Seek};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf, Prefix};
use std::ptr::null_mut;

#[repr(C)]
struct Guid(u32, u16, u16, [u8; 8]);
const LOCAL_DATA: Guid = Guid(
    0xf1b32785,
    0x6fba,
    0x4fcf,
    [0x9d, 0x55, 0x7b, 0x8e, 0x7f, 0x15, 0x70, 0x91],
);
const DOWNLOADS: Guid = Guid(
    0x374de290,
    0x123f,
    0x4565,
    [0x91, 0x64, 0x39, 0xc4, 0x92, 0x5e, 0x46, 0x7b],
);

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
    fn CoCreateGuid(guid: *mut Guid) -> i32;
}
#[link(name = "kernel32")]
unsafe extern "system" {
    fn lstrlenW(value: *const u16) -> i32;
    fn MoveFileW(existing: *const u16, new: *const u16) -> i32;
}

fn invalid_path() -> io::Error {
    io::Error::other(tr!(
        "Нужна обычная папка на локальном диске Windows.",
        "A regular folder on a local Windows drive is required."
    ))
}

fn user_folder(id: &Guid) -> io::Result<PathBuf> {
    let mut raw = null_mut();
    let result = unsafe { SHGetKnownFolderPath(id, 0, 0, &mut raw) };
    if raw.is_null() {
        return Err(invalid_path());
    }
    let path = unsafe {
        let path = if result >= 0 {
            let text = std::slice::from_raw_parts(raw, lstrlenW(raw) as usize);
            Some(PathBuf::from(OsString::from_wide(text)))
        } else {
            None
        };
        CoTaskMemFree(raw.cast());
        path
    };
    path.ok_or_else(invalid_path)
}

fn unique() -> io::Result<String> {
    let mut id = Guid(0, 0, 0, [0; 8]);
    let status = unsafe { CoCreateGuid(&mut id) };
    if status < 0 {
        return Err(io::Error::other(format!("CoCreateGuid (0x{status:08X})")));
    }
    Ok(format!(
        "{:08x}{:04x}{:04x}{:016x}",
        id.0,
        id.1,
        id.2,
        u64::from_be_bytes(id.3)
    ))
}

fn directory(path: &Path) -> io::Result<File> {
    if !path.is_absolute()
        || !matches!(path.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
        || path.components().any(|c| matches!(c, Component::ParentDir))
    {
        return Err(invalid_path());
    }
    let path = pack::checked(path)?;
    let dir = OpenOptions::new()
        .read(true)
        .share_mode(3) // No FILE_SHARE_DELETE. Hold this directory in place.
        .custom_flags(0x0200_0000 | 0x0020_0000) // BACKUP_SEMANTICS | OPEN_REPARSE_POINT
        .open(path)?;
    let meta = dir.metadata()?;
    if !meta.is_dir() || meta.file_attributes() & 0x400 != 0 {
        return Err(invalid_path());
    }
    Ok(dir)
}

pub fn create(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .share_mode(0)
        .open(path)
}

pub struct Work {
    pub root: PathBuf,
    root_guard: Option<File>,
    bin_guard: Option<File>,
}

impl Work {
    pub fn new() -> io::Result<Self> {
        Self::at(&user_folder(&LOCAL_DATA)?)
    }

    pub fn at(parent: &Path) -> io::Result<Self> {
        let _parent = directory(parent)?;
        let root = parent.join(format!("Snimzo-setup-{}", unique()?));
        fs::create_dir(&root)?;
        let mut work = Self {
            root,
            root_guard: None,
            bin_guard: None,
        };
        work.root_guard = Some(directory(&work.root)?);
        let bin = work.root.join("bin");
        fs::create_dir(&bin)?;
        work.bin_guard = Some(directory(&bin)?);
        Ok(work)
    }

    pub fn app(&self) -> PathBuf {
        self.root.join("snimzo.exe")
    }
    pub fn archive(&self) -> PathBuf {
        self.root.join("ffmpeg.7z")
    }
    pub fn offline(&self) -> PathBuf {
        self.root.join("Snimzo-Setup.exe")
    }

    pub fn asset(&self, index: usize) -> PathBuf {
        if index == 0 {
            self.root.join("bin").join(pack::ASSETS[0].0)
        } else {
            self.root.join(pack::ASSETS[index].0)
        }
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        if self.bin_guard.is_some() {
            let _ = fs::remove_file(self.asset(0));
            self.bin_guard.take();
            let _ = fs::remove_dir(self.root.join("bin"));
        }
        if self.root_guard.is_some() {
            for path in [
                self.app(),
                self.archive(),
                self.offline(),
                self.asset(1),
                self.asset(2),
            ] {
                let _ = fs::remove_file(path);
            }
            self.root_guard.take();
            let _ = fs::remove_dir(&self.root);
        }
    }
}

fn publish(from: &Path, to: &Path) -> io::Result<()> {
    let wide = |p: &Path| p.as_os_str().encode_wide().chain([0]).collect::<Vec<_>>();
    // Unlike fs::rename, MoveFileW fails if another file already has the name.
    if unsafe { MoveFileW(wide(from).as_ptr(), wide(to).as_ptr()) } == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

pub fn save_copy(source: &mut File, expected: [u8; 32]) -> io::Result<PathBuf> {
    save_in(source, expected, &user_folder(&DOWNLOADS)?)
}

fn save_in(source: &mut File, expected: [u8; 32], folder: &Path) -> io::Result<PathBuf> {
    let _dir = directory(folder)?;
    let partial = folder.join(format!("Snimzo-{}.partial", unique()?));
    let mut output = create(&partial)?;
    let result = (|| {
        source.rewind()?;
        io::copy(source, &mut output)?;
        output.sync_all()?;
        output.rewind()?;
        if pack::sha256(&mut output)? != expected {
            return Err(super::verification_error());
        }
        drop(output);
        for index in 1..=999 {
            let suffix = if index == 1 {
                String::new()
            } else {
                format!(" ({index})")
            };
            let name = format!("Snimzo-Setup-{VERSION}-offline-x64{suffix}.exe");
            let destination = folder.join(name);
            match publish(&partial, &destination) {
                Ok(()) => return Ok(destination),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
        Err(io::Error::from(io::ErrorKind::AlreadyExists))
    })();
    if result.is_err() {
        let _ = fs::remove_file(partial);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn offline_copy_is_verified_before_publication_and_never_replaces_files() -> io::Result<()> {
        let work = Work::at(std::env::current_exe()?.parent().unwrap())?;
        let original = work.app();
        fs::write(&original, b"sample")?;
        let mut input = pack::locked(&original)?;
        let expected = pack::sha256(&mut input)?;
        let first = save_in(&mut input, expected, &work.root)?;
        let second = save_in(&mut input, expected, &work.root)?;
        assert_ne!(first, second);
        assert_eq!(fs::read(&first)?, b"sample");
        assert_eq!(fs::read(&second)?, b"sample");
        assert!(save_in(&mut input, [0; 32], &work.root).is_err());
        fs::remove_file(first)?;
        fs::remove_file(second)?;
        let dir = work.root.clone();
        drop(input);
        drop(work);
        assert!(!dir.exists());
        Ok(())
    }
}
