//! Portal results are read-only input. Do not remove, move or overwrite them.
use super::{memory_error, pixel_count, MAX_BYTES};
use std::{
    ffi::OsString,
    fs::{self, OpenOptions},
    io::Read,
    os::unix::{
        ffi::OsStringExt,
        fs::{MetadataExt, OpenOptionsExt},
    },
    path::{Component, PathBuf},
};

const O_NOFOLLOW: i32 = 0o400000;
const O_NONBLOCK: i32 = 0o4000;
const HEADER: usize = 33;

fn invalid() -> &'static str {
    tr!(
        "Портал не вернул подходящий локальный PNG-файл.",
        "The portal did not return a valid local PNG file."
    )
}

fn local_path(uri: &str) -> Option<PathBuf> {
    if uri.len() > 16_384 || uri.contains(['?', '#']) {
        return None;
    }
    let path = uri
        .strip_prefix("file://localhost")
        .or_else(|| uri.strip_prefix("file://"))?;
    if !path.starts_with('/') || path.starts_with("//") {
        return None;
    }
    let mut decoded = Vec::with_capacity(path.len());
    let mut bytes = path.bytes();
    while let Some(mut byte) = bytes.next() {
        if byte == b'%' {
            let digit = |b: u8| (b as char).to_digit(16).map(|d| d as u8);
            byte = (digit(bytes.next()?)? << 4) | digit(bytes.next()?)?;
            if byte == b'/' {
                return None;
            }
        }
        if byte.is_ascii_control() {
            return None;
        }
        decoded.push(byte);
    }
    let path = PathBuf::from(OsString::from_vec(decoded));
    if !path.is_absolute()
        || path.components().any(|c| matches!(c, Component::ParentDir))
        || ["/dev", "/sys", "/proc"]
            .iter()
            .any(|p| path.starts_with(p))
    {
        return None;
    }
    Some(path)
}

fn validate_header(header: &[u8; HEADER]) -> Result<(), String> {
    if &header[..16] != b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR" {
        return Err(invalid().into());
    }
    let width = u32::from_be_bytes(header[16..20].try_into().unwrap());
    let height = u32::from_be_bytes(header[20..24].try_into().unwrap());
    pixel_count(width, height)?;
    Ok(())
}

pub(super) fn read(uri: &str) -> Result<Vec<u8>, String> {
    let path = local_path(uri).ok_or_else(invalid)?;
    let before = fs::symlink_metadata(&path).map_err(|_| invalid())?;
    if !before.is_file() || !(HEADER as u64..=MAX_BYTES as u64).contains(&before.len()) {
        return Err(invalid().into());
    }
    // A replacement symlink or FIFO must not redirect or hang the capture.
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(O_NOFOLLOW | O_NONBLOCK)
        .open(path)
        .map_err(|_| invalid())?;
    let after = file.metadata().map_err(|_| invalid())?;
    if !after.is_file()
        || after.dev() != before.dev()
        || after.ino() != before.ino()
        || after.len() != before.len()
    {
        return Err(invalid().into());
    }
    let mut header = [0; HEADER];
    file.read_exact(&mut header).map_err(|_| invalid())?;
    validate_header(&header)?;
    let mut data = Vec::new();
    data.try_reserve_exact(after.len() as usize + 1)
        .map_err(|_| memory_error())?;
    data.extend_from_slice(&header);
    file.take(after.len() - HEADER as u64 + 1)
        .read_to_end(&mut data)
        .map_err(|_| invalid())?;
    if data.len() as u64 != after.len() {
        return Err(invalid().into());
    }
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn portal_uri_must_be_local_and_unambiguous() {
        assert_eq!(
            local_path("file:///run/user/1000/doc/abc/Test%20%231.png").unwrap(),
            PathBuf::from("/run/user/1000/doc/abc/Test #1.png")
        );
        assert!(local_path("file://localhost/tmp/screen.png").is_some());
        for uri in [
            "https://example.test/shot.png",
            "file://host/a.png",
            "file://localhost.bad/a.png",
            "file:////host/file",
            "file:///tmp/%2e%2e/a",
            "file:///tmp/%2Ftest",
            "file:///tmp/x%00.png",
            "file:///proc/self/mem",
            "file:///tmp/bad%3",
            "file:///tmp/a#b",
        ] {
            assert!(local_path(uri).is_none(), "{uri}");
        }
    }

    #[test]
    fn bounds_checked_before_allocating_for_a_portal_image() {
        let mut header = [0; HEADER];
        assert!(validate_header(&header).is_err());
        header[..16].copy_from_slice(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR");
        header[16..20].copy_from_slice(&3840u32.to_be_bytes());
        header[20..24].copy_from_slice(&2160u32.to_be_bytes());
        validate_header(&header).unwrap();
        header[16..24].fill(255);
        assert!(validate_header(&header).is_err());
    }
}
