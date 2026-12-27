//! Store the UI and encoding profiles together in one rollback journal.
//! Tests have an isolated in-memory backend and never open HKCU.
use super::setup;
use setup::{
    registry::{self, Journal, Value},
    VIDEO_KEY, VIDEO_NAME,
};

const NAME: &str = "PreferencesV1";
#[cfg(test)]
thread_local! {
    static MEMORY: std::cell::RefCell<Option<Vec<u8>>> = const { std::cell::RefCell::new(None) };
}

pub fn load() -> Result<Option<Vec<u8>>, String> {
    #[cfg(test)]
    return Ok(MEMORY.with_borrow(Clone::clone));

    #[cfg(not(test))]
    registry::get(VIDEO_KEY, NAME)?
        .map(|v| {
            v.as_bytes()
                .filter(|data| data.starts_with(b"SNP1"))
                .map(<[u8]>::to_vec)
                .ok_or_else(|| {
                    tr!(
                        "Неизвестная версия настроек. Существующее значение сохранено.",
                        "Unknown preference version. The original value has been preserved."
                    )
                    .into()
                })
        })
        .transpose()
}

pub fn store(profile: Option<Vec<u8>>, video: Option<[u8; 16]>) -> Result<(), String> {
    #[cfg(test)]
    {
        setup::save_video_profile(video)?;
        MEMORY.set(profile);
    }
    #[cfg(not(test))]
    {
        let before = load()?;
        let old_video = setup::load_video_profile()?;
        let mut changes = Journal::default();
        changes.stage(
            VIDEO_KEY,
            NAME,
            before.as_deref().map(Value::binary),
            profile.as_deref().map(Value::binary),
        );
        changes.stage(
            VIDEO_KEY,
            VIDEO_NAME,
            old_video.as_ref().map(|b| Value::binary(b)),
            video.as_ref().map(|b| Value::binary(b)),
        );
        changes.apply()?;
        changes.commit();
    }
    Ok(())
}

// Use the same decoders as the app. A prefix alone cannot establish that a
// stale value contains a valid profile. Preserve unknown or conflicting data
// in the previous location and never replace newer Snimzo settings.
fn transferable(name: &str, old: &Value, current: Option<&Value>) -> bool {
    if current.is_some_and(|value| value != old) {
        return false;
    }
    match name {
        NAME => old
            .as_bytes()
            .and_then(crate::preferences::Preferences::decode)
            .is_some(),
        VIDEO_NAME => old
            .as_binary::<16>()
            .and_then(crate::video::Settings::decode_profile)
            .is_some(),
        _ => false,
    }
}

pub(in crate::windows) fn stage_migration(
    journal: &mut Journal,
    old_key: &'static str,
    retiring: bool,
) -> Result<bool, String> {
    let mut moved = false;
    for name in [NAME, VIDEO_NAME] {
        let Some(old) = registry::get(old_key, name)? else {
            continue;
        };
        let current = registry::get(VIDEO_KEY, name)?;
        if transferable(name, &old, current.as_ref()) {
            journal.stage(VIDEO_KEY, name, current, Some(old.clone()));
            if retiring {
                journal.stage(old_key, name, Some(old), None);
                moved = true;
            }
        }
    }
    Ok(moved)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migration_only_moves_valid_profiles_without_overwriting_newer_values() {
        let ui = Value::binary(b"SNP1\x02\x01\x01\x00\x5a\x00");
        let bytes = crate::video::Settings {
            scale: 25,
            ..Default::default()
        }
        .defaults_payload()
        .unwrap()
        .unwrap();
        let video = Value::binary(&bytes);
        for (name, value) in [(NAME, ui), (VIDEO_NAME, video)] {
            assert!(transferable(name, &value, None));
            assert!(transferable(name, &value, Some(&value)));
            assert!(!transferable(name, &value, Some(&Value::dword(1))));
            assert!(!transferable("Other", &value, None));
            assert!(!transferable(name, &Value::binary(b"SNP1"), None));
            assert!(!transferable(name, &Value::binary(b"SNV1"), None));
            assert!(!transferable(name, &Value::string("SNP1"), None));
        }
    }
}
