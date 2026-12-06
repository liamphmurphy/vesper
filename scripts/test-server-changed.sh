#!/usr/bin/env bash
# Shared Go server test runner for changed files, used by both
# `make test-server-changed` and `.vesper/gates.yaml`.
#
# Reads newline-separated repo-relative paths from VESPER_CHANGED_FILES when
# set; otherwise computes changed paths against origin/HEAD plus local edits.
# When VESPER_AFFECTED_TEST_FILES is set (injected by PR gates from CodeGraph
# BlastRadius), large monolith packages (./internal/httpapi, ./internal/runner)
# are scoped down to the union of directly changed *_test.go files, sibling
# <stem>_test.go files, and CodeGraph-affected *_test.go files unless a shared
# harness/migration/module file changed (or VESPER_FULL_PACKAGE_TESTS=1).
#
# Flags:
#   --list  print resolved Go package paths without running `go test`
#   --plan  print the exact `go test` commands that would run without running them
set -euo pipefail

mode="run"
case "${1:-}" in
  --list) mode="list" ;;
  --plan) mode="plan" ;;
  "") ;;
  *) echo "Usage: $0 [--list|--plan]" >&2; exit 2 ;;
esac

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
      rust/vesper-sandbox/*)
        echo "./internal/codemode"
        ;;
      rust/vesper-codegraph/*)
        echo "./internal/codegraph"
        ;;
      rust/Cargo.toml|rust/Cargo.lock)
        echo "./internal/codemode"
        echo "./internal/codegraph"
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

if [ "$mode" = "list" ]; then
  printf '%s\n' "$pkgs"
  exit 0
fi

# Determine whether a large monolith package (./internal/httpapi or
# ./internal/runner) can safely run a targeted -run regex instead of all ~400+
# tests. Prints a -run regex (e.g. ^(TestA|TestB)$), or empty to run the full
# package.
resolve_monolith_run_regex() {
  local pkg="$1"
  if [ "${VESPER_FULL_PACKAGE_TESTS:-0}" = "1" ]; then
    return 0
  fi

  local pkg_dir="${pkg#./}" # e.g. internal/httpapi
  local force_full=0

  # Shared core harness, DB, migration, or module files force a full package run.
  while IFS= read -r p; do
    [ -z "$p" ] && continue
    case "$p" in
      server/go.mod|server/go.sum|server/migrations/*|server/internal/testdb/*|server/internal/db/*)
        force_full=1
        break
        ;;
    esac
    if [ "$pkg" = "./internal/httpapi" ]; then
      case "$p" in
        server/internal/httpapi/server.go|server/internal/httpapi/localuser_test.go|server/internal/httpapi/cleanup_test.go|server/internal/httpapi/auth*.go|server/internal/httpapi/router*.go|server/internal/httpapi/middleware*.go)
          force_full=1
          break
          ;;
      esac
    elif [ "$pkg" = "./internal/runner" ]; then
      case "$p" in
        server/internal/runner/runner.go|server/internal/runner/runner_test.go|server/internal/runner/backend.go|server/internal/runner/prepare.go|server/internal/runner/export_test.go|server/internal/runner/socket_test.go|server/internal/checkpoints/*)
          force_full=1
          break
          ;;
      esac
    fi
  done <<<"$changed"

  if [ "$force_full" = "1" ]; then
    return 0
  fi

  # Union directly modified *_test.go, sibling <stem>_test.go, and
  # CodeGraph-affected *_test.go files belonging to this package.
  local test_files=""
  test_files="$(
    {
      printf '%s\n' "$changed" | while IFS= read -r p; do
        [ -z "$p" ] && continue
        case "$p" in
          "server/${pkg_dir}/"*_test.go)
            rel="${p#server/}"
            [ -f "$rel" ] && echo "$rel"
            ;;
          "server/${pkg_dir}/"*.go)
            rel="${p#server/}"
            sib="${rel%.go}_test.go"
            [ -f "$sib" ] && echo "$sib"
            ;;
        esac
      done
      if [ -n "${VESPER_AFFECTED_TEST_FILES:-}" ]; then
        printf '%s\n' "$VESPER_AFFECTED_TEST_FILES" | while IFS= read -r tf; do
          [ -z "$tf" ] && continue
          case "$tf" in
            "server/${pkg_dir}/"*_test.go)
              rel="${tf#server/}"
              [ -f "$rel" ] && echo "$rel"
              ;;
          esac
        done
      fi
    } | sed '/^$/d' | sort -u
  )"

  # When ./internal/httpapi was pulled in solely by server/internal/agentapi/*
  # or chat_tools.go (no direct httpapi or openapi edits) and CodeGraph found no
  # specific httpapi test callers, run the MCP/tool HTTP integration tests rather
  # than all ~430 unrelated endpoint tests (CI still runs the full sharded suite).
  if [ -z "$test_files" ] && [ "$pkg" = "./internal/httpapi" ]; then
    local touched_httpapi_or_api=0
    local touched_agentapi=0
    while IFS= read -r p; do
      [ -z "$p" ] && continue
      case "$p" in
        server/internal/httpapi/*|api/openapi.yaml) touched_httpapi_or_api=1 ;;
        server/internal/agentapi/*|server/internal/runs/chat_tools.go) touched_agentapi=1 ;;
      esac
    done <<<"$changed"
    if [ "$touched_httpapi_or_api" = "0" ] && [ "$touched_agentapi" = "1" ]; then
      test_files="$(
        for cand in internal/httpapi/mcp_profiles_test.go internal/httpapi/chat_tools_test.go; do
          [ -f "$cand" ] && echo "$cand"
        done
      )"
    fi
  fi

  if [ -z "$test_files" ]; then
    return 0
  fi

  local funcs=""
  funcs="$(
    while IFS= read -r tf; do
      [ -f "$tf" ] || continue
      sed -nE 's/^func (Test[A-Za-z0-9_]+)\(.*/\1/p' "$tf"
    done <<<"$test_files" | sort -u
  )"

  if [ -z "$funcs" ]; then
    return 0
  fi

  local count
  count="$(printf '%s\n' "$funcs" | wc -l | tr -d ' ')"
  if [ "$count" -gt 120 ]; then
    return 0
  fi

  printf '^(%s)$' "$(printf '%s\n' "$funcs" | paste -sd'|' -)"
}

fast_pkgs=""
monolith_pkgs=""
while IFS= read -r pkg; do
  [ -z "$pkg" ] && continue
  if [ "$pkg" = "./internal/httpapi" ] || [ "$pkg" = "./internal/runner" ]; then
    monolith_pkgs="${monolith_pkgs}${monolith_pkgs:+$'\n'}${pkg}"
  else
    fast_pkgs="${fast_pkgs}${fast_pkgs:+$'\n'}${pkg}"
  fi
done <<<"$pkgs"

if [ "$mode" = "plan" ]; then
  if [ -n "$fast_pkgs" ]; then
    # shellcheck disable=SC2086
    echo "go test -timeout 20m $(echo $fast_pkgs)"
  fi
  if [ -n "$monolith_pkgs" ]; then
    while IFS= read -r pkg; do
      [ -z "$pkg" ] && continue
      rx="$(resolve_monolith_run_regex "$pkg")"
      if [ -n "$rx" ]; then
        echo "go test -timeout 20m $pkg -run '$rx'"
      else
        echo "go test -timeout 20m $pkg"
      fi
    done <<<"$monolith_pkgs"
  fi
  exit 0
fi

# Build Rust sidecar binaries once when cargo is available so codemode and
# codegraph tests exercise the live vesper-sandbox and vesper-codegraph helpers.
if [ "$mode" = "run" ] && [ -f "$repo_root/rust/Cargo.toml" ] && command -v cargo >/dev/null 2>&1; then
  if [ ! -x "$repo_root/rust/target/debug/vesper-sandbox" ] || \
     [ ! -x "$repo_root/rust/target/debug/vesper-codegraph" ] || \
     printf '%s\n' "$changed" | grep -q '^rust/'; then
    cargo build --manifest-path "$repo_root/rust/Cargo.toml" --bins
  fi
fi

# Preserve the exact `Testing Go packages:` block format parsed by
# server/internal/runner/stream_progress.go for live progress tracking.
echo "Testing Go packages:"
printf '  %s\n' $pkgs

if [ -n "$fast_pkgs" ]; then
  # shellcheck disable=SC2086
  go test -timeout 20m $fast_pkgs
fi

if [ -n "$monolith_pkgs" ]; then
  while IFS= read -r pkg; do
    [ -z "$pkg" ] && continue
    rx="$(resolve_monolith_run_regex "$pkg")"
    if [ -n "$rx" ]; then
      echo "Scoped $pkg to affected tests: $rx"
      go test -timeout 20m "$pkg" -run "$rx"
    else
      go test -timeout 20m "$pkg"
    fi
  done <<<"$monolith_pkgs"
fi
