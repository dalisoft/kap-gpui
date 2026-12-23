#!/usr/bin/env bash
# Sets the version of all crates, for release builds: set-version.sh 4.1.0
set -euo pipefail
cd "$(dirname "$0")/.."
version=${1:?Usage: set-version.sh <version>}
[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.]+)?$ ]] || { echo "Not a version: $version" >&2; exit 1; }

# Only the first one, which is the workspace's.
awk -v v="$version" '!done && /^version = "/ { $0 = "version = \"" v "\""; done = 1 } 1' Cargo.toml >Cargo.toml.new
mv Cargo.toml.new Cargo.toml
# The lock file repeats it for each crate of this workspace.
awk -v v="$version" '
  /^name = / { ours = $3 ~ /^"kap-(app|capture|core|plugins)"$/ }
  ours && /^version = / { $0 = "version = \"" v "\""; ours = 0 }
  1' Cargo.lock >Cargo.lock.new
mv Cargo.lock.new Cargo.lock
