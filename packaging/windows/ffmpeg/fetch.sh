#!/usr/bin/env bash
# Export the exact trees used by the build. Only this stage needs network access.
set -euo pipefail
export LC_ALL=C GIT_TERMINAL_PROMPT=0
cd -- "$(dirname "$0")"
mkdir sources
scratch=$(mktemp -d)
while read -r name revision upstream; do
    [[ $name =~ ^[a-z0-9]+$ && $revision =~ ^[0-9a-f]{40}$ && $upstream == https://* ]]
    echo "Fetching $name at $revision"
    checkout="$scratch/$name"
    git init --quiet "$checkout"
    opt=()
    subset=()
    # Only use the MIT headers from AMF, never the redistributables or examples.
    if [[ $name == amf ]]; then
        opt=(--filter=blob:none)
        subset=(LICENSE.txt amf/public/include)
    fi
    git -C "$checkout" remote add origin "$upstream"
    for attempt in 1 2 3; do
        if git -C "$checkout" -c protocol.version=2 fetch -q --depth=1 --no-tags "${opt[@]}" origin "$revision"; then
            break
        fi
        if [[ $attempt == 3 ]]; then exit 1; fi
        sleep "$((attempt * 3))"
    done
    [[ $(git -C "$checkout" rev-parse 'FETCH_HEAD^{commit}') == "$revision" ]]
    mkdir "sources/$name"
    git -C "$checkout" archive --format=tar "$revision" "${subset[@]}" | tar -xf - -C "sources/$name"
done < sources.lock
# The source package is a standalone build tree. Record checksums before compiling.
find sources -type f -print0 | sort -z | xargs -0 sha256sum > SOURCE-SHA256SUMS
sha256sum sources.lock build.sh fetch.sh install-tools.sh licenses.py toolchain.cmake README.md >> SOURCE-SHA256SUMS
tar --format=gnu --sort=name --owner=0 --group=0 --numeric-owner --mtime='@1798156800' \
    --transform='flags=r;s,^,snimzo-ffmpeg-9.1/,' \
    -cf - SOURCE-SHA256SUMS sources sources.lock build.sh fetch.sh install-tools.sh licenses.py toolchain.cmake README.md \
    | gzip -n -3 > Snimzo-FFmpeg-9.1-sources.tar.gz
sha256sum Snimzo-FFmpeg-9.1-sources.tar.gz
