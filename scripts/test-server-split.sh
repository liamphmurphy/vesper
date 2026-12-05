#!/usr/bin/env bash
# Runs one part of a Go server package's tests, so CI can spread a slow
# package over several jobs. Used by `make test-server-shard`.
#
#   scripts/test-server-split.sh <package> <part> <parts> [go test flags...]
#   scripts/test-server-split.sh ./internal/runner 2 2 -timeout 30m
#
# A test's part comes from a hash of its name, so every top-level test lands
# in exactly one part, and adding or removing a test moves no other test.
# Pass `--list` as the only flag to print the part's tests instead.
set -euo pipefail

if [ $# -lt 3 ]; then
  echo "usage: $0 <package> <part> <parts> [go test flags...]" >&2
  exit 2
fi
pkg="$1" part="$2" parts="$3"
shift 3
if ! [[ "$part" =~ ^[0-9]+$ && "$parts" =~ ^[0-9]+$ ]] || [ "$part" -lt 1 ] || [ "$part" -gt "$parts" ]; then
  echo "part must be between 1 and parts, got $part of $parts" >&2
  exit 2
fi

cd "$(dirname "$0")/../server"

# go test -list prints each top-level test, example and fuzz target, then
# an "ok" line; database tests don't run, so no TEST_DATABASE_URL is needed.
tests="$(go test -list '.*' "$pkg" | grep -E '^(Test|Example|Fuzz)' | sort)"
if [ -z "$tests" ]; then
  echo "no tests found in $pkg" >&2
  exit 1
fi

mine="$(
  while IFS= read -r name; do
    sum="$(printf '%s' "$name" | cksum | cut -d' ' -f1)"
    if [ $(( sum % parts + 1 )) -eq "$part" ]; then echo "$name"; fi
  done <<<"$tests"
)"
if [ "${1:-}" = "--list" ]; then
  [ -z "$mine" ] || echo "$mine"
  exit 0
fi
if [ -z "$mine" ]; then
  echo "part $part of $parts of $pkg has no tests"
  exit 0
fi
echo "$pkg part $part of $parts: $(wc -l <<<"$mine") of $(wc -l <<<"$tests") tests"
exec go test "$@" -run "^($(paste -sd'|' <<<"$mine"))\$" "$pkg"
