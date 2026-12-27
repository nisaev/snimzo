//! Small HKCU-only registry adapter. Each write remembers its preimage.
//! Rollback skips values changed by someone else during the transaction.

use super::{wide, SetupResult};
use std::ffi::c_void;
use std::ptr::{null, null_mut};

pub(super) const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
pub(super) const KEYBOARD: &str = r"Control Panel\Keyboard";
pub(super) const APP: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\Snimzo.9c1189c2-5985-45a1-8616-fdf9e23cf1ba";

const HKCU: isize = 0x8000_0001_u32 as i32 as isize;
const KEY_QUERY_VALUE: u32 = 1;
const KEY_SET_VALUE: u32 = 2;
const ERROR_FILE_NOT_FOUND: i32 = 2;
const REG_SZ: u32 = 1;
const REG_BINARY: u32 = 3;
const REG_DWORD: u32 = 4;

#[link(name = "advapi32")]
unsafe extern "system" {
    fn RegOpenKeyExW(
        root: isize,
        sub: *const u16,
        options: u32,
        access: u32,
        out: *mut isize,
    ) -> i32;
    fn RegCreateKeyExW(
        root: isize,
        sub: *const u16,
        reserved: u32,
        class: *mut u16,
        options: u32,
        access: u32,
        security: *const c_void,
        out: *mut isize,
        disposition: *mut u32,
    ) -> i32;
    fn RegCloseKey(key: isize) -> i32;
    fn RegQueryValueExW(
        key: isize,
        name: *const u16,
        reserved: *mut u32,
        kind: *mut u32,
        data: *mut u8,
        size: *mut u32,
    ) -> i32;
    fn RegSetValueExW(
        key: isize,
        name: *const u16,
        reserved: u32,
        kind: u32,
        data: *const u8,
        size: u32,
    ) -> i32;
    fn RegDeleteValueW(key: isize, name: *const u16) -> i32;
    fn RegQueryInfoKeyW(
        key: isize,
        class: *mut u16,
        class_len: *mut u32,
        reserved: *mut u32,
        subkeys: *mut u32,
        max_subkey: *mut u32,
        max_class: *mut u32,
        values: *mut u32,
        max_name: *mut u32,
        max_value: *mut u32,
        security_len: *mut u32,
        time: *mut c_void,
    ) -> i32;
    fn RegDeleteKeyW(root: isize, sub: *const u16) -> i32;
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(in crate::windows) struct Value {
    kind: u32,
    bytes: Vec<u8>,
}

impl Value {
    pub fn string(s: &str) -> Self {
        Self {
            kind: REG_SZ,
            bytes: wide(s).into_iter().flat_map(u16::to_le_bytes).collect(),
        }
    }

    pub fn dword(n: u32) -> Self {
        Self {
            kind: REG_DWORD,
            bytes: n.to_le_bytes().to_vec(),
        }
    }

    pub fn binary(bytes: &[u8]) -> Self {
        Self {
            kind: REG_BINARY,
            bytes: bytes.to_vec(),
        }
    }

    pub(in crate::windows) fn as_bytes(&self) -> Option<&[u8]> {
        (self.kind == REG_BINARY).then_some(self.bytes.as_slice())
    }

    pub fn as_binary<const N: usize>(&self) -> Option<[u8; N]> {
        self.as_bytes()?.try_into().ok()
    }

    pub fn as_dword(&self) -> Option<u32> {
        if self.kind == REG_DWORD {
            Some(u32::from_le_bytes(self.bytes.as_slice().try_into().ok()?))
        } else {
            None
        }
    }
}

fn check(status: i32, context: &str) -> SetupResult<()> {
    if status != 0 {
        let err = std::io::Error::from_raw_os_error(status);
        return Err(trf!(
            "Не удалось обработать настройку «{context}» ({err}).",
            "Could not access the setting “{context}” ({err})."
        ));
    }
    Ok(())
}

struct Key(isize);

impl Drop for Key {
    fn drop(&mut self) {
        unsafe { RegCloseKey(self.0) };
    }
}

impl Key {
    fn open(path: &str, write: bool) -> SetupResult<Option<Self>> {
        let mut key = 0;
        let access = KEY_QUERY_VALUE | if write { KEY_SET_VALUE } else { 0 };
        let status = unsafe { RegOpenKeyExW(HKCU, wide(path).as_ptr(), 0, access, &mut key) };
        if status == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        check(status, path)?;
        Ok(Some(Self(key)))
    }

    fn create(path: &str) -> SetupResult<(Self, bool)> {
        let mut key = 0;
        let mut disposition = 0;
        check(
            unsafe {
                RegCreateKeyExW(
                    HKCU,
                    wide(path).as_ptr(),
                    0,
                    null_mut(),
                    0,
                    KEY_QUERY_VALUE | KEY_SET_VALUE,
                    null(),
                    &mut key,
                    &mut disposition,
                )
            },
            path,
        )?;
        Ok((Self(key), disposition == 1)) // REG_CREATED_NEW_KEY
    }

    fn get(&self, name: &str) -> SetupResult<Option<Value>> {
        let key = wide(name);
        let mut kind = 0;
        let mut len = 0;
        let status = unsafe {
            RegQueryValueExW(
                self.0,
                key.as_ptr(),
                null_mut(),
                &mut kind,
                null_mut(),
                &mut len,
            )
        };
        if status == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        check(status, name)?;
        if len > 65_536 {
            return Err(trf!(
                "Неожиданный размер настройки «{name}».",
                "The setting “{name}” has an unexpected size."
            ));
        }
        let mut bytes = vec![0; len as usize];
        check(
            unsafe {
                RegQueryValueExW(
                    self.0,
                    key.as_ptr(),
                    null_mut(),
                    &mut kind,
                    bytes.as_mut_ptr(),
                    &mut len,
                )
            },
            name,
        )?;
        bytes.truncate(len as usize);
        Ok(Some(Value { kind, bytes }))
    }

    fn put(&self, name: &str, value: Option<&Value>) -> SetupResult<()> {
        let field = wide(name);
        let status = unsafe {
            match value {
                Some(v) => RegSetValueExW(
                    self.0,
                    field.as_ptr(),
                    0,
                    v.kind,
                    v.bytes.as_ptr(),
                    v.bytes.len() as u32,
                ),
                None => RegDeleteValueW(self.0, field.as_ptr()),
            }
        };
        check(status, name)
    }
}

pub(super) fn registered(path: &str) -> SetupResult<bool> {
    Ok(Key::open(path, false)?.is_some())
}

pub(in crate::windows) fn get(path: &str, name: &str) -> SetupResult<Option<Value>> {
    match Key::open(path, false)? {
        Some(key) => key.get(name),
        None => Ok(None),
    }
}

// We never delete the shared Run/Keyboard keys, or a key with unknown contents.
pub(super) fn remove_empty_key(path: &str) {
    if ![
        APP,
        super::migration::APP,
        super::VIDEO_KEY,
        super::migration::PREFERENCES,
    ]
    .contains(&path)
    {
        return;
    }
    let Ok(Some(key)) = Key::open(path, false) else {
        return;
    };
    let mut keys = 0;
    let mut values = 0;
    let status = unsafe {
        RegQueryInfoKeyW(
            key.0,
            null_mut(),
            null_mut(),
            null_mut(),
            &mut keys,
            null_mut(),
            null_mut(),
            &mut values,
            null_mut(),
            null_mut(),
            null_mut(),
            null_mut(),
        )
    };
    if status == 0 && keys == 0 && values == 0 {
        unsafe { RegDeleteKeyW(HKCU, wide(path).as_ptr()) };
    }
}

struct Change {
    path: &'static str,
    name: &'static str,
    before: Option<Value>,
    after: Option<Value>,
}

#[derive(Default)]
pub(in crate::windows) struct Journal {
    changes: Vec<Change>,
    created: Vec<&'static str>,
    applied: usize,
    committed: bool,
}

impl Journal {
    #[cfg(test)]
    pub(super) fn removes(&self, path: &str, name: &str) -> bool {
        self.changes.iter().any(|change| {
            change.path == path
                && change.name == name
                && change.before.is_some()
                && change.after.is_none()
        })
    }

    pub fn stage(
        &mut self,
        path: &'static str,
        name: &'static str,
        before: Option<Value>,
        after: Option<Value>,
    ) {
        if before != after {
            self.changes.push(Change {
                path,
                name,
                before,
                after,
            });
        }
    }

    pub fn apply(&mut self) -> SetupResult<()> {
        for change in &self.changes {
            let key = match Key::open(change.path, true)? {
                Some(key) => key,
                None if change.before.is_none() => {
                    let (key, created) = Key::create(change.path)?;
                    if created {
                        self.created.push(change.path);
                    }
                    key
                }
                None => {
                    return Err(trf!(
                        "Настройка «{}» была удалена.",
                        "The setting “{}” was removed.",
                        change.name
                    ))
                }
            };
            if key.get(change.name)? != change.before {
                return Err(trf!(
                    "Настройка «{}» изменилась во время сохранения.",
                    "The setting “{}” changed while saving.",
                    change.name
                ));
            }
            key.put(change.name, change.after.as_ref())?;
            self.applied += 1;
        }
        Ok(())
    }

    pub fn commit(mut self) {
        self.committed = true;
    }
}

impl Drop for Journal {
    fn drop(&mut self) {
        if self.committed {
            return;
        }
        for change in self.changes[..self.applied].iter().rev() {
            if let Ok(Some(key)) = Key::open(change.path, true) {
                if key.get(change.name).ok().as_ref() == Some(&change.after) {
                    let _ = key.put(change.name, change.before.as_ref());
                }
            }
        }
        for path in self.created.iter().rev() {
            remove_empty_key(path);
        }
    }
}
