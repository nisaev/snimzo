#!/usr/bin/env bash
# Run in Ubuntu 24.04 with the source archive expanded. No network during compilation.
set -euo pipefail
cd -- "$(dirname "$0")"
export LC_ALL=C TZ=UTC SOURCE_DATE_EPOCH=1798156800
export PREFIX="$PWD/prefix"
export PKG_CONFIG_LIBDIR="$PREFIX/lib/pkgconfig:$PREFIX/share/pkgconfig"
unset PKG_CONFIG_PATH
root=$PWD
jobs=${JOBS:-$(nproc)}
triple=x86_64-w64-mingw32
cc=$triple-gcc-posix
cxx=$triple-g++-posix
export CFLAGS="-O2 -ffile-prefix-map=$PWD=/snimzo-ffmpeg"
export CXXFLAGS="$CFLAGS"
export LDFLAGS="-static -Wl,--no-insert-timestamp"
export CMAKE_BUILD_PARALLEL_LEVEL="$jobs"
mkdir -p "$PREFIX/lib/pkgconfig" "$PREFIX/include" obj
sha256sum --quiet -c SOURCE-SHA256SUMS

cmake_build() {
    local name=$1 dir=$2
    shift 2
    cmake -G Ninja -S "$dir" -B "obj/$name" \
        -DCMAKE_TOOLCHAIN_FILE="$root/toolchain.cmake" -DCMAKE_BUILD_TYPE=Release \
        -DCMAKE_INSTALL_PREFIX="$PREFIX" -DCMAKE_INSTALL_LIBDIR=lib \
        -DBUILD_SHARED_LIBS=OFF -DFETCHCONTENT_FULLY_DISCONNECTED=ON \
        -DCMAKE_INTERPROCEDURAL_OPTIMIZATION=OFF "$@"
    cmake --build "obj/$name" --parallel "$jobs"
    cmake --install "obj/$name"
}

build_component() {
    echo "::group::Build $1"
    case "$1" in
        av1)
            cmake_build svtav1 sources/svtav1 -DBUILD_TESTING=OFF -DBUILD_APPS=OFF -DSVT_AV1_LTO=OFF
            ;;
        aom)
            cmake_build aom sources/aom -DAOM_TARGET_CPU=x86_64 \
                -DENABLE_EXAMPLES=OFF -DENABLE_TESTS=OFF -DENABLE_TOOLS=OFF \
                -DENABLE_DOCS=OFF -DCONFIG_TUNE_VMAF=0
            ;;
        x264)
            (
                mkdir obj/x264
                cd obj/x264
                CC="$cc" "$root/sources/x264/configure" --prefix="$PREFIX" \
                    --host="$triple" --cross-prefix="$triple-" --enable-static --disable-cli \
                    --disable-lavf --disable-swscale --disable-opencl --bit-depth=8
                make -j"$jobs"
                make install
            )
            ;;
        x265)
            cmake_build x265 sources/x265/source -DENABLE_SHARED=OFF -DENABLE_CLI=OFF \
                -DENABLE_HDR10_PLUS=OFF -DENABLE_PIC=ON -DCMAKE_ASM_NASM_FLAGS=-w-macro-params-legacy
            ;;
        hardware)
            make -C sources/ffnvcodec PREFIX="$PREFIX" install
            cp -R sources/amf/amf/public/include "$PREFIX/include/AMF"
            # Adjust the MSVC-only #if in a disposable copy for MinGW, keeping the input pristine.
            cp -a sources/onevpl obj/vpl-src
            sed -i 's/^#if _MSC_VER < 1400$/#if defined(_MSC_VER) \&\& _MSC_VER < 1400/' \
                obj/vpl-src/libvpl/src/windows/mfx_dispatcher_defs.h
            cmake_build vpl obj/vpl-src -DBUILD_DISPATCHER=ON -DBUILD_DEV=ON -DBUILD_PREVIEW=OFF \
                -DBUILD_TOOLS=OFF -DBUILD_TOOLS_ONEVPL_EXPERIMENTAL=OFF -DINSTALL_EXAMPLE_CODE=OFF \
                -DBUILD_TESTS=OFF -DCMAKE_INSTALL_BINDIR="$PREFIX/bin" -DCMAKE_INSTALL_LIBDIR="$PREFIX/lib"
            echo 'Libs.private: -lstdc++ -lwinpthread' >> "$PREFIX/lib/pkgconfig/vpl.pc"
            ;;
        *) echo "Unexpected component $1" >&2; exit 2 ;;
    esac
    echo "::endgroup::"
}

build_tools() {
    mkdir -p obj/ffmpeg dist/bin
    cp -a sources/ffmpeg obj/ffmpeg-src
    echo 9.1-63-g97bfcd7fe3 > obj/ffmpeg-src/VERSION
    (
        cd obj/ffmpeg
        # The recorder writes uncompressed AVI over stdin. FFmpeg only needs the selected
        # codecs, filtered test sources, seekable file descriptors and MP4/Matroska.
        "$root/obj/ffmpeg-src/configure" \
            --arch=x86_64 --target-os=mingw32 --enable-cross-compile --cross-prefix="$triple-" \
            --cc="$cc" --cxx="$cxx" --pkg-config=pkg-config --pkg-config-flags=--static \
            --extra-cflags="-I$PREFIX/include" --extra-ldflags="-L$PREFIX/lib -static -Wl,--no-insert-timestamp" \
            --extra-libs="-lstdc++ -lwinpthread" --enable-static --disable-shared \
            --disable-autodetect --disable-debug --disable-doc --disable-network --disable-ffplay \
            --enable-gpl --enable-version3 --enable-w32threads --disable-pthreads \
            --disable-everything --enable-ffmpeg --enable-ffprobe \
            --enable-libsvtav1 --enable-libaom --enable-libx264 --enable-libx265 \
            --enable-ffnvcodec --enable-nvenc --enable-libvpl --enable-amf \
            --enable-dxva2 --enable-d3d11va \
            --enable-protocol=pipe,fd,file --enable-demuxer=avi,matroska,mov --enable-indev=lavfi \
            --enable-filter=scale,setsar,format,aformat,aresample,testsrc,color,anullsrc,anull,null,fps,trim,atrim,sine \
            --enable-muxer=mp4,matroska,null,pcm_s16le --enable-parser=av1,h264,hevc,aac \
            --enable-encoder=aac,libsvtav1,libaom_av1,libx264,libx265,wrapped_avframe,pcm_s16le,rawvideo \
            --enable-encoder=av1_nvenc,h264_nvenc,hevc_nvenc,av1_qsv,h264_qsv,hevc_qsv,av1_amf,h264_amf,hevc_amf \
            --enable-decoder=rawvideo,pcm_s16le,wrapped_avframe,h264,hevc,aac,av1,libaom_av1 \
            --enable-bsf=av1_metadata,extract_extradata,aac_adtstoasc,h264_mp4toannexb,hevc_mp4toannexb \
            --extra-version=snimzo.1 || { tail -n 100 ffbuild/config.log; exit 1; }
        for encoder in LIBAOM_AV1 LIBSVTAV1 LIBX264 LIBX265 AAC {AV1,H264,HEVC}_{NVENC,QSV,AMF}; do
            grep -q "^#define CONFIG_${encoder}_ENCODER 1$" config_components.h || { echo "Missing: $encoder"; exit 1; }
        done
        make -j"$jobs" ffmpeg.exe ffprobe.exe
        "$triple-strip" --strip-all ffmpeg.exe ffprobe.exe
        cp ffmpeg.exe "$root/dist/bin/"
        cp ffprobe.exe "$root/dist/"
        "$triple-objdump" -p ffmpeg.exe | awk '/DLL Name:/ {print $3}' > "$root/dist/imports.txt"
        cat "$root/dist/imports.txt"
        if grep -Ei '(^lib|^av(codec|util|format|device|filter)|^sw(resample|scale)|^vcruntime|^msvcp)' "$root/dist/imports.txt"; then
            echo "Unexpected external runtime"; exit 1
        fi
    )
    python3 licenses.py
    (cd dist && sha256sum bin/ffmpeg.exe LICENSE README.txt ffprobe.exe | tee SHA256SUMS)
}

case "${1:-all}" in
    all)
        for part in av1 aom x264 x265 hardware; do build_component "$part"; done
        build_tools
        ;;
    link) build_tools ;;
    *) build_component "$1" ;;
esac
