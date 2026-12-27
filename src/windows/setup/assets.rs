//! A 0.2 installation has no asset record. A pre-existing verified file
//! stays user-owned, even when it is identical to the bundled payload.

use super::{bundle::ASSETS, files, removable, Paths, Replacement, SetupResult, Value};
use std::ffi::OsStr;

pub(super) const NAMES: [&str; 3] = ["ffmpeg.exe", "FFmpeg-LICENSE.txt", "FFmpeg-README.txt"];

pub(super) fn index(name: &OsStr) -> Option<usize> {
    NAMES
        .iter()
        .position(|candidate| name.eq_ignore_ascii_case(candidate))
}

/// One SHA-256 per application-owned file, all zeros for unowned slots.
/// The registry can never supply an alternative filename or trusted digest.
#[derive(Debug, Default, Clone, Copy, Eq, PartialEq)]
pub(super) struct Assets([bool; 3]);

impl Assets {
    pub fn decode(value: Option<&Value>) -> SetupResult<Self> {
        let Some(value) = value else {
            return Ok(Self::default());
        };
        let invalid = || {
            tr!(
                "Повреждены сведения об установленных файлах FFmpeg.",
                "Invalid FFmpeg installation record."
            )
            .to_owned()
        };
        let bytes = value.as_binary::<96>().ok_or_else(invalid)?;
        let mut owned = [false; 3];
        for (i, hash) in bytes.chunks_exact(32).enumerate() {
            if hash == ASSETS[i].2 {
                owned[i] = true;
            } else if hash != [0; 32] {
                return Err(invalid());
            }
        }
        Ok(Self(owned))
    }

    pub fn encode(self) -> Value {
        let mut bytes = [0; 96];
        for (i, slot) in bytes.chunks_exact_mut(32).enumerate() {
            if self.0[i] {
                slot.copy_from_slice(&ASSETS[i].2);
            }
        }
        Value::binary(&bytes)
    }

    pub fn updated(self, present: [bool; 3], bundled: bool) -> Self {
        Self(std::array::from_fn(|i| {
            if present[i] {
                self.0[i]
            } else {
                bundled
            }
        }))
    }

    pub fn expected(self, present: [bool; 3]) -> [bool; 3] {
        std::array::from_fn(|i| present[i] || self.0[i])
    }

    pub fn inherit(
        &mut self,
        paths: &Paths,
        present: [bool; 3],
        retired: &mut [Replacement],
    ) -> SetupResult<()> {
        for file in retired {
            if let Some(i) = file.transfer_asset(&paths.app, present)? {
                self.0[i] = true;
            }
        }
        Ok(())
    }

    pub fn size_kib(self) -> u32 {
        let bytes: u64 = ASSETS
            .iter()
            .enumerate()
            .filter(|(i, _)| self.0[*i])
            .map(|(_, asset)| asset.1)
            .sum();
        bytes.div_ceil(1024) as u32
    }

    pub fn install(
        self,
        paths: &Paths,
        present: [bool; 3],
        program: &mut Replacement,
    ) -> SetupResult<Vec<Replacement>> {
        let mut changes = Vec::new();
        for (i, name) in NAMES.iter().enumerate() {
            if self.0[i] && !present[i] {
                let mut file = Replacement::new(&paths.app.join(name), &paths.programs, None)?;
                file.install_asset(program, i)?;
                changes.push(file);
            }
        }
        Ok(changes)
    }

    pub fn take_out(self, paths: &Paths, note: &mut String) -> SetupResult<Vec<Replacement>> {
        let mut changes = Vec::new();
        for (i, name) in NAMES.iter().enumerate() {
            if !self.0[i] {
                continue;
            }
            let target = paths.app.join(name);
            let actual = files::digest(&target)?;
            let owned = removable(&target, actual, ASSETS[i].2, note);
            if let Some(file) = Replacement::take_out(&target, &paths.programs, owned)? {
                changes.push(file);
            }
        }
        Ok(changes)
    }
}
