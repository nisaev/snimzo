"""Assemble the notices installed next to the executable. No network or third-party modules."""
from pathlib import Path
import hashlib
import re
import subprocess

sources = Path("sources")
dist = Path("dist")
identities = Path("sources.lock").read_text().strip()
sections = []
seen = set()


def include(name, content):
    text = content.strip()
    if not text:
        raise ValueError(f"Empty notice: {name}")
    if text not in seen:
        sections.append(f"--- {name} ---\n\n{text}\n")
        seen.add(text)


def document(p):
    include(p, p.read_text(encoding="utf-8-sig", errors="replace"))


for name in (
    "ffmpeg/COPYING.GPLv3", "ffmpeg/LICENSE.md",
    "svtav1/LICENSE.md", "svtav1/LICENSE-BSD2.md", "svtav1/PATENTS.md",
    "aom/LICENSE", "aom/PATENTS", "x264/COPYING", "x265/COPYING",
    "onevpl/LICENSE", "amf/LICENSE.txt",
):
    document(sources / name)

# Preserve the notices in the standalone NVIDIA headers, which lack a top-level license file.
for header in sorted((sources / "ffnvcodec/include").rglob("*.h")):
    data = header.read_text(encoding="utf-8-sig", errors="replace")
    blocks = re.findall(r"/\*.*?\*/", data[:10000], flags=re.S)
    for block in blocks:
        if "copyright" in block.lower() or "permission is hereby granted" in block.lower():
            include(header, block)

if not any("NVIDIA Corporation" in s for s in sections):
    raise ValueError("Missing header notice")
for name in ("aom", "svtav1", "x264", "x265", "onevpl", "amf"):
    for path in sorted((sources / name).rglob("*")):
        if path.is_file() and re.fullmatch(r"(LICENSE|LICENCE|COPYING|NOTICE|PATENTS)([._-].*)?", path.name, re.I):
            document(path)

for item in ("mingw-w64-common", "mingw-w64-x86-64-dev", "gcc-mingw-w64-base"):
    document(Path("/usr/share/doc") / item / "copyright")
document(Path("/usr/share/common-licenses/GPL-3"))
for f in sorted(Path("/usr/share/doc").glob("gcc-*/copyright")):
    if re.fullmatch(r"gcc-[0-9]+", f.parent.name):
        document(f)
        break

license_text = (
    "FFmpeg 9.1 for Snimzo on Windows x64\n"
    "This build of FFmpeg is distributed under the GNU General Public License, version 3 or later.\n"
    "The licenses of its constituents and included notices follow.\n\n"
)
(dist / "LICENSE").write_text(license_text + "\n".join(sections), encoding="utf-8")
configuration = (Path("obj/ffmpeg") / "config.h").read_text()
flags = next(line for line in configuration.splitlines() if line.startswith("#define FFMPEG_CONFIGURATION "))
digest = hashlib.sha256((dist / "bin/ffmpeg.exe").read_bytes()).hexdigest()
tools = subprocess.check_output(
    ["dpkg-query", "-W", "g++-mingw-w64-x86-64-posix", "gcc-mingw-w64-x86-64-posix",
     "mingw-w64-x86-64-dev", "binutils-mingw-w64-x86-64", "nasm", "cmake", "ninja-build", "pkg-config"],
    text=True,
)
readme = f"""FFmpeg 9.1 for Snimzo on Windows x64

FFmpeg is a separate command-line program from https://ffmpeg.org/.
This GPLv3-or-later build is compiled for local recording. No network protocols are enabled.
Snimzo is an independent program by DD, distributed under the MIT license.
See FFmpeg-LICENSE.txt for FFmpeg's license and third-party notices.

SHA-256 of ffmpeg.exe
{digest}

Complete source code, licenses and build scripts
https://github.com/nisaev/snimzo/releases/download/v0.3.1/Snimzo-FFmpeg-9.1-sources.tar.gz
The source download is free of charge and does not require an account.
Extract it and follow README.md inside the source archive.
Only the MinGW compiler compatibility adjustment to Intel's dispatcher described in
build.sh is applied. No FFmpeg source code was modified.

Source identifiers
{identities}

Build environment
Ubuntu 24.04 x86-64
{tools}
{flags}
"""
(dist / "README.txt").write_text(readme, encoding="utf-8")
for filename in ("README.txt", "LICENSE"):
    if not 0 < (dist / filename).stat().st_size <= 4 * 1024 * 1024:
        raise ValueError(f"Unexpected {filename} length")
