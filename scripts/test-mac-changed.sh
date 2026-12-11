#!/usr/bin/env bash
# Shared macOS Swift test runner for changed files, used by both
# `make test-mac-changed` and `.vesper/gates.yaml`.
#
# Reads newline-separated repo-relative paths from VESPER_CHANGED_FILES when
# set; otherwise computes changed paths against origin/HEAD plus local edits.
# When VESPER_AFFECTED_TEST_FILES is set (injected by PR gates from CodeGraph
# BlastRadius), scopes `swift test` with `--filter` to affected test suites or
# targets instead of running all ~200+ Swift test files, falling back to the
# full suite when Package.swift, OpenAPI/generated API files, or core app wiring
# changed (or when VESPER_FULL_MAC_TESTS=1).
#
# Unlike `make test-mac` (`swift build && swift test`), this invokes `swift test`
# directly so it doesn't duplicate the separate `build` gate's `swift build`.
#
# Flags:
#   --list  print resolved filter regex (or ALL) without running `swift test`
#   --plan  print the exact `swift test` command that would run without running it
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

# Filter down to files relevant to macOS Swift tests (including the Rust FFI
# crates and build script that generate VesperClientFFI + Swift bindings).
mac_changed="$(
  printf '%s\n' "$changed" | while IFS= read -r p; do
    [ -z "$p" ] && continue
    case "$p" in
      macos/*|api/openapi.yaml|rust/vesper-client/*|rust/crates/client/*|rust/crates/vesper-design/*|rust/crates/vesper-proto/*|rust/Cargo.lock|scripts/build-rust-apple.sh) echo "$p" ;;
    esac
  done | sort -u
)"

if [ -z "$mac_changed" ]; then
  echo "no changed macOS Swift files to test"
  exit 0
fi

# Resolve a `--filter` regex, or empty string to run the full `swift test` suite.
resolve_swift_filter() {
  if [ "${VESPER_FULL_MAC_TESTS:-0}" = "1" ]; then
    return 0
  fi

  local force_full=0
  local touched_core=0
  local touched_app=0
  local touched_matte=0
  local touched_embed=0
  local touched_pdf=0
  local touched_vz=0

  while IFS= read -r p; do
    [ -z "$p" ] && continue
    case "$p" in
      api/openapi.yaml|macos/Package.swift|macos/Package.resolved|macos/Sources/VesperCore/API/*|macos/Sources/VesperAPIRuntime/*|macos/Vendor/*|rust/vesper-client/*|rust/crates/client/*|rust/crates/vesper-design/*|rust/crates/vesper-proto/*|rust/Cargo.lock|scripts/build-rust-apple.sh)
        force_full=1
        break
        ;;
      macos/Sources/VesperCore/*|macos/Tests/VesperCoreTests/*)
        touched_core=1
        ;;
      macos/Sources/Vesper/*|macos/Tests/VesperTests/*)
        touched_app=1
        ;;
      macos/Sources/VesperMatte/*|macos/Tests/VesperMatteTests/*)
        touched_matte=1
        ;;
      macos/Sources/VesperEmbed/*|macos/Tests/VesperEmbedTests/*)
        touched_embed=1
        ;;
      macos/Sources/VesperPDF/*|macos/Tests/VesperPDFTests/*)
        touched_pdf=1
        ;;
      macos/Sources/VesperVZ/*|macos/Tests/VesperVZTests/*)
        touched_vz=1
        ;;
      *)
        # Unknown file under macos/ (e.g. Makefile or scripts): run full suite.
        force_full=1
        break
        ;;
    esac
  done <<<"$mac_changed"

  if [ "$force_full" = "1" ]; then
    return 0
  fi

  # Collect directly modified Swift test files, sibling *Tests.swift files, and
  # CodeGraph-affected Swift test files.
  local test_files=""
  test_files="$(
    {
      printf '%s\n' "$mac_changed" | while IFS= read -r p; do
        [ -z "$p" ] && continue
        case "$p" in
          macos/Tests/*Test.swift|macos/Tests/*Tests.swift)
            [ -f "$p" ] && echo "$p"
            ;;
          macos/Sources/*.swift)
            base="$(basename "$p" .swift)"
            find macos/Tests -type f \( -name "${base}Tests.swift" -o -name "${base}Test.swift" \) 2>/dev/null || true
            ;;
        esac
      done
      if [ -n "${VESPER_AFFECTED_TEST_FILES:-}" ]; then
        printf '%s\n' "$VESPER_AFFECTED_TEST_FILES" | while IFS= read -r tf; do
          [ -z "$tf" ] && continue
          case "$tf" in
            macos/Tests/*.swift)
              [ -f "$tf" ] && echo "$tf"
              ;;
          esac
        done
      fi
    } | sed '/^$/d' | sort -u
  )"

  # Extract suite / XCTestCase type names from matched test files.
  local suites=""
  if [ -n "$test_files" ]; then
    suites="$(
      while IFS= read -r tf; do
        [ -f "$tf" ] || continue
        found="$(sed -nE 's/^[[:space:]]*(final[[:space:]]+)?(class|struct)[[:space:]]+([A-Za-z0-9_]+Tests?)\b.*/\3/p' "$tf")"
        if [ -n "$found" ]; then
          printf '%s\n' "$found"
        else
          basename "$tf" .swift
        fi
      done <<<"$test_files" | sort -u
    )"
  fi

  # Always include standalone helper test targets when their source changed.
  local target_filters=""
  [ "$touched_matte" = "1" ] && target_filters="${target_filters}${target_filters:+$'\n'}VesperMatteTests"
  [ "$touched_embed" = "1" ] && target_filters="${target_filters}${target_filters:+$'\n'}VesperEmbedTests"
  [ "$touched_pdf" = "1" ] && target_filters="${target_filters}${target_filters:+$'\n'}VesperPDFTests"
  [ "$touched_vz" = "1" ] && target_filters="${target_filters}${target_filters:+$'\n'}VesperVZTests"

  if [ -n "$suites" ]; then
    local combined
    combined="$(printf '%s\n%s\n' "$suites" "$target_filters" | sed '/^$/d' | sort -u)"
    local count
    count="$(printf '%s\n' "$combined" | wc -l | tr -d ' ')"
    if [ "$count" -le 40 ]; then
      printf '%s' "$(printf '%s\n' "$combined" | paste -sd'|' -)"
      return 0
    fi
  fi

  # Fallback when no specific suites matched: narrow to touched targets when
  # VesperCore was NOT modified (since VesperTests depends on VesperCore).
  if [ "$touched_core" = "0" ]; then
    [ "$touched_app" = "1" ] && target_filters="${target_filters}${target_filters:+$'\n'}VesperTests"
    target_filters="$(printf '%s\n' "$target_filters" | sed '/^$/d' | sort -u)"
    if [ -n "$target_filters" ]; then
      printf '%s' "$(printf '%s\n' "$target_filters" | paste -sd'|' -)"
      return 0
    fi
  fi

  # Default safe fallback: run full swift test suite.
  return 0
}

filter="$(resolve_swift_filter)"

if [ "$mode" = "list" ]; then
  if [ -n "$filter" ]; then
    echo "$filter"
  else
    echo "ALL"
  fi
  exit 0
fi

if [ "$mode" = "plan" ]; then
  if [ -n "$filter" ]; then
    echo "swift test --package-path macos --filter '$filter'"
  else
    echo "swift test --package-path macos"
  fi
  exit 0
fi

# VesperCore links the Rust client core; this skips in a second when it's current.
"$(dirname "$0")/build-rust-apple.sh"

if [ -n "$filter" ]; then
  echo "Testing macOS Swift suites (--filter '$filter')"
  exec swift test --package-path macos --filter "$filter"
fi

echo "Testing all macOS Swift suites"
exec swift test --package-path macos
