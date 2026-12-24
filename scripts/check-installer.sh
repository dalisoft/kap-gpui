#!/usr/bin/env bash
# Installs Kap on Windows with its installer, looks at the result and removes it again. For CI, in Git
# Bash: check-installer.sh <setup.exe> <version>
set -euo pipefail

setup=$1 version=$2
dir=$(cygpath "$LOCALAPPDATA")/Programs/Kap
menu=$(cygpath "$APPDATA")/Microsoft/Windows/Start\ Menu/Programs/Kap.lnk
key='HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\com.dalisoft.kap.gpui_is1'
# Git Bash otherwise takes options like /VERYSILENT for paths.
export MSYS_NO_PATHCONV=1 MSYS2_ARG_CONV_EXCL='*'

fail() { echo "$1" >&2; exit 1; }

"$setup" /VERYSILENT /SUPPRESSMSGBOXES /NORESTART
[ -f "$dir/Kap.exe" ] || fail "Kap.exe is missing"
[ -f "$menu" ] || fail "Kap is not in the Start menu"
"$dir/ffmpeg.exe" -hide_banner -version | head -n 1
reg query "$key" /v DisplayVersion | grep -F "$version" || fail "Windows doesn't know version $version"

# Over a running Kap, like an update.
"$dir/Kap.exe" &
sleep 5
"$setup" /VERYSILENT /SUPPRESSMSGBOXES /NORESTART || fail "The update failed"

"$dir/unins000.exe" /VERYSILENT /SUPPRESSMSGBOXES /NORESTART
# The uninstaller goes on in a copy of itself.
for _ in $(seq 30); do
  [ -e "$dir" ] || break
  sleep 1
done
[ ! -e "$dir" ] || { ls -la "$dir" >&2; fail "Files are left"; }
[ ! -e "$menu" ] || fail "The Start menu entry is left"
echo "The installer works"
