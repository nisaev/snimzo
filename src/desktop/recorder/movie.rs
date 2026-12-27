//! Keep the recording private until the muxer has written its trailer.
//! A complete file must survive a failed publish or file sync.

use std::{
    fs::{self, File, OpenOptions},
    io,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

pub(super) struct Movie {
    pub(super) file: File,
    path: PathBuf,
    cleanup: bool,
}

impl Movie {
    pub(super) fn create(folder: &Path) -> Result<Self, String> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        fs::create_dir_all(folder).map_err(|e| e.to_string())?;
        for _ in 0..128 {
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = folder.join(format!(".snimzo-{}-{n}.tmp", std::process::id()));
            match OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&path)
            {
                Ok(file) => {
                    return Ok(Self {
                        file,
                        path,
                        cleanup: true,
                    })
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => {
                    return Err(trf!(
                        "Не удалось создать файл записи. {e}",
                        "Could not create the recording file. {e}"
                    ))
                }
            }
        }
        Err(tr!(
            "Не удалось выбрать имя файла записи.",
            "Could not reserve a recording file."
        )
        .into())
    }

    fn owns_path(&self) -> bool {
        match (self.path.symlink_metadata(), self.file.metadata()) {
            (Ok(path), Ok(file)) => {
                path.is_file() && path.dev() == file.dev() && path.ino() == file.ino()
            }
            _ => false,
        }
    }

    pub(super) fn publish(mut self, stem: &str, extension: &str) -> Result<PathBuf, String> {
        if self.file.metadata().is_ok_and(|m| m.len() == 0) {
            return Err(tr!("Запись не содержит кадров.", "No frames were recorded.").into());
        }
        self.cleanup = false;
        if !self.owns_path() {
            return Err(tr!(
                "Файл записи был перемещён или заменён.",
                "The recording file was moved or replaced."
            )
            .into());
        }
        let recover = |e: io::Error| {
            let path = self.path.display();
            trf!(
                "Не удалось завершить сохранение. {e}\nЗапись оставлена в {path}. Замените расширение на .{extension}.",
                "Could not finish saving. {e}\nThe recording remains at {path}. Change its extension to .{extension}."
            )
        };
        self.file.sync_all().map_err(recover)?;
        for n in 0..1000 {
            let suffix = if n == 0 {
                String::new()
            } else {
                format!(" ({n})")
            };
            let output = self
                .path
                .with_file_name(format!("{stem}{suffix}.{extension}"));
            // Same-directory hard links are atomic and refuse to replace a file.
            match fs::hard_link(&self.path, &output) {
                Ok(()) => {
                    self.cleanup = true;
                    return Ok(output);
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(recover(e)),
            }
        }
        Err(recover(io::ErrorKind::AlreadyExists.into()))
    }
}

impl Drop for Movie {
    fn drop(&mut self) {
        if self.cleanup && self.owns_path() {
            let _ = fs::remove_file(&self.path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{io::Write, time::SystemTime};

    #[test]
    fn a_cancelled_movie_disappears_and_a_collision_cannot_replace_user_data() {
        let id = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("snimzo-movie-{}-{id}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        drop(Movie::create(&dir).unwrap());
        let original = dir.join("clip.mp4");
        fs::write(&original, b"existing").unwrap();
        let mut movie = Movie::create(&dir).unwrap();
        movie.file.write_all(b"new").unwrap();
        let saved = movie.publish("clip", "mp4").unwrap();
        assert_eq!(saved, dir.join("clip (1).mp4"));
        assert_eq!(fs::read(&original).unwrap(), b"existing");
        assert_eq!(fs::read(&saved).unwrap(), b"new");
        fs::remove_file(saved).unwrap();
        fs::remove_file(original).unwrap();
        fs::remove_dir(dir).unwrap();
    }
}
