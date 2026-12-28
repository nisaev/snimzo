# Building DD>Snimzo

Use a local Rust toolchain. The Windows 0.3.4 build uses Rust 1.101.0. Linux and macOS remain at 0.3.1. GPUI 0.2.2 is the only direct Cargo dependency. The root manifest targets Windows. The separate Unix manifest points at the same Rust sources and selects GPUI features for Linux and macOS. Keep each lockfile with its own manifest. You can build locally or run the manual Windows and Mac workflows on GitHub.

## Windows

Use x64 Developer PowerShell with the MSVC C++ build tools, Windows SDK, Rust stable for `x86_64-pc-windows-msvc` and the SDK resource and shader compilers. If detection fails, set `RC` and `GPUI_FXC_PATH` to the absolute paths of `rc.exe` and `fxc.exe`. Populate Cargo's cache once. The rest of the build can run offline.

```powershell
cargo fetch --locked --target x86_64-pc-windows-msvc
.\packaging\windows\build.ps1 -Test
```

This produces the portable `target\release\snimzo.exe` and `target\pack.exe`. To package a full installer with the same encoder as the release, use the [official setup](https://github.com/nisaev/snimzo/releases/download/v0.3.4/Snimzo-Setup-0.3.4-x64.exe) as data. Check it against [SHA256SUMS.txt](https://github.com/nisaev/snimzo/releases/download/v0.3.4/SHA256SUMS.txt) first. Use a new directory for the export.

```powershell
.\target\pack.exe export-encoder .\Snimzo-Setup-0.3.4-x64.exe .\target\encoder
.\packaging\windows\build.ps1 -FFmpegRoot .\target\encoder
```

The packer never launches the supplied executable. It checks the fixed file sizes and SHA-256 digests before exporting only `bin/ffmpeg.exe`, `LICENSE` and `README.txt`. The build also accepts this directory via `SNIMZO_FFMPEG_ROOT`. The result is a single `dist\Snimzo-Setup-0.3.4-x64.exe`. The packer refuses to overwrite an existing output. It compresses the three files using Windows LZMS and runs the installer decoder to compare all four files byte for byte. The decoder uses fixed names and per-file limits.

### Building FFmpeg and verifying recording

The [complete source archive](https://github.com/nisaev/snimzo/releases/download/v0.3.4/Snimzo-FFmpeg-9.1-sources.tar.gz) and [build recipe](packaging/windows/ffmpeg/README.md) cover the included FFmpeg executable. Changes to compilers or inputs can change binary hashes. Review the outputs and update [the encoder pins](src/ffmpeg_assets.rs) before rebuilding both Snimzo and the packer. Never accept pins supplied by the installer itself. Follow the [distribution terms](THIRD_PARTY_NOTICES.md#ffmpeg).

The optional recording tests use synthetic images and audio. They need a matched, verified FFmpeg and ffprobe beside the test executable or the supported Gyan 9.1 Full WinGet installation. Run `cargo test --frozen --release -- video::encoder::tests:: --ignored --test-threads=1 --nocapture`. The separate tray test briefly registers real shortcuts. Exit Snimzo before running that test.

The [FFmpeg workflow](.github/workflows/ffmpeg.yml) compiles from the archive that accompanies the release. Leave `source_run` empty to export fresh copies of the locked sources. To verify a second build, supply a run ID while its `ffmpeg-sources` artifact is available. The workflow checks the reviewed archive digest before extracting anything. When changing source inputs, review the new archive and update `SOURCE_SHA256` in both workflows.

The [Windows workflow](.github/workflows/windows.yml) takes the reviewed FFmpeg run ID as `ffmpeg_run`. It rechecks the files, runs the recording tests and verifies the installer on a temporary runner. The Windows job also installs the first updater-enabled release (0.3.3) on a disposable runner after matching its pinned SHA-256. It tests the handoff to the new installer, restart, saved preferences, registration, keyboard settings and cleanup. Setup works offline. Optional checks in the installed app use Windows WinHTTP and the public GitHub Releases API. The SHA-256 from GitHub protects against corrupted downloads and depends on trust in the repository and GitHub. It is not a publisher signature.

## Linux

The x86-64 preview targets Debian 13. Use a compiler toolchain, pkg-config, dpkg-dev and development files for the linked system libraries. Debian package names include `build-essential`, `pkg-config`, `dpkg-dev`, `libfontconfig-dev`, `libfreetype-dev`, `libwayland-dev`, `libx11-dev`, `libx11-xcb-dev`, `libxcb1-dev`, `libxkbcommon-dev`, `libxkbcommon-x11-dev`, `libglib2.0-dev`, `libcairo2-dev`, `libpango1.0-dev`, `libgdk-pixbuf-2.0-dev` and `zlib1g-dev`.

```sh
cargo fetch --manifest-path unix/Cargo.toml --locked --target x86_64-unknown-linux-gnu
cargo test --manifest-path unix/Cargo.toml --release --frozen
bash packaging/linux/build.sh
```

For the optional encoding test, use a distribution-provided FFmpeg at `/usr/bin/ffmpeg` and add `-- --include-ignored --test-threads=1` to the test command. The Debian package and portable tarball appear in `dist/`. Packaging uses the most recent commit time of `unix/Cargo.toml`. When building from an exported source tree, set `SOURCE_DATE_EPOCH=1798359877` for 0.3.1 to avoid timestamps from the local checkout. The script reads `CARGO_TARGET_DIR` if set. Pass `--no-build` to package a verified existing build. A working Vulkan driver is required for the GPUI desktop. See the [runtime notes](README.md#linux-and-macos-previews) for desktop integration.

## macOS

Use a Mac with a compatible Xcode installation and macOS SDK. The bundle targets macOS 12 or later. Native development tools are required for GPUI, Objective-C bindings and graphics support. A Rust Darwin target installed on a Linux host is useful for type checks of the isolated platform modules but cannot create a complete Snimzo app on its own.

```sh
cargo test --manifest-path unix/Cargo.toml --locked
bash packaging/macos/build.sh
```

By default the script targets the current Mac. Use `arm64` or `x86_64` for one architecture, or `--universal` with both `aarch64-apple-darwin` and `x86_64-apple-darwin` Rust targets installed. It creates `dist/macos/Snimzo.app` and a ZIP, applies an ad hoc local signature and verifies the unpacked app. Distribution with Apple Developer ID and notarization is a separate step. The [macOS workflow](.github/workflows/macos.yml) builds and tests both native architectures, combines the two executables with lipo, signs the universal app and checks each unpacked ZIP. If an Apple Silicon runner is unavailable, choose `cross_compile_arm64` to build both packages on Intel with the official Apple Silicon Rust standard library. That mode compiles the arm64 test executable and verifies its architecture and signature. It runs only the Intel tests. Permission prompts and the live capture UI require a real desktop session.

## Staging a release

All workflows start manually. For a Windows-only release, review the successful Windows run and confirm that the build inputs match the release commit. Keep the Unix version and previous download links unchanged. Prepare a draft for the Windows version tag. Attach `SHA256SUMS.txt` listing the offline installer, portable app and FFmpeg source archive. Use one lowercase digest per line followed by two spaces, the basename and a line feed.

Run [Attach verified desktop packages to a draft](.github/workflows/stage-release.yml) as the repository owner on `main`. Supply the numeric draft ID, the reviewed SHA-256 of the manifest and the Windows run ID. Leave `macos_run` empty. The job checks the three files against the manifest and uploads them without running them. Existing files must match. Verify all four assets before publishing.

For a coordinated desktop release, include the macOS and Linux hashes in the same manifest, attach the two Linux packages separately and supply the matching macOS run ID. Never reuse an earlier platform's binaries under a new version number.

## Maintenance

- Run `cargo fmt --all -- --check` and format standalone Rust tools with `rustfmt --edition 2021`.
- Compile `tools/icons.rs` with Rust 2021 and run its executable with `--check` to validate the PNG, ICO and ICNS assets against the master design.
- Compile `tools/notices.rs` with Rust 2021 and run it with `x86_64-pc-windows-msvc`, `x86_64-unknown-linux-gnu` or `aarch64-apple-darwin`. It reads the local Cargo cache and lockfiles. Append `--check` to verify the existing inventory.
- Keep generated binaries and caches outside Git. Verify release assets against `SHA256SUMS.txt` before publishing.
