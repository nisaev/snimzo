#!/usr/bin/env bash
# Build native Debian 13 packages from the repository root.
# Usage: bash packaging/linux/build.sh [--no-build]
# No sudo, package installation, network access or execution of the payload.
set -euo pipefail
export LC_ALL=C
umask 022

fail() { printf 'Snimzo packaging failed: %s\n' "$*" >&2; exit 1; }

build=yes
case "$#:$*" in
    0:) ;;
    1:--no-build) build=no ;;
    1:--help|1:-h) printf '%s\n' 'Usage: bash packaging/linux/build.sh [--no-build]'; exit 0 ;;
    *) fail 'Usage: bash packaging/linux/build.sh [--no-build]' ;;
esac

for tool in realpath dpkg dpkg-deb dpkg-shlibdeps tar gzip install mktemp od tr stat du date; do
    command -v "$tool" >/dev/null || fail "Missing tool: $tool"
done
root=$(pwd -P)
[[ $root != / && $(realpath -e -- "${BASH_SOURCE[0]}") == "$root/packaging/linux/build.sh" ]] ||
    fail 'Run this script from the Snimzo repository root.'
cd -- "$root"

# Keep installed data separate from build products. Only explicit inputs
# from the checkout are eligible for inclusion. Never follow a source link.
require_source() {
    [[ -f $1 && -r $1 && ! -L $1 && $(realpath -e -- "$1") == "$root/$1" ]] ||
        fail "Missing, unreadable or linked input: $1"
}
manifest=unix/Cargo.toml
desktop=packaging/linux/snimzo.desktop
for file in "$manifest" "$desktop" assets/snimzo.svg assets/snimzo.png LICENSE THIRD_PARTY_NOTICES.md; do
    require_source "$file"
done
[[ -d licenses && ! -L licenses ]] || fail 'Missing or linked licenses directory.'

# Restrict the manifest value to a numeric release version. It is also
# used in filenames, the tar prefix and the Debian control file.
version=
in_package=no
version_line='^[[:space:]]*version[[:space:]]*=[[:space:]]*"([0-9]+\.[0-9]+\.[0-9]+)"[[:space:]]*(#.*)?$'
while IFS= read -r line || [[ -n $line ]]; do
    case "$line" in
        '[package]') in_package=yes; continue ;;
        '['*) in_package=no ;;
    esac
    if [[ $in_package == yes && $line =~ $version_line ]]; then
        found=${BASH_REMATCH[1]}
        [[ -z $version ]] || fail 'Duplicate package version.'
        version=$found
    fi
done < "$manifest"
[[ -n $version ]] || fail 'Expected a numeric [package] version in unix/Cargo.toml.'
arch=$(dpkg --print-architecture)
[[ $arch =~ ^[a-z0-9][a-z0-9-]*$ ]] || fail 'Cannot determine Debian architecture.'
# A new checkout changes mtime even if the package version did not change.
# Prefer the manifest commit time, or an explicit epoch for source exports.
if [[ -z ${SOURCE_DATE_EPOCH:-} && -e .git ]] && command -v git >/dev/null; then
    SOURCE_DATE_EPOCH=$(git log -1 --format=%ct -- "$manifest" 2>/dev/null || true)
fi
SOURCE_DATE_EPOCH="${SOURCE_DATE_EPOCH:-$(stat -c %Y -- "$manifest")}"
export SOURCE_DATE_EPOCH
[[ $SOURCE_DATE_EPOCH =~ ^[0-9]+$ ]] || fail 'SOURCE_DATE_EPOCH must be an integer.'

target=$(realpath -m -- "${CARGO_TARGET_DIR:-unix/target}")
case "$target" in
    /|/bin|/bin/*|/sbin|/sbin/*|/lib|/lib/*|/usr|/usr/*|/etc|/etc/*|/dev|/dev/*|/proc|/proc/*|/sys|/sys/*)
        fail 'Choose a local build directory for CARGO_TARGET_DIR.' ;;
esac
export CARGO_TARGET_DIR="$target"
if [[ $build == yes ]]; then
    require_source unix/Cargo.lock
    command -v cargo >/dev/null || fail 'Cargo is required unless --no-build is specified.'
    CARGO_NET_OFFLINE=true cargo build --manifest-path unix/Cargo.toml --release --locked
fi
binary="$target/release/snimzo"
[[ -f $binary && -x $binary && ! -L $binary && $(realpath -e -- "$binary") == "$binary" ]] ||
    fail "Expected an executable local release build at $binary"

out="$root/dist"
[[ ! -L $out ]] || fail 'dist must not be a symbolic link.'
[[ -d $out ]] || mkdir -- "$out"
[[ $(realpath -e -- "$out") == "$out" ]] || fail 'Invalid output directory.'
deb="snimzo_${version}_${arch}.deb"
prefix="snimzo-${version}-linux-${arch}"
archive="$prefix.tar.gz"
for output in "$out/$deb" "$out/$archive"; do
    [[ ! -L $output && ( ! -e $output || -f $output ) ]] || fail "Unsafe output: $output"
done

# Stage on the destination filesystem. Only replace matching release
# artifacts once both packages have been built and checked successfully.
stage=$(mktemp -d -- "$out/.snimzo-pack.XXXXXXXX")
cleanup() {
    if [[ $stage == "$out"/.snimzo-pack.???????? && -d $stage && ! -L $stage &&
          $(realpath -e -- "$stage") == "$stage" ]]; then
        rm -rf --one-file-system -- "$stage"
    fi
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
trap 'exit 129' HUP

pkg="$stage/debian/snimzo"
doc="$pkg/usr/share/doc/snimzo"
portable="$stage/$prefix"
install -Dm755 -- "$binary" "$pkg/usr/bin/snimzo"

# Inspect the staged ELF header without invoking the program or ldd.
# Check class, byte order and e_machine against the native Debian ABI.
header=$(od -An -v -tx1 -N20 -- "$pkg/usr/bin/snimzo" | tr -d '[:space:]')
[[ ${header:0:8} == 7f454c46 && ${header:32:4} =~ ^(0200|0300|0002|0003)$ ]] ||
    fail 'The release binary is not an ELF executable.'
case "$arch:${header:8:4}:${header:36:4}" in
    amd64:0201:3e00|arm64:0201:b700|armhf:0101:2800|armel:0101:2800|i386:0101:0300|\
    ppc64el:0201:1500|riscv64:0201:f300|s390x:0202:0016) ;;
    *) fail "The binary does not match a supported native Debian architecture ($arch)." ;;
esac

install -Dm644 -- "$desktop" "$pkg/usr/share/applications/snimzo.desktop"
install -Dm644 -- assets/snimzo.svg "$pkg/usr/share/icons/hicolor/scalable/apps/snimzo.svg"
install -Dm644 -- assets/snimzo.png "$pkg/usr/share/icons/hicolor/512x512/apps/snimzo.png"
install -Dm644 -- LICENSE "$doc/copyright"
install -Dm644 -- THIRD_PARTY_NOTICES.md "$doc/THIRD_PARTY_NOTICES.md"
copy_licenses() {
    local file
    for file in "$1"/*; do
        [[ ! -L $file ]] || fail "Linked license input: $file"
        if [[ -d $file ]]; then
            copy_licenses "$file"
        elif [[ -f $file && $file != *Windows-dependencies.txt ]]; then
            require_source "$file"
            install -Dm644 -- "$file" "$doc/$file"
        fi
    done
}
copy_licenses licenses
[[ -d $doc/licenses ]] || fail 'No third-party license files to package.'

# dpkg-shlibdeps needs a source control file. Generate it in the private
# staging directory so the checkout needs no top-level debian/ tree.
maintainer='DD <45821441+nisaev@users.noreply.github.com>'
homepage='https://github.com/nisaev/snimzo'
summary='capture and annotate screenshots on Wayland or X11'
cat > "$stage/debian/control" <<CONTROL
Source: snimzo
Section: graphics
Priority: optional
Maintainer: $maintainer
Homepage: $homepage

Package: snimzo
Architecture: any
Description: $summary
CONTROL
stamp=$(date -u -d "@$SOURCE_DATE_EPOCH" -R)
cat > "$stage/debian/changelog" <<CHANGELOG
snimzo ($version) trixie; urgency=medium

  * Native Snimzo release for Debian 13.

 -- $maintainer  $stamp
CHANGELOG
mkdir -- "$pkg/DEBIAN"
scan=$(cd -- "$stage" && dpkg-shlibdeps -O -edebian/snimzo/usr/bin/snimzo)
depends=
while IFS= read -r line; do
    if [[ $line == shlibs:Depends=* ]]; then
        depends=${line#shlibs:Depends=}
    fi
done <<< "$scan"
[[ -n $depends ]] || fail 'dpkg-shlibdeps could not determine the runtime dependencies.'

# Keep versioned dependencies detected from ELF symbols. GPUI dynamically
# loads several backends, including Vulkan, Wayland and fontconfig.
for lib in libvulkan1 libwayland-client0 libwayland-cursor0 libx11-6 libx11-xcb1 libxcb1 \
           libxkbcommon0 libxkbcommon-x11-0 libfontconfig1 libfreetype6 libglib2.0-0t64 \
           libpango-1.0-0 libpangocairo-1.0-0 libcairo2 libgdk-pixbuf-2.0-0 zlib1g; do
    case ", $depends," in
        *", $lib,"*|*", $lib ("*|*", $lib:"*) ;;
        *) depends+=", $lib" ;;
    esac
done
recommends='vulkan-icd | mesa-vulkan-drivers, xdg-desktop-portal, xdg-utils, wl-clipboard, xclip'
suggests='ffmpeg, libgtk-3-0t64, pipewire-pulse | pulseaudio'

size=$(du -sk --apparent-size -- "$pkg/usr")
cat > "$pkg/DEBIAN/control" <<CONTROL
Package: snimzo
Version: $version
Architecture: $arch
Section: graphics
Priority: optional
Maintainer: $maintainer
Homepage: $homepage
Installed-Size: ${size%%[[:space:]]*}
Depends: $depends
Recommends: $recommends
Suggests: $suggests
Description: $summary
 Snimzo by DD captures a region or the whole desktop. Annotate images,
 redact sensitive details and copy or save the result locally.
 .
 Wayland capture requires a compatible screenshot portal. Recording
 is optional and requires an X11 session and the system FFmpeg.
CONTROL

# The portable archive has one top-level folder and uses system libraries.
# Do not install a launcher, set up autostart or bundle a system FFmpeg.
install -Dm755 -- "$pkg/usr/bin/snimzo" "$portable/snimzo"
install -m644 -- "$doc/copyright" "$portable/LICENSE"
install -m644 -- "$doc/THIRD_PARTY_NOTICES.md" "$portable/"
cp -R -- "$doc/licenses" "$portable/licenses"
install -m644 -- assets/snimzo.svg assets/snimzo.png "$portable/"
cat > "$portable/README.txt" <<INFO
DD>Snimzo $version for Linux ($arch)
Copyright 2026 DD. Distributed under the MIT license.
$homepage

Run ./snimzo from this directory. Use ./snimzo --region, ./snimzo --full
or ./snimzo --settings for a specific action. Screen recording with
./snimzo --video requires X11 and FFmpeg at /usr/bin/ffmpeg.

This archive uses system libraries and a working Vulkan driver.
Wayland needs an active desktop portal with screenshot support.
Use wl-clipboard on Wayland and GTK 3 or xclip on X11 for image copying.

Debian 13 runtime libraries
$depends
Recommended packages
$recommends
Optional packages
$suggests
INFO

dpkg-deb --root-owner-group --build "$pkg" "$stage/$deb"
tar --sort=name --numeric-owner --owner=0 --group=0 --mtime="@$SOURCE_DATE_EPOCH" \
    -C "$stage" -cf - -- "$prefix" | gzip -n -9 > "$stage/$archive"
dpkg-deb --info "$stage/$deb" >/dev/null
dpkg-deb --contents "$stage/$deb" >/dev/null
tar -tzf "$stage/$archive" >/dev/null
mv -fT -- "$stage/$deb" "$out/$deb"
mv -fT -- "$stage/$archive" "$out/$archive"
printf 'Created %s\n' "$out/$deb" "$out/$archive"
