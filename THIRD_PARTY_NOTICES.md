# DD>Snimzo third-party notices

The [MIT license](LICENSE) applies to Snimzo's original code and artwork, copyright © 2026 DD. Each component below retains its own terms. In the app, open **Settings → About** to read the license texts and the Rust dependency notices for your platform.

## GPUI

The user interface uses the published [GPUI 0.2.2 crate](https://crates.io/crates/gpui/0.2.2) from [Zed Industries](https://gpui.rs/). Copyright 2022–2025 Zed Industries, Inc. The [Apache License 2.0 and upstream copyright notice](licenses/GPUI-Apache-2.0.txt) are included. Snimzo uses the unmodified crate.

## Rust and Cargo packages

The [Rust project](https://rust-lang.org/policies/licenses/) generally offers a choice of MIT or Apache 2.0. See the [Apache 2.0 text](licenses/Rust-Apache-2.0.txt) and the [LLVM exception](licenses/LLVM-exception.txt). Terms for individual components may differ.

The inventories below contain package names, versions, license expressions, links to the corresponding published packages and notices found in their archives. Repeated texts are stored once. Some archives only declare a license in their metadata. The inventory flags these entries. The macOS inventory uses the Apple Silicon target. The Intel build resolves the same set of packages for this release.

- [Windows x64](licenses/Windows-dependencies.txt)
- [Linux x86-64](licenses/Linux-dependencies.txt)
- [macOS](licenses/macOS-dependencies.txt)

To regenerate an inventory from the locked dependency graph and a populated Cargo cache, build `tools/notices.rs` with Rust 2021 and pass the desired target triple. Use `--check` to compare with the current file.

## FFmpeg

Snimzo runs [FFmpeg](https://ffmpeg.org/) as a separate process for video and audio. The public Windows setup program contains Snimzo and the setup code. If you request recording or an offline installer, it retrieves the unmodified static **FFmpeg 9.1 Full** build directly from [Gyan's release](https://github.com/GyanD/codexffmpeg/releases/tag/9.1), a Windows build provider [listed by FFmpeg](https://ffmpeg.org/download.html#build-windows).

- The provider identifies this build as [GPL version 3](licenses/FFmpeg-GPL-3.0.txt). See the [build information and library list](https://www.gyan.dev/ffmpeg/builds/#libraries).
- The provider identifies [FFmpeg revision 74e4393595](https://github.com/FFmpeg/FFmpeg/commit/74e4393595) as the upstream FFmpeg source. A [source archive](https://github.com/FFmpeg/FFmpeg/archive/74e4393595.tar.gz) is available for that revision.
- The [pinned 7z archive](https://github.com/GyanD/codexffmpeg/releases/download/9.1/ffmpeg-9.1-full_build.7z) has SHA-256 `1a86f2c8b51b4990ae9a0b0f8bd4f345f5c79389d293ac3fda128a58ec507b16`.
- The extracted `ffmpeg.exe` has SHA-256 `3ab4a9c404504ebff6662d6a48661db952f88ee7fb7d5949a711cad7a763b2cf`.

The locally generated offline installer includes that executable, the provider’s license and build description. They are installed as `ffmpeg.exe`, `FFmpeg-LICENSE.txt` and `FFmpeg-README.txt`. Before redistributing a bundled copy, review [GPLv3 section 6](https://www.gnu.org/licenses/gpl-3.0.html#section6) and provide the complete corresponding source for the distributed build, including covered third-party components. The FFmpeg revision alone identifies only the upstream FFmpeg portion.

Linux recording uses the distribution's installation at `/usr/bin/ffmpeg`. Linux packages and the macOS app do not include FFmpeg. OS libraries, desktop portals and other system utilities are supplied by their respective platforms.
