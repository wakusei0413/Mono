#!/usr/bin/env bash
# Run in MSYS2 MINGW64 for Windows, on Linux with MONO_FFMPEG_CROSS_WIN64=1 to cross-compile
# for Windows (msvcrt), or on Linux without it to test the decoder build.
set -euo pipefail

script="$(realpath "${BASH_SOURCE[0]}")"
dist="$PWD/target/ffmpeg-dist"
version=8.1.2
archive="ffmpeg-$version-source.tar.gz"
checksum=9fd092511605bbebafe095ea6d38d9e40f34d12f7386e1258372df8be0576eb7
mkdir -p "$dist/ffmpeg"
cd "$dist"

if [[ ! -f "$archive" ]]; then
    curl --fail --location --retry 3 \
        "https://codeload.github.com/FFmpeg/FFmpeg/tar.gz/refs/tags/n$version" \
        --output "$archive.tmp"
    mv "$archive.tmp" "$archive"
fi
echo "$checksum  $archive" | sha256sum --check

work="$(mktemp -d)"
trap 'rm -rf -- "$work"' EXIT
tar -xzf "$archive" -C "$work" --strip-components=1
cd "$work"

platform_flags=()
extension=
shared_mode="${MONO_FFMPEG_SHARED:-0}"
is_cross_win=0
if [[ "${MSYSTEM:-}" == MINGW64 ]]; then
    if [[ "$shared_mode" == "1" ]]; then
        # Build shared avformat/avcodec/avutil/swresample DLLs for Mono's in-process C bridge.
        platform_flags+=(--enable-shared --disable-static)
    else
        # Keep the helpers self-contained and use MINGW64's msvcrt target.
        platform_flags+=(--extra-ldflags=-static)
    fi
    extension=.exe
elif [[ "${MONO_FFMPEG_CROSS_WIN64:-0}" == "1" ]]; then
    is_cross_win=1
    platform_flags+=(
        --target-os=mingw32
        --arch=x86_64
        --cross-prefix=x86_64-w64-mingw32-
        --enable-cross-compile
        --x86asmexe=nasm
    )
    if [[ "$shared_mode" == "1" ]]; then
        platform_flags+=(--enable-shared --disable-static)
    else
        # Keep the helpers self-contained and use MinGW-w64's msvcrt target (Windows 7 SP1 compat).
        platform_flags+=(--extra-ldflags=-static)
    fi
    extension=.exe
elif [[ "$shared_mode" == "1" ]]; then
    platform_flags+=(--enable-shared --disable-static)
fi
./configure \
    --disable-everything --disable-autodetect --disable-network --disable-doc \
    --disable-gpl --disable-ffplay --disable-debug \
    --enable-protocol=file,pipe \
    --enable-demuxer=ape,wv,dsf,iff,mpc,mpc8,tak,asf,asf_o,ac3,eac3,dts,dtshd,spdif,wav,aiff \
    --enable-decoder=ape,wavpack,dsd_lsbf,dsd_lsbf_planar,dsd_msbf,dsd_msbf_planar,dst,mpc7,mpc8,tak,wmav1,wmav2,wmapro,wmalossless,wmavoice,ac3,eac3,dca \
    --enable-parser=ac3,dca,tak \
    --enable-filter=aresample,atrim \
    --enable-encoder=pcm_f32le --enable-muxer=pcm_f32le \
    "${platform_flags[@]}" "$@" | tee configure.log
if grep -E '^WARNING: Option .* did not match' configure.log; then
    exit 1
fi
make -j "${FFMPEG_BUILD_JOBS:-4}"
for tool in ffmpeg ffprobe; do
    if [[ "$is_cross_win" != "1" ]]; then
        "./$tool$extension" -version
    fi
    cp "$tool$extension" "$dist/ffmpeg/"
done
if [[ "$shared_mode" == "1" ]]; then
    find libavformat libavcodec libavutil libswresample -maxdepth 1 \
        \( -name '*.dll' -o -name '*.so*' -o -name '*.dylib' \) \
        -exec cp -P {} "$dist/ffmpeg/" \;
fi
cp COPYING.LGPLv2.1 COPYING.LGPLv3 "$script" "$dist/ffmpeg/"
cat > "$dist/ffmpeg/README.txt" <<EOF
FFmpeg $version, built for Mono's local audio decoder under LGPL.
FFmpeg project: https://ffmpeg.org/
Corresponding source: $archive, available as an asset alongside this Mono release.
Build configuration and steps: build.sh in this directory.
EOF
