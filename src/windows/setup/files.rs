//! Same-volume file replacements. Hold on to the old files until the keys,
//! shortcut and executable are in place. No directory tree is ever removed.

use super::{assets, bundle, native, SetupResult};
use std::fs::{self, File};
use std::io::{self, Read, Seek};
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

pub(super) type Hash = [u8; 32];
const REPARSE: u32 = 0x400;
const MAX_FILE: u64 = 256 * 1024 * 1024;

pub(super) fn allowed(path: &Path) -> bool {
    path.is_absolute()
        && !path.components().any(|c| {
            c == std::path::Component::ParentDir
                || c.as_os_str().eq_ignore_ascii_case("0_SBX_FOLDER")
        })
}

fn error(path: &Path, err: io::Error) -> String {
    trf!(
        "Ошибка доступа к «{}» ({err}).",
        "Could not access “{}” ({err}).",
        path.display()
    )
}

fn attributes(path: &Path) -> SetupResult<Option<fs::Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_attributes() & REPARSE != 0 => Err(trf!(
            "Обнаружена ссылка вместо «{}».",
            "A link was found at “{}”.",
            path.display()
        )),
        Ok(meta) => Ok(Some(meta)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(error(path, e)),
    }
}

pub(super) fn directory_exists(path: &Path) -> SetupResult<bool> {
    if !allowed(path) {
        return Err(tr!("Недопустимый путь установки.", "Invalid installation path.").into());
    }
    let Some(meta) = attributes(path)? else {
        return Ok(false);
    };
    if !meta.is_dir() || !allowed(&path.canonicalize().map_err(|e| error(path, e))?) {
        return Err(trf!(
            "Недопустимая папка «{}».",
            "Invalid folder “{}”.",
            path.display()
        ));
    }
    Ok(true)
}

pub(super) fn allowed_neighbor(
    name: &std::ffi::OsStr,
    verify_asset: impl FnOnce() -> bool,
) -> bool {
    name.eq_ignore_ascii_case("snimzo.exe") || (assets::index(name).is_some() && verify_asset())
}

/// Never put an executable next to unknown DLLs or existing user files.
/// A separately supplied encoder remains owned by the user. Verify the
/// exact adjacent file, not just the presence of a valid WinGet install.
pub(super) fn check_contents(directory: &Path) -> SetupResult<assets::Assets> {
    let mut present = [None; 3];
    let mut saw_program = false;
    if directory_exists(directory)? {
        let files = fs::read_dir(directory).map_err(|e| error(directory, e))?;
        for item in files {
            let item = item.map_err(|e| error(directory, e))?;
            let name = item.file_name();
            let index = assets::index(&name);
            // Observe the exact verified digest, including at the final
            // pre-launch check. The name alone never establishes ownership.
            let hash = match index {
                Some(0) => crate::video::verified_ffmpeg(&item.path()),
                Some(_) => digest(&item.path())?,
                None => None,
            };
            if !allowed_neighbor(&name, || hash.is_some())
                || index.map_or(saw_program, |i| present[i].is_some())
            {
                return Err(trf!(
                    "Не удалось подтвердить принадлежность файла «{}». \
                     Установка отменена. Существующие файлы сохранены.",
                    "Could not verify “{}”. Setup stopped and left existing files unchanged.",
                    item.path().display()
                ));
            }
            if let Some(i) = index {
                present[i] = hash;
            } else {
                saw_program = true;
            }
        }
    }
    assets::Assets::from_hashes(present)
}

/// Only remove directories we just created, and only if still empty.
#[derive(Default)]
pub(super) struct NewDirs(Vec<PathBuf>);

impl NewDirs {
    pub fn ensure(&mut self, path: &Path) -> SetupResult<()> {
        if !directory_exists(path)? {
            fs::create_dir(path).map_err(|e| error(path, e))?;
            self.0.push(path.to_owned());
        }
        Ok(())
    }

    pub fn commit(mut self) {
        self.0.clear();
    }
}

impl Drop for NewDirs {
    fn drop(&mut self) {
        for path in self.0.iter().rev() {
            let _ = fs::remove_dir(path);
        }
    }
}

fn read_locked(path: &Path) -> SetupResult<File> {
    let file = bundle::locked(path).map_err(|e| error(path, e))?;
    let meta = file.metadata().map_err(|e| error(path, e))?;
    if meta.len() > MAX_FILE {
        return Err(trf!(
            "Неподходящий файл «{}».",
            "Unexpected file size for “{}”.",
            path.display()
        ));
    }
    Ok(file)
}

pub(super) fn digest(path: &Path) -> SetupResult<Option<Hash>> {
    if attributes(path)?.is_none() {
        return Ok(None);
    }
    bundle::digest(&mut read_locked(path)?).map(Some)
}

pub(super) fn verify_for_launch(path: &Path, expected: Hash) -> SetupResult<File> {
    let mut guard = read_locked(path)?;
    if bundle::digest(&mut guard)? != expected {
        return Err(tr!(
            "Установленный файл изменён. Запуск отменён.",
            "The installed executable changed. Launch cancelled."
        )
        .into());
    }
    Ok(guard)
}

pub(super) fn check_owner(
    target: &Path,
    actual: Option<Hash>,
    expected: Option<Hash>,
) -> SetupResult<()> {
    if actual.is_some() && actual != expected {
        return Err(trf!(
            "«{}» не принадлежит этой установке или был изменён. \
                             Файл оставлен без изменений.",
            "“{}” belongs to another installation or has been modified. It was left unchanged.",
            target.display()
        ));
    }
    Ok(())
}

pub(super) struct Replacement {
    target: PathBuf,
    stage: PathBuf,
    incoming: PathBuf,
    backup: PathBuf,
    original: Option<Hash>,
    wrote_incoming: bool,
    unpacked: [bool; 3],
    moved: bool,
    forwarded: Option<PathBuf>,
    published: Option<Hash>,
    committed: bool,
}

impl Replacement {
    pub fn new(target: &Path, stage_parent: &Path, original: Option<Hash>) -> SetupResult<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        if !directory_exists(stage_parent)? {
            return Err(trf!(
                "Не найдена папка «{}».",
                "Could not find folder “{}”.",
                stage_parent.display()
            ));
        }
        for _ in 0..64 {
            let index = NEXT.fetch_add(1, Ordering::Relaxed);
            let stage =
                stage_parent.join(format!("Snimzo-setup-{:x}-{index:x}", std::process::id()));
            match fs::create_dir(&stage) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(error(&stage, e)),
            }
            return Ok(Self {
                target: target.to_owned(),
                incoming: stage.join(
                    target
                        .file_name()
                        .ok_or(tr!("Не указано имя файла.", "A file name is required."))?,
                ),
                backup: stage.join("previous.tmp"),
                original,
                wrote_incoming: false,
                unpacked: [false; 3],
                moved: false,
                forwarded: None,
                published: None,
                committed: false,
                stage,
            });
        }
        Err(tr!(
            "Не удалось создать временную папку установки.",
            "Could not create a temporary setup folder."
        )
        .into())
    }

    pub fn copy_program(&mut self, source: &Path, bundled: bool) -> SetupResult<(Hash, u32)> {
        // The extracted program is the small PE image, never the setup
        // overlay. Derive its expected hash from the locked source, never
        // from the extracted copy being checked.
        let mut input = bundle::locked(source).map_err(|e| error(source, e))?;
        let size = bundle::image_size(&mut input).map_err(|e| error(source, e))?;
        input.rewind().map_err(|e| error(source, e))?;
        let hash = bundle::digest(&mut input.by_ref().take(size))?;
        let unpacked = bundle::unpack(source, &self.stage)?;
        self.wrote_incoming = unpacked;
        self.unpacked = [unpacked; 3];
        if unpacked != bundled {
            return Err(tr!(
                "Состав установщика изменился.",
                "The installer contents changed."
            )
            .into());
        }
        if self.original != Some(hash) {
            if !bundled {
                input.rewind().map_err(|e| error(source, e))?;
                let mut file =
                    File::create_new(&self.incoming).map_err(|e| error(&self.incoming, e))?;
                self.wrote_incoming = true;
                io::copy(&mut input, &mut file)
                    .and_then(|_| file.sync_all())
                    .map_err(|e| error(&self.incoming, e))?;
            }
            drop(input);
            if digest(&self.incoming)? != Some(hash) {
                return Err(tr!(
                    "Извлечённая программа не совпадает с исходной.",
                    "The extracted executable does not match the source image."
                )
                .into());
            }
            self.publish(Some(hash))?;
        }
        Ok((hash, size.div_ceil(1024) as u32))
    }

    pub fn install_asset(&mut self, program: &mut Self, index: usize) -> SetupResult<()> {
        let (source, _, hash) = bundle::ASSETS[index];
        if !program.unpacked[index] {
            return Err(tr!(
                "Не найден файл из комплекта FFmpeg.",
                "A bundled FFmpeg file is missing."
            )
            .into());
        }
        native::move_new(&program.stage.join(source), &self.incoming)?;
        self.wrote_incoming = true;
        program.unpacked[index] = false;
        // A partial Gyan repair can replace a verified existing file.
        // Check the staged replacement before moving the old file aside.
        if self.original.is_some() && digest(&self.incoming)? != Some(hash) {
            return Err(tr!(
                "Файл FFmpeg изменился во время установки.",
                "An FFmpeg file changed during setup."
            )
            .into());
        }
        self.publish(Some(hash))
    }

    pub fn link_to(&mut self, exe: &Path) -> SetupResult<Hash> {
        if attributes(&self.incoming)?.is_some() {
            return Err(tr!(
                "Файл ярлыка уже существует.",
                "The shortcut already exists."
            )
            .into());
        }
        native::write_shortcut(exe, &self.incoming)?;
        self.wrote_incoming = true;
        let hash = digest(&self.incoming)?.ok_or(tr!(
            "Не удалось прочитать созданный ярлык.",
            "Could not read the new shortcut."
        ))?;
        self.publish(Some(hash))?;
        Ok(hash)
    }

    fn publish(&mut self, next: Option<Hash>) -> SetupResult<()> {
        if let Some(old) = self.original {
            native::move_new(&self.target, &self.backup)?;
            self.moved = true;
            if digest(&self.backup)? != Some(old) {
                return Err(trf!(
                    "Файл «{}» был изменён.",
                    "“{}” changed during setup.",
                    self.target.display()
                ));
            }
        }
        if let Some(hash) = next {
            native::move_new(&self.incoming, &self.target)?;
            self.wrote_incoming = false;
            self.published = Some(hash);
            if digest(&self.target)? != Some(hash) {
                return Err(trf!(
                    "Проверка «{}» не пройдена.",
                    "Could not verify “{}”.",
                    self.target.display()
                ));
            }
        }
        Ok(())
    }

    pub fn take_out(target: &Path, parent: &Path, old: Option<Hash>) -> SetupResult<Option<Self>> {
        if old.is_none() {
            return Ok(None);
        }
        let mut file = Self::new(target, parent, old)?;
        file.publish(None)?;
        Ok(Some(file))
    }

    pub fn staged_asset(&self) -> Option<(usize, Hash)> {
        Some((assets::index(self.target.file_name()?)?, self.original?))
    }

    /// Only transfer the exact asset admitted by the package plan. The
    /// original remains reversible until every registry change commits.
    pub fn transfer_asset(&mut self, to: &Path, plan: assets::Assets) -> SetupResult<()> {
        let Some((index, hash)) = self.staged_asset() else {
            return Err(tr!("Неизвестный файл FFmpeg.", "Unknown FFmpeg file.").into());
        };
        if !self.moved
            || self.forwarded.is_some()
            || plan.hash(index) != Some(hash)
            || digest(&self.backup)? != Some(hash)
        {
            return Err(tr!(
                "Проверка файла FFmpeg предыдущей версии не пройдена.",
                "Could not verify an FFmpeg file from the previous installation."
            )
            .into());
        }
        let target = to.join(assets::NAMES[index]);
        native::move_new(&self.backup, &target)?;
        self.forwarded = Some(target);
        Ok(())
    }

    /// Once the registry and both file changes are durable, only a previous
    /// version might remain. Never force-delete a running program.
    pub fn commit(mut self) -> Option<PathBuf> {
        self.committed = true;
        if self.moved
            && self.forwarded.is_none()
            && (digest(&self.backup).ok().flatten() != self.original
                || fs::remove_file(&self.backup).is_err())
        {
            return Some(self.backup.clone());
        }
        None
    }
}

impl Drop for Replacement {
    fn drop(&mut self) {
        if !self.committed {
            if self.published.is_some() && digest(&self.target).ok().flatten() == self.published {
                let _ = fs::remove_file(&self.target);
            }
            if let Some(target) = &self.forwarded {
                if digest(target).ok().flatten() == self.original {
                    let _ = native::move_new(target, &self.target);
                }
            } else if self.moved {
                let _ = native::move_new(&self.backup, &self.target);
            }
        }
        // The staging directory was created exclusively by this transaction.
        // Never delete its backup if rollback could not put it back.
        if self.wrote_incoming {
            let _ = fs::remove_file(&self.incoming);
        }
        for (i, &(name, _, _)) in bundle::ASSETS.iter().enumerate() {
            if self.unpacked[i] {
                let _ = fs::remove_file(self.stage.join(name));
            }
        }
        let _ = fs::remove_dir(&self.stage);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn interrupted_asset_repair_restores_previous_text_and_leaves_no_staging_files() {
        let parent = std::env::temp_dir();
        assert!(directory_exists(&parent).unwrap());
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let folder = parent.join(format!("snimzo-repair-{}-{stamp}", std::process::id()));
        fs::create_dir(&folder).unwrap();
        let target = folder.join(assets::NAMES[2]);
        fs::write(&target, b"previous documentation").unwrap();
        let old = digest(&target).unwrap().unwrap();
        for changed in [false, true] {
            {
                let mut file = Replacement::new(&target, &folder, Some(old)).unwrap();
                fs::write(&file.incoming, b"replacement documentation").unwrap();
                file.wrote_incoming = true;
                let hash = digest(&file.incoming).unwrap().unwrap();
                file.publish(Some(hash)).unwrap();
                assert_eq!(fs::read(&file.backup).unwrap(), b"previous documentation");
                if changed {
                    // A third party replaced the published file. Rollback must
                    // not delete unverified bytes in order to restore a backup.
                    fs::write(&target, b"user documentation").unwrap();
                    let backup = file.backup.clone();
                    let stage = file.stage.clone();
                    drop(file);
                    assert_eq!(fs::read(&target).unwrap(), b"user documentation");
                    assert_eq!(fs::read(&backup).unwrap(), b"previous documentation");
                    fs::remove_file(&target).unwrap();
                    fs::rename(&backup, &target).unwrap();
                    fs::remove_dir(stage).unwrap();
                }
            }
            assert_eq!(fs::read(&target).unwrap(), b"previous documentation");
            assert_eq!(fs::read_dir(&folder).unwrap().count(), 1);
        }
        fs::remove_file(target).unwrap();
        fs::remove_dir(folder).unwrap();
    }
}
