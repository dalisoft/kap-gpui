#!/usr/bin/env bash
# Builds ffmpeg and ffprobe from pinned sources into a folder: build-ffmpeg.sh <dir> [os] [arch]
# The libraries of FFmpeg are shared by both programs and go next to them. All parts of FFmpeg itself
# are in, but of the codec libraries only those that Kap uses. x265 and x264 make the result GPL v2 or
# later. Never add --enable-nonfree: such a build may not be given to others.
# macOS builds for both of its architectures; on Linux and Windows it has to be the one of the computer.
# See contributing.md for the tools it needs. JOBS limits the compiler processes. The result depends on
# this file and the compiler only, so its hash can be the key of a cache.
set -euo pipefail

dir=${1:?Usage: build-ffmpeg.sh <dir> [macos|linux|windows] [x86_64|aarch64]}
os=${2:-$(uname -s)}
arch=${3:-$(uname -m)}
case "$os" in Darwin | macos) os=macos ;; Linux | linux) os=linux ;; *) os=windows ;; esac
case "$arch" in arm64 | aarch64) arch=aarch64 ;; *) arch=x86_64 ;; esac
jobs=${JOBS:-$(nproc 2>/dev/null || sysctl -n hw.ncpu)}

needs=(git cmake ninja make perl pkg-config)
[ "$arch" = aarch64 ] || needs+=(nasm)
case "$os" in linux) needs+=(gcc g++ clang curl python3 readelf) ;; windows) needs+=(gcc g++ clang curl objdump) ;; esac
for tool in "${needs[@]}"; do
  command -v "$tool" >/dev/null || { echo "Building ffmpeg needs $tool, see contributing.md" >&2; exit 1; }
done

mkdir -p "$dir"
dir=$(cd "$dir" && pwd)
work=$(mktemp -d "${TMPDIR:-/tmp}/kap.XXXXXX")
work=$(cd "$work" && pwd -P)
trap 'rm -rf "$work"' EXIT
out=$work/out
mkdir -p "$out/lib/pkgconfig" "$out/include"
cd "$work"

step() { # name command...
  local name=$1 started=$SECONDS
  shift
  # Not in a condition, where bash would ignore `set -e` inside the functions.
  set +e
  (set -e; "$@") >"$work/$name.log" 2>&1
  local status=$?
  set -e
  if [ $status != 0 ]; then
    [ ! -f "$work/$name/ffbuild/config.log" ] || tail -n 40 "$work/$name/ffbuild/config.log" >&2
    tail -n 60 "$work/$name.log" >&2
    echo "Building $name failed" >&2
    exit 1
  fi
  echo "$name: $((SECONDS - started)) s"
}

# A commit hash is also the checksum of everything in the commit.
source_of() { # folder url commit version
  local try
  git init -q "$1"
  git -C "$1" config core.autocrlf false # Configure scripts with Windows line ends don't run.
  for try in 1 2 3 4; do
    if git -C "$1" fetch -q --depth 1 "$2" "$3"; then break; fi
    [ "$try" != 4 ] || return 1
    sleep $((try * 5))
  done
  # The builds take their version from the tag.
  git -C "$1" update-ref "refs/tags/$4" "$3"
  git -C "$1" -c advice.detachedHead=false checkout -q "$3"
}

sources() {
  local job all=()
  source_of ffmpeg https://github.com/FFmpeg/FFmpeg 74e4393595cf2b5857f0da925c4e0dd74ea306e5 n9.1 & all+=($!)
  source_of x264 https://code.videolan.org/videolan/x264.git b35605ace3ddf7c1a5d67a2eb553f034aef41d55 stable & all+=($!)
  source_of x265 https://bitbucket.org/multicoreware/x265_git e444744c03978c1fb4e037168967020cf2648427 4.2 & all+=($!)
  source_of aom https://aomedia.googlesource.com/aom b141d9c45db236335351c8a4b2a14b3ade27c937 v3.15.3 & all+=($!)
  source_of vpx https://chromium.googlesource.com/webm/libvpx 6df3ec34557879fff673706f4a1d9fbd0f3a6f0e v1.17.0 & all+=($!)
  source_of opus https://github.com/xiph/opus 22244de5a79bd1d6d623c32e72bf1954b56235be v1.6.1 & all+=($!)
  if [ "$os" != macos ]; then
    source_of zlib https://github.com/madler/zlib 99623ef7097352da7993ba614161fd6a311e046e v1.4 & all+=($!)
    # Newer headers need newer drivers, and those no longer support older cards.
    source_of nvcodec https://github.com/FFmpeg/nv-codec-headers c69278340ab1d5559c7d7bf0edf615dc33ddbba7 n12.2.72.0 & all+=($!)
    amf_headers & all+=($!)
    if [ "$arch" = x86_64 ]; then
      source_of vpl https://github.com/intel/libvpl d77f9195cf495b937631607333288fd917ae8939 v2.17.0 & all+=($!)
    fi
  fi
  if [ "$os" = linux ]; then
    source_of implib https://github.com/yugr/Implib.so a3e167cf978a5b8a38ec0f710d8c4331e8dcdd9a pinned & all+=($!)
  fi
  for job in "${all[@]}"; do wait "$job"; done
}

# The repository itself is several hundred megabytes.
amf_headers() {
  local url=https://github.com/GPUOpen-LibrariesAndSDKs/AMF/releases/download/v1.5.3/AMF-headers-v1.5.3.tar.gz
  curl --fail --silent --show-error --location --retry 3 --output amf.tar.gz "$url"
  echo "0f521ad98041f8001147cded4a660127f18b1c27a801a5cd691bda1fa48381be  amf.tar.gz" | sha256sum -c -
  tar -xzf amf.tar.gz
  cp -R amf-headers-v1.5.3/AMF "$out/include/"
}

# Only what is built here can be found, not what happens to be installed.
export PKG_CONFIG_LIBDIR=$out/lib/pkgconfig
cc=${CC:-gcc} cmake_options=() x264_options=() ffmpeg_options=()
case "$os" in
  macos)
    clang_arch=$([ "$arch" = aarch64 ] && echo arm64 || echo x86_64)
    export MACOSX_DEPLOYMENT_TARGET=13.0
    SDKROOT=${SDKROOT:-$(xcrun --sdk macosx --show-sdk-path)}
    export SDKROOT
    cc="clang -arch $clang_arch"
    # x265 passes ARM_ARGS to its assembler files, which get no other architecture.
    cmake_options=(-DCMAKE_SYSTEM_NAME=Darwin "-DCMAKE_SYSTEM_PROCESSOR=$clang_arch"
      "-DCMAKE_OSX_ARCHITECTURES=$clang_arch" "-DARM_ARGS=-arch;$clang_arch")
    x264_options=("--host=$arch-apple-darwin")
    vpx_target=$clang_arch-darwin22-gcc
    # shellcheck disable=SC2054
    ffmpeg_options=(--enable-cross-compile --target-os=darwin "--arch=$clang_arch" "--cc=$cc"
      --install-name-dir=@loader_path --extra-ldflags=-Wl,-dead_strip
      --enable-videotoolbox --enable-audiotoolbox --enable-avfoundation --enable-coreimage
      --enable-appkit --enable-securetransport
      # Without autodetection, FFmpeg looks for it in the C library only.
      --enable-iconv --extra-libs=-liconv)
    ;;
  linux)
    vpx_target=$([ "$arch" = aarch64 ] && echo arm64 || echo x86_64)-linux-gcc
    # The linker reads it. As an option it would have to survive several rounds of quoting.
    # shellcheck disable=SC2016
    export LD_RUN_PATH='$ORIGIN'
    ffmpeg_options=(--extra-ldflags=-static-libgcc --enable-iconv
      --enable-ffnvcodec --enable-cuvid --enable-nvdec --enable-nvenc --enable-cuda-llvm --enable-amf
      --enable-libdrm --enable-vaapi --enable-libpulse
      --enable-libxcb --enable-libxcb-shm --enable-libxcb-xfixes --enable-libxcb-shape)
    ;;
  windows)
    vpx_target=x86_64-win64-gcc
    ffmpeg_options=(--extra-ldflags=-static-libgcc --enable-schannel
      --enable-ffnvcodec --enable-cuvid --enable-nvdec --enable-nvenc --enable-cuda-llvm --enable-amf
      --enable-d3d11va --enable-d3d12va --enable-dxva2 --enable-mediafoundation)
    ;;
esac
if [ "$os" != macos ] && [ "$arch" = x86_64 ]; then ffmpeg_options+=(--enable-libvpl); fi

with_cmake() { # source build options...
  local source=$1 build=$2
  shift 2
  cmake -G Ninja -S "$source" -B "$build" -DCMAKE_BUILD_TYPE=Release "-DCMAKE_INSTALL_PREFIX=$out" \
    -DCMAKE_INSTALL_LIBDIR=lib -DBUILD_SHARED_LIBS=OFF -DCMAKE_POSITION_INDEPENDENT_CODE=ON \
    -DCMAKE_POLICY_VERSION_MINIMUM=3.5 ${cmake_options[@]+"${cmake_options[@]}"} "$@"
  ninja -C "$build" -j "$jobs"
}

# The linker looks here first, so these end up inside the libraries. GCC allows that for its own.
static_runtime() {
  local lib file
  for lib in libstdc++.a libgcc_eh.a libpthread.a libwinpthread.a; do
    file=$("$cc" "-print-file-name=$lib")
    # GCC repeats the name of a file it doesn't have.
    if [ "$file" != "$lib" ]; then cp "$file" "$out/lib/"; fi
  done
  # On Linux it is part of the C library, which has to stay shared.
  [ "$os" = windows ] || rm -f "$out/lib/libpthread.a"
  cd zlib
  "$cc" -O2 -fPIC -DHAVE_UNISTD_H -c ./*.c
  ar rcs "$out/lib/libz.a" ./*.o
  cp zlib.h zconf.h "$out/include/"
}

# Replaces a library of the system with a small one that loads it at the first call. Without it, ffmpeg
# wouldn't even start on a computer that lacks one of them.
on_demand() { # pkg-config name, library
  local pkg=$1 lib=$2 so version cflags name
  so=$("$cc" "-print-file-name=$lib")
  [ "$so" != "$lib" ] || { echo "$lib is not installed" >&2; return 1; }
  version=$(env -u PKG_CONFIG_LIBDIR pkg-config --modversion "$pkg")
  cflags=$(env -u PKG_CONFIG_LIBDIR pkg-config --cflags "$pkg")
  name=kap-$pkg
  mkdir "$work/implib/$pkg"
  cd "$work/implib/$pkg"
  python3 ../implib-gen.py --target "$arch-linux-gnu" "$so"
  "$cc" -O2 -fPIC -Wa,--noexecstack -c ./*.tramp.S ./*.init.c
  ar rcs "$out/lib/lib$name.a" ./*.o
  printf 'Name: %s\nDescription: Loaded on demand\nVersion: %s\nLibs: -L%s -l%s -ldl -lpthread\nCflags: %s\n' \
    "$pkg" "$version" "$out/lib" "$name" "$cflags" >"$PKG_CONFIG_LIBDIR/$pkg.pc"
}

system_libraries() {
  on_demand libva libva.so.2
  on_demand libva-drm libva-drm.so.2
  on_demand libdrm libdrm.so.2
  on_demand libpulse libpulse.so.0
  on_demand xcb libxcb.so.1
  on_demand xcb-shm libxcb-shm.so.0
  on_demand xcb-xfixes libxcb-xfixes.so.0
  on_demand xcb-shape libxcb-shape.so.0
}

build_x264() {
  cd x264
  CC=$cc ./configure "--prefix=$out" --enable-static --disable-cli --enable-pic \
    ${x264_options[@]+"${x264_options[@]}"}
  make -j "$jobs"
  make install-lib-static
}

# 8 and 10 bits in one library, so that a recording with 10 bits isn't reduced.
build_x265() {
  local options=(-DENABLE_SHARED=OFF -DENABLE_CLI=OFF -DENABLE_LIBNUMA=OFF)
  with_cmake x265/source x265/10 "${options[@]}" -DHIGH_BIT_DEPTH=ON -DEXPORT_C_API=OFF
  cp x265/10/libx265.a "$out/lib/libx265-10.a"
  with_cmake x265/source x265/8 "${options[@]}" -DEXTRA_LIB=x265-10 -DLINKED_10BIT=ON
  ninja -C x265/8 install
  sed -i.bak -e 's/-lx265$/-lx265 -lx265-10/' -e 's/-lgcc_s/-lgcc_eh/g' "$PKG_CONFIG_LIBDIR/x265.pc"
}

build_aom() {
  with_cmake aom aom/kap "-DAOM_TARGET_CPU=$([ "$arch" = aarch64 ] && echo arm64 || echo x86_64)" \
    -DENABLE_TESTS=OFF -DENABLE_TOOLS=OFF -DENABLE_EXAMPLES=OFF -DENABLE_DOCS=OFF
  ninja -C aom/kap install
}

build_vpx() {
  mkdir vpx/kap
  cd vpx/kap
  ../configure "--prefix=$out" "--target=$vpx_target" --enable-pic --enable-vp9-highbitdepth \
    --disable-vp8 --disable-vp9-decoder --disable-examples --disable-tools --disable-docs --disable-unit-tests
  make -j "$jobs"
  make install
}

build_opus() {
  with_cmake opus opus/kap
  ninja -C opus/kap install
}

build_vpl() {
  # MinGW doesn't define _MSC_VER, which counts as an old Visual Studio here.
  sed -i.bak 's/^#if _MSC_VER < 1400/#if defined(_MSC_VER) \&\& _MSC_VER < 1400/' \
    vpl/libvpl/src/windows/mfx_dispatcher_defs.h
  with_cmake vpl vpl/kap -DBUILD_TESTS=OFF -DBUILD_EXAMPLES=OFF -DINSTALL_EXAMPLES=OFF
  ninja -C vpl/kap install
  sed -i.bak 's/^Libs.private:.*/& -lstdc++/' "$PKG_CONFIG_LIBDIR/vpl.pc"
}

# ffmpeg prints its options, so no path of this computer may be among them.
build_ffmpeg() {
  cd ffmpeg
  ./configure --enable-gpl --enable-shared --disable-static --disable-autodetect --disable-debug \
    --disable-doc --disable-ffplay --pkg-config=pkg-config --pkg-config-flags=--static \
    --extra-cflags=-I../out/include --extra-ldflags=-L../out/lib "${ffmpeg_options[@]}" --enable-zlib \
    --enable-libx264 --enable-libx265 --enable-libaom --enable-libvpx --enable-libopus
  make -j "$jobs"
  make install "DESTDIR=$work/install"
}

# Programs and libraries, without links, headers and import libraries.
collect() {
  local lib from=$work/install/usr/local
  if [ "$os" = windows ]; then
    cp "$from"/bin/*.exe "$from"/bin/*.dll "$dir/"
    return
  fi
  cp "$from/bin/ffmpeg" "$from/bin/ffprobe" "$dir/"
  # Under the names that the loader asks for, which are links to the full version.
  for lib in "$from"/lib/*; do
    if [[ $lib =~ /lib[a-z]+(\.so\.[0-9]+|\.[0-9]+\.dylib)$ ]]; then cp -L "$lib" "$dir/"; fi
  done
}

# Everything else has to be part of every installation of the system.
check_dependencies() {
  local file name bad=0
  for file in "$dir"/*; do
    case "$os" in
      macos) otool -L "$file" | sed -n 's/^[[:space:]]\{1,\}\([^ ]*\).*/\1/p' ;;
      linux) readelf -d "$file" | sed -n 's/.*(NEEDED).*\[\(.*\)\]/\1/p' ;;
      windows) objdump -p "$file" | sed -n 's/.*DLL Name: //p' | tr -d '\r' ;;
    esac | sort -u >"$work/needed"
    while read -r name; do
      case "$name" in
        /usr/lib/* | /System/Library/*) continue ;;
        libc.so.6 | libm.so.6 | libmvec.so.1 | libdl.so.2 | libpthread.so.0 | ld-linux-*) continue ;;
        # Not files, but names that Windows maps to its own libraries.
        api-ms-win-*) continue ;;
      esac
      [ ! -f "$dir/${name#@loader_path/}" ] || continue
      if [ "$os" = windows ] && [ -f "$(cygpath "$SYSTEMROOT")/System32/$name" ]; then continue; fi
      echo "${file##*/} needs $name" >&2
      bad=1
    done <"$work/needed"
  done
  return $bad
}

step sources sources
if [ "$os" != macos ]; then
  step runtime static_runtime
  step nvcodec make -C nvcodec install "PREFIX=$out"
  [ "$arch" != x86_64 ] || step vpl build_vpl
fi
[ "$os" != linux ] || step system-libraries system_libraries
step x264 build_x264
step x265 build_x265
step aom build_aom
step vpx build_vpx
step opus build_opus
step ffmpeg build_ffmpeg
collect
check_dependencies
echo "ffmpeg for $os-$arch is in $dir"
