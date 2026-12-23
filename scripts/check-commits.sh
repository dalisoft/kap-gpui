#!/usr/bin/env bash
# Checks that commit messages follow Conventional Commits: check-commits.sh <git range>
set -euo pipefail
types='build|chore|ci|docs|feat|fix|perf|refactor|revert|style|test'
bad=$(git log --no-merges --format='%h %s' "$1" | grep -vE "^[0-9a-f]+ ($types)(\([a-z-]+\))?!?: .+" || true)
[ -z "$bad" ] || { printf 'These messages are not Conventional Commits (see contributing.md):\n%s\n' "$bad" >&2; exit 1; }
