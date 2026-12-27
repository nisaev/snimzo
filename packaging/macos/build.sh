#!/bin/bash
# Build locally with the active Xcode SDK and an existing Rust toolchain.
# Set CARGO_NET_OFFLINE=true to use only an already populated Cargo cache.
set -euo pipefail

fail_build() {
    printf 'Snimzo build failed. %s\n' "$*" >&2
    exit 1
}

usage() {
    printf '%s\n' \
        'Run bash packaging/macos/build.sh [native|arm64|x86_64|--universal]' \
        'The default is the active Rust host architecture.' \
        'Universal builds require both Apple Darwin Rust targets.'
}

if (( $# > 1 )); then usage >&2; exit 2; fi
case ${1:-native} in
    -h|--help) usage; exit 0 ;;
    native|arm64|x86_64) arch=${1:-native} ;;
    universal|--universal) arch=universal ;;
    *) usage >&2; exit 2 ;;
esac

[[ $(/usr/bin/uname -s) == Darwin ]] || fail_build 'Run this script on macOS 12 or later.'
os_version=$(/usr/bin/sw_vers -productVersion)
(( ${os_version%%.*} >= 12 )) || fail_build 'macOS 12 or later is required.'
root=$(cd "$(dirname "$0")/../.." && pwd -P)
cd "$root"

for item in unix/Cargo.toml unix/Cargo.lock packaging/macos/Info.plist \
    assets/Snimzo.icns LICENSE THIRD_PARTY_NOTICES.md; do
    [[ -f "$item" && -s "$item" && ! -L "$item" ]] || fail_build "Missing or linked project file $item."
done
[[ -d licenses && ! -L licenses ]] || fail_build 'Missing or linked licenses directory.'
special=$(/usr/bin/find licenses ! -type d ! -type f -print)
[[ -z "$special" ]] || fail_build 'The licenses directory contains a link or special file.'
command -v cargo >/dev/null || fail_build 'Cargo is unavailable.'
command -v rustc >/dev/null || fail_build 'rustc is unavailable.'
/usr/bin/xcode-select --print-path >/dev/null || fail_build 'Select an installed Xcode toolchain.'
SDKROOT=$(/usr/bin/xcrun --sdk macosx --show-sdk-path)
lipo=$(/usr/bin/xcrun --sdk macosx --find lipo)
/usr/bin/xcrun --sdk macosx --find clang >/dev/null
export SDKROOT MACOSX_DEPLOYMENT_TARGET=12.0

# Read just [package].version, never a dependency's version.
version=$(/usr/bin/awk -F '"' '
    /^[[:space:]]*\[/ { package = ($0 ~ /^[[:space:]]*\[package\][[:space:]]*$/) }
    package && /^[[:space:]]*version[[:space:]]*=[[:space:]]*"/ { print $2; exit }
' unix/Cargo.toml)
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || fail_build 'Expected a numeric major.minor.patch in unix/Cargo.toml.'
host=$(rustc -vV | /usr/bin/awk '$1 == "host:" { print $2 }')
case "$host" in
    aarch64-apple-darwin) native=arm64 ;;
    x86_64-apple-darwin) native=x86_64 ;;
    *) fail_build "Unsupported Rust host $host." ;;
esac
if [[ "$arch" == native ]]; then arch=$native; fi

# Resolve a relative override exactly as Cargo does when run from the root.
target=${CARGO_TARGET_DIR:-"$root/unix/target"}
if [[ "$target" != /* ]]; then target="$root/$target"; fi
export CARGO_TARGET_DIR="$target"
unset CARGO_BUILD_TARGET

require_target() {
    local directory library
    directory=$(rustc --print target-libdir --target "$1")
    for library in "$directory"/libstd-*.rlib; do
        if [[ -f "$library" ]]; then return 0; fi
    done
    fail_build "Missing Rust standard library for $1."
}

arm=aarch64-apple-darwin
intel=x86_64-apple-darwin
if [[ "$arch" == universal ]]; then
    require_target "$arm"
    require_target "$intel"
    cargo build --manifest-path unix/Cargo.toml --release --locked --target "$arm"
    cargo build --manifest-path unix/Cargo.toml --release --locked --target "$intel"
elif [[ "$arch" == "$native" ]]; then
    cargo build --manifest-path unix/Cargo.toml --release --locked
    binary="$target/release/snimzo"
else
    if [[ "$arch" == arm64 ]]; then triple=$arm; else triple=$intel; fi
    require_target "$triple"
    cargo build --manifest-path unix/Cargo.toml --release --locked --target "$triple"
    binary="$target/$triple/release/snimzo"
fi

output="$root/dist/macos"
archive="Snimzo-$version-macOS-$arch.zip"
final="$output/Snimzo.app"
[[ ! -L "$root/dist" && ! -L "$output" ]] || fail_build 'The package output must be a local directory.'
/bin/mkdir -p "$output"
if [[ -e "$final" || -L "$final" ]]; then
    [[ -d "$final" && ! -L "$final" ]] || fail_build "Cannot replace $final."
    previous_id=$(/usr/bin/plutil -extract CFBundleIdentifier raw -o - "$final/Contents/Info.plist")
    [[ "$previous_id" == com.dd.snimzo ]] || fail_build "Refusing to replace another application at $final."
fi
[[ ! -d "$output/$archive" && ! -L "$output/$archive" ]] || fail_build "Invalid ZIP destination $output/$archive."
stage=$(/usr/bin/mktemp -d "$output/.snimzo.XXXXXX")
clean_stage() {
    local result=$?
    trap - EXIT
    if [[ -d "$stage/previous.app" && ! -e "$final" ]]; then
        /bin/mv "$stage/previous.app" "$final" || fail_build "Previous app retained at $stage/previous.app."
    fi
    # Only the unique staging directory created above is disposable.
    if [[ "$stage" == "$output"/.snimzo.?????? ]]; then /bin/rm -rf "$stage"; fi
    exit "$result"
}
trap clean_stage EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

app="$stage/Snimzo.app"
resources="$app/Contents/Resources"
exe="$app/Contents/MacOS/snimzo"
plist="$app/Contents/Info.plist"
/usr/bin/install -d -m 755 "$app" "$app/Contents" "$app/Contents/MacOS" "$resources" "$resources/ru.lproj"
if [[ "$arch" == universal ]]; then
    "$lipo" -create "$target/$arm/release/snimzo" "$target/$intel/release/snimzo" -output "$exe"
    /bin/chmod 755 "$exe"
    "$lipo" "$exe" -verify_arch arm64 x86_64
else
    /usr/bin/install -m 755 "$binary" "$exe"
    "$lipo" "$exe" -verify_arch "$arch"
fi

/usr/bin/install -m 644 packaging/macos/Info.plist "$plist"
/usr/bin/plutil -replace CFBundleShortVersionString -string "$version" "$plist"
/usr/bin/plutil -replace CFBundleVersion -string "$version" "$plist"
/usr/bin/install -m 644 assets/Snimzo.icns LICENSE THIRD_PARTY_NOTICES.md "$resources/"
/usr/bin/ditto licenses "$resources/licenses"
localized="$resources/ru.lproj/InfoPlist.strings"
/usr/bin/plutil -create xml1 "$localized"
/usr/bin/plutil -insert NSScreenCaptureUsageDescription -string \
    'Snimzo нужен доступ к экрану, чтобы делать снимки по вашей команде. Снимок можно обрезать, разметить, скопировать или сохранить на Mac.' "$localized"
/usr/bin/plutil -lint "$plist" "$localized"

# Ad-hoc signing is for local use. Screen Recording remains a user decision.
# No developer certificate, signing service, entitlement or policy change.
/usr/bin/codesign --force --sign - --timestamp=none "$app"
/usr/bin/codesign --verify --strict --all-architectures "$app"
/usr/bin/ditto -c -k --sequesterRsrc --keepParent "$app" "$stage/$archive"
/usr/bin/ditto -x -k "$stage/$archive" "$stage/check"
/usr/bin/codesign --verify --strict --all-architectures "$stage/check/Snimzo.app"

# Keep a previous bundle intact until the replacement and ZIP both verify.
if [[ -d "$final" ]]; then /bin/mv "$final" "$stage/previous.app"; fi
/bin/mv -f "$stage/$archive" "$output/$archive"
/bin/mv "$app" "$final"
printf 'Built and verified %s\nArchived %s\n' "$final" "$output/$archive"
