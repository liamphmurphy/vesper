#!/usr/bin/env bash
# Clones a Vesper desktop data directory to a throwaway backup location (using
# APFS copy-on-write on macOS when available) and prints or launches a
# Rust-server dogfooding run against the clone without touching live data.
#
# Examples:
#   scripts/dogfood-rust-backup.sh --dry-run
#   scripts/dogfood-rust-backup.sh --stage --launch
#   scripts/dogfood-rust-backup.sh --source ~/Library/Application\ Support/vesper-desktop --out /tmp/vesper-dogfood --port 8088
set -euo pipefail

script_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
repo_root="$(cd "${script_dir}/.." && pwd)"

source_dir="${VESPER_SOURCE_DATA_DIR:-${HOME}/Library/Application Support/vesper-desktop}"
out_dir="${VESPER_DOGFOOD_DATA_DIR:-${HOME}/Library/Application Support/vesper-rust-dogfood}"
port="${VESPER_DOGFOOD_PORT:-8088}"
stage_rust=0
launch_stack=0
allow_live=0
replace_existing=0
dry_run=0

usage() {
  cat <<'EOF'
Usage: scripts/dogfood-rust-backup.sh [options]

Safely clones a Vesper data directory and prepares an isolated Rust-server
dogfooding run (Phase 4 cutover validation) without modifying the live data dir.

Options:
  --source DIR     Source data directory (default: ~/Library/Application Support/vesper-desktop)
  --out DIR        Backup clone directory (default: ~/Library/Application Support/vesper-rust-dogfood)
  --port PORT      HTTP port for the dogfood instance (default: 8088)
  --stage          Run VESPER_SERVER_RUST=1 scripts/stage-mac-resources.sh first
  --launch         Start macos/staged/bin/vesper app against the cloned data dir
  --replace        Remove an existing --out directory before cloning
  --allow-live     Allow cloning even if Postgres appears active in --source
  --dry-run        Validate arguments and print planned actions without copying/launching
  -h, --help       Show this help
EOF
}

log() { printf '==> %s\n' "$*"; }
die() { echo "error: $*" >&2; exit 1; }

while [[ $# -gt 0 ]]; do
  case "$1" in
    -h|--help)
      usage
      exit 0
      ;;
    --source)
      [[ $# -ge 2 ]] || die "--source requires a directory"
      source_dir="$2"
      shift 2
      ;;
    --out)
      [[ $# -ge 2 ]] || die "--out requires a directory"
      out_dir="$2"
      shift 2
      ;;
    --port)
      [[ $# -ge 2 ]] || die "--port requires a port number"
      port="$2"
      shift 2
      ;;
    --stage)
      stage_rust=1
      shift
      ;;
    --launch)
      launch_stack=1
      shift
      ;;
    --replace)
      replace_existing=1
      shift
      ;;
    --allow-live)
      allow_live=1
      shift
      ;;
    --dry-run)
      dry_run=1
      shift
      ;;
    *)
      die "unknown option: $1 (see --help)"
      ;;
  esac
done

if ! [[ "$port" =~ ^[0-9]+$ ]] || (( port < 1024 || port > 65535 )); then
  die "--port must be an integer between 1024 and 65535 (got '${port}')"
fi

[[ -d "$source_dir" ]] || die "source data directory does not exist: ${source_dir}"

abs_source="$(cd "$source_dir" && pwd -P)"
mkdir -p "$(dirname "$out_dir")"
abs_out_parent="$(cd "$(dirname "$out_dir")" && pwd -P)"
abs_out="${abs_out_parent}/$(basename "$out_dir")"

if [[ "$abs_out" == "$abs_source" ]] || [[ "$abs_out" == "${abs_source}/"* ]]; then
  die "--out (${abs_out}) must be separate from --source (${abs_source})"
fi

# Guard against copying an active Postgres data directory, which can produce a
# torn/inconsistent snapshot unless Vesper is stopped first.
for pg_pid_file in "${abs_source}/postgres/postmaster.pid" "${abs_source}/pgdata/postmaster.pid"; do
  if [[ "$allow_live" != "1" && -f "$pg_pid_file" ]]; then
    pg_pid="$(head -n 1 "$pg_pid_file" 2>/dev/null | tr -d '[:space:]' || true)"
    if [[ -n "$pg_pid" && "$pg_pid" =~ ^[0-9]+$ ]] && kill -0 "$pg_pid" 2>/dev/null; then
      die "Postgres (pid ${pg_pid}) is running in ${abs_source}; quit Vesper first for a clean backup or pass --allow-live"
    fi
  fi
done

if [[ -e "$abs_out" && "$replace_existing" != "1" ]]; then
  die "target directory already exists: ${abs_out} (pass --replace to overwrite)"
fi

res_dir="${repo_root}/macos/staged"

if [[ "$dry_run" == "1" ]]; then
  log "[dry-run] source:    ${abs_source}"
  log "[dry-run] backup:    ${abs_out}"
  log "[dry-run] port:      127.0.0.1:${port}"
  log "[dry-run] resources: ${res_dir}"
  [[ "$stage_rust" == "1" ]] && log "[dry-run] would run: VESPER_SERVER_RUST=1 bash ${repo_root}/scripts/stage-mac-resources.sh"
  [[ "$replace_existing" == "1" && -e "$abs_out" ]] && log "[dry-run] would remove existing ${abs_out}"
  log "[dry-run] would clone ${abs_source} -> ${abs_out}"
  [[ "$launch_stack" == "1" ]] && log "[dry-run] would launch ${res_dir}/bin/vesper app -data-dir ${abs_out} -addr 127.0.0.1:${port}"
  exit 0
fi

if [[ "$stage_rust" == "1" ]]; then
  log "staging Rust vesper server resources"
  VESPER_SERVER_RUST=1 bash "${repo_root}/scripts/stage-mac-resources.sh"
fi

if [[ -e "$abs_out" && "$replace_existing" == "1" ]]; then
  log "removing previous backup at ${abs_out}"
  rm -rf "$abs_out"
fi

log "cloning ${abs_source} -> ${abs_out}"
if [[ "$(uname -s)" == "Darwin" ]]; then
  cp -c -R "$abs_source" "$abs_out" 2>/dev/null || cp -R "$abs_source" "$abs_out"
else
  cp -R "$abs_source" "$abs_out"
fi
# Clear any stale lockfiles and runtime metadata in the clone so embedded Postgres boots cleanly.
rm -f "${abs_out}/postgres/postmaster.pid" "${abs_out}/pgdata/postmaster.pid" "${abs_out}/runtime.json"

cat <<EOF

Backup clone ready at: ${abs_out}

Launch the Rust stack against this backup (leaving live data untouched):
  VESPER_USER_DATA_DIR="${abs_out}" \\
  VESPER_RESOURCES_DIR="${res_dir}" \\
  VESPER_POSTGRES_BIN_DIR="${res_dir}/postgres/bin" \\
  VESPER_KERNEL_PATH="${res_dir}/images/vmlinux" \\
  VESPER_DESIGN_WORKER_DIR="${res_dir}/design-worker" \\
  VESPER_VZ_BIN="${res_dir}/bin/vesper-vz" \\
  "${res_dir}/bin/vesper" app -data-dir "${abs_out}" -addr "127.0.0.1:${port}"

Or launch the native Mac app against the backup:
  VESPER_USER_DATA_DIR="${abs_out}" VESPER_RESOURCES_DIR="${res_dir}" open "${repo_root}/macos/build/Vesper.app"
EOF

if [[ "$launch_stack" == "1" ]]; then
  [[ -x "${res_dir}/bin/vesper" ]] || die "missing ${res_dir}/bin/vesper (pass --stage or run VESPER_SERVER_RUST=1 scripts/stage-mac-resources.sh)"
  [[ -d "${res_dir}/postgres/bin" ]] || die "missing ${res_dir}/postgres/bin (stage macOS resources first)"
  log "starting Rust vesper app on 127.0.0.1:${port}"
  exec env \
    VESPER_USER_DATA_DIR="${abs_out}" \
    VESPER_RESOURCES_DIR="${res_dir}" \
    VESPER_POSTGRES_BIN_DIR="${res_dir}/postgres/bin" \
    VESPER_KERNEL_PATH="${res_dir}/images/vmlinux" \
    VESPER_DESIGN_WORKER_DIR="${res_dir}/design-worker" \
    VESPER_VZ_BIN="${res_dir}/bin/vesper-vz" \
    "${res_dir}/bin/vesper" app -data-dir "${abs_out}" -addr "127.0.0.1:${port}"
fi
