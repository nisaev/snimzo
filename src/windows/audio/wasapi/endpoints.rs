//! Metadata-only IMMDeviceEnumerator and IPropertyStore operations.
//! Never Activate a stream while listing the user's audio inputs.

use super::{
    check_running, guid, AtomicBool, CoTaskMemFree, Com, Device, Endpoint, Enumerator, Guid, Hr,
    NonNull, Raw, Slot, Source, Table, ROLE_CONSOLE,
};
use crate::windows::audio::Microphone;

pub(super) const DEVICE_STATE_ACTIVE: u32 = 1;
const STGM_READ: u32 = 0;
const VT_LPWSTR: u16 = 31;
const DEVICE: Guid = guid(0xa45c254e_df1c_4efd_8020_67d146a850e0);
const FRIENDLY_NAME: PropertyKey = PropertyKey(DEVICE, 14);
const DESCRIPTION: PropertyKey = PropertyKey(DEVICE, 2);

#[repr(C)]
struct Collection {
    count: unsafe extern "system" fn(Raw, *mut u32) -> Hr,
    item: unsafe extern "system" fn(Raw, u32, *mut Raw) -> Hr,
}

#[repr(C)]
struct PropertyStore {
    count: Slot,
    at: Slot,
    value: unsafe extern "system" fn(Raw, *const PropertyKey, *mut PropertyValue) -> Hr,
}

#[repr(C)]
pub(super) struct PropertyKey(Guid, u32);

// PROPVARIANT's payload is a 16-byte union on x64. Only read the LPWSTR
// member if its type matches. PropVariantClear owns all other cases too.
#[derive(Default)]
#[repr(C)]
struct PropertyValue {
    vt: u16,
    reserved: [u16; 3],
    string: *mut u16,
    extra: usize,
}

const _: [(); 24] = [(); size_of::<PropertyValue>()];
const _: [(); 20] = [(); size_of::<PropertyKey>()];
const _: [(); 5 * size_of::<Slot>()] = [(); size_of::<Table<Collection>>()];
const _: [(); 6 * size_of::<Slot>()] = [(); size_of::<Table<PropertyStore>>()];

#[link(name = "ole32")]
unsafe extern "system" {
    fn PropVariantClear(value: *mut PropertyValue) -> Hr;
}

impl Drop for PropertyValue {
    fn drop(&mut self) {
        unsafe {
            PropVariantClear(self);
        }
    }
}

struct DeviceId(NonNull<u16>);
impl Drop for DeviceId {
    fn drop(&mut self) {
        unsafe { CoTaskMemFree(self.0.as_ptr().cast()) }
    }
}

/// The owning COM allocation must contain a live NUL-terminated UTF-16 string.
unsafe fn wide_string(ptr: *const u16) -> Option<String> {
    if ptr.is_null() {
        return None;
    }
    let mut len = 0;
    while *ptr.add(len) != 0 {
        len += 1;
    }
    String::from_utf16(std::slice::from_raw_parts(ptr, len)).ok()
}

impl Com<Device> {
    fn id(&self) -> Result<String, String> {
        let mut raw = std::ptr::null_mut();
        let problem = tr!(
            "не удалось прочитать идентификатор микрофона.",
            "Could not read the microphone ID."
        );
        let hr = unsafe { (self.methods().id)(self.raw(), &mut raw) };
        Endpoint::Mic.check(hr, problem)?;
        let id = DeviceId(NonNull::new(raw).ok_or(problem)?);
        // IDs are opaque. Do not trim, case-fold or replace malformed UTF-16.
        unsafe { wide_string(id.0.as_ptr()) }
            .filter(|s| !s.is_empty())
            .ok_or_else(|| problem.to_owned())
    }

    fn name(&self) -> Option<String> {
        let properties = unsafe {
            Com::<PropertyStore>::acquire(|out| {
                (self.methods().properties)(self.raw(), STGM_READ, out)
            })
        }
        .ok()?;
        for key in [FRIENDLY_NAME, DESCRIPTION] {
            let mut value = PropertyValue::default();
            let hr = unsafe { (properties.methods().value)(properties.raw(), &key, &mut value) };
            if hr >= 0 && value.vt == VT_LPWSTR {
                if let Some(name) = unsafe { wide_string(value.string) } {
                    let name = name.trim();
                    if !name.is_empty() {
                        return Some(name.to_owned());
                    }
                }
            }
        }
        None
    }

    fn describe(&self) -> Result<Microphone, String> {
        Ok(Microphone {
            id: self.id()?,
            name: self
                .name()
                .unwrap_or_else(|| tr!("Микрофон без имени", "Unnamed microphone").to_owned()),
        })
    }
}

impl Enumerator {
    fn default_device(&self, kind: Endpoint) -> Result<Com<Device>, String> {
        let devices = &self.devices;
        unsafe {
            Com::acquire(|out| {
                (devices.methods().default)(devices.raw(), kind as i32, ROLE_CONSOLE, out)
            })
        }
        .map_err(|hr| {
            kind.error(
                hr,
                tr!(
                    "не удалось выбрать устройство по умолчанию.",
                    "Could not select the default device."
                ),
            )
        })
    }

    // EnumAudioEndpoints filters by both data flow and activation state.
    // Use this same set for listing and strict selection: a stale ID, a
    // disabled microphone or a renderer ID must never activate any input.
    fn inputs(&self) -> Result<impl Iterator<Item = Result<Com<Device>, String>>, String> {
        let devices = &self.devices;
        let problem = tr!(
            "не удалось получить список микрофонов.",
            "Could not list microphones."
        );
        let inputs = unsafe {
            Com::<Collection>::acquire(|out| {
                (devices.methods().enumerate)(
                    devices.raw(),
                    Endpoint::Mic as i32,
                    DEVICE_STATE_ACTIVE,
                    out,
                )
            })
        }
        .map_err(|hr| Endpoint::Mic.error(hr, problem))?;
        let mut count = 0;
        Endpoint::Mic.check(
            unsafe { (inputs.methods().count)(inputs.raw(), &mut count) },
            problem,
        )?;
        Ok((0..count).map(move |i| {
            unsafe { Com::acquire(|out| (inputs.methods().item)(inputs.raw(), i, out)) }
                .map_err(|hr| Endpoint::Mic.error(hr, problem))
        }))
    }

    pub(super) fn resolve(
        &self,
        source: Source<'_>,
        stop: &AtomicBool,
    ) -> Result<Com<Device>, String> {
        let Source::Mic(Some(id)) = source else {
            return self.default_device(source.kind());
        };
        find_input(
            id,
            self.inputs()?.map(|device| {
                check_running(stop)?;
                let device = device?;
                Ok((device.id()?, device))
            }),
        )
    }
}

fn find_input<T>(
    id: &str,
    inputs: impl Iterator<Item = Result<(String, T), String>>,
) -> Result<T, String> {
    for candidate in inputs {
        let (candidate_id, device) = candidate?;
        if id == candidate_id {
            return Ok(device);
        }
    }
    Err(unavailable().into())
}

pub(super) fn unavailable() -> &'static str {
    tr!(
        "Выбранный микрофон недоступен. Подключите его или выберите другой.",
        "The selected microphone is unavailable. Reconnect it or select another microphone."
    )
}

pub fn microphones() -> Result<Vec<Microphone>, String> {
    let enumerator = Enumerator::open()?;
    let mut microphones = enumerator
        .inputs()?
        .map(|device| device?.describe())
        .collect::<Result<Vec<_>, _>>()?;
    // Stable ordering for two identically named microphones after refresh.
    microphones.sort_by_cached_key(|mic| (mic.name.to_lowercase(), mic.id.clone()));
    Ok(microphones)
}

pub fn default_microphone() -> Result<Microphone, String> {
    let enumerator = Enumerator::open()?;
    let device = enumerator.default_device(Endpoint::Mic)?;
    device.describe()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Ask MMDevice for catalog metadata only. In particular do not Activate
    /// an IAudioClient, log names/IDs, or touch any audio samples.
    #[test]
    #[ignore = "requires Windows Audio, reads only the endpoint catalog"]
    fn windows_input_catalog_roundtrip() -> Result<(), String> {
        let inputs = microphones()?;
        let default = default_microphone();
        let e = Enumerator::open()?;
        let stop = AtomicBool::new(false);
        let mut ids = std::collections::HashSet::new();
        for mic in &inputs {
            assert!(!mic.id.is_empty() && !mic.name.trim().is_empty());
            assert!(ids.insert(&mic.id), "duplicate input identifier");
            let selected = e.resolve(Source::Mic(Some(&mic.id)), &stop)?;
            assert!(selected.id()? == mic.id, "different device selected");
        }
        if let Ok(ref value) = default {
            assert!(ids.contains(&value.id), "default input missing in catalog");
            assert!(e.resolve(Source::Mic(None), &stop)?.id()? == value.id);
        } else {
            assert!(
                inputs.is_empty(),
                "cannot resolve the Windows default input"
            );
        }
        eprintln!(
            "Active capture inputs: {}, Windows default: {}",
            inputs.len(),
            default.is_ok()
        );
        Ok(())
    }

    #[test]
    fn selected_id_must_match_an_active_capture_endpoint_exactly() {
        let candidates = || [Ok(("id-a".to_owned(), 1)), Ok(("id-b".to_owned(), 2))].into_iter();
        assert_eq!(find_input("id-b", candidates()).unwrap(), 2);
        for stale in ["", "ID-A", "id-c", "id-b ", "id-b\0other"] {
            assert!(find_input(stale, candidates()).is_err());
        }
        assert!(Source::Mic(None).follows_default());
        assert!(Source::System.follows_default());
        assert!(!Source::Mic(Some("id-a")).follows_default());
    }

    #[test]
    fn endpoint_strings_are_owned_and_preserve_unicode() {
        let mut words: Vec<_> = "Микрофон 🎙\0extra".encode_utf16().collect();
        let name = unsafe { wide_string(words.as_ptr()) }.unwrap();
        words.fill(0);
        assert_eq!(name, "Микрофон 🎙");
        assert!(unsafe { wide_string([0xD800, 0].as_ptr()) }.is_none());
    }
}
