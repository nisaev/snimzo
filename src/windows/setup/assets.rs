//! A 0.2 installation has no asset record. A pre-existing verified file
//! stays user-owned, even when it is identical to the bundled payload.

use super::{
    bundle::{ASSETS, GYAN_ASSETS, PINNED},
    files::{self, Hash},
    removable, Paths, Replacement, SetupResult, Value,
};
use std::ffi::OsStr;

pub(super) const NAMES: [&str; 3] = ["ffmpeg.exe", "FFmpeg-LICENSE.txt", "FFmpeg-README.txt"];

pub(super) fn index(name: &OsStr) -> Option<usize> {
    NAMES
        .iter()
        .position(|candidate| name.eq_ignore_ascii_case(candidate))
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
enum Package {
    Bundled,
    Gyan,
}

impl Package {
    fn manifest(self) -> &'static [(&'static str, u64, Hash); 3] {
        match self {
            Self::Bundled => &ASSETS,
            Self::Gyan => &GYAN_ASSETS,
        }
    }
}

fn conflict() -> String {
    tr!(
        "Файлы из разных комплектов FFmpeg несовместимы. Сохраните собственные файлы отдельно и повторите установку.",
        "Files from different FFmpeg packages cannot be combined. Move your own files to a separate folder and try again."
    ).into()
}

/// One verified package per directory. The inventory includes user-supplied
/// files. The uninstall record contains only the subset owned by the app.
/// A slot retains the exact package identity, not just a presence bit.
#[derive(Debug, Default, Clone, Copy, Eq, PartialEq)]
pub(super) struct Assets([Option<Package>; 3]);

impl Assets {
    fn package(self) -> Option<Package> {
        self.0.into_iter().flatten().next()
    }

    pub fn hash(self, i: usize) -> Option<Hash> {
        self.0[i].map(|package| package.manifest()[i].2)
    }

    pub fn from_hashes(hashes: [Option<Hash>; 3]) -> SetupResult<Self> {
        let mut result = Self::default();
        for (i, hash) in hashes.into_iter().enumerate() {
            let Some(hash) = hash else { continue };
            // Only a pinned digest at this exact position identifies a file.
            let package = match (PINNED && hash == ASSETS[i].2, hash == GYAN_ASSETS[i].2) {
                (true, false) if hash != [0; 32] => Package::Bundled,
                (false, true) if hash != [0; 32] => Package::Gyan,
                _ => {
                    return Err(tr!(
                        "Не удалось проверить файлы FFmpeg. Изменения отменены.",
                        "Could not verify the FFmpeg files. No changes were made."
                    )
                    .into())
                }
            };
            if result.package().is_some_and(|seen| seen != package) {
                return Err(conflict());
            }
            result.0[i] = Some(package);
        }
        Ok(result)
    }

    pub fn legacy_compatible(self) -> bool {
        // The retired Snimok builds never distributed the compact package.
        self.package() != Some(Package::Bundled)
    }

    /// Keep the V1 on-disk format: three hashes, zero for each unowned slot.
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
        let mut hashes = [None; 3];
        for (i, hash) in bytes.chunks_exact(32).enumerate() {
            if hash != [0; 32] {
                hashes[i] = Some(hash.try_into().map_err(|_| invalid())?);
            }
        }
        Self::from_hashes(hashes).map_err(|_| invalid())
    }

    pub fn encode(self) -> Value {
        let mut bytes = [0; 96];
        for (i, slot) in bytes.chunks_exact_mut(32).enumerate() {
            if let Some(hash) = self.hash(i) {
                slot.copy_from_slice(&hash);
            }
        }
        Value::binary(&bytes)
    }

    pub fn updated(self, present: Self, bundled: bool) -> SetupResult<Self> {
        // A different, even independently trusted, replacement belongs to
        // the user. Reinstalling must never claim or overwrite such a file.
        let retained = Self(std::array::from_fn(|i| {
            self.0[i].filter(|&p| present.0[i] == Some(p))
        }));
        if !bundled {
            return Ok(retained);
        }
        if present.package() == Some(Package::Gyan) {
            let complete = present.0.iter().all(Option::is_some);
            let user_encoder = present.0[0].is_some() && retained.0[0].is_none();
            if complete || user_encoder {
                // Keep the entire matching set or a standalone user encoder.
                // Never fill its missing documentation from another package.
                return Ok(retained);
            }
            if retained != present {
                // Cannot repair an incomplete package without touching an
                // unowned file. Stop before replacing any installed files.
                return Err(conflict());
            }
            // All survivors are verified app-owned Gyan files. Replace the
            // entire partial set, with a rollback backup for each survivor.
            return Ok(Self([Some(Package::Bundled); 3]));
        }
        Ok(Self(std::array::from_fn(|i| {
            if present.0[i].is_some() {
                retained.0[i]
            } else {
                Some(Package::Bundled)
            }
        })))
    }

    pub fn expected(self, present: Self) -> Self {
        Self(std::array::from_fn(|i| self.0[i].or(present.0[i])))
    }

    /// A portable install can inherit only the verified files actually
    /// staged for retirement. A separate encoder in Snimok stays there.
    fn inherited(self, present: Self, staged: Self) -> SetupResult<Self> {
        let target = self.expected(present);
        if target.0[0].is_none() && staged.0[0].is_none() {
            return Ok(self);
        }
        if let (Some(old), Some(new)) = (staged.package(), target.package()) {
            if old != new {
                return if target.0[0].is_some() {
                    Ok(self)
                } else {
                    Err(conflict())
                };
            }
        }
        Ok(Self(std::array::from_fn(|i| {
            if target.0[i].is_none() {
                staged.0[i]
            } else {
                self.0[i]
            }
        })))
    }

    pub fn inherit(
        &mut self,
        paths: &Paths,
        present: Self,
        retired: &mut [Replacement],
    ) -> SetupResult<()> {
        let mut hashes = [None; 3];
        for (i, hash) in retired.iter().filter_map(Replacement::staged_asset) {
            hashes[i] = Some(hash);
        }
        let plan = self.inherited(present, Self::from_hashes(hashes)?)?;
        for file in retired {
            if let Some((i, _)) = file.staged_asset() {
                if self.0[i] != plan.0[i] {
                    file.transfer_asset(&paths.app, plan)?;
                }
            }
        }
        *self = plan;
        Ok(())
    }

    pub fn size_kib(self) -> u32 {
        let bytes: u64 = self
            .0
            .into_iter()
            .enumerate()
            .filter_map(|(i, slot)| slot.map(|p| p.manifest()[i].1))
            .sum();
        bytes.div_ceil(1024) as u32
    }

    pub fn install(
        self,
        paths: &Paths,
        present: Self,
        program: &mut Replacement,
    ) -> SetupResult<Vec<Replacement>> {
        if self.package() == Some(Package::Bundled) && !PINNED {
            return Err(tr!(
                "Комплект FFmpeg не прошёл проверку.",
                "The FFmpeg package could not be verified."
            )
            .into());
        }
        let mut changes = Vec::new();
        for (i, name) in NAMES.iter().enumerate() {
            if self.0[i] == Some(Package::Bundled) && self.0[i] != present.0[i] {
                let mut file =
                    Replacement::new(&paths.app.join(name), &paths.programs, present.hash(i))?;
                file.install_asset(program, i)?;
                changes.push(file);
            }
        }
        Ok(changes)
    }

    pub fn take_out(self, paths: &Paths, note: &mut String) -> SetupResult<Vec<Replacement>> {
        let mut changes = Vec::new();
        for (i, name) in NAMES.iter().enumerate() {
            let Some(expected) = self.hash(i) else {
                continue;
            };
            let target = paths.app.join(name);
            let actual = files::digest(&target)?;
            let owned = removable(&target, actual, expected, note);
            if let Some(file) = Replacement::take_out(&target, &paths.programs, owned)? {
                changes.push(file);
            }
        }
        Ok(changes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Package::{Bundled, Gyan};

    // Test the planner independently of the real release pins. These
    // identities never enter the installer, its verifier or the registry.
    fn files(package: Package, mask: u8) -> Assets {
        Assets(std::array::from_fn(|i| {
            (mask & (1 << i) != 0).then_some(package)
        }))
    }

    #[test]
    fn current_package_repairs_only_missing_slots_and_never_adopts_user_files() {
        for before in 0..8 {
            for now in 0..8 {
                let present = files(Bundled, now);
                for prior in [Bundled, Gyan] {
                    let old = files(prior, before);
                    let retained = if prior == Bundled { before & now } else { 0 };
                    let portable = old.updated(present, false).unwrap();
                    assert_eq!(portable, files(Bundled, retained));
                    assert_eq!(portable.expected(present), present);
                    let full = old.updated(present, true).unwrap();
                    assert_eq!(full, files(Bundled, retained | (7 ^ now)));
                    assert_eq!(full.expected(present), files(Bundled, 7));
                }
            }
        }
    }

    #[test]
    fn full_gyan_is_preserved_and_incomplete_gyan_repairs_require_ownership() {
        for prior in [Gyan, Bundled] {
            for before in 0..8 {
                for now in 0..8 {
                    let old = files(prior, before);
                    let present = files(Gyan, now);
                    let retained = if prior == Gyan { before & now } else { 0 };
                    assert_eq!(old.updated(present, false).unwrap(), files(Gyan, retained));
                    let plan = old.updated(present, true);
                    if now == 7 || (now & 1 != 0 && retained & 1 == 0) {
                        let keep = plan.unwrap();
                        assert_eq!(keep, files(Gyan, retained));
                        assert_eq!(keep.expected(present), present);
                    } else if retained == now {
                        let repair = plan.unwrap();
                        assert_eq!(repair, files(Bundled, 7));
                        assert_eq!(repair.expected(present), files(Bundled, 7));
                    } else {
                        assert!(plan.is_err(), "would overwrite a user-supplied document");
                    }
                }
            }
        }
    }

    #[test]
    fn portable_snimok_migration_transfers_only_compatible_owned_files() {
        let empty = Assets::default();
        let old = files(Gyan, 7);
        assert_eq!(empty.inherited(empty, old).unwrap(), old);
        assert_eq!(empty.inherited(empty, files(Gyan, 6)).unwrap(), empty);
        let user_encoder = files(Gyan, 1);
        let docs = empty.inherited(user_encoder, old).unwrap();
        assert_eq!(docs, files(Gyan, 6));
        assert_eq!(docs.expected(user_encoder), old);
        assert_eq!(empty.inherited(files(Bundled, 1), old).unwrap(), empty);
        assert!(empty.inherited(files(Bundled, 2), old).is_err());
        let new = files(Bundled, 7);
        assert_eq!(new.inherited(new, old).unwrap(), new);
    }
}
