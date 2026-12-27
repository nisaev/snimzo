# Snimzo's Windows FFmpeg build

This is a standalone FFmpeg 9.1 build for local screen recording. It is a separate GPLv3 command-line program. Snimzo uses its normal command line, an AVI stream on standard input and a seekable output handle. Only the encoder executable and its two notice files go into setup. The helper ffprobe.exe is for automated testing.

## Rebuild on Ubuntu 24.04 x86-64

Use a fresh directory without spaces. The source archive on the [release page](https://github.com/nisaev/snimzo/releases/tag/v0.3.1) contains the actual sources, the patches applied by the script, the source manifest and the build recipes. No GitHub account is needed.

1. Install the build tools with `bash install-tools.sh`. This uses Ubuntu packages. A standard build environment with Bash, Python 3, Git, Make, GCC and common Unix tools is assumed.
2. When starting from the Snimzo Git repository, run `bash fetch.sh` here to export the pinned input trees. Skip this step if you have the full source archive.
3. Run `sha256sum --quiet -c SOURCE-SHA256SUMS` to validate the input files.
4. Run `bash build.sh`. Use the default directory layout to keep pkg-config paths consistent. The script builds all libraries statically and then builds the tools. Set `JOBS` to limit parallel compiler processes.
5. The resulting `dist` directory includes `bin/ffmpeg.exe`, `LICENSE`, `README.txt`, a test probe, imported system DLL names and checksums. Rebuilding with a different compiler can change the hashes. Review and pin any new binaries before packaging Snimzo.

FFmpeg, SVT-AV1, libaom, x264, x265, oneVPL, nv-codec-headers and AMF are identified in [sources.lock](sources.lock). Only the public headers and license of AMF are used. Drivers or proprietary redistributables are never bundled. The script adjusts a compiler check in Intel's dispatcher in a disposable copy for MinGW. The original source trees are retained. The FFmpeg executable is GPLv3. See the upstream licensing texts in those trees and the installed FFmpeg-LICENSE.txt. Snimzo's MIT license covers only the original Snimzo work.

A publisher distributing the encoder must make the corresponding source for that build available under the applicable license. The Windows installer does not need the source archive to run.
