//! A single private, atomically replaced file. Never store audio permissions.
type Records = (Option<Vec<u8>>, Option<[u8; 16]>);
#[cfg(test)]
thread_local! { static MEMORY:std::cell::RefCell<Records>=const {std::cell::RefCell::new((None,None))}; }
#[cfg(not(test))]
fn parent() -> Result<std::path::PathBuf, String> {
    #[cfg(target_os = "linux")]
    let parent = std::env::var_os("XDG_CONFIG_HOME")
        .map(std::path::PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or(super::home()?.join(".config"));
    #[cfg(target_os = "macos")]
    let parent = super::home()?.join("Library/Application Support");
    Ok(parent.join("Snimzo"))
}

fn decode(data: &[u8]) -> Option<Records> {
    if data.len() < 24 || &data[..4] != b"SNZ1" {
        return None;
    }
    let n = u32::from_le_bytes(data[4..8].try_into().ok()?) as usize;
    if n > 65_534 || data.len() != 24 + n {
        return None;
    }
    let video: [u8; 16] = data[8..24].try_into().ok()?;
    if video != [0; 16] {
        crate::video::Settings::decode_profile(video)?;
    }
    if n > 0 {
        crate::preferences::Preferences::decode(&data[24..])?;
    }
    Some((
        (n > 0).then(|| data[24..].to_vec()),
        (video != [0; 16]).then_some(video),
    ))
}

fn encode(ui: Option<&[u8]>, video: Option<[u8; 16]>) -> Vec<u8> {
    let ui = ui.unwrap_or_default();
    let mut bytes = Vec::with_capacity(24 + ui.len());
    bytes.extend(b"SNZ1");
    bytes.extend((ui.len() as u32).to_le_bytes());
    bytes.extend(video.unwrap_or_default());
    bytes.extend(ui);
    bytes
}

fn read() -> Result<Records, String> {
    #[cfg(test)]
    return Ok(MEMORY.with_borrow(Clone::clone));
    #[cfg(not(test))]
    {
        use std::{fs::File, io::Read};
        let path = parent()?.join("preferences");
        let mut data = Vec::new();
        match File::open(path) {
            Ok(f) => {
                f.take(65_559)
                    .read_to_end(&mut data)
                    .map_err(|e| e.to_string())?;
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok((None, None)),
            Err(e) => return Err(e.to_string()),
        }
        decode(&data).ok_or_else(|| {
            tr!(
                "Не удалось прочитать файл настроек.",
                "Could not read the settings file."
            )
            .to_owned()
        })
    }
}
pub fn load() -> Result<Option<Vec<u8>>, String> {
    read().map(|r| r.0)
}
pub fn load_video_profile() -> Result<Option<[u8; 16]>, String> {
    read().map(|r| r.1)
}
#[cfg(test)]
pub fn save_video_profile(profile: Option<[u8; 16]>) -> Result<(), String> {
    store(load()?, profile)
}

pub fn store(profile: Option<Vec<u8>>, video: Option<[u8; 16]>) -> Result<(), String> {
    let data = encode(profile.as_deref(), video);
    let parsed = decode(&data)
        .ok_or_else(|| tr!("Ошибка параметров.", "Invalid preferences.").to_string())?;
    if parsed.0 != profile || parsed.1 != video {
        return Err(tr!("Проверьте параметры.", "Check the preferences.").into());
    }
    #[cfg(test)]
    MEMORY.set(parsed);
    #[cfg(not(test))]
    {
        use std::{
            fs,
            io::Write,
            os::unix::fs::{DirBuilderExt, OpenOptionsExt},
        };
        let dir = parent()?;
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&dir)
            .map_err(|e| e.to_string())?;
        let path = dir.join("preferences");
        let stage = dir.join(format!(
            ".preferences-{}-{}",
            std::process::id(),
            super::timestamped_stem()
        ));
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&stage)
            .map_err(|e| e.to_string())?;
        let result = file
            .write_all(&data)
            .and_then(|_| file.sync_all())
            .and_then(|_| fs::rename(&stage, path));
        if let Err(e) = result {
            let _ = fs::remove_file(&stage);
            return Err(e.to_string());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn header_length_and_record_types_are_checked() {
        let mut empty = super::encode(None, None);
        assert!(super::decode(&empty).is_some());
        for len in 0..empty.len() {
            assert!(super::decode(&empty[..len]).is_none());
        }
        empty[8] = 3;
        assert!(super::decode(&empty).is_none());
        empty[4..8].fill(255);
        assert!(super::decode(&empty).is_none());
    }
}
