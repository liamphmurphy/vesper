#!/usr/bin/env bash
# Ensures TEST_DATABASE_URL is set before running a command.
#
# When TEST_DATABASE_URL is already set (CI, Linux microVMs with TurnEnvironment),
# it immediately execs the command with zero overhead.
#
# Otherwise, it starts an ephemeral Postgres 17 instance on a free 127.0.0.1
# port inside a temp directory, exports TEST_DATABASE_URL, runs the command,
# and tears the instance and temp directory down on exit.
#
# Binary discovery order:
#   1. TEST_PG_BIN (explicit override)
#   2. PATH (initdb + pg_ctl + psql)
#   3. <repo>/macos/staged/postgres/bin (relocated bundle)
#   4. <repo>/.dev/postgres/bin (relocated bundle)
#   5. Homebrew postgresql@17 (/opt/homebrew, /usr/local)
#
# Usage: scripts/with-test-db.sh <command> [args...]
set -euo pipefail

if [[ $# -eq 0 ]]; then
  echo "usage: scripts/with-test-db.sh <command> [args...]" >&2
  exit 2
fi

if [[ -n "${TEST_DATABASE_URL:-}" ]]; then
  exec "$@"
fi

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

is_pg_dir() {
  local d="$1"
  [[ -n "$d" && -x "$d/initdb" && -x "$d/pg_ctl" ]]
}

find_pg_bin() {
  local candidate
  if [[ -n "${TEST_PG_BIN:-}" ]]; then
    if is_pg_dir "$TEST_PG_BIN"; then
      printf '%s\n' "$TEST_PG_BIN"
      return 0
    fi
    echo "error: TEST_PG_BIN=$TEST_PG_BIN does not contain executable initdb and pg_ctl" >&2
    return 1
  fi
  if command -v initdb >/dev/null 2>&1 && command -v pg_ctl >/dev/null 2>&1; then
    dirname "$(command -v initdb)"
    return 0
  fi
  for candidate in \
    "$ROOT/macos/staged/postgres/bin" \
    "$ROOT/.dev/postgres/bin" \
    "/opt/homebrew/opt/postgresql@17/bin" \
    "/usr/local/opt/postgresql@17/bin"; do
    if is_pg_dir "$candidate"; then
      printf '%s\n' "$candidate"
      return 0
    fi
  done
  return 1
}

if ! PG_BIN="$(find_pg_bin)"; then
  echo "error: TEST_DATABASE_URL is unset and no local Postgres (initdb/pg_ctl) was found." >&2
  echo "Set TEST_DATABASE_URL, set TEST_PG_BIN, run scripts/dev-postgres.sh start, or install postgresql@17." >&2
  exit 1
fi

is_relocated_bundle() {
  case "$PG_BIN" in
    "$ROOT/macos/staged/postgres/bin"|"$ROOT/.dev/postgres/bin") return 0 ;;
    *) return 1 ;;
  esac
}

run_pg() {
  local tool="$1"
  shift
  if is_relocated_bundle; then
    env -i PATH=/usr/bin:/bin HOME="${HOME:-/tmp}" "$PG_BIN/$tool" "$@"
  else
    "$PG_BIN/$tool" "$@"
  fi
}

pick_free_port() {
  if [[ -n "${TEST_PG_PORT:-}" ]]; then
    printf '%s\n' "$TEST_PG_PORT"
    return 0
  fi
  if command -v python3 >/dev/null 2>&1; then
    python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1]); s.close()'
    return 0
  fi
  echo "error: python3 is required to pick a free loopback port (or set TEST_PG_PORT)" >&2
  return 1
}

PORT="$(pick_free_port)"
TMPDIR_PG="$(mktemp -d "${TMPDIR:-/tmp}/vesper-test-pg.XXXXXX")"
PGDATA="$TMPDIR_PG/pgdata"
PGLOG="$TMPDIR_PG/postgres.log"
PGUSER_NAME="vesper"

cleanup() {
  local rc=$?
  if [[ "$STARTED_PG" == 0 && -f "$PGLOG" ]]; then
    cat "$PGLOG" >&2 || true
  fi
  if [[ -f "$PGDATA/postmaster.pid" ]]; then
    run_pg pg_ctl -D "$PGDATA" -m immediate -w stop >/dev/null 2>&1 || true
  fi
  rm -rf "$TMPDIR_PG"
  exit "$rc"
}
STARTED_PG=0
trap cleanup EXIT INT TERM

run_pg initdb -D "$PGDATA" --username="$PGUSER_NAME" --auth=trust --encoding=UTF8 --locale=C --no-instructions >/dev/null
run_pg pg_ctl -D "$PGDATA" -l "$PGLOG" -w \
  -o "-c listen_addresses=127.0.0.1 -c port=$PORT -c unix_socket_directories= -c fsync=off -c synchronous_commit=off -c full_page_writes=off" \
  start >/dev/null
STARTED_PG=1

export TEST_DATABASE_URL="postgres://${PGUSER_NAME}:${PGUSER_NAME}@127.0.0.1:${PORT}/postgres?sslmode=disable"
"$@"
