#!/usr/bin/env bash
# Creates or updates a GitHub Release for a tag and attaches asset files.
# Safe to call concurrently from independent release lanes (e.g. publish-linux
# and publish-macos): if two lanes race on `gh release create`, the loser sees
# the release now exists and falls back to `gh release upload --clobber`.
#
# Usage: scripts/publish-github-release.sh <tag> <version> <prerelease:true|false> <asset...>
set -euo pipefail

if [[ $# -lt 4 ]]; then
  echo "Usage: $0 <tag> <version> <prerelease:true|false> <asset...>" >&2
  exit 2
fi

tag="$1"
version="$2"
prerelease="$3"
shift 3

for asset in "$@"; do
  if [[ ! -f "$asset" ]]; then
    echo "error: release asset not found: $asset" >&2
    exit 1
  fi
done

ls -l "$@"

if gh release view "$tag" >/dev/null 2>&1; then
  gh release upload "$tag" "$@" --clobber
  exit 0
fi

flags=()
if [[ "$prerelease" == "true" ]]; then
  flags+=(--prerelease)
fi

create_rc=0
gh release create "$tag" "$@" \
  --verify-tag \
  --title "Vesper $version" \
  --generate-notes \
  "${flags[@]+"${flags[@]}"}" || create_rc=$?

if [[ "$create_rc" -eq 0 ]]; then
  exit 0
fi

# A sibling lane (e.g. publish-linux vs publish-macos) may have created the
# release between `gh release view` and `gh release create`. Confirm the
# release exists before falling back to upload; otherwise propagate the error.
for attempt in 1 2 3; do
  if gh release view "$tag" >/dev/null 2>&1; then
    gh release upload "$tag" "$@" --clobber
    exit 0
  fi
  if [[ "$attempt" -lt 3 ]]; then
    sleep "${VESPER_RELEASE_RETRY_DELAY:-1}"
  fi
done

exit "$create_rc"
