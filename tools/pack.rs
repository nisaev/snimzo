//! rustc --edition 2021 -O tools/pack.rs -o target/pack.exe
//! pack.exe pack|verify SNIMZO.EXE FFMPEG-9.1-MINIMAL SETUP.EXE
//! pack.exe export-encoder SETUP.EXE NEW-OUTPUT-DIRECTORY
//! The minimal package must contain bin/ffmpeg.exe, LICENSE and README.txt.
//! The commands read inputs as data only. Verification streams the actual
//! installer decoder into byte comparisons without writing extracted files.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::ptr;

macro_rules! tr {
    ($ru:literal, $en:literal $(,)?) => {
        $en
    };
}
macro_rules! trf {
    ($ru:literal, $en:literal $(, $arg:expr)* $(,)?) => { format!($en $(, $arg)*) };
}

#[allow(dead_code)]
#[path = "../src/windows/setup/bundle.rs"]
mod bundle;
use bundle::{BLOCK, BLOCKS, EXTRA, LZMS_RAW, MAGIC};
pub(crate) const ASSETS: [(&str, u64, [u8; 32]); 3] = bundle::ASSETS;

pub(crate) fn locked(path: &Path) -> io::Result<File> {
    bundle::locked(&checked(path)?)
}

pub(crate) fn sha256(input: &mut impl Read) -> io::Result<[u8; 32]> {
    bundle::digest(input).map_err(io::Error::other)
}

#[link(name = "cabinet")]
unsafe extern "system" {
    fn CreateCompressor(algorithm: u32, alloc: *const (), handle: *mut isize) -> i32;
    fn SetCompressorInformation(handle: isize, class: u32, size: *const u32, len: usize) -> i32;
    fn Compress(
        handle: isize,
        input: *const u8,
        length: usize,
        output: *mut u8,
        capacity: usize,
        written: *mut usize,
    ) -> i32;
    fn CloseCompressor(handle: isize) -> i32;
}

struct Compressor(isize);

impl Drop for Compressor {
    fn drop(&mut self) {
        unsafe { CloseCompressor(self.0) };
    }
}

pub(crate) fn checked(path: &Path) -> io::Result<PathBuf> {
    let path = std::path::absolute(path)?;
    for ancestor in path.ancestors().collect::<Vec<_>>().into_iter().rev() {
        if ancestor
            .file_name()
            .is_some_and(|s| s.eq_ignore_ascii_case("0_SBX_FOLDER"))
            || ancestor.symlink_metadata()?.file_attributes() & 0x400 != 0
        {
            return Err(io::Error::other(format!("Refused path {}", path.display())));
        }
    }
    Ok(path)
}

pub(crate) fn originals(app: &Path, root: &Path) -> io::Result<Vec<File>> {
    if !bundle::PINNED {
        return Err(io::Error::other(
            "FFmpeg 9.1 minimal is disabled. Set the three reviewed ASSETS sizes and SHA-256 pins in src/ffmpeg_assets.rs and rebuild both Snimzo and pack.exe.",
        ));
    }
    let mut exe = locked(app)?;
    if bundle::image_size(&mut exe)? != exe.metadata()?.len() {
        return Err(io::Error::other(
            "Expected an unsigned x64 PE without an overlay",
        ));
    }
    let mut files = vec![exe];
    for (name, size, hash) in ASSETS {
        let path = if name == "ffmpeg.exe" {
            root.join("bin")
        } else {
            root.to_owned()
        };
        let mut file = locked(&path.join(name))?;
        let length = file.metadata()?.len();
        if name == "ffmpeg.exe" && length == bundle::GYAN_ASSETS[0].1 && length != size {
            return Err(io::Error::other(
                "Expected Snimzo FFmpeg 9.1 minimal. The Gyan Full package is for compatibility only.",
            ));
        }
        if length != size || sha256(&mut file)? != hash {
            return Err(io::Error::other(format!(
                "Wrong size or SHA-256 for {name}"
            )));
        }
        files.push(file);
    }
    Ok(files)
}

pub(crate) fn pack(
    files: &mut [File],
    output: &mut File,
    mut progress: impl FnMut(usize, usize) -> io::Result<()>,
) -> io::Result<()> {
    let mut handle = 0;
    if unsafe { CreateCompressor(LZMS_RAW, ptr::null(), &mut handle) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let compressor = Compressor(handle);
    if unsafe { SetCompressorInformation(compressor.0, 1, &(BLOCK as u32), size_of::<u32>()) } == 0
    {
        return Err(io::Error::other(format!(
            "LZMS block size: {}",
            io::Error::last_os_error()
        )));
    }
    let (app, assets) = files.split_first_mut().unwrap();
    app.rewind()?;
    let image_hash = sha256(app)?;
    app.rewind()?;
    io::copy(app, output)?;
    output.write_all(MAGIC)?;
    output.write_all(&image_hash)?;
    let table = output.stream_position()?;
    output.write_all(&[0; BLOCKS * 4])?;
    let mut lengths = Vec::with_capacity(BLOCKS);
    let mut packed = vec![0; BLOCK + EXTRA];
    let mut raw = vec![0; BLOCK];
    for (file, (name, size, _)) in assets.iter_mut().zip(ASSETS) {
        file.rewind()?;
        let before = output.stream_position()?;
        for start in (0..size as usize).step_by(BLOCK) {
            let chunk = &mut raw[..BLOCK.min(size as usize - start)];
            file.read_exact(chunk)?;
            let mut n = 0;
            let ok = unsafe {
                Compress(
                    compressor.0,
                    chunk.as_ptr(),
                    chunk.len(),
                    packed.as_mut_ptr(),
                    chunk.len() + EXTRA,
                    &mut n,
                )
            };
            if ok == 0 {
                return Err(io::Error::other(format!(
                    "LZMS compression: {}",
                    io::Error::last_os_error()
                )));
            }
            if n == 0 || n > chunk.len() + EXTRA {
                return Err(io::Error::other("Unexpected LZMS block size"));
            }
            output.write_all(&packed[..n])?;
            lengths.push(n as u32);
            progress(lengths.len(), BLOCKS)?;
        }
        println!(
            "{name}: {size} -> {} bytes",
            output.stream_position()? - before
        );
    }
    if lengths.len() != BLOCKS {
        return Err(io::Error::other("Wrong LZMS block count"));
    }
    output.seek(SeekFrom::Start(table))?;
    for length in lengths {
        output.write_all(&length.to_le_bytes())?;
    }
    output.sync_all()
}

pub(crate) fn verify(files: &mut [File], setup: &mut File) -> io::Result<()> {
    for file in files.iter_mut() {
        file.rewind()?;
    }
    let mut expected = vec![0; BLOCK];
    let bundled = bundle::extract(setup, |index, bytes| {
        let chunk = &mut expected[..bytes.len()];
        files[index].read_exact(chunk)?;
        if chunk != bytes {
            return Err(io::Error::other(format!(
                "Content mismatch in file {index}"
            )));
        }
        Ok(())
    })?;
    if !bundled {
        return Err(io::Error::other("Missing installer overlay"));
    }
    for file in files {
        if file.stream_position()? != file.metadata()?.len() {
            return Err(io::Error::other("Incomplete extraction"));
        }
    }
    println!(
        "Verified all four files byte-for-byte, installer {} bytes",
        setup.metadata()?.len()
    );
    Ok(())
}

/// Export only a verified recording package for an offline rebuild. The input
/// stays locked for both passes. Never write the untrusted PE from the setup.
fn export_encoder(source: &Path, directory: &Path) -> io::Result<()> {
    let mut setup = locked(source)?;
    if !bundle::extract(&mut setup, |_, _| Ok(()))? {
        return Err(io::Error::other("Missing installer payload"));
    }
    let directory = std::path::absolute(directory)?;
    if directory
        .file_name()
        .is_none_or(|name| name.eq_ignore_ascii_case("0_SBX_FOLDER"))
    {
        return Err(io::Error::other("Invalid output directory"));
    }
    checked(
        directory
            .parent()
            .ok_or_else(|| io::Error::other("Missing parent"))?,
    )?;
    fs::create_dir(&directory)?;
    let dir = checked(&directory)?;
    fs::create_dir(dir.join("bin"))?;
    let bin = checked(&dir.join("bin"))?;
    let targets = [
        bin.join(ASSETS[0].0),
        dir.join(ASSETS[1].0),
        dir.join(ASSETS[2].0),
    ];
    let mut files = Vec::new();
    setup.rewind()?;
    let result = bundle::extract(&mut setup, |index, bytes| {
        if index > 0 {
            if index > files.len() {
                files.push(
                    OpenOptions::new()
                        .write(true)
                        .share_mode(0)
                        .create_new(true)
                        .open(&targets[index - 1])?,
                );
            }
            files[index - 1].write_all(bytes)?;
        }
        Ok(())
    });
    if !result? || files.len() != 3 {
        return Err(io::Error::other("Missing verified encoder"));
    }
    for file in files {
        file.sync_all()?;
    }
    Ok(())
}

fn main() -> io::Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if args.len() == 3 && args[0] == "export-encoder" {
        return export_encoder(Path::new(&args[1]), Path::new(&args[2]));
    }
    if args.len() != 4 || !(args[0] == "pack" || args[0] == "verify") {
        return Err(io::Error::other(
            "Usage: pack.exe pack|verify SNIMZO.EXE FFMPEG-9.1-MINIMAL SETUP.EXE\n       pack.exe export-encoder SETUP.EXE NEW-OUTPUT-DIRECTORY",
        ));
    }
    let mut files = originals(Path::new(&args[1]), Path::new(&args[2]))?;
    let setup = std::path::absolute(&args[3])?;
    if args[0] == "verify" {
        return verify(&mut files, &mut locked(&setup)?);
    }
    checked(
        setup
            .parent()
            .ok_or_else(|| io::Error::other("Invalid output path"))?,
    )?;
    let mut output = OpenOptions::new()
        .read(true)
        .write(true)
        .share_mode(0)
        .create_new(true)
        .open(&setup)?;
    let result =
        pack(&mut files, &mut output, |_, _| Ok(())).and_then(|_| verify(&mut files, &mut output));
    if result.is_err() {
        drop(output);
        let _ = fs::remove_file(setup);
    }
    result
}
