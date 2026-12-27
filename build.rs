//! Build the Windows resources with the SDK already used by GPUI. All generated
//! files stay in Cargo's OUT_DIR and are linked into snimzo.exe.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=Cargo.toml");
    println!("cargo:rerun-if-changed=assets/snimzo.ico");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    for key in [
        "RC",
        "GPUI_FXC_PATH",
        "PATH",
        "WindowsSdkDir",
        "ProgramFiles(x86)",
    ] {
        println!("cargo:rerun-if-env-changed={key}");
    }

    let compiler = resource_compiler()
        .expect("Не найден rc.exe из Windows SDK. Укажите полный путь в переменной RC.");
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo OUT_DIR"));
    let version = ["MAJOR", "MINOR", "PATCH"].map(|part| {
        env::var(format!("CARGO_PKG_VERSION_{part}"))
            .expect("Cargo package version")
            .parse::<u16>()
            .expect("Windows version components must fit in 16 bits")
    });
    let [major, minor, patch] = version;
    let manifest = MANIFEST.replace("@VERSION@", &format!("{major}.{minor}.{patch}.0"));
    let script = resource_script(&format!("{major},{minor},{patch},0"));
    // RC reads a BOM-prefixed UTF-16LE file independently of the system locale.
    let utf16: Vec<u8> = std::iter::once(0xfeff)
        .chain(script.encode_utf16())
        .flat_map(u16::to_le_bytes)
        .collect();
    fs::write(out.join("snimzo.ico"), include_bytes!("assets/snimzo.ico"))
        .expect("write snimzo.ico");
    fs::write(out.join("snimzo.manifest"), manifest).expect("write snimzo.manifest");
    fs::write(out.join("snimzo.rc"), utf16).expect("write snimzo.rc");

    let status = Command::new(&compiler)
        .current_dir(&out)
        .args(["/nologo", "/fo", "snimzo.res", "snimzo.rc"])
        .status()
        .unwrap_or_else(|e| panic!("Не удалось запустить {}. {e}", compiler.display()));
    assert!(status.success(), "rc.exe завершился с ошибкой. {status}");

    // The .res already contains our application manifest (RT_MANIFEST, ID 1).
    if env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!("cargo:rustc-link-arg-bin=snimzo=/MANIFEST:NO");
    }
    println!(
        "cargo:rustc-link-arg-bin=snimzo={}",
        out.join("snimzo.res").display()
    );
}

fn resource_compiler() -> Option<PathBuf> {
    fn usable(path: &Path) -> bool {
        // Resolve candidates explicitly, never search the build's current directory.
        path.is_absolute()
            && path.is_file()
            && path.canonicalize().is_ok_and(|resolved| {
                !resolved
                    .components()
                    .any(|c| c.as_os_str().eq_ignore_ascii_case("0_SBX_FOLDER"))
            })
    }

    if let Some(rc) = env::var_os("RC").map(PathBuf::from).filter(|p| usable(p)) {
        return Some(rc);
    }
    if let Some(fxc) = env::var_os("GPUI_FXC_PATH") {
        let rc = PathBuf::from(fxc).with_file_name("rc.exe");
        if usable(&rc) {
            return Some(rc);
        }
    }
    if let Some(path) = env::var_os("PATH") {
        let mut files = env::split_paths(&path).map(|p| p.join("rc.exe"));
        if let Some(rc) = files.find(|p| usable(p)) {
            return Some(rc);
        }
    }

    let kits = env::var_os("ProgramFiles(x86)")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Program Files (x86)"))
        .join(r"Windows Kits\10");
    let roots = env::var_os("WindowsSdkDir")
        .map(PathBuf::from)
        .into_iter()
        .chain([kits]);
    for root in roots {
        let bin = root.join("bin");
        let Ok(entries) = fs::read_dir(&bin) else {
            continue;
        };
        let latest = entries
            .flatten()
            .filter_map(|entry| {
                let version = entry
                    .file_name()
                    .to_str()?
                    .split('.')
                    .map(str::parse::<u32>)
                    .collect::<Result<Vec<_>, _>>()
                    .ok()?;
                let path = entry.path().join(r"x64\rc.exe");
                usable(&path).then_some((version, path))
            })
            .max_by(|a, b| a.0.cmp(&b.0));
        if let Some((_, rc)) = latest {
            return Some(rc);
        }
        let rc = bin.join(r"x64\rc.exe");
        if usable(&rc) {
            return Some(rc);
        }
    }
    None
}

const MANIFEST: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <assemblyIdentity type="win32" name="Snimzo.Desktop" version="@VERSION@" processorArchitecture="*"/>
  <dependency>
    <dependentAssembly>
      <assemblyIdentity type="win32" name="Microsoft.Windows.Common-Controls" version="6.0.0.0"
                        processorArchitecture="*" publicKeyToken="6595b64144ccf1df" language="*"/>
    </dependentAssembly>
  </dependency>
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3">
    <security>
      <requestedPrivileges>
        <requestedExecutionLevel level="asInvoker" uiAccess="false"/>
      </requestedPrivileges>
    </security>
  </trustInfo>
  <compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1">
    <application>
      <supportedOS Id="{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}"/>
    </application>
  </compatibility>
  <application xmlns="urn:schemas-microsoft-com:asm.v3">
    <windowsSettings>
      <dpiAware xmlns="http://schemas.microsoft.com/SMI/2005/WindowsSettings">true/pm</dpiAware>
      <dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2</dpiAwareness>
    </windowsSettings>
  </application>
</assembly>
"#;

fn resource_script(numbers: &str) -> String {
    let version = env::var("CARGO_PKG_VERSION").expect("Cargo package version");
    let description = env::var("CARGO_PKG_DESCRIPTION")
        .expect("Cargo package description")
        .replace('\\', "\\\\")
        .replace('"', "\"\"")
        .replace(['\n', '\r'], " ");
    // Keep Explorer's file properties localized even before the first run.
    // GPUI's Windows backend loads the icon group by numeric resource ID 1.
    let mut script = String::from(
        r#"LANGUAGE 0, 0
1 ICON "snimzo.ico"
1 24 "snimzo.manifest"

"#,
    );
    for (language, locale, description) in [
        ("0x09", "0409", description.as_str()),
        (
            "0x19",
            "0419",
            "Snimzo — снимки экрана, разметка и запись видео для Windows",
        ),
    ] {
        script.push_str(&format!(
            r#"LANGUAGE {language}, 0x01
1 VERSIONINFO
 FILEVERSION {numbers}
 PRODUCTVERSION {numbers}
 FILEFLAGSMASK 0x3fL
 FILEFLAGS 0
 FILEOS 0x40004L
 FILETYPE 0x1L
 FILESUBTYPE 0
BEGIN
    BLOCK "StringFileInfo"
    BEGIN
        BLOCK "{locale}04B0"
        BEGIN
            VALUE "CompanyName", "DD\0"
            VALUE "FileDescription", "{description}\0"
            VALUE "FileVersion", "{version}\0"
            VALUE "InternalName", "snimzo\0"
            VALUE "LegalCopyright", "Copyright 2026 DD\0"
            VALUE "OriginalFilename", "snimzo.exe\0"
            VALUE "ProductName", "Snimzo\0"
            VALUE "ProductVersion", "{version}\0"
        END
    END
    BLOCK "VarFileInfo"
    BEGIN
        VALUE "Translation", 0x{locale}, 1200
    END
END
"#
        ));
    }
    script
}
