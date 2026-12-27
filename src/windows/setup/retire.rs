//! Both a product rename and a regular uninstall stage the same verified
//! files. Dropping this set before commit puts all of them back.

use super::{
    append_note, files, registry, removable, Journal, Paths, Record, Replacement, SetupResult,
};
use std::path::{Path, PathBuf};

pub(super) struct Retired {
    pub files: Vec<Replacement>,
    folder: Option<PathBuf>,
    note: String,
}

impl Retired {
    pub fn stage(
        paths: &Paths,
        record: &Record,
        caller: Option<&Path>,
        journal: &mut Journal,
    ) -> SetupResult<Self> {
        record.stage_removal(paths, journal)?;
        let info = &record.info;
        let mut note = String::new();
        let program = removable(
            &paths.exe,
            files::digest(&paths.exe)?,
            info.program,
            &mut note,
        );
        let shortcut = removable(
            &paths.shortcut,
            files::digest(&paths.shortcut)?,
            info.shortcut,
            &mut note,
        );

        // A running uninstaller image may stay mapped until it exits. Use a
        // non-executable temporary name without a shell or delayed cleanup.
        let running_copy = program.is_some() && caller.is_some_and(|caller| {
            caller.as_os_str().eq_ignore_ascii_case(paths.exe.as_os_str())
                || matches!((caller.canonicalize(), paths.exe.canonicalize()), (Ok(a), Ok(b)) if a == b)
        });
        let backup_dir = if running_copy && files::directory_exists(&paths.temp)? {
            &paths.temp
        } else {
            &paths.programs
        };
        let mut files = info.assets.take_out(paths, &mut note)?;
        files.extend(Replacement::take_out(
            &paths.shortcut,
            &paths.start,
            shortcut,
        )?);
        files.extend(Replacement::take_out(&paths.exe, backup_dir, program).map_err(|e| {
            if running_copy {
                trf!("{e}\n\nЗакройте это окно и запустите исходный установщик с параметром --uninstall.",
                     "{e}\n\nClose this window and run the original installer with --uninstall.")
            } else {
                e
            }
        })?);
        Ok(Self {
            files,
            folder: info.owns_folder.then(|| paths.app.clone()),
            note,
        })
    }

    pub fn commit(self, key: &'static str, result: &mut String) {
        registry::remove_empty_key(key);
        result.push_str(&self.note);
        for file in self.files {
            if let Some(remaining) = file.commit() {
                append_note(result, &remaining);
            }
        }
        if let Some(folder) = self.folder {
            // Existing user files and separately supplied encoders keep
            // this directory alive. Never remove a tree or a substituted link.
            if files::directory_exists(&folder) == Ok(true) {
                let _ = std::fs::remove_dir(&folder);
            }
        }
    }
}
