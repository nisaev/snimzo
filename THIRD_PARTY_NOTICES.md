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

Snimzo runs [FFmpeg](https://ffmpeg.org/) as an independent command-line program. Snimzo sends standard AVI on the process's input and receives the chosen media format on its output. The programs do not link to each other's libraries.

### Windows offline setup 0.3.3

Snimzo 0.3.3 ships the same separate FFmpeg 9.1 executable and corresponding source as [Windows 0.3.1](https://github.com/nisaev/snimzo/releases/tag/v0.3.1). The included encoder README links to that original copy of the archive. This FFmpeg build is distributed under the [GNU General Public License, version 3](licenses/FFmpeg-GPL-3.0.txt) or, at your option, any later version. It includes GPL-enabled components, including x264 and x265. The installation places the license texts, notices, build configuration, source locations and checksum alongside `ffmpeg.exe` in `FFmpeg-LICENSE.txt` and `FFmpeg-README.txt`.

- **[Download the complete corresponding source and build scripts for this encoder](https://github.com/nisaev/snimzo/releases/download/v0.3.3/Snimzo-FFmpeg-9.1-sources.tar.gz)**. This archive is available without payment or an account from the same GitHub release as the installer. It is separate from GitHub’s automatically generated Snimzo source archives. No source download is required to use Snimzo.
- [FFmpeg revision 97bfcd7fe3](https://github.com/FFmpeg/FFmpeg/commit/97bfcd7fe358ea076d7a52b2dcd623df140bcfb6) is from the 9.1 release branch. The [source lock](packaging/windows/ffmpeg/sources.lock) lists the revisions of SVT-AV1, libaom, x264, x265, Intel oneVPL, NVIDIA codec headers and AMD AMF headers. [Build instructions](packaging/windows/ffmpeg/README.md) include a MinGW compatibility adjustment in Intel’s dispatcher. The FFmpeg sources are unmodified.
- [Pinned file sizes and SHA-256 values](src/ffmpeg_assets.rs) identify the exact files the program accepts. [Release checksums](https://github.com/nisaev/snimzo/releases/download/v0.3.3/SHA256SUMS.txt) identify the installer and corresponding source archive.
- If you distribute a copy with FFmpeg, retain the component notices and provide corresponding source in accordance with [GPLv3 section 6](https://www.gnu.org/licenses/gpl-3.0.html#section6). The MIT license for Snimzo does not supersede any component license or grant third-party patent rights.

### Existing installations and other platforms

A previously installed [Gyan FFmpeg 9.1 Full](https://github.com/GyanD/codexffmpeg/releases/tag/9.1) is still recognized by its published file identity. That separate build has its own GPLv3 notices and [component list](https://www.gyan.dev/ffmpeg/builds/#libraries). The 0.3.3 installer neither downloads nor redistributes Gyan's build. The source archive linked above corresponds only to the FFmpeg binary shipped with Snimzo 0.3.3.

Linux recording uses the distribution's installation at `/usr/bin/ffmpeg`. The Linux and macOS packages do not ship FFmpeg. OS libraries, desktop portals and other system utilities are supplied by their respective platforms.
