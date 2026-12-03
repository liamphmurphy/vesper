#!/usr/bin/env bash
# Shared Go server test runner for changed files, used by both
# `make test-server-changed` and `.vesper/gates.yaml`.
#
# Reads newline-separated repo-relative paths from VESPER_CHANGED_FILES when
# set; otherwise computes changed paths against origin/HEAD plus local edits.
# Pass `--list` to print resolved Go package paths without running `go test`.
set -euo pipefail

list_only=0
if [ "${1:-}" = "--list" ]; then
  list_only=1
fi

repo_root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$repo_root"

if [ -n "${VESPER_CHANGED_FILES:-}" ]; then
  changed="$VESPER_CHANGED_FILES"
else
  base_ref=""
  if git rev-parse --verify -q origin/HEAD >/dev/null 2>&1; then
    base_ref="origin/HEAD"
  elif git rev-parse --verify -q main >/dev/null 2>&1; then
    base_ref="main"
  fi
  changed="$(
    {
      if [ -n "$base_ref" ]; then
        git diff --name-only "$base_ref...HEAD" 2>/dev/null || true
      fi
      git diff --name-only 2>/dev/null || true
      git diff --cached --name-only 2>/dev/null || true
      git ls-files --others --exclude-standard 2>/dev/null || true
    } | sort -u
  )"
fi

if [ -z "$changed" ]; then
  echo "no changed files to test"
  exit 0
fi

cd server

pkgs="$(
  printf '%s\n' "$changed" | while IFS= read -r p; do
    [ -z "$p" ] && continue
    case "$p" in
      api/openapi.yaml)
        echo "./internal/httpapi"
        ;;
      server/go.mod|server/go.sum)
        go list ./... | sed 's|^github.com/liamphmurphy/vesper/server|.|' | grep -v -E '^\./internal/(httpapi|runner)$' || true
        ;;
      server/migrations/*)
        echo "./migrations"
        echo "./internal/transfer"
        echo "./internal/store/queries"
        ;;
      server/internal/store/queries/*)
        echo "./internal/store/queries"
        echo "./internal/store"
        ;;
      server/internal/runs/chat_tools.go|server/internal/agentapi/*)
        echo "./internal/agentapi"
        echo "./internal/runs"
        echo "./internal/httpapi"
        ;;
      server/internal/checkpoints/*)
        echo "./internal/checkpoints"
        echo "./internal/runner"
        ;;
      server/internal/*|server/cmd/*)
        rel="${p#server/}"
        dir="$(dirname "$rel")"
        # Walk up if the file was deleted or lives in a non-Go asset subdir.
        while [ "$dir" != "." ] && [ "$dir" != "/" ]; do
          if [ -d "$dir" ] && ls "$dir"/*.go >/dev/null 2>&1; then
            echo "./$dir"
            break
          fi
          dir="$(dirname "$dir")"
        done
        ;;
    esac
  done | sort -u
)"

# Also pull in fast (non-httpapi/non-runner) direct Go reverse-importers so
# cross-package breaks are caught before CI without doubling runtime.
if [ -n "$pkgs" ]; then
  mod="github.com/liamphmurphy/vesper/server"
  full_changed="$(printf '%s\n' "$pkgs" | sed "s|^\.|${mod}|")"
  rev_importers="$(
    go list -f '{{.ImportPath}} {{join .Imports " "}} {{join .TestImports " "}} {{join .XTestImports " "}}' ./... 2>/dev/null | \
    awk -v mod="$mod" -v changed="$full_changed" '
      BEGIN {
        n = split(changed, arr, "\n")
        for (i = 1; i <= n; i++) if (arr[i] != "") want[arr[i]] = 1
      }
      {
        pkg = $1
        if (pkg == mod "/internal/httpapi" || pkg == mod "/internal/runner") next
        for (i = 2; i <= NF; i++) {
          if ($i in want) {
            sub("^" mod, ".", pkg)
            print pkg
            break
          }
        }
      }
    ' || true
  )"
  if [ -n "$rev_importers" ]; then
    pkgs="$(printf '%s\n%s\n' "$pkgs" "$rev_importers" | sed '/^$/d' | sort -u)"
  fi
fi

if [ -z "$pkgs" ]; then
  echo "no changed Go packages to test"
  exit 0
fi

if [ "$list_only" = "1" ]; then
  printf '%s\n' "$pkgs"
  exit 0
fi

echo "Testing Go packages:"
printf '  %s\n' $pkgs
# shellcheck disable=SC2086
go test -timeout 20m $pkgs
