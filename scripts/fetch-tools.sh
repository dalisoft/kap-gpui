#!/usr/bin/env bash
# Puts ffmpeg, ffprobe and gifsicle into a folder: fetch-tools.sh <dir> [os] [arch]
# build-ffmpeg.sh makes the first two, with their libraries. For gifsicle, bump the version, URL and
# hash together. KAP_CACHE_DIR (by default the user's cache folder) keeps the build, and downloads
# under their SHA-256.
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

# ffmpeg and ffprobe are built once and kept under the hash of the script that builds them.
build=$(dirname "$0")/build-ffmpeg.sh
built=$cache/ffmpeg-$(sha256 "$build")-$os-$arch
if [ ! -d "$built" ]; then
  "$build" "$work/built" "$os" "$arch"
  # Renamed into place, so another run never finds half a build.
  mkdir -p "$cache"
  rm -rf "$built.$$"
  cp -R "$work/built" "$built.$$"
  mv "$built.$$" "$built"
fi
for file in "$built"/*; do
  rm -f "$dir/${file##*/}" # It may be a link, or a program that macOS has already checked.
  cp "$file" "$dir/"
done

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
