//! Unsigned x64 PE, followed by a fixed manifest and independent raw LZMS
//! blocks in ASSETS order. The manifest contains a format/version marker,
//! the PE SHA-256 and one LE u32 compressed length per block. No paths,
//! allocation sizes or trusted asset hashes come from the overlay.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::ptr;

type Hash = [u8; 32];
// Also included by tools/pack.rs when compiled as a standalone crate.
#[path = "../../ffmpeg_assets.rs"]
mod ffmpeg_assets;
pub(super) use ffmpeg_assets::{ASSETS, GYAN_ASSETS, PINNED};

pub(super) const MAGIC: &[u8; 16] = b"SNIMZO\0MINI91\0V2";
pub(super) const LZMS_RAW: u32 = 5 | (1 << 29);
pub(super) const BLOCK: usize = 4 * 1024 * 1024;
pub(super) const EXTRA: usize = 64 * 1024;
pub(super) const BLOCKS: usize = (ASSETS[0].1 as usize).div_ceil(BLOCK)
    + (ASSETS[1].1 as usize).div_ceil(BLOCK)
    + (ASSETS[2].1 as usize).div_ceil(BLOCK);
const MAX_EXE: u64 = 128 * 1024 * 1024;
const REPARSE: u32 = 0x400;

#[link(name = "cabinet")]
unsafe extern "system" {
    fn CreateDecompressor(algorithm: u32, alloc: *const (), handle: *mut isize) -> i32;
    fn Decompress(
        handle: isize,
        input: *const u8,
        length: usize,
        output: *mut u8,
        capacity: usize,
        written: *mut usize,
    ) -> i32;
    fn CloseDecompressor(handle: isize) -> i32;
}

#[link(name = "bcrypt")]
unsafe extern "system" {
    fn BCryptCreateHash(
        alg: isize,
        out: *mut isize,
        obj: *mut u8,
        size: u32,
        key: *const u8,
        key_size: u32,
        flags: u32,
    ) -> i32;
    fn BCryptHashData(hash: isize, data: *const u8, len: u32, flags: u32) -> i32;
    fn BCryptFinishHash(hash: isize, data: *mut u8, len: u32, flags: u32) -> i32;
    fn BCryptDestroyHash(hash: isize) -> i32;
}

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        tr!(
            "Установщик повреждён или имеет неизвестный формат.",
            "Damaged or unsupported installer."
        ),
    )
}

struct Decoder(isize);

impl Drop for Decoder {
    fn drop(&mut self) {
        unsafe { CloseDecompressor(self.0) };
    }
}

struct Sha256(isize);

impl Drop for Sha256 {
    fn drop(&mut self) {
        unsafe { BCryptDestroyHash(self.0) };
    }
}

impl Sha256 {
    fn check(status: i32) -> io::Result<()> {
        if status < 0 {
            return Err(io::Error::other(trf!(
                "Не удалось проверить SHA-256 (код {status:#x}).",
                "Could not compute SHA-256 (code {status:#x})."
            )));
        }
        Ok(())
    }

    fn new() -> io::Result<Self> {
        // Windows 10+ pseudo-handle, never closed. BCrypt owns the hash
        // object buffer until the hash handle is destroyed.
        const BCRYPT_SHA256_ALG_HANDLE: isize = 0x41;
        let mut handle = 0;
        Self::check(unsafe {
            BCryptCreateHash(
                BCRYPT_SHA256_ALG_HANDLE,
                &mut handle,
                ptr::null_mut(),
                0,
                ptr::null(),
                0,
                0,
            )
        })?;
        Ok(Self(handle))
    }

    fn update(&self, bytes: &[u8]) -> io::Result<()> {
        // Callers supply at most one fixed-size block per update.
        Self::check(unsafe { BCryptHashData(self.0, bytes.as_ptr(), bytes.len() as u32, 0) })
    }

    fn finish(self) -> io::Result<Hash> {
        let mut hash = [0; 32];
        Self::check(unsafe { BCryptFinishHash(self.0, hash.as_mut_ptr(), 32, 0) })?;
        Ok(hash)
    }
}

pub(super) fn digest(input: &mut impl Read) -> Result<Hash, String> {
    let hash = Sha256::new().map_err(|e| e.to_string())?;
    let mut buffer = vec![0; 256 * 1024];
    loop {
        let n = input.read(&mut buffer).map_err(|e| e.to_string())?;
        if n == 0 {
            return hash.finish().map_err(|e| e.to_string());
        }
        hash.update(&buffer[..n]).map_err(|e| e.to_string())?;
    }
}

fn allowed(path: &Path) -> bool {
    path.is_absolute()
        && !path.components().any(|c| {
            c == std::path::Component::ParentDir
                || c.as_os_str().eq_ignore_ascii_case("0_SBX_FOLDER")
        })
}

pub(super) fn locked(path: &Path) -> io::Result<File> {
    if !allowed(path) {
        return Err(invalid());
    }
    let file = OpenOptions::new()
        .read(true)
        .share_mode(1) // FILE_SHARE_READ. No modification during extraction.
        .custom_flags(0x0020_0000) // FILE_FLAG_OPEN_REPARSE_POINT
        .open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.file_attributes() & REPARSE != 0 {
        return Err(invalid());
    }
    Ok(file)
}

// Derive the boundary from the PE itself. A truncated or damaged overlay
// must never silently turn a bundled installer into a plain --install.
pub(super) fn image_size(input: &mut (impl Read + Seek)) -> io::Result<u64> {
    input.rewind()?;
    let mut dos = [0; 64];
    input.read_exact(&mut dos)?;
    let pe = u32::from_le_bytes(dos[60..64].try_into().unwrap()) as u64;
    if &dos[..2] != b"MZ" || !(64..=1024 * 1024).contains(&pe) {
        return Err(invalid());
    }
    input.seek(SeekFrom::Start(pe))?;
    let mut header = [0; 24 + 240]; // Signature, COFF, PE32+ optional header.
    input.read_exact(&mut header)?;
    let sections = u16::from_le_bytes([header[6], header[7]]);
    if &header[..6] != b"PE\0\0\x64\x86"
        || !(1..=96).contains(&sections)
        || header[20..22] != 240u16.to_le_bytes()
        || header[24..26] != 0x20bu16.to_le_bytes()
    {
        return Err(invalid());
    }
    let mut end = 0;
    for _ in 0..sections {
        let mut section = [0; 40];
        input.read_exact(&mut section)?;
        let len = u32::from_le_bytes(section[16..20].try_into().unwrap()) as u64;
        let start = u32::from_le_bytes(section[20..24].try_into().unwrap()) as u64;
        end = end.max(start + len);
    }
    if !(1024..=MAX_EXE).contains(&end) || end < input.stream_position()? {
        return Err(invalid());
    }
    Ok(end)
}

struct Manifest {
    image: u64,
    hash: Hash,
    lengths: [u32; BLOCKS],
}

impl Manifest {
    fn read(input: &mut (impl Read + Seek)) -> io::Result<Option<Self>> {
        let image = image_size(input)?;
        let total = input.seek(SeekFrom::End(0))?;
        if total == image {
            return Ok(None);
        }
        input.seek(SeekFrom::Start(image))?;
        let mut marker = [0; MAGIC.len()];
        input.read_exact(&mut marker)?;
        if &marker != MAGIC {
            return Err(invalid());
        }
        let mut hash = [0; 32];
        input.read_exact(&mut hash)?;
        let mut lengths = [0; BLOCKS];
        let mut sizes = lengths.iter_mut();
        let mut body = 0u64;
        for (_, bytes, _) in ASSETS {
            for start in (0..bytes as usize).step_by(BLOCK) {
                let mut len = [0; 4];
                input.read_exact(&mut len)?;
                let n = u32::from_le_bytes(len);
                if n == 0 || n as usize > BLOCK.min(bytes as usize - start) + EXTRA {
                    return Err(invalid());
                }
                *sizes.next().ok_or_else(invalid)? = n;
                body += u64::from(n);
            }
        }
        if sizes.next().is_some() || input.stream_position()? + body != total {
            return Err(invalid());
        }
        Ok(Some(Self {
            image,
            hash,
            lengths,
        }))
    }
}

/// Used by both the installer and the standalone, non-executing verifier.
/// The callback receives the PE (index 0), then each pinned asset in order.
pub(super) fn extract(
    input: &mut File,
    mut emit: impl FnMut(usize, &[u8]) -> io::Result<()>,
) -> io::Result<bool> {
    let Some(manifest) = Manifest::read(input)? else {
        return Ok(false);
    };
    if !PINNED {
        return Err(invalid());
    }
    let body = input.stream_position()?;
    input.rewind()?;
    let mut handle = 0;
    if unsafe { CreateDecompressor(LZMS_RAW, ptr::null(), &mut handle) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let decoder = Decoder(handle);
    let mut packed = vec![0; BLOCK + EXTRA];
    let mut raw = vec![0; BLOCK];
    let mut sizes = manifest.lengths.into_iter();
    let image = ("snimzo.exe", manifest.image, manifest.hash);
    for (index, (_, bytes, expected)) in std::iter::once(image).chain(ASSETS).enumerate() {
        if index == 1 {
            input.seek(SeekFrom::Start(body))?;
        }
        let hash = Sha256::new()?;
        for start in (0..bytes as usize).step_by(BLOCK) {
            let chunk = &mut raw[..BLOCK.min(bytes as usize - start)];
            if index == 0 {
                input.read_exact(chunk)?;
            } else {
                let size = sizes.next().ok_or_else(invalid)? as usize;
                input.read_exact(&mut packed[..size])?;
                let mut written = 0;
                let ok = unsafe {
                    Decompress(
                        decoder.0,
                        packed.as_ptr(),
                        size,
                        chunk.as_mut_ptr(),
                        chunk.len(),
                        &mut written,
                    )
                };
                if ok == 0 || written != chunk.len() {
                    return Err(invalid());
                }
            }
            hash.update(chunk)?;
            emit(index, chunk)?;
        }
        if hash.finish()? != expected {
            return Err(invalid());
        }
    }
    Ok(true)
}

pub(super) fn present(source: &Path) -> Result<bool, String> {
    locked(source)
        .and_then(|mut file| Manifest::read(&mut file))
        .and_then(|manifest| match manifest {
            None => Ok(false),
            Some(_) if PINNED => Ok(true),
            Some(_) => Err(invalid()),
        })
        .map_err(|e| {
            trf!(
                "Не удалось проверить установщик. {e}",
                "Could not check the installer. {e}"
            )
        })
}

// Keep all four files locked until their hashes are verified. On failure
// remove only the names successfully created by this call, never a tree.
#[derive(Default)]
struct Staging(Vec<(PathBuf, File)>);

impl Drop for Staging {
    fn drop(&mut self) {
        for (path, file) in self.0.drain(..) {
            drop(file);
            let _ = fs::remove_file(path);
        }
    }
}

fn stage(source: &Path, folder: &Path) -> io::Result<bool> {
    if !allowed(folder) {
        return Err(invalid());
    }
    let meta = folder.symlink_metadata()?;
    if !meta.is_dir() || meta.file_attributes() & REPARSE != 0 || !allowed(&folder.canonicalize()?)
    {
        return Err(invalid());
    }
    let mut staged = Staging::default();
    let mut input = locked(source)?;
    let bundled = extract(&mut input, |index, bytes| {
        if index == staged.0.len() {
            let name = if index == 0 {
                "snimzo.exe"
            } else {
                ASSETS[index - 1].0
            };
            let path = folder.join(name);
            let file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .share_mode(0)
                .open(&path)?;
            staged.0.push((path, file));
        }
        staged.0[index].1.write_all(bytes)
    })?;
    for (_, file) in &staged.0 {
        file.sync_all()?;
    }
    staged.0.clear();
    Ok(bundled)
}

pub(super) fn unpack(source: &Path, folder: &Path) -> Result<bool, String> {
    stage(source, folder).map_err(|e| {
        trf!(
            "Не удалось распаковать установщик. {e}",
            "Could not extract the installer. {e}"
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn image() -> Vec<u8> {
        let mut pe = vec![0; 1024];
        pe[..2].copy_from_slice(b"MZ");
        pe[60..64].copy_from_slice(&64u32.to_le_bytes());
        pe[64..72].copy_from_slice(b"PE\0\0\x64\x86\x01\x00");
        pe[84..86].copy_from_slice(&240u16.to_le_bytes());
        pe[88..90].copy_from_slice(&0x20bu16.to_le_bytes());
        let section = 64 + 24 + 240;
        pe[section + 16..section + 20].copy_from_slice(&512u32.to_le_bytes());
        pe[section + 20..section + 24].copy_from_slice(&512u32.to_le_bytes());
        pe
    }

    fn parse(bytes: &[u8]) -> io::Result<Option<Manifest>> {
        Manifest::read(&mut Cursor::new(bytes))
    }

    fn with_manifest(mut bytes: Vec<u8>) -> Vec<u8> {
        bytes.extend_from_slice(MAGIC);
        bytes.extend_from_slice(&[0; 32]);
        for _ in 0..BLOCKS {
            bytes.extend_from_slice(&1u32.to_le_bytes());
        }
        bytes.extend_from_slice(&[0; BLOCKS]);
        bytes
    }

    #[test]
    fn only_a_bare_pe_is_allowed_without_a_manifest() {
        let mut bytes = image();
        assert!(parse(&bytes).unwrap().is_none());
        assert!(parse(&bytes[..1023]).is_err());
        bytes.extend_from_slice(MAGIC);
        assert!(parse(&bytes).is_err());
        let table = bytes.len() + 32;
        let mut bytes = with_manifest(image());
        assert_eq!(parse(&bytes).unwrap().unwrap().image, 1024);
        assert!(parse(&bytes[..bytes.len() - 1]).is_err());
        bytes.push(0);
        assert!(parse(&bytes).is_err());
        bytes.pop();
        for len in [0, u32::MAX] {
            bytes[table..table + 4].copy_from_slice(&len.to_le_bytes());
            assert!(parse(&bytes).is_err());
        }
        bytes[table..table + 4].copy_from_slice(&1u32.to_le_bytes());
        bytes[1024] ^= 1;
        assert!(parse(&bytes).is_err());
    }

    #[test]
    fn setup_payload_is_tagged_for_this_product_only() {
        assert_eq!(MAGIC, b"SNIMZO\0MINI91\0V2");
        let mut bytes = with_manifest(image());
        bytes[1024..1040].copy_from_slice(b"SNIMZO\0GYAN91\0V1");
        assert!(parse(&bytes).is_err());
        bytes[1024..1030].copy_from_slice(b"LEGACY");
        assert!(parse(&bytes).is_err());
    }

    #[test]
    fn only_a_fully_pinned_minimal_package_is_installable() {
        assert_eq!(
            ASSETS.map(|file| file.0),
            ["ffmpeg.exe", "LICENSE", "README.txt"]
        );
        assert_eq!(ASSETS.map(|file| file.0), GYAN_ASSETS.map(|file| file.0));
        assert_eq!(PINNED, ASSETS.iter().all(|asset| asset.2 != [0; 32]));
        assert!(GYAN_ASSETS.iter().all(|asset| asset.2 != [0; 32]));
        assert_ne!(ASSETS[0].2, GYAN_ASSETS[0].2);
        assert_eq!(
            BLOCKS,
            ASSETS
                .iter()
                .map(|asset| (asset.1 as usize).div_ceil(BLOCK))
                .sum::<usize>()
        );
    }

    #[test]
    fn valid_pe_headers_must_fit_the_image_size_limit() {
        let mut pe = image();
        pe[64 + 24 + 240 + 16..64 + 24 + 240 + 20].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(image_size(&mut Cursor::new(pe)).is_err());
        let mut pe = image();
        pe[60..64].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(image_size(&mut Cursor::new(pe)).is_err());
    }

    #[test]
    fn a_bad_image_digest_discards_only_our_staged_files() {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir =
            std::env::temp_dir().join(format!("snimzo-bundle-{}-{stamp}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let source = dir.join("synthetic.bin");
        let destination = dir.join("snimzo.exe");
        fs::write(&source, image()).unwrap();
        assert!(!present(&source).unwrap());
        assert!(!unpack(&source, &dir).unwrap());
        fs::write(&source, with_manifest(image())).unwrap();
        if PINNED {
            assert!(present(&source).unwrap());
        } else {
            assert!(present(&source).is_err());
        }
        assert!(unpack(&source, &dir).is_err());
        assert!(!destination.exists());
        fs::write(&destination, b"existing").unwrap();
        assert!(unpack(&source, &dir).is_err());
        assert_eq!(fs::read(&destination).unwrap(), b"existing");
        fs::remove_file(destination).unwrap();
        fs::remove_file(source).unwrap();
        fs::remove_dir(dir).unwrap();
    }
}
