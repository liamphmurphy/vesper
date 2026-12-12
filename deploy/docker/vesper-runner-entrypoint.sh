#!/usr/bin/env bash
# Plane 2 entrypoint for vesper-runner:
#   1. Enforces Zero-DB / Zero-Secret isolation unless VESPER_ALLOW_LEGACY_DB_RUNNER=1.
#   2. Optionally bootstraps microVM kernel/rootfs artifacts with strict SHA-256 verification.
#   3. Optionally enrolls the runner node against RUNNER_SERVER_URL when node.key is absent.
#   4. Replaces PID 1 with `vesper runner "$@"`.
set -euo pipefail

# ---------------------------------------------------------------------------
# 1. Zero-DB / Zero-Secret enforcement
# ---------------------------------------------------------------------------
if [[ "${VESPER_ALLOW_LEGACY_DB_RUNNER:-0}" != "1" ]]; then
  if [[ -n "${SECRETS_KEY:-}" ]]; then
    echo "ERROR: vesper-runner refuses to start with SECRETS_KEY in the environment (Zero-Secret execution plane invariant). Unset SECRETS_KEY or set VESPER_ALLOW_LEGACY_DB_RUNNER=1 for legacy single-plane mode." >&2
    exit 1
  fi
  if [[ -n "${DATABASE_URL:-}" ]]; then
    echo "ERROR: vesper-runner refuses to start with DATABASE_URL in the environment (Zero-DB execution plane invariant). Unset DATABASE_URL or set VESPER_ALLOW_LEGACY_DB_RUNNER=1 for legacy single-plane mode." >&2
    exit 1
  fi
fi

VESPER_BIN="${VESPER_BIN:-/usr/local/bin/vesper}"
DATA_DIR="${RUNNER_DATA_DIR:-/var/lib/vesper-runner}"
IMAGES_DIR="${DATA_DIR}/images"

# ---------------------------------------------------------------------------
# 2. Optional microVM kernel & rootfs SHA-256 bootstrapper
# ---------------------------------------------------------------------------
bootstrap_vm_artifact() {
  local label="$1"
  local url="$2"
  local expected_sha="$3"
  local dest="$4"

  if [[ -z "${url}" ]]; then
    return 0
  fi
  if [[ -s "${dest}" ]]; then
    return 0
  fi

  if [[ -z "${expected_sha}" ]] || ! [[ "${expected_sha}" =~ ^[0-9a-fA-F]{64}$ ]]; then
    echo "ERROR: ${label} download from ${url} requires a valid 64-character hex SHA-256 checksum." >&2
    return 1
  fi
  local expected_lower="${expected_sha,,}"

  mkdir -p "${IMAGES_DIR}"
  local tmp_file
  tmp_file="$(mktemp "${dest}.tmp.XXXXXX")"

  if ! curl -fsSL --retry 3 --retry-connrefused -o "${tmp_file}" "${url}"; then
    rm -f "${tmp_file}"
    echo "ERROR: failed to download ${label} from ${url}." >&2
    return 1
  fi

  if ! printf '%s  %s\n' "${expected_lower}" "${tmp_file}" | sha256sum -c - >/dev/null 2>&1; then
    rm -f "${tmp_file}"
    echo "ERROR: SHA-256 checksum mismatch for ${label} downloaded from ${url} (expected ${expected_lower})." >&2
    return 1
  fi

  chmod 0644 "${tmp_file}"
  mv -f "${tmp_file}" "${dest}"
}

KERNEL_DEST="${IMAGES_DIR}/vmlinux"
ROOTFS_DEST="${IMAGES_DIR}/agent-base.erofs"

bootstrap_vm_artifact \
  "microVM kernel (RUNNER_KERNEL_URL)" \
  "${RUNNER_KERNEL_URL:-}" \
  "${RUNNER_KERNEL_SHA256:-}" \
  "${KERNEL_DEST}"

bootstrap_vm_artifact \
  "microVM rootfs (RUNNER_ROOTFS_URL)" \
  "${RUNNER_ROOTFS_URL:-}" \
  "${RUNNER_ROOTFS_SHA256:-}" \
  "${ROOTFS_DEST}"

if [[ -z "${RUNNER_KERNEL_PATH:-}" && -s "${KERNEL_DEST}" ]]; then
  export RUNNER_KERNEL_PATH="${KERNEL_DEST}"
fi
if [[ -z "${RUNNER_ROOTFS_PATH:-}" && -s "${ROOTFS_DEST}" ]]; then
  export RUNNER_ROOTFS_PATH="${ROOTFS_DEST}"
fi

# ---------------------------------------------------------------------------
# 3. Optional remote runner node enrollment bootstrap
# ---------------------------------------------------------------------------
NODE_KEY_PATH="${DATA_DIR}/node.key"
ENROLL_TOKEN="${RUNNER_ENROLL_TOKEN:-}"
if [[ -z "${ENROLL_TOKEN}" && -n "${RUNNER_ENROLL_TOKEN_FILE:-}" ]]; then
  if [[ ! -r "${RUNNER_ENROLL_TOKEN_FILE}" ]]; then
    echo "ERROR: RUNNER_ENROLL_TOKEN_FILE (${RUNNER_ENROLL_TOKEN_FILE}) does not exist or is not readable." >&2
    exit 1
  fi
  ENROLL_TOKEN="$(tr -d '\r\n' < "${RUNNER_ENROLL_TOKEN_FILE}")"
  if [[ -z "${ENROLL_TOKEN}" ]]; then
    echo "ERROR: RUNNER_ENROLL_TOKEN_FILE (${RUNNER_ENROLL_TOKEN_FILE}) is empty." >&2
    exit 1
  fi
fi

if [[ -n "${RUNNER_SERVER_URL:-}" && -n "${ENROLL_TOKEN}" && ! -f "${NODE_KEY_PATH}" ]]; then
  mkdir -p "${DATA_DIR}"
  # Pass the one-time enrollment token strictly via environment variable so it
  # is never exposed in CLI argv (/proc/<pid>/cmdline).
  RUNNER_ENROLL_TOKEN="${ENROLL_TOKEN}" \
  RUNNER_DATA_DIR="${DATA_DIR}" \
    "${VESPER_BIN}" runner enroll \
      --server-url "${RUNNER_SERVER_URL}" \
      --data-dir "${DATA_DIR}"
fi
unset ENROLL_TOKEN
if [[ -f "${NODE_KEY_PATH}" ]]; then
  unset RUNNER_ENROLL_TOKEN RUNNER_ENROLL_TOKEN_FILE
fi

# ---------------------------------------------------------------------------
# 4. Exec vesper runner as PID 1
# ---------------------------------------------------------------------------
exec "${VESPER_BIN}" runner "$@"
