//! Windows ships bsdtar. It only returns three named members via stdout.
//! Never ask it to restore archive paths, links, metadata or permissions.
use super::{
    download::ARCHIVE_SIZE,
    pack,
    staging::{self, Work},
    verification_error,
};
use std::ffi::OsString;
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::windows::{ffi::OsStringExt, process::CommandExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

// GyanD/codexffmpeg release 9.1, asset 770807297 (static 64-bit full).
const ARCHIVE_HASH: [u8; 32] = [
    0x1a, 0x86, 0xf2, 0xc8, 0xb5, 0x1b, 0x49, 0x90, 0xae, 0x9a, 0x0b, 0x0f, 0x8b, 0xd4, 0xf3, 0x45,
    0xf5, 0xc7, 0x93, 0x89, 0xd2, 0x93, 0xac, 0x3f, 0xda, 0x12, 0x8a, 0x58, 0xec, 0x50, 0x7b, 0x16,
];
const MEMBERS: [&str; 3] = [
    "ffmpeg-9.1-full_build/bin/ffmpeg.exe",
    "ffmpeg-9.1-full_build/LICENSE",
    "ffmpeg-9.1-full_build/README.txt",
];

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetSystemDirectoryW(path: *mut u16, size: u32) -> u32;
}

pub fn system() -> io::Result<PathBuf> {
    let mut buffer = vec![0u16; 32768];
    let length = unsafe { GetSystemDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) } as usize;
    if length == 0 || length >= buffer.len() {
        return Err(io::Error::last_os_error());
    }
    pack::checked(&PathBuf::from(OsString::from_wide(&buffer[..length])))
}

fn unsupported() -> io::Error {
    io::Error::other(tr!(
        "Windows не смогла распаковать архив 7z с помощью системного tar.exe. Используйте автономный установщик или установите только снимки.",
        "Windows could not read this 7z archive with the system tar.exe. Use an offline installer or install screenshots only."
    ))
}

fn read_member(
    archive: &Path,
    index: usize,
    out: &mut File,
    progress: &mut dyn FnMut() -> io::Result<()>,
) -> io::Result<()> {
    let system = system()?;
    let tar = pack::checked(&system.join("tar.exe")).map_err(|_| unsupported())?;
    let mut child = Command::new(tar)
        .current_dir(system)
        .env_remove("TAR_OPTIONS")
        .env_remove("PATH")
        .arg("-xOf")
        .arg(archive)
        .arg(MEMBERS[index])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
        .spawn()
        .map_err(|_| unsupported())?;
    let result = (|| {
        let mut data = child.stdout.take().ok_or_else(unsupported)?;
        let mut buffer = vec![0; 128 * 1024];
        let mut left = pack::ASSETS[index].1;
        let mut since_update = 0;
        loop {
            let count = data.read(&mut buffer)?;
            if count == 0 {
                break;
            }
            left = left
                .checked_sub(count as u64)
                .ok_or_else(verification_error)?;
            out.write_all(&buffer[..count])?;
            since_update += count;
            if since_update >= 2 * 1024 * 1024 {
                progress()?;
                since_update = 0;
            }
        }
        if left != 0 {
            return Err(unsupported());
        }
        out.sync_all()
    })();
    if result.is_err() {
        let _ = child.kill();
    }
    let status = child.wait()?;
    result?;
    if !status.success() {
        return Err(unsupported());
    }
    Ok(())
}

pub fn unpack(work: &Work, mut progress: impl FnMut(usize) -> io::Result<()>) -> io::Result<()> {
    let archive = work.archive();
    let mut lock = pack::locked(&archive)?;
    if lock.metadata()?.len() != ARCHIVE_SIZE || pack::sha256(&mut lock)? != ARCHIVE_HASH {
        return Err(verification_error());
    }
    for i in 0..3 {
        progress(i)?;
        let path = work.asset(i);
        read_member(&archive, i, &mut staging::create(&path)?, &mut || {
            progress(i)
        })?;
        let mut file = pack::locked(&path)?;
        if file.metadata()?.len() != pack::ASSETS[i].1
            || pack::sha256(&mut file)? != pack::ASSETS[i].2
        {
            return Err(verification_error());
        }
    }
    drop(lock);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unrelated_archives_are_rejected_before_starting_any_process() -> io::Result<()> {
        let work = Work::at(std::env::current_exe()?.parent().unwrap())?;
        std::fs::write(work.archive(), b"unrelated data")?;
        assert!(unpack(&work, |_| panic!("unexpected extraction")).is_err());
        assert!(!work.asset(0).exists());
        Ok(())
    }
}
