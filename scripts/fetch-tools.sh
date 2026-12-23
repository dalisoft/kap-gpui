#!/usr/bin/env bash
# Downloads pinned ffmpeg/ffprobe builds and gifsicle into a folder: fetch-tools.sh <dir> [os] [arch]
# The builds include x265 plus the VideoToolbox, NVENC/NVDEC, Quick Sync, AMF and VA-API backends
# their OS supports. Bump the version, URL and hash together.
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

download() { # url sha256 file
  curl --fail --silent --show-error --location --retry 3 --output "$3" "$1"
  local actual
  actual=$(sha256 "$3")
  if [ "$actual" != "$2" ]; then
    echo "Checksum mismatch for $1: expected $2, got $actual" >&2
    exit 1
  fi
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
      target=linuxarm64 hash=4d1269102e02fc809d6564c8c914b955e8210c7cda4a0ae6abaa8601a6388c0f
    else
      target=linux64 hash=1baa4ab43583a6c9882e7c7e61ed3bf16f8f09254c9a4265d616c30fe1fdf173
    fi
    download $btbn-$target-gpl-9.1.tar.xz $hash "$work/ffmpeg.tar.xz"
    tar -xJf "$work/ffmpeg.tar.xz" -C "$work" --strip-components 1
    cp "$work/bin/ffmpeg" "$work/bin/ffprobe" "$dir/"
    ;;
  windows-*)
    if [ "$arch" = aarch64 ]; then
      target=winarm64 hash=aacf1a4bb73a3da118361d0a7e02dc9a3ebbd805b9218994b1a1cfad2579b73f
    else
      target=win64 hash=9eed0a1d7afe36f2ecb44c03104a545c62ef87cc017f7d862ea18bffe0204a14
    fi
    download $btbn-$target-gpl-9.1.zip $hash "$work/ffmpeg.zip"
    unzip -q "$work/ffmpeg.zip" -d "$work"
    cp "$work"/ffmpeg-*/bin/ffmpeg.exe "$work"/ffmpeg-*/bin/ffprobe.exe "$dir/"
    ;;
esac

# gifsicle shrinks GIF exports.
if [ "$os" = windows ]; then
  download https://raw.githubusercontent.com/imagemin/gifsicle-bin/v5.3.0/vendor/win/x64/gifsicle.exe 7ee5c0ce1e5d1c35fcdd184dff937309329bd52e0f547d77e96c45c7a95505d4 "$dir/gifsicle.exe"
else
  download https://www.lcdf.org/gifsicle/gifsicle-1.96.tar.gz fd23d279681a6dfe3c15264e33f344045b3ba473da4d19f49e67a50994b077fb "$work/gifsicle.tar.gz"
  mkdir "$work/gifsicle"
  tar -xzf "$work/gifsicle.tar.gz" -C "$work/gifsicle" --strip-components 1
  flags=-O2
  if [ "$os" = macos ]; then
    flags="-O2 -arch $([ "$arch" = aarch64 ] && echo arm64 || echo x86_64) -mmacosx-version-min=13.0"
  fi
  (cd "$work/gifsicle" && ./configure --disable-gifview --disable-gifdiff CFLAGS="$flags" LDFLAGS="$flags" && make -j4) >"$work/log" 2>&1 || { tail -30 "$work/log" >&2; exit 1; }
  cp "$work/gifsicle/src/gifsicle" "$dir/"
fi
chmod +x "$dir"/*
echo "Tools for $os-$arch are in $dir"
