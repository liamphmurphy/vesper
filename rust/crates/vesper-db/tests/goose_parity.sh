#!/usr/bin/env bash
# Goose parity: migrates one database with the Go server (`vesper migrate`,
# goose + River) and one with vesper-db's Rust migrator, then checks:
#   1. `pg_dump --schema-only` of both match, ignoring River's objects (the
#      Rust server drops River) and pg_dump's per-run \restrict keys;
#   2. goose_db_version's (version_id, is_applied) rows match;
#   3. Rust sees the Go-migrated database as up to date (applies nothing);
#   4. Go sees the Rust-migrated database as up to date (applies nothing).
#
# Needs TEST_DATABASE_URL (a Postgres server it may create databases on),
# go, cargo, psql and pg_dump on PATH. GO_VESPER_BIN skips the Go build.
#
#   TEST_DATABASE_URL=postgres://... rust/crates/vesper-db/tests/goose_parity.sh
set -euo pipefail

: "${TEST_DATABASE_URL:?set TEST_DATABASE_URL}"
here="$(cd "$(dirname "$0")" && pwd)"
repo="$(cd "$here/../../../.." && pwd)"
work="$(mktemp -d)"
suffix="$(od -An -N4 -tx1 /dev/urandom | tr -d ' \n')"
go_db="goose_parity_go_$suffix"
rs_db="goose_parity_rs_$suffix"

db_url() { # db_url NAME: TEST_DATABASE_URL with its path replaced.
  python3 -I -c 'import sys,urllib.parse as u; p=u.urlsplit(sys.argv[1]); print(u.urlunsplit(p._replace(path="/"+sys.argv[2])))' \
    "$TEST_DATABASE_URL" "$1"
}
admin() { psql "$TEST_DATABASE_URL" -qAtX -v ON_ERROR_STOP=1 -c "$1"; }

cleanup() {
  admin "DROP DATABASE IF EXISTS $go_db WITH (FORCE)" || true
  admin "DROP DATABASE IF EXISTS $rs_db WITH (FORCE)" || true
  rm -rf "$work"
}
trap cleanup EXIT

admin "CREATE DATABASE $go_db"
admin "CREATE DATABASE $rs_db"
go_url="$(db_url "$go_db")"
rs_url="$(db_url "$rs_db")"

go_bin="${GO_VESPER_BIN:-}"
if [[ -z "$go_bin" ]]; then
  go_bin="$work/vesper-go"
  (cd "$repo/server" && go build -o "$go_bin" ./cmd/vesper)
fi
(cd "$repo/rust" && cargo build -q -p vesper-db --example migrate)
rs_bin="$repo/rust/target/debug/examples/migrate"

echo "== migrate with Go"
DATABASE_URL="$go_url" "$go_bin" migrate
echo "== migrate with Rust"
DATABASE_URL="$rs_url" "$rs_bin"

# Drops River's objects (each "-- Name: river..." block) and the random
# \restrict/\unrestrict keys PostgreSQL 17.6+ pg_dump writes.
dump() {
  pg_dump --schema-only --no-owner "$1" |
    awk '
      /^\\(un)?restrict / { next }
      /^-- Name: / { skip = ($0 ~ /^-- Name: [^;]*river/) }
      !skip { print }
    '
}
goose_rows() {
  psql "$1" -qAtX -c "SELECT version_id, is_applied FROM goose_db_version ORDER BY id"
}

status=0
dump "$go_url" >"$work/go.sql"
dump "$rs_url" >"$work/rs.sql"
if diff -u "$work/go.sql" "$work/rs.sql" >"$work/schema.diff"; then
  echo "PASS schema: pg_dump --schema-only identical (River excluded), $(grep -c '^CREATE' "$work/go.sql") CREATE statements"
else
  echo "FAIL schema differs:"; cat "$work/schema.diff"; status=1
fi

goose_rows "$go_url" >"$work/go.rows"
goose_rows "$rs_url" >"$work/rs.rows"
if diff -u "$work/go.rows" "$work/rs.rows"; then
  echo "PASS goose_db_version: $(wc -l <"$work/go.rows") identical rows"
else
  echo "FAIL goose_db_version rows differ"; status=1
fi

echo "== Rust migrates the Go database again"
DATABASE_URL="$go_url" "$rs_bin"
if diff -u "$work/go.rows" <(goose_rows "$go_url"); then
  echo "PASS Rust applied nothing to the Go-migrated database"
else
  echo "FAIL Rust re-applied migrations on the Go-migrated database"; status=1
fi

echo "== Go migrates the Rust database again"
DATABASE_URL="$rs_url" "$go_bin" migrate
if diff -u "$work/rs.rows" <(goose_rows "$rs_url"); then
  echo "PASS Go applied nothing to the Rust-migrated database"
else
  echo "FAIL Go re-applied migrations on the Rust-migrated database"; status=1
fi

exit "$status"
