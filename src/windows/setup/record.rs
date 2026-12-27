//! Snapshot known uninstall values before touching files. Rollback and
//! deletion use those same preimages, never a later registry read.

use super::*;
use std::collections::BTreeMap;

const FIELDS: [&str; 16] = [
    OWNER,
    "InstallLocation",
    "UninstallString",
    LINK_PATH,
    "DisplayName",
    "Publisher",
    "DisplayVersion",
    "DisplayIcon",
    "EstimatedSize",
    "NoModify",
    "NoRepair",
    EXE_HASH,
    LINK_HASH,
    PRIOR,
    OWN_DIRECTORY,
    ASSET_HASHES,
];

#[derive(Debug)]
pub(super) struct Record {
    pub info: Registration,
    key: &'static str,
    fields: BTreeMap<&'static str, Value>,
}

fn field_name(key: &str, name: &'static str) -> &'static str {
    if key == migration::APP {
        migration::name(name)
    } else {
        name
    }
}

impl Record {
    pub fn read(paths: &Paths, key: &'static str) -> SetupResult<Option<Self>> {
        if !registry::registered(key)? {
            return Ok(None);
        }
        let mut fields = BTreeMap::new();
        for name in FIELDS {
            if key == migration::APP && name == "Publisher" {
                continue;
            }
            if let Some(value) = registry::get(key, field_name(key, name))? {
                fields.insert(name, value);
            }
        }
        Self::decode(paths, key, fields).map(Some)
    }

    pub fn decode(
        paths: &Paths,
        key: &'static str,
        mut fields: BTreeMap<&'static str, Value>,
    ) -> SetupResult<Self> {
        let invalid = || {
            tr!(
                "Регистрация не соответствует профилю Windows. Изменения отменены.",
                "Invalid registration for this Windows profile. No changes were made."
            )
            .to_owned()
        };
        let assets = Assets::decode(fields.get(ASSET_HASHES))?;
        if key == migration::APP {
            let version = fields.get("DisplayVersion").ok_or_else(invalid)?;
            // An old registration cannot claim a package the corresponding
            // Snimok installer never shipped.
            let supported = (version == &Value::string("0.2.0")
                && !fields.contains_key(ASSET_HASHES))
                || (version == &Value::string("0.3.0") && assets.legacy_compatible());
            if !supported {
                return Err(invalid());
            }
        } else if key != APP {
            return Err(invalid());
        }
        fields.retain(|name, _| {
            FIELDS.contains(name) && (key != migration::APP || *name != "Publisher")
        });
        for (name, value) in identity(paths)? {
            let expected = if key == migration::APP && name == OWNER {
                Value::string(migration::SCHEMA)
            } else {
                value
            };
            if fields.get(name) != Some(&expected) {
                return Err(invalid());
            }
        }
        let hash = |name: &'static str| {
            fields
                .get(name)
                .and_then(Value::as_binary::<32>)
                .ok_or_else(invalid)
        };
        let info = Registration {
            program: hash(EXE_HASH)?,
            shortcut: hash(LINK_HASH)?,
            original: Original::decode(fields.get(PRIOR).ok_or_else(invalid)?)?,
            owns_folder: match fields.get(OWN_DIRECTORY).and_then(Value::as_dword) {
                Some(0) => false,
                Some(1) => true,
                _ => return Err(invalid()),
            },
            assets,
        };
        Ok(Self { info, key, fields })
    }

    pub fn before(&self, name: &str) -> Option<Value> {
        self.fields.get(name).cloned()
    }

    /// Keep a changed or unrelated Run command. No registry-supplied path
    /// is ever used to find an executable, link or directory on disk.
    pub fn stage_removal(&self, paths: &Paths, journal: &mut Journal) -> SetupResult<()> {
        let run = registry::get(RUN, self.startup())?;
        self.stage_fields(paths, run, journal)
    }

    fn startup(&self) -> &'static str {
        if self.key == migration::APP {
            migration::AUTORUN
        } else {
            AUTORUN
        }
    }

    pub fn stage_fields(
        &self,
        paths: &Paths,
        run: Option<Value>,
        journal: &mut Journal,
    ) -> SetupResult<()> {
        if run == Some(Value::string(&paths.command()?)) {
            journal.stage(RUN, self.startup(), run, None);
        }
        for (&name, value) in &self.fields {
            journal.stage(
                self.key,
                field_name(self.key, name),
                Some(value.clone()),
                None,
            );
        }
        Ok(())
    }
}
