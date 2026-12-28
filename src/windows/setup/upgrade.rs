//! Only the resident of a registered installation can request replacement.
//! Use the same locked reads, SHA-256 and per-user paths as offline setup.
use super::*;
use std::fs::{self, File};
use std::time::Duration;

const CACHE_ENV: &str = "SNIMZO_SETUP_CLEANUP_SHA256";

fn running_installed_copy(paths: &Paths) -> bool {
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    exe == paths.exe
        || matches!((exe.canonicalize(), paths.exe.canonicalize()),
        (Ok(current),Ok(expected)) if current == expected && files::allowed(&current))
}

pub(in crate::windows) fn installed() -> bool {
    let Ok(paths) = Paths::load() else {
        return false;
    };
    running_installed_copy(&paths) && Record::read(&paths, APP).is_ok_and(|record| record.is_some())
}

pub(super) fn owns_installation(paths: &Paths) -> SetupResult<bool> {
    let Some(record) = Record::read(paths, APP)? else {
        return Ok(false);
    };
    Ok(files::digest(&paths.exe)? == Some(record.info.program))
}

pub(super) fn restart_registered() -> SetupResult<()> {
    let paths = Paths::load()?;
    if let Some(record) = Record::read(&paths, APP)? {
        let _lock = files::verify_for_launch(&paths.exe, record.info.program)?;
        resident_command(&paths)
            .spawn()
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

pub(in crate::windows) fn message(text: &str, question: bool) -> bool {
    // OK / Cancel, with Cancel as the default. Only IDOK is consent.
    native::dialog(
        tr!("Обновление Snimzo", "Snimzo updates"),
        text,
        if question { 0x141 } else { 0x40 },
    )
}

fn cache_dir(create: bool) -> SetupResult<PathBuf> {
    let local = local_app_data()?;
    let folder = local.join("Snimzo");
    let cache = folder.join("Updates");
    let mut created = NewDirs::default();
    for dir in [&local, &folder, &cache] {
        if create && dir != &local {
            created.ensure(dir)?;
        }
        if !files::directory_exists(dir)? {
            return Err(tr!("Папка обновления недоступна.", "Update folder unavailable.").into());
        }
    }
    created.commit();
    Ok(cache)
}

fn hex(hash: Hash) -> String {
    hash.iter().map(|b| format!("{b:02x}")).collect()
}

fn path_in(cache: &Path, hash: Hash) -> PathBuf {
    cache.join(format!("Snimzo-Setup-{}.exe", hex(hash)))
}

fn invalid() -> String {
    tr!(
        "Установщик не прошёл проверку. Обновление отменено.",
        "The installer failed verification. The update was cancelled."
    )
    .into()
}

pub(in crate::windows) struct Package {
    path: PathBuf,
    hash: Hash,
    lock: Option<File>,
    handed_off: bool,
}

impl Package {
    pub(in crate::windows) fn stage(bytes: &[u8], size: u64, hash: Hash) -> SetupResult<Self> {
        Self::write_to(&cache_dir(true)?, bytes, size, hash)
    }

    fn write_to(dir: &Path, bytes: &[u8], size: u64, hash: Hash) -> SetupResult<Self> {
        if size == 0 || bytes.len() as u64 != size || bundle::digest(&mut &bytes[..])? != hash {
            return Err(invalid());
        }
        let path = path_in(dir, hash);
        match File::create_new(&path) {
            Ok(mut file) => {
                if let Err(e) = file.write_all(bytes).and_then(|_| file.sync_all()) {
                    drop(file);
                    let _ = fs::remove_file(&path);
                    return Err(e.to_string());
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e.to_string()),
        }
        let lock = files::verify_for_launch(&path, hash)?;
        Ok(Self {
            path,
            hash,
            lock: Some(lock),
            handed_off: false,
        })
    }

    /// The caller atomically stops dispatching new tray requests on success.
    /// Keep a deny-write/delete handle open across CreateProcess.
    pub(in crate::windows) fn launch(mut self) -> SetupResult<()> {
        let paths = Paths::load()?;
        if !running_installed_copy(&paths)
            || !owns_installation(&paths)?
            || self.path != path_in(&cache_dir(false)?, self.hash)
        {
            return Err(invalid());
        }
        let _guard = files::verify_for_launch(&self.path, self.hash)?;
        Command::new(&self.path)
            .arg("--install-update")
            .arg(std::process::id().to_string())
            .env(CACHE_ENV, hex(self.hash))
            .current_dir(&paths.app)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| e.to_string())?;
        self.handed_off = true;
        Ok(())
    }
}

impl Drop for Package {
    fn drop(&mut self) {
        if !self.handed_off {
            drop(self.lock.take());
            remove_verified(&self.path, self.hash);
        }
    }
}

fn remove_verified(path: &Path, hash: Hash) -> bool {
    match files::digest(path) {
        Ok(Some(actual)) if actual == hash => fs::remove_file(path).is_ok(),
        _ => true,
    }
}

fn parse_hash(value: &str) -> Option<Hash> {
    if value.len() != 64 || !value.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut result = [0; 32];
    for (i, b) in result.iter_mut().enumerate() {
        *b = u8::from_str_radix(&value[2 * i..2 * i + 2], 16).ok()?;
    }
    Some(result)
}

/// Setup waits for the new tray to respond before it exits. Clean up after
/// that handshake without blocking the new tray or taking a path from env.
pub(in crate::windows) fn clean_after_install() {
    let Some(hash) = std::env::var(CACHE_ENV).ok().and_then(|v| parse_hash(&v)) else {
        return;
    };
    let _ = std::thread::Builder::new()
        .name("snimzo-cleanup".into())
        .spawn(move || {
            let Ok(cache) = cache_dir(false) else { return };
            let path = path_in(&cache, hash);
            for _ in 0..6 {
                std::thread::sleep(Duration::from_secs(2));
                if remove_verified(&path, hash) {
                    break;
                }
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_a_complete_verified_package_can_be_staged_or_removed() {
        let path = std::env::temp_dir().join(format!("Snimzo-update-test-{}", std::process::id()));
        fs::create_dir(&path).unwrap();
        let data = b"synthetic bytes, never executed".as_slice();
        let hash = bundle::digest(&mut &data[..]).unwrap();
        assert_eq!(parse_hash(&hex(hash)), Some(hash));
        assert_eq!(parse_hash(&"é".repeat(32)), None);
        assert!(Package::write_to(&path, data, 1, hash).is_err());
        assert!(Package::write_to(&path, data, data.len() as u64, [0; 32]).is_err());
        let target = path_in(&path, hash);
        assert!(!target.exists());
        let package = Package::write_to(&path, data, data.len() as u64, hash).unwrap();
        assert!(fs::write(&target, b"change").is_err());
        assert_eq!(fs::read(&target).unwrap(), data);
        drop(package);
        assert!(!target.exists());
        fs::write(&target, b"unrelated").unwrap();
        assert!(Package::write_to(&path, data, data.len() as u64, hash).is_err());
        remove_verified(&target, hash);
        assert_eq!(fs::read(&target).unwrap(), b"unrelated");
        fs::remove_file(target).unwrap();
        fs::remove_dir(path).unwrap();
    }
}
