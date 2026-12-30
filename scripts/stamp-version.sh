#!/usr/bin/env bash
# Writes the version into a compiled Kap, see crates/kap-core/src/version.rs: stamp-version.sh <program> <version>
set -euo pipefail
program=$1 version=$2
[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.]+)?$ ]] || { echo "Not a version: $version" >&2; exit 1; }

# Perl comes with macOS, Linux and Git for Windows, and keeps every other byte as it is.
perl -e '
  use strict;
  my ($program, $version) = @ARGV;
  my ($mark, $space) = ("KAP-VERSION-HERE", 48);
  die "The version is too long\n" if length $version >= $space;
  open my $file, "+<:raw", $program or die "$program: $!\n";
  my $bytes = do { local $/; <$file> };
  my $at = index $bytes, $mark;
  die "$program has no place for the version\n" if $at < 0;
  die "$program has several places for the version\n" if index($bytes, $mark, $at + 1) >= 0;
  seek $file, $at + length $mark, 0 or die "$program: $!\n";
  print $file pack("a$space", $version) or die "$program: $!\n";
  close $file or die "$program: $!\n";
' "$program" "$version"
