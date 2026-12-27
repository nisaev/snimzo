//! Windows setup for distribution without third-party executables.
//! Both setup modes invoke the same per-user transaction as the portable app.
//! No network requests are made on startup or in screenshot-only mode.
#![cfg_attr(not(test), windows_subsystem = "windows")]

#[allow(dead_code)]
mod pack;

use std::fs::File;
use std::io::{self, Seek, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const VERSION: &str = env!("SNIMZO_VERSION");
const APP: &[u8] = include_bytes!(env!("SNIMZO_EXE"));
const APP_SHA256: &str = env!("SNIMZO_SHA256");

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetUserDefaultUILanguage() -> u16;
    fn OpenMutexW(access: u32, inherit: i32, name: *const u16) -> isize;
    fn CloseHandle(handle: isize) -> i32;
}

fn russian() -> bool {
    unsafe { GetUserDefaultUILanguage() & 0x03ff == 0x19 }
}

macro_rules! tr {
    ($ru:expr, $en:expr $(,)?) => {
        if crate::russian() {
            $ru
        } else {
            $en
        }
    };
}

#[path = "installer/archive.rs"]
mod archive;
#[path = "installer/download.rs"]
mod download;
#[path = "installer/staging.rs"]
mod staging;
#[path = "installer/ui.rs"]
mod ui;

use staging::Work;
use ui::Choice;

fn verification_error() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        tr!(
            "Размер или SHA-256 не совпадает. Установка остановлена.",
            "A file size or SHA-256 check failed. Setup stopped."
        ),
    )
}

fn hex(hash: [u8; 32]) -> String {
    use std::fmt::Write as _;
    let mut result = String::with_capacity(64);
    for b in hash {
        let _ = write!(result, "{b:02x}");
    }
    result
}

fn fail_if_running() -> io::Result<()> {
    for name in [
        r"Local\Snimzo.Tray.Lock",
        r"Local\Snimok.9c1189c2-5985-45a1-8616-fdf9e23cf1ba",
    ] {
        let name: Vec<u16> = name.encode_utf16().chain([0]).collect();
        let handle = unsafe { OpenMutexW(0x0010_0000, 0, name.as_ptr()) };
        if handle != 0 {
            unsafe {
                CloseHandle(handle);
            }
            return Err(io::Error::other(tr!(
                "Завершите запись, сохраните правки и выберите «Выход» в меню значка в трее. Затем повторите установку.",
                "Finish any recording, save your edits and choose Exit from the tray icon menu. Then run setup again."
            )));
        }
    }
    Ok(())
}

struct Payload {
    path: PathBuf,
    lock: File,
    digest: [u8; 32],
}

fn application(work: &Work) -> io::Result<Payload> {
    let path = work.app();
    let mut file = staging::create(&path)?;
    file.write_all(APP)?;
    file.sync_all()?;
    drop(file);
    let mut lock = pack::locked(&path)?;
    let digest = pack::sha256(&mut lock)?;
    if !hex(digest).eq_ignore_ascii_case(APP_SHA256) || lock.metadata()?.len() != APP.len() as u64 {
        return Err(verification_error());
    }
    Ok(Payload { path, lock, digest })
}

type Update<'a> = dyn FnMut(u32, &str) -> io::Result<()> + 'a;

fn fetch(work: &Work, update: &mut Update<'_>) -> io::Result<()> {
    let mut output = staging::create(&work.archive())?;
    let message = tr!(
        "Загружаем Gyan FFmpeg 9.1 Full с GitHub…",
        "Downloading Gyan FFmpeg 9.1 Full from GitHub…"
    );
    update(1, message)?;
    download::fetch(&mut output, &mut |size| {
        let percent = 1 + (35 * size / download::ARCHIVE_SIZE) as u32;
        let received = size as f32 / 1_000_000.;
        let total = download::ARCHIVE_SIZE as f32 / 1_000_000.;
        let unit = tr!("МБ", "MB");
        update(
            percent,
            &format!("{message}\n{received:.1} / {total:.1} {unit}"),
        )
    })?;
    output.sync_all()
}

fn full(work: &Work, app: &Payload, update: &mut Update<'_>) -> io::Result<Payload> {
    update(
        37,
        tr!("Проверяем архив FFmpeg…", "Verifying the FFmpeg archive…"),
    )?;
    archive::unpack(work, |index| {
        update(
            38 + index as u32 * 4,
            tr!(
                "Извлекаем и проверяем FFmpeg и его лицензию…",
                "Extracting and verifying FFmpeg and its license…"
            ),
        )
    })?;
    let mut files = pack::originals(&app.path, &work.root)?;
    let path = work.offline();
    let mut output = staging::create(&path)?;
    pack::pack(&mut files, &mut output, |done, total| {
        update(
            50 + (44 * done / total) as u32,
            tr!(
                "Готовим автономный установщик…",
                "Preparing the offline installer…"
            ),
        )
    })?;
    drop(output);
    update(
        95,
        tr!(
            "Сверяем все файлы установщика…",
            "Checking all installer files…"
        ),
    )?;
    let mut lock = pack::locked(&path)?;
    pack::verify(&mut files, &mut lock)?;
    lock.rewind()?;
    let digest = pack::sha256(&mut lock)?;
    Ok(Payload { path, lock, digest })
}

fn install(payload: &Payload, directory: &Path) -> io::Result<()> {
    // All files in the exact launch directory were created here. Keep the
    // verified executable open without write or delete sharing through launch.
    if payload.path.parent() != Some(directory) {
        return Err(verification_error());
    }
    let output = Command::new(&payload.path)
        .arg("--install-confirmed")
        .current_dir(directory)
        .creation_flags(0x0800_0000)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()?;
    if output.status.success() {
        return Ok(());
    }
    let error = String::from_utf8_lossy(&output.stderr);
    Err(io::Error::other(if error.trim().is_empty() {
        tr!(
            "Не удалось завершить установку Snimzo.",
            "Snimzo setup could not finish."
        )
        .to_owned()
    } else {
        error.trim().to_owned()
    }))
}

fn start() -> io::Result<()> {
    pack::checked(&std::env::current_exe()?)?;
    let (install_here, video, keep) = match ui::choose()? {
        Choice::Cancel => return Ok(()),
        Choice::Screenshots => (true, false, false),
        Choice::Full { keep } => (true, true, keep),
        Choice::Offline => (false, true, true),
    };
    if install_here {
        fail_if_running()?;
    }
    let work = Work::new()?;
    let mut progress = ui::Progress::open()?;
    progress.update(0, tr!("Проверяем Snimzo…", "Checking Snimzo…"))?;
    let app = application(&work)?;
    let mut payload = if video {
        let mut update = |percent, text: &str| progress.update(percent, text);
        fetch(&work, &mut update)?;
        full(&work, &app, &mut update)?
    } else {
        app
    };
    progress.update(97, tr!("Подготовка завершена.", "Preparation complete."))?;
    let mut note = String::new();
    if keep {
        let copy = staging::save_copy(&mut payload.lock, payload.digest)?;
        note.push_str(tr!(
            "Автономный установщик сохранён в\n",
            "Offline installer saved to\n"
        ));
        note.push_str(&copy.display().to_string());
    }
    progress.update(100, tr!("Готово.", "Ready."))?;
    drop(progress);
    if install_here {
        if let Err(e) = install(&payload, &work.root) {
            if note.is_empty() {
                return Err(e);
            }
            return Err(io::Error::other(format!("{e}\n\n{note}")));
        }
        let done=tr!(
            "Snimzo установлен и работает в трее. Print Screen выделяет область, Ctrl+Print Screen снимает весь экран.",
            "Snimzo is running in the system tray. Press Print Screen for a region or Ctrl+Print Screen for the entire desktop."
        );
        note = if note.is_empty() {
            done.to_owned()
        } else {
            format!("{done}\n\n{note}")
        };
    }
    drop(payload);
    ui::message(&note, false);
    Ok(())
}

fn main() {
    if let Err(error) = start() {
        if error.kind() != io::ErrorKind::Interrupted {
            ui::message(&error.to_string(), true);
            std::process::exit(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn embedded_portable_executable_matches_the_release() -> io::Result<()> {
        let work = Work::at(std::env::current_exe()?.parent().unwrap())?;
        let payload = application(&work)?;
        assert_eq!(payload.lock.metadata()?.len(), APP.len() as u64);
        assert!(hex(payload.digest).eq_ignore_ascii_case(APP_SHA256));
        assert!(!work.archive().exists() && !work.offline().exists());
        Ok(())
    }

    /// Explicit opt-in. The test only reads the official archive as data and
    /// verifies the resulting package. No installer or encoder is launched.
    #[test]
    #[ignore = "Uses the public Gyan release download and Windows tar.exe"]
    fn verify_online_installer_payload() -> io::Result<()> {
        let work = Work::at(std::env::current_exe()?.parent().unwrap())?;
        let app = application(&work)?;
        let mut previous = 0;
        let mut update = |percent, text: &str| {
            assert!(percent >= previous && percent <= 100);
            if percent / 10 > previous / 10 {
                println!("{percent}% {text}");
            }
            previous = percent;
            Ok(())
        };
        fetch(&work, &mut update)?;
        let payload = full(&work, &app, &mut update)?;
        assert!(payload.lock.metadata()?.len() > APP.len() as u64);
        println!("Offline installer SHA-256 {}", hex(payload.digest));
        if let Some(expected) = std::env::var_os("SNIMZO_TEST_REFERENCE") {
            let mut reference = pack::locked(Path::new(&expected))?;
            assert_eq!(payload.digest, pack::sha256(&mut reference)?);
        }
        Ok(())
    }
}
