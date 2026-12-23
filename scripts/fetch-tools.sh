#!/usr/bin/env bash
# Downloads pinned ffmpeg/ffprobe builds and gifsicle into a folder: fetch-tools.sh <dir> [os] [arch]
# Linux and Windows get the shared-library builds, so ffmpeg and ffprobe share one copy of the codecs.
# The builds include x265 plus the VideoToolbox, NVENC/NVDEC, Quick Sync, AMF and VA-API backends
# their OS supports. Bump the version, URL and hash together.
# Downloads are kept in KAP_CACHE_DIR (by default the user's cache folder) under their SHA-256.
set -euo pipefail

dir=${1:?Usage: fetch-tools.sh <dir> [macos|linux|windows] [x86_64|aarch64]}
os=${2:-$(uname -s)}
arch=${3:-$(uname -m)}
case "$os" in Darwin | macos) os=macos ;; Linux | linux) os=linux ;; *) os=windows ;; esac
case "$arch" in arm64 | aarch64) arch=aarch64 ;; *) arch=x86_64 ;; esac

mkdir -p "$dir"
dir=$(cd "$dir" && pwd)
work=$(mktemp -d "${TMPDIR:-/tmp}/kap.XXXXXX")
trap 'rm -rf "$work"' EXIT

sha256() {
  if command -v sha256sum >/dev/null; then sha256sum "$1"; else shasum -a 256 "$1"; fi | cut -d' ' -f1
}

cache=${KAP_CACHE_DIR:-${XDG_CACHE_HOME:-$HOME/.cache}/kap-tools}

download() { # url sha256 file
  # A cached copy is checked like a fresh download; a damaged one is downloaded again.
  if [ -f "$cache/$2" ] && cp "$cache/$2" "$3" && [ "$(sha256 "$3")" = "$2" ]; then return; fi
  curl --fail --silent --show-error --location --retry 3 --output "$3" "$1"
  local actual
  actual=$(sha256 "$3")
  if [ "$actual" != "$2" ]; then
    echo "Checksum mismatch for $1: expected $2, got $actual" >&2
    exit 1
  fi
  # Renamed into place, so another run never reads half a file. Failing to cache is not an error.
  mkdir -p "$cache" && cp "$3" "$cache/$2.$$" && mv -f "$cache/$2.$$" "$cache/$2" || rm -f "$cache/$2.$$"
}

static=https://github.com/eugeneware/ffmpeg-static/releases/download/b6.1.1
btbn=https://github.com/BtbN/FFmpeg-Builds/releases/download/autobuild-2026-11-30-12-45/ffmpeg-n9.1-7-gb19b76de55

case "$os-$arch" in
  macos-aarch64)
    download $static/ffmpeg-darwin-arm64 a90e3db6a3fd35f6074b013f948b1aa45b31c6375489d39e572bea3f18336584 "$dir/ffmpeg"
    download $static/ffprobe-darwin-arm64 bb2db6f5d8cef919da12fbf592119a987202a8c060a886f3cab091f9cab90b64 "$dir/ffprobe"
    ;;
  macos-x86_64)
    download $static/ffmpeg-darwin-x64 ebdddc936f61e14049a2d4b549a412b8a40deeff6540e58a9f2a2da9e6b18894 "$dir/ffmpeg"
    download $static/ffprobe-darwin-x64 fa3add0ce901f7241abe0dfc0155d958fc834aca3f8ce61f87cc712ae669c1e0 "$dir/ffprobe"
    ;;
  linux-*)
    if [ "$arch" = aarch64 ]; then
      target=linuxarm64 hash=f7eafbd3f87f37ebf07e4185c1e69132476eb9f9640d36873f999307ad0be32a
    else
      target=linux64 hash=85073619134aceab23f39b27e60fc7fed27a59e15b40ad12555b172bf4b595a5
    fi
    download $btbn-$target-gpl-shared-9.1.tar.xz $hash "$work/ffmpeg.tar.xz"
    tar -xJf "$work/ffmpeg.tar.xz" -C "$work" --strip-components 1
    # The programs look for their libraries in ../lib, so they go in bin/ with links beside the app.
    mkdir -p "$dir/bin" "$dir/lib"
    cp "$work/bin/ffmpeg" "$work/bin/ffprobe" "$dir/bin/"
    # Only the names the loader asks for (libfoo.so.N), each as a real file.
    for lib in "$work"/lib/*.so.*; do
      if [ -L "$lib" ]; then cp -L "$lib" "$dir/lib/"; fi
    done
    ln -sf bin/ffmpeg bin/ffprobe "$dir/"
    ;;
  windows-*)
    if [ "$arch" = aarch64 ]; then
      target=winarm64 hash=5345e39b2db418beea68b6a89786510136075ab01c2ac4907d2fca0a5279197a
    else
      target=win64 hash=65b78c3dd8e2885e1ac98f8ff39ae04fde4d88e9373fe30f24b87a4644ff3df4
    fi
    download $btbn-$target-gpl-shared-9.1.zip $hash "$work/ffmpeg.zip"
    if command -v unzip >/dev/null; then
      unzip -q "$work/ffmpeg.zip" -d "$work"
    else # Git Bash has no unzip, but the tar of Windows reads zip files.
      (cd "$work" && "$(cygpath "$SYSTEMROOT")/System32/tar.exe" -xf ffmpeg.zip)
    fi
    cp "$work"/ffmpeg-*/bin/ffmpeg.exe "$work"/ffmpeg-*/bin/ffprobe.exe "$work"/ffmpeg-*/bin/*.dll "$dir/"
    ;;
esac

# gifsicle shrinks GIF exports.
if [ "$os" = windows ]; then
  download https://raw.githubusercontent.com/imagemin/gifsicle-bin/v5.3.0/vendor/win/x64/gifsicle.exe 7ee5c0ce1e5d1c35fcdd184dff937309329bd52e0f547d77e96c45c7a95505d4 "$dir/gifsicle.exe"
else
  download https://www.lcdf.org/gifsicle/gifsicle-1.96.tar.gz fd23d279681a6dfe3c15264e33f344045b3ba473da4d19f49e67a50994b077fb "$work/gifsicle.tar.gz"
  mkdir "$work/gifsicle"
  tar -xzf "$work/gifsicle.tar.gz" -C "$work/gifsicle" --strip-components 1
  flags=-O2 host=()
  if [ "$os" = macos ]; then
    # Lets configure know that it may not be able to run what it compiles.
    host=("--host=$arch-apple-darwin")
    flags="-O2 -arch $([ "$arch" = aarch64 ] && echo arm64 || echo x86_64) -mmacosx-version-min=13.0"
  fi
  (cd "$work/gifsicle" && ./configure ${host[@]+"${host[@]}"} --disable-gifview --disable-gifdiff CFLAGS="$flags" LDFLAGS="$flags" && make -j4) >"$work/log" 2>&1 || { tail -30 "$work/log" >&2; exit 1; }
  cp "$work/gifsicle/src/gifsicle" "$dir/"
fi
chmod +x "$dir"/*
echo "Tools for $os-$arch are in $dir"
