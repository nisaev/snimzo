// SPDX-License-Identifier: MIT
//! Run from the Snimzo repository root. Uses an already populated Cargo cache.
//! rustc --edition 2021 tools/notices.rs -o target/notices
//! target/notices x86_64-pc-windows-msvc [--check]
//! target/notices x86_64-unknown-linux-gnu [--check]

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::{env, fs};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
type Packages = BTreeMap<(String, String), String>;

fn packages(target: &str) -> Result<Packages> {
    let output = Command::new(env::var_os("CARGO").unwrap_or_else(|| "cargo".into()))
        .args([
            "tree",
            "--locked",
            "--frozen",
            "--edges",
            "normal",
            "--prefix",
            "none",
            "--color",
            "never",
            "--target",
            target,
            "--format",
            "{p}|{l}",
            "--manifest-path",
            if target.contains("windows") {
                "Cargo.toml"
            } else {
                "unix/Cargo.toml"
            },
        ])
        .stderr(Stdio::inherit())
        .output()?;
    if !output.status.success() {
        return Err("cargo tree failed. Check the target, lockfile and offline cache".into());
    }
    let tree = String::from_utf8(output.stdout)?;
    let mut lines = tree.lines();
    // The local root is the only permitted path dependency. Never print its line.
    if !lines.next().is_some_and(|s| s.starts_with("snimzo v")) {
        return Err("run this tool from the Snimzo repository root".into());
    }
    let mut packages = Packages::new();
    for line in lines {
        let line = line.strip_suffix(" (*)").unwrap_or(line);
        let (package, license) = line.split_once('|').ok_or("invalid cargo tree row")?;
        let package = package.strip_suffix(" (proc-macro)").unwrap_or(package);
        let (name, version) = package.split_once(" v").ok_or("invalid package name")?;
        if name.is_empty()
            || version.is_empty()
            || !name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-_".contains(&c))
            || !version
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b".-+".contains(&c))
            || !license
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b".-+ /()".contains(&c))
        {
            return Err("unexpected package or license in cargo tree (path and Git dependencies are unsupported)".into());
        }
        let license = if license.is_empty() {
            "Not declared"
        } else {
            license
        };
        packages.insert((name.into(), version.into()), license.into());
    }
    if packages.is_empty() {
        return Err("no dependencies for this target".into());
    }
    Ok(packages)
}

fn registries() -> Result<Vec<PathBuf>> {
    let home = env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .or_else(|| {
            let key = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
            env::var_os(key).map(|p| PathBuf::from(p).join(".cargo"))
        })
        .ok_or("set CARGO_HOME to your local Cargo cache")?;
    let src = home.join("registry/src").canonicalize()?;
    if cfg!(windows)
        && src
            .components()
            .any(|c| c.as_os_str().eq_ignore_ascii_case("0_SBX_FOLDER"))
    {
        return Err("use the host's local Cargo cache".into());
    }
    let mut roots = Vec::new();
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if entry.file_type()?.is_dir()
            && (name.starts_with("index.crates.io-") || name == "github.com-1ecc6299db9ec823")
        {
            roots.push(entry.path());
        }
    }
    roots.sort();
    Ok(roots)
}

fn notice_file(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name.split(['.', '-', '_']).any(|s| {
        matches!(
            s,
            "license"
                | "licenses"
                | "licence"
                | "licences"
                | "unlicense"
                | "copying"
                | "copyright"
                | "notice"
                | "notices"
                | "patents"
                | "authors"
        )
    }) && !name.ends_with(".rs")
}

// Also retain nested notices, e.g. for bundled code under third_party/.
// Only regular files and directories count, never follow symbolic links.
fn collect(root: &Path, dir: &Path, files: &mut BTreeMap<String, String>) -> Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let ty = entry.file_type()?;
        let path = entry.path();
        if ty.is_dir() {
            collect(root, &path, files)?;
        } else if ty.is_file() && notice_file(&entry.file_name().to_string_lossy()) {
            let name = path
                .strip_prefix(root)?
                .to_str()
                .ok_or("invalid notice name")?
                .replace('\\', "/");
            if name.chars().any(|c| c.is_control() || c == ':') {
                return Err("unsafe notice filename".into());
            }
            let bytes = fs::read(path)?;
            // rav1e's PATENTS file is ASCII with Windows-1252 smart quotes.
            let text = if name == "PATENTS"
                && bytes
                    .iter()
                    .all(|&b| b.is_ascii() || matches!(b, 0x93 | 0x94))
            {
                bytes
                    .into_iter()
                    .map(|b| match b {
                        0x93 => '“',
                        0x94 => '”',
                        _ => char::from(b),
                    })
                    .collect()
            } else {
                String::from_utf8(bytes).map_err(|_| format!("unknown text encoding: {name}"))?
            };
            let text = text
                .trim_start_matches('\u{feff}')
                .lines()
                .map(|line| line.trim_end_matches([' ', '\t']))
                .collect::<Vec<_>>()
                .join("\n");
            let text = text.trim_end_matches('\n');
            if !text.trim().is_empty() {
                files.insert(name, text.to_owned());
            }
        }
    }
    Ok(())
}

fn ensure_portable(report: &str) -> Result<()> {
    // Refuse to publish a local path. Do not silently redact third-party text.
    let lower = report.to_lowercase().replace('\\', "/");
    let paths = ["HOME", "USERPROFILE", "CARGO_HOME"]
        .into_iter()
        .filter_map(env::var_os)
        .map(PathBuf::from)
        .chain([env::current_dir()?]);
    for path in paths {
        let path = path.to_string_lossy().to_lowercase().replace('\\', "/");
        if path.len() > 2 && lower.contains(&path) {
            return Err("report contains a local path".into());
        }
    }
    // The dependency named "home" has a public crates.io URL ending in
    // /crates/home/<version>. Check only path starts for home directories.
    let local = lower
        .split(|ch: char| ch.is_whitespace() || "\"'(<[=".contains(ch))
        .any(|word| {
            word.starts_with("/home/")
                || word.starts_with("/users/")
                || word.as_bytes().get(1..3) == Some(b":/")
        });
    if local
        || ["/.cargo/", "0_sbx_folder/", "file:///", "\0"]
            .iter()
            .any(|s| lower.contains(s))
    {
        return Err("check the report for local paths or binary data".into());
    }
    Ok(())
}

fn main() -> Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    let (target, check) = match args.as_slice() {
        [target] => (target, false),
        [target, option] if option == "--check" => (target, true),
        _ => return Err("usage: notices <target-triple> [--check]".into()),
    };
    let platform = match target.as_str() {
        "x86_64-pc-windows-msvc" => "Windows",
        "x86_64-unknown-linux-gnu" => "Linux",
        "aarch64-apple-darwin" | "x86_64-apple-darwin" => "macOS",
        _ => return Err("unsupported target triple".into()),
    };
    let packages = packages(target)?;
    let roots = registries()?;
    let mut report = format!(
        "DD>Snimzo - Rust dependency notices for {platform}\n\
         Target: {target}\n\
         Packages: {}\n\n\
         This inventory uses cargo tree --locked --frozen --edges normal, including\n\
         procedural macros. License expressions are taken from Cargo metadata.\n\
         File names are relative to each published crate. After UTF-8 conversion\n\
         and normalization of line endings and trailing whitespace, identical texts\n\
         appear once, under numbered references in the second part of this file.\n\n\
         1. Packages\n===========\n\n",
        packages.len()
    );
    let mut texts = BTreeMap::new();
    let mut missing = 0;
    let mut documents = 0;
    for ((name, version), license) in &packages {
        let id = format!("{name}-{version}");
        let dir = roots
            .iter()
            .map(|root| root.join(&id))
            .find(|dir| dir.is_dir() && !dir.is_symlink())
            .ok_or_else(|| format!("missing cached crates.io package: {id}"))?;
        let mut files = BTreeMap::new();
        collect(&dir, &dir, &mut files)?;
        writeln!(report, "{name} {version}\n  License: {license}")?;
        writeln!(report, "  https://crates.io/crates/{name}/{version}")?;
        if files.is_empty() {
            writeln!(report, "  No separate notice file in this published crate.")?;
            missing += 1;
        }
        documents += files.len();
        for (path, text) in files {
            let number = texts.len() + 1;
            let number = texts.entry(text).or_insert(number);
            writeln!(report, "  [{number:03}] {path}")?;
        }
        report.push('\n');
    }
    writeln!(
        report,
        "2. License and notice texts\n==========================="
    )?;
    let mut texts: Vec<_> = texts.into_iter().collect();
    texts.sort_by_key(|(_, n)| *n);
    for (text, number) in &texts {
        writeln!(report, "\n[{number:03}]\n-----\n{text}")?;
    }
    ensure_portable(&report)?;
    let path = format!("licenses/{platform}-dependencies.txt");
    if check {
        if fs::read_to_string(&path)?.replace("\r\n", "\n") != report {
            return Err(format!("{path} does not match the current dependency tree").into());
        }
    } else {
        fs::create_dir_all("licenses")?;
        fs::write(&path, report)?;
    }
    println!("{path}: {} crates, {documents} files, {} unique texts, {missing} crates without separate files",
        packages.len(), texts.len());
    Ok(())
}
