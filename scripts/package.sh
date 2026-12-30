#!/usr/bin/env bash
# Builds a release package for the current OS into dist/. Set KAP_TARGET to cross-build.
# KAP_VERSION is the version, otherwise the one in Cargo.toml. KAP_PROGRAM is a folder with
# the compiled program, so that it isn't built.
# macOS: KAP_SIGN_IDENTITY picks a certificate. A stable one keeps the screen recording permission
# across updates; without it the app is signed ad hoc and macOS asks again after every update.
set -euo pipefail
# Packaged files are readable by everyone and writable only by their owner, whatever the builder uses.
umask 022
cd "$(dirname "$0")/.."

version=${KAP_VERSION:-$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)}
target=${KAP_TARGET:-$(rustc -vV | sed -n 's/^host: //p')}
arch=${target%%-*}
out=${KAP_PROGRAM:-${CARGO_TARGET_DIR:-target}/$target/release}
[ -n "${KAP_PROGRAM:-}" ] || cargo build --release --locked -p kap-app --target "$target"
mkdir -p dist
name=Kap-$version

case "$target" in
  *apple-darwin)
    app=dist/Kap.app
    rm -rf "$app"
    mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
    cp "$out/kap" "$app/Contents/MacOS/kap"
    scripts/stamp-version.sh "$app/Contents/MacOS/kap" "$version"
    sed "s/@VERSION@/$version/" packaging/Info.plist >"$app/Contents/Info.plist"
    cp packaging/icon.icns "$app/Contents/Resources/icon.icns"
    # Helpers must be in a code directory to be signed as nested code.
    scripts/fetch-tools.sh "$app/Contents/MacOS" macos "$arch"
    identity=${KAP_SIGN_IDENTITY:--}
    options=()
    [ "$identity" = - ] || options=(--options runtime)
    for lib in "$app"/Contents/MacOS/*.dylib; do
      codesign --force ${options[@]+"${options[@]}"} --sign "$identity" "$lib"
    done
    tool_options=(${options[@]+"${options[@]}"})
    # The hardened runtime compares the teams of a program and its libraries. A certificate without
    # a team never matches, not even itself.
    if [ "$identity" != - ] && codesign -dv "$lib" 2>&1 | grep '^TeamIdentifier=not set' >/dev/null; then
      tool_options+=(--entitlements packaging/tools.plist)
    fi
    for tool in ffmpeg ffprobe gifsicle; do
      codesign --force ${tool_options[@]+"${tool_options[@]}"} --sign "$identity" "$app/Contents/MacOS/$tool"
    done
    codesign --force ${options[@]+"${options[@]}"} --entitlements packaging/entitlements.plist --sign "$identity" "$app"
    codesign --verify --deep --strict "$app"
    # What macOS ties the permissions to: the certificate, or without one this very build.
    codesign --display --requirements - "$app"
    if [ -z "${KAP_SKIP_DMG:-}" ]; then
      staging=$(mktemp -d "${TMPDIR:-/tmp}/kap.XXXXXX")
      cp -R "$app" "$staging/"
      ln -s /Applications "$staging/Applications"
      hdiutil create -quiet -ov -volname Kap -srcfolder "$staging" -format UDZO "dist/$name-macos-$arch.dmg"
      rm -rf "$staging"
    fi
    ;;
  *linux*)
    root=$(mktemp -d "${TMPDIR:-/tmp}/kap.XXXXXX")
    chmod 755 "$root" # mktemp makes it private, and it becomes the package's top folder.
    # Private helpers sit next to the executable; only a link goes on PATH.
    install -Dm755 "$out/kap" "$root/usr/lib/kap/kap"
    scripts/stamp-version.sh "$root/usr/lib/kap/kap" "$version"
    scripts/fetch-tools.sh "$root/usr/lib/kap" linux "$arch"
    install -d "$root/usr/bin"
    ln -s ../lib/kap/kap "$root/usr/bin/kap"
    install -Dm644 packaging/kap.desktop "$root/usr/share/applications/kap.desktop"
    install -Dm644 packaging/kap.png "$root/usr/share/icons/hicolor/512x512/apps/kap.png"
    tar -C "$root/usr" -czf "dist/$name-linux-$arch.tar.gz" .
    if command -v dpkg-deb >/dev/null; then
      mkdir "$root/DEBIAN"
      cat >"$root/DEBIAN/control" <<CONTROL
Package: kap
Version: ${version/-/\~}
Architecture: $([ "$arch" = aarch64 ] && echo arm64 || echo amd64)
Maintainer: Davlatjon Shavkatov <3511344+dalisoft@users.noreply.github.com>
Homepage: https://github.com/dalisoft/kap-gpui
Depends: libc6, libxkbcommon0, libxkbcommon-x11-0, libwayland-client0, libvulkan1, libxcb-shm0, libasound2 | libasound2t64
Recommends: pulseaudio-utils, gstreamer1.0-tools, gstreamer1.0-pipewire, gstreamer1.0-plugins-ugly
Section: video
Priority: optional
Description: Open-source screen recorder
CONTROL
      dpkg-deb --root-owner-group --build "$root" "dist/$name-linux-$arch.deb" >/dev/null
    fi
    rm -rf "$root"
    ;;
  *windows*)
    root=dist/Kap
    rm -rf "$root"
    mkdir -p "$root"
    cp "$out/kap.exe" "$root/Kap.exe"
    scripts/stamp-version.sh "$root/Kap.exe" "$version"
    # A new Windows doesn't have it. See .cargo/config.toml.
    if grep -qai 'vcruntime[0-9_]*\.dll' "$root/Kap.exe"; then
      echo "Kap.exe needs the Visual C++ runtime" >&2
      exit 1
    fi
    scripts/fetch-tools.sh "$root" windows "$arch"
    powershell -NoProfile -Command "Compress-Archive -Force -Path 'dist/Kap' -DestinationPath 'dist/$name-windows-$arch.zip'"
    # Without Inno Setup, there is only the zip.
    iscc=$(command -v ISCC || echo "/c/Program Files (x86)/Inno Setup 6/ISCC.exe")
    if [ -x "$iscc" ]; then
      # Git Bash otherwise takes the options for paths.
      MSYS_NO_PATHCONV=1 MSYS2_ARG_CONV_EXCL='*' "$iscc" /Qp "/DVersion=$version" \
        "/DSource=$(cygpath -aw "$root")" "/O$(cygpath -aw dist)" "/F$name-windows-$arch-setup" \
        "$(cygpath -aw packaging/kap.iss)"
    fi
    rm -rf "$root"
    ;;
esac
ls -lh dist
