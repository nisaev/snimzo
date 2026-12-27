# Building DD>Snimzo

Use a local Rust toolchain. Version 0.3.0 was built with Rust 1.101.0. GPUI 0.2.2 is the only direct Cargo dependency. The root manifest targets Windows. The separate Unix manifest points at the same Rust sources and selects GPUI features for Linux and macOS. Keep each lockfile with its own manifest. The release build uses local machines and has no CI requirement.

## Windows

Use x64 Developer PowerShell with the MSVC C++ build tools, Windows SDK, Rust stable for `x86_64-pc-windows-msvc` and the SDK resource and shader compilers. The release was tested with MSVC 14.44 and SDK 10.0.26100.0. If detection fails, set `RC` and `GPUI_FXC_PATH` to the absolute paths of `rc.exe` and `fxc.exe`.

Run from the root of a fresh checkout. Populate the cache once, then build with network access disabled.

```powershell
cargo fetch --locked --target x86_64-pc-windows-msvc
cargo test --frozen --release
.\packaging\windows\build.ps1 -Test
```

The script generates the portable `target\release\snimzo.exe` and the public `dist\Snimzo-Setup-0.3.0-x64.exe`. Move the previous setup output before rebuilding. `-SkipBuild` reuses an existing release executable and its matching resources. The setup tool is a separate Rust program built with the standard library. The Windows SDK supplies the launcher icon, manifest and native dialogs.

To run hardware integration tests, exit any tray instance first. The tests temporarily register the tray and shortcuts, use hidden GPUI windows with synthetic images, enumerate audio input devices and exercise encoders using synthetic data. They require a desktop session and the pinned Gyan FFmpeg 9.1 Full build with its matching ffprobe. The final opt-in setup test downloads the [pinned 7z archive](THIRD_PARTY_NOTICES.md#ffmpeg) and verifies an offline installer without executing the downloaded program.

```powershell
cargo test --frozen --release -- --include-ignored --test-threads=1
.\target\setup-tests.exe --exact tests::verify_online_installer_payload --ignored --nocapture
```

### Offline Windows setup

End users can choose **Save the offline installer only** in the [public setup program](https://github.com/nisaev/snimzo/releases/latest). For local packaging from a pre-existing, verified Gyan release, set `$env:SNIMZO_FFMPEG_ROOT` to the extracted `ffmpeg-9.1-full_build` directory. It must contain `bin\ffmpeg.exe`, `LICENSE` and `README.txt`.

```powershell
rustc --edition 2021 -O tools\pack.rs -o target\pack.exe
$Offline = "dist\Snimzo-Setup-0.3.0-offline-x64.exe"
.\target\pack.exe pack target\release\snimzo.exe $env:SNIMZO_FFMPEG_ROOT $Offline
.\target\pack.exe verify target\release\snimzo.exe $env:SNIMZO_FFMPEG_ROOT $Offline
```

The packer checks the original program and assets, appends the three FFmpeg files in independent LZMS blocks and runs the installer decoder to compare all four files byte for byte. Source paths and original filenames in an archive never control the extraction destinations. Review [third-party obligations](THIRD_PARTY_NOTICES.md) before redistribution.

## Linux

The x86-64 preview targets Debian 13. Use a compiler toolchain, pkg-config, dpkg-dev and development files for the linked system libraries. Debian package names include `build-essential`, `pkg-config`, `dpkg-dev`, `libfontconfig-dev`, `libfreetype-dev`, `libwayland-dev`, `libx11-dev`, `libx11-xcb-dev`, `libxcb1-dev`, `libxkbcommon-dev`, `libxkbcommon-x11-dev`, `libglib2.0-dev`, `libcairo2-dev`, `libpango1.0-dev`, `libgdk-pixbuf-2.0-dev` and `zlib1g-dev`.

```sh
cargo fetch --manifest-path unix/Cargo.toml --locked --target x86_64-unknown-linux-gnu
cargo test --manifest-path unix/Cargo.toml --release --frozen
bash packaging/linux/build.sh
```

For the optional encoding test, use a distribution-provided FFmpeg at `/usr/bin/ffmpeg` and add `-- --include-ignored --test-threads=1` to the test command. The Debian package and portable tarball appear in `dist/`. The script reads `CARGO_TARGET_DIR` if set. Pass `--no-build` to package a verified existing build. A working Vulkan driver is required for the GPUI desktop. See the [runtime notes](README.md#linux-and-macos-previews) for desktop integration.

## macOS

Use a Mac with a compatible Xcode installation and macOS SDK. The bundle targets macOS 12 or later. Native development tools are required for GPUI, Objective-C bindings and graphics support. A Rust Darwin target installed on a Linux host is useful for type checks of the isolated platform modules but cannot create a complete Snimzo app on its own.

```sh
cargo test --manifest-path unix/Cargo.toml --locked
bash packaging/macos/build.sh
```

By default the script targets the current Mac. Use `arm64` or `x86_64` for one architecture, or `--universal` with both `aarch64-apple-darwin` and `x86_64-apple-darwin` Rust targets installed. It creates `dist/macos/Snimzo.app` and a ZIP, applies an ad hoc local signature and verifies the unpacked app. Distribution with Apple Developer ID and notarization is a separate step. Native packaging and runtime behavior on a Mac still need validation for this release.

## Maintenance

- Run `cargo fmt --all -- --check` and format standalone Rust tools with `rustfmt --edition 2021`.
- Compile `tools/icons.rs` with Rust 2021 and run its executable with `--check` to validate the PNG, ICO and ICNS assets against the master design.
- Compile `tools/notices.rs` with Rust 2021 and run it with `x86_64-pc-windows-msvc`, `x86_64-unknown-linux-gnu` or `aarch64-apple-darwin`. It reads the local Cargo cache and lockfiles. Append `--check` to verify the existing inventory.
- Keep generated binaries and caches outside Git. Verify release assets against `SHA256SUMS.txt` before publishing.
