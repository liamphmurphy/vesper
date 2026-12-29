#!/usr/bin/env bash
# Self-test for Vesper multi-arch OCI container packaging & Plane 2 runner entrypoint.
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/../.." && pwd)"

DOCKERIGNORE="${REPO_ROOT}/.dockerignore"
VESPER_DOCKERFILE="${SCRIPT_DIR}/vesper.Dockerfile"
RUNNER_DOCKERFILE="${SCRIPT_DIR}/vesper-runner.Dockerfile"
ENTRYPOINT_SH="${SCRIPT_DIR}/vesper-runner-entrypoint.sh"
WORKFLOW_YML="${REPO_ROOT}/.github/workflows/release.yml"
CI_WORKFLOW_YML="${REPO_ROOT}/.github/workflows/ci.yml"
SMOKE_TEST_SH="${SCRIPT_DIR}/smoke-test.sh"
KIND_E2E_SH="${REPO_ROOT}/deploy/charts/kind-e2e.sh"
AGENT_BASE_DOCKERFILE="${REPO_ROOT}/deploy/agent-base/Dockerfile"
BAKE_HCL="${SCRIPT_DIR}/docker-bake.hcl"

# Ensure ambient shell variables from developer environments never pollute tests.
unset SECRETS_KEY DATABASE_URL VESPER_ALLOW_LEGACY_DB_RUNNER
unset RUNNER_KERNEL_URL RUNNER_KERNEL_SHA256 RUNNER_KERNEL_PATH
unset RUNNER_ROOTFS_URL RUNNER_ROOTFS_SHA256 RUNNER_ROOTFS_PATH
unset RUNNER_SERVER_URL RUNNER_ENROLL_TOKEN RUNNER_ENROLL_TOKEN_FILE

pass_count=0
fail() {
  echo "FAIL: $*" >&2
  exit 1
}
pass() {
  pass_count=$((pass_count + 1))
  echo "PASS [${pass_count}]: $*"
}

assert_grep() {
  local pattern="$1"
  local file="$2"
  local desc="$3"
  if ! grep -Eq -e "${pattern}" "${file}"; then
    fail "${desc} (missing pattern '${pattern}' in ${file})"
  fi
}

assert_no_grep() {
  local pattern="$1"
  local file="$2"
  local desc="$3"
  if grep -Eq -e "${pattern}" "${file}"; then
    fail "${desc} (forbidden pattern '${pattern}' found in ${file})"
  fi
}

# ---------------------------------------------------------------------------
# 1. Static & Security Invariant Checks
# ---------------------------------------------------------------------------
[[ -f "${DOCKERIGNORE}" ]] || fail "missing ${DOCKERIGNORE}"
[[ -f "${VESPER_DOCKERFILE}" ]] || fail "missing ${VESPER_DOCKERFILE}"
[[ -f "${RUNNER_DOCKERFILE}" ]] || fail "missing ${RUNNER_DOCKERFILE}"
[[ -x "${ENTRYPOINT_SH}" ]] || fail "${ENTRYPOINT_SH} must exist and be executable"
[[ -x "${SMOKE_TEST_SH}" ]] || fail "${SMOKE_TEST_SH} must exist and be executable"
[[ -x "${KIND_E2E_SH}" ]] || fail "${KIND_E2E_SH} must exist and be executable"
[[ -f "${WORKFLOW_YML}" ]] || fail "missing ${WORKFLOW_YML}"
[[ -f "${CI_WORKFLOW_YML}" ]] || fail "missing ${CI_WORKFLOW_YML}"

bash -n "${ENTRYPOINT_SH}"
bash -n "${SMOKE_TEST_SH}"
bash -n "${KIND_E2E_SH}"
bash -n "${BASH_SOURCE[0]}"
pass "shell syntax valid (bash -n)"

# .dockerignore invariants
for ignore_entry in \
  '^\.git$' \
  '^rust/target$' \
  '^macos/staged$' \
  '^macos/\.build$' \
  '^\.vesper-run$' \
  '^node_modules$' \
  '^\*\.blob$'; do
  assert_grep "${ignore_entry}" "${DOCKERIGNORE}" ".dockerignore excludes ${ignore_entry}"
done
pass ".dockerignore excludes .git, rust/target, macos/staged, macos/.build, .vesper-run, node_modules, and *.blob"

# Classic Docker daemon & build-context compatibility on both Dockerfiles
for df in "${VESPER_DOCKERFILE}" "${RUNNER_DOCKERFILE}"; do
  assert_no_grep 'COPY[[:space:]]+--chmod=' "${df}" "${df} must not rely on BuildKit-only COPY --chmod"
  assert_no_grep '^COPY[[:space:]]+rust([[:space:]]|/target)' "${df}" "${df} must not copy whole rust/ tree or rust/target"
  assert_grep '^COPY rust/Cargo\.toml rust/Cargo\.lock' "${df}" "${df} copies explicit workspace manifests"
  chmod_line="$(grep -n '^RUN chmod ' "${df}" | tail -n 1 | cut -d: -f1)"
  user_line="$(grep -n '^USER 65532:65532$' "${df}" | tail -n 1 | cut -d: -f1)"
  [[ -n "${chmod_line}" && -n "${user_line}" && "${chmod_line}" -lt "${user_line}" ]] \
    || fail "${df} must run chmod before switching to USER 65532:65532"
  arg_rust_line="$(grep -n '^ARG RUST_IMAGE=' "${df}" | head -n 1 | cut -d: -f1)"
  first_from_line="$(grep -n '^FROM ' "${df}" | head -n 1 | cut -d: -f1)"
  [[ -n "${arg_rust_line}" && -n "${first_from_line}" && "${arg_rust_line}" -lt "${first_from_line}" ]] \
    || fail "${df} must declare global ARG RUST_IMAGE before the first FROM instruction"
done
pass "both Dockerfiles avoid COPY rust/target and BuildKit-only COPY --chmod"

# Control-plane Dockerfile invariants
assert_grep '^FROM debian:bookworm-slim' "${VESPER_DOCKERFILE}" "vesper.Dockerfile uses debian:bookworm-slim runtime"
assert_grep 'cargo build --manifest-path rust/Cargo\.toml --release -p vesper --bin vesper' "${VESPER_DOCKERFILE}" "vesper.Dockerfile builds release vesper binary"
assert_grep '^USER 65532:65532$' "${VESPER_DOCKERFILE}" "vesper.Dockerfile runs as non-root 65532:65532"
assert_grep '^EXPOSE 8000$' "${VESPER_DOCKERFILE}" "vesper.Dockerfile exposes port 8000"
assert_grep 'API_ADDR=0\.0\.0\.0:8000' "${VESPER_DOCKERFILE}" "vesper.Dockerfile sets API_ADDR=0.0.0.0:8000"
assert_grep 'BLOB_DIR=/var/lib/vesper/blobs' "${VESPER_DOCKERFILE}" "vesper.Dockerfile sets BLOB_DIR=/var/lib/vesper/blobs"
assert_grep 'SEARCH_INDEX_DIR=/var/lib/vesper/blobs/\.search-index' "${VESPER_DOCKERFILE}" "vesper.Dockerfile places SEARCH_INDEX_DIR under writable BLOB_DIR"
assert_grep 'VESPER_FONTS_DIR=/usr/share/fonts/truetype/dejavu' "${VESPER_DOCKERFILE}" "vesper.Dockerfile sets VESPER_FONTS_DIR"
assert_grep '^ENTRYPOINT \["/usr/local/bin/vesper"\]$' "${VESPER_DOCKERFILE}" "vesper.Dockerfile sets vesper ENTRYPOINT"
assert_grep '^CMD \["serve"\]$' "${VESPER_DOCKERFILE}" "vesper.Dockerfile defaults CMD to serve"
pass "vesper.Dockerfile security and runtime invariants verified"

# Execution-plane Dockerfile invariants (Zero-DB, Zero-Secret, Zero-Blob, Bookworm glibc parity)
assert_grep '^FROM agent-base AS runtime$' "${RUNNER_DOCKERFILE}" "vesper-runner.Dockerfile runtime is built on agent-base (the microVM toolchain)"
assert_grep '^FROM node:[0-9]+(\.[0-9]+)*-bookworm-slim$' "${AGENT_BASE_DOCKERFILE}" "agent-base stays on Debian Bookworm (virtiofsd links against its glibc)"
for cli in claude codex agy; do
  assert_grep "HOME=\"\\\$\{check_home\}\" ${cli} --version" "${RUNNER_DOCKERFILE}" "vesper-runner.Dockerfile fails the build when ${cli} does not start"
done
assert_grep 'agent-base = "target:agent-base"' "${BAKE_HCL}" "docker-bake.hcl builds vesper-runner on the agent-base target"
assert_grep '^USER 65532:65532$' "${RUNNER_DOCKERFILE}" "vesper-runner.Dockerfile runs as non-root 65532:65532"
assert_no_grep 'SECRETS_KEY' "${RUNNER_DOCKERFILE}" "vesper-runner.Dockerfile must not reference SECRETS_KEY"
assert_no_grep 'DATABASE_URL' "${RUNNER_DOCKERFILE}" "vesper-runner.Dockerfile must not reference DATABASE_URL"
assert_no_grep 'BLOB_DIR' "${RUNNER_DOCKERFILE}" "vesper-runner.Dockerfile must not reference BLOB_DIR"
assert_no_grep 'launchpad\.net|ubuntu' "${RUNNER_DOCKERFILE}" "vesper-runner.Dockerfile must not unpack Ubuntu glibc packages onto Debian Bookworm"
for dep in bubblewrap git ca-certificates curl iproute2 e2fsprogs libcap-ng-dev libseccomp-dev libcap-ng0 libseccomp2 cloud-hypervisor firecracker virtiofsd; do
  assert_grep "${dep}" "${RUNNER_DOCKERFILE}" "vesper-runner.Dockerfile packages ${dep}"
done
assert_grep 'amd64\)' "${RUNNER_DOCKERFILE}" "vesper-runner.Dockerfile supports amd64 VMM downloads"
assert_grep 'arm64\)' "${RUNNER_DOCKERFILE}" "vesper-runner.Dockerfile supports arm64 VMM downloads"
assert_grep 'VIRTIOFSD_CRATE_SHA256=' "${RUNNER_DOCKERFILE}" "vesper-runner.Dockerfile pins virtiofsd crate SHA-256"
assert_grep '/usr/libexec/virtiofsd --version' "${RUNNER_DOCKERFILE}" "vesper-runner.Dockerfile smoke-runs virtiofsd --version on Bookworm runtime"
assert_grep 'sha256sum -c -' "${RUNNER_DOCKERFILE}" "vesper-runner.Dockerfile verifies VMM & virtiofsd downloads with sha256sum"
pass "vesper-runner.Dockerfile Zero-DB/Zero-Secret, Bookworm glibc virtiofsd, and VMM checksum invariants verified"

# Entrypoint static secret-hygiene check
assert_no_grep '--token([[:space:]]|=)' "${ENTRYPOINT_SH}" "vesper-runner-entrypoint.sh must never pass enrollment token on CLI argv"
pass "vesper-runner-entrypoint.sh avoids CLI argv secret exposure"

# Shared builder stage parity & BuildKit Cargo cache mounts across both Dockerfiles
vesper_builder="$(awk '/^FROM .* AS runtime$/ { exit } /^FROM \$\{RUST_IMAGE\} AS builder$/ { p=1 } p { print }' "${VESPER_DOCKERFILE}")"
runner_builder="$(awk '/^FROM .* AS runtime$/ { exit } /^FROM \$\{RUST_IMAGE\} AS builder$/ { p=1 } p { print }' "${RUNNER_DOCKERFILE}")"
[[ -n "${vesper_builder}" && "${vesper_builder}" == "${runner_builder}" ]] \
  || fail "vesper.Dockerfile and vesper-runner.Dockerfile builder stages must match byte-for-byte for BuildKit layer/cache reuse"
for df in "${VESPER_DOCKERFILE}" "${RUNNER_DOCKERFILE}"; do
  assert_grep 'id=vesper-cargo-registry,target=/usr/local/cargo/registry' "${df}" "${df} mounts shared Cargo registry cache"
  assert_grep 'id=vesper-cargo-target-\$\{TARGETARCH\},target=/src/rust/target' "${df}" "${df} mounts arch-scoped Cargo target cache"
  assert_grep 'RUSTFLAGS="-C link-arg=-fuse-ld=mold"' "${df}" "${df} links release builds with mold"
  assert_no_grep '^ARG CARGO_BUILD_JOBS=[[:space:]]*$' "${df}" "${df} must not export an empty CARGO_BUILD_JOBS env var to Cargo"
done
pass "both Dockerfiles share an identical mold-enabled builder stage and BuildKit Cargo cache mounts"

# Workflow invariants (release.yml handles tagged releases; ci.yml runs PR container/chart checks)
assert_no_grep '^[[:space:]]+pull_request:' "${WORKFLOW_YML}" "release.yml is limited to tagged releases (no pull_request trigger)"
assert_no_grep '^[[:space:]]+schedule:' "${WORKFLOW_YML}" "release.yml is limited to tagged releases (no schedule trigger)"
assert_no_grep '^[[:space:]]+branches:' "${WORKFLOW_YML}" "release.yml is limited to tagged releases (no branch push trigger)"
assert_grep '\.dockerignore\|deploy/docker/\*\|deploy/agent-base/\*\|deploy/charts/\*' "${CI_WORKFLOW_YML}" "ci.yml runs PR container/chart smoke tests when .dockerignore, docker, agent-base, or charts change"
assert_grep 'linux/amd64' "${WORKFLOW_YML}" "release.yml targets linux/amd64"
assert_grep 'linux/arm64' "${WORKFLOW_YML}" "release.yml targets linux/arm64"
assert_grep 'cosign' "${WORKFLOW_YML}" "release.yml signs published manifests with Cosign"
assert_grep 'smoke-test\.sh' "${WORKFLOW_YML}" "release.yml runs smoke-test.sh before pushing digests"
assert_grep 'smoke-test\.sh' "${CI_WORKFLOW_YML}" "ci.yml runs smoke-test.sh on container/chart PRs"
assert_grep '--read-only' "${SMOKE_TEST_SH}" "smoke-test.sh smoke-tests read-only root filesystem"
assert_grep '/api/v1/health' "${SMOKE_TEST_SH}" "smoke-test.sh probes /api/v1/health"
assert_grep 'needs: \[version, containers\]' "${WORKFLOW_YML}" "release.yml gates publish-manifests on containers (which runs arm64 smoke test before digest push)"
assert_grep 'type=registry,ref=' "${WORKFLOW_YML}" "release.yml uses GHCR BuildKit registry cache across tags"
assert_no_grep 'type=gha' "${WORKFLOW_YML}" "release.yml does not use tag-isolated GHA Docker cache"
assert_grep 'kind-e2e\.sh' "${WORKFLOW_YML}" "release.yml runs kind-e2e.sh before publishing Helm charts"
assert_grep 'kind-e2e\.sh' "${CI_WORKFLOW_YML}" "ci.yml runs kind-e2e.sh on container/chart PRs"
assert_grep "VESPER_ALLOW_INSECURE_ENROLL" "${KIND_E2E_SH}" "kind-e2e.sh opts into cleartext in-cluster enrollment"
assert_grep "--set-string 'runner\.extraEnv\[0\]\.value=1'" "${KIND_E2E_SH}" "kind-e2e.sh passes VESPER_ALLOW_INSECURE_ENROLL value as string"
assert_grep 'select\(\.state == "active" and \.connected == true\)' "${KIND_E2E_SH}" "kind-e2e.sh verifies both enrolled state and live WebSocket connection"
publish_charts_block="$(awk '/^  publish-charts:/ { p=1 } /^  [a-z]/ && !/^  publish-charts:/ && p { exit } p { print }' "${WORKFLOW_YML}")"
grep -Fq 'uses: docker/login-action@v4' <<< "${publish_charts_block}" \
  || fail "publish-charts must log into ghcr.io via docker/login-action before cosign sign"
for retired in mac-release.yml release-caches.yml release-containers.yml tui-release.yml; do
  [[ ! -e "${REPO_ROOT}/.github/workflows/${retired}" ]] \
    || fail "retired release workflow ${retired} must not coexist with release.yml"
done
pass "release.yml and ci.yml container/release invariants verified"

# Digest artifact upload names must not collide across matrix image download patterns
mapfile -t upload_digest_templates < <(sed -nE 's/^[[:space:]]*name:[[:space:]]*(digests-.*[^[:space:]])[[:space:]]*$/\1/p' "${WORKFLOW_YML}")
[[ "${#upload_digest_templates[@]}" -eq 2 ]] \
  || fail "expected 2 upload digest artifact templates in ${WORKFLOW_YML}, got ${#upload_digest_templates[@]}"

download_digest_pattern="$(sed -nE 's/^[[:space:]]*pattern:[[:space:]]*(digests-.*[^[:space:]])[[:space:]]*$/\1/p' "${WORKFLOW_YML}")"
[[ -n "${download_digest_pattern}" && "$(wc -l <<< "${download_digest_pattern}")" -eq 1 ]] \
  || fail "expected 1 download digest artifact pattern in ${WORKFLOW_YML}, got: ${download_digest_pattern}"

uploaded_artifacts=()
for tmpl in "${upload_digest_templates[@]}"; do
  for arch in amd64 arm64; do
    uploaded_artifacts+=("${tmpl//\$\{\{ matrix.arch_slug \}\}/${arch}}")
  done
done

seen_artifacts=" "
for image in vesper vesper-runner; do
  img_pattern="${download_digest_pattern//\$\{\{ matrix.image \}\}/${image}}"
  matched=()
  for artifact in "${uploaded_artifacts[@]}"; do
    # shellcheck disable=SC2053
    if [[ "${artifact}" == ${img_pattern} ]]; then
      [[ "${seen_artifacts}" != *" ${artifact} "* ]] \
        || fail "artifact '${artifact}' matched multiple image download patterns"
      seen_artifacts+="${artifact} "
      matched+=("${artifact}")
    fi
  done
  [[ "${#matched[@]}" -eq 2 ]] \
    || fail "digest download pattern '${img_pattern}' for image '${image}' must match exactly 2 arch artifacts, matched ${#matched[@]}: ${matched[*]:-none}"
  [[ "${matched[*]}" == *amd64* && "${matched[*]}" == *arm64* ]] \
    || fail "digest download pattern '${img_pattern}' for image '${image}' must match both amd64 and arm64, got: ${matched[*]}"
done
pass "release.yml digest artifact upload names and download glob patterns do not collide across images"

# ---------------------------------------------------------------------------
# 2. Entrypoint Unit Tests (isolated temp dir, mock VESPER_BIN, file:// URLs)
# ---------------------------------------------------------------------------
TMP_ROOT="$(mktemp -d)"
trap 'rm -rf "${TMP_ROOT}"' EXIT

MOCK_BIN="${TMP_ROOT}/mock-vesper"
MOCK_LOG="${TMP_ROOT}/invocations.log"
MOCK_ENV_LOG="${TMP_ROOT}/env.log"
MOCK_ENROLL_ENV_LOG="${TMP_ROOT}/enroll-env.log"

cat > "${MOCK_BIN}" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
printf '%s\n' "$*" >> "${MOCK_LOG_PATH}"
if [[ "${1:-}" == "runner" && "${2:-}" == "enroll" ]]; then
  printf 'RUNNER_ENROLL_TOKEN=%s\n' "${RUNNER_ENROLL_TOKEN:-}" > "${MOCK_ENROLL_ENV_LOG_PATH}"
  # Simulate enrollment writing node.key into --data-dir
  prev=""
  for arg in "$@"; do
    if [[ "${prev}" == "--data-dir" ]]; then
      mkdir -p "${arg}"
      printf 'enrolled-private-key\n' > "${arg}/node.key"
    fi
    prev="${arg}"
  done
  exit 0
fi
printf 'RUNNER_KERNEL_PATH=%s\nRUNNER_ROOTFS_PATH=%s\nRUNNER_ENROLL_TOKEN=%s\nRUNNER_ENROLL_TOKEN_FILE=%s\n' \
  "${RUNNER_KERNEL_PATH:-}" "${RUNNER_ROOTFS_PATH:-}" "${RUNNER_ENROLL_TOKEN:-}" "${RUNNER_ENROLL_TOKEN_FILE:-}" > "${MOCK_ENV_LOG_PATH}"
exit 0
EOF
chmod +x "${MOCK_BIN}"
export MOCK_LOG_PATH="${MOCK_LOG}"
export MOCK_ENV_LOG_PATH="${MOCK_ENV_LOG}"
export MOCK_ENROLL_ENV_LOG_PATH="${MOCK_ENROLL_ENV_LOG}"

# (a1) Rejects leaked SECRETS_KEY
if err_out="$(VESPER_BIN="${MOCK_BIN}" RUNNER_DATA_DIR="${TMP_ROOT}/run-a1" SECRETS_KEY="leaked-secret" "${ENTRYPOINT_SH}" 2>&1)"; then
  fail "entrypoint must exit non-zero when SECRETS_KEY is present"
fi
[[ "${err_out}" == *"SECRETS_KEY"* ]] || fail "expected SECRETS_KEY error message, got: ${err_out}"
[[ ! -f "${MOCK_LOG}" ]] || fail "VESPER_BIN must not execute when SECRETS_KEY is rejected"
pass "entrypoint rejects leaked SECRETS_KEY"

# (a2) Rejects leaked DATABASE_URL
if err_out="$(VESPER_BIN="${MOCK_BIN}" RUNNER_DATA_DIR="${TMP_ROOT}/run-a2" DATABASE_URL="postgres://vesper:vesper@db:5432/vesper" "${ENTRYPOINT_SH}" 2>&1)"; then
  fail "entrypoint must exit non-zero when DATABASE_URL is present"
fi
[[ "${err_out}" == *"DATABASE_URL"* ]] || fail "expected DATABASE_URL error message, got: ${err_out}"
[[ ! -f "${MOCK_LOG}" ]] || fail "VESPER_BIN must not execute when DATABASE_URL is rejected"
pass "entrypoint rejects leaked DATABASE_URL"

# (a3) The retired legacy override no longer bypasses the Zero-DB guard
if err_out="$(VESPER_BIN="${MOCK_BIN}" RUNNER_DATA_DIR="${TMP_ROOT}/run-a3" VESPER_ALLOW_LEGACY_DB_RUNNER=1 DATABASE_URL="postgres://vesper:vesper@db:5432/vesper" "${ENTRYPOINT_SH}" 2>&1)"; then
  fail "entrypoint must reject DATABASE_URL even with the retired VESPER_ALLOW_LEGACY_DB_RUNNER=1"
fi
[[ "${err_out}" == *"DATABASE_URL"* ]] || fail "expected DATABASE_URL error message, got: ${err_out}"
[[ ! -f "${MOCK_LOG}" ]] || fail "VESPER_BIN must not execute when DATABASE_URL is rejected"
pass "entrypoint ignores the retired VESPER_ALLOW_LEGACY_DB_RUNNER override"

# Prepare synthetic kernel & rootfs fixtures for file:// bootstrap tests
SRC_DIR="${TMP_ROOT}/fixtures"
mkdir -p "${SRC_DIR}"
printf 'synthetic-linux-6.12-vmlinux-image\n' > "${SRC_DIR}/vmlinux"
printf 'synthetic-erofs-agent-base-rootfs\n' > "${SRC_DIR}/agent-base.erofs"
KERNEL_SHA="$(sha256sum "${SRC_DIR}/vmlinux" | awk '{print $1}')"
ROOTFS_SHA="$(sha256sum "${SRC_DIR}/agent-base.erofs" | awk '{print $1}')"
BAD_SHA="0000000000000000000000000000000000000000000000000000000000000000"

# (b) Successful SHA-256 kernel + rootfs bootstrap via local file:// URLs
DATA_B="${TMP_ROOT}/run-b"
VESPER_BIN="${MOCK_BIN}" \
RUNNER_DATA_DIR="${DATA_B}" \
RUNNER_KERNEL_URL="file://${SRC_DIR}/vmlinux" \
RUNNER_KERNEL_SHA256="${KERNEL_SHA}" \
RUNNER_ROOTFS_URL="file://${SRC_DIR}/agent-base.erofs" \
RUNNER_ROOTFS_SHA256="${ROOTFS_SHA}" \
  "${ENTRYPOINT_SH}" -- extra-flag

cmp -s "${SRC_DIR}/vmlinux" "${DATA_B}/images/vmlinux" || fail "bootstrapped kernel bytes mismatch"
cmp -s "${SRC_DIR}/agent-base.erofs" "${DATA_B}/images/agent-base.erofs" || fail "bootstrapped rootfs bytes mismatch"
grep -Fxq "RUNNER_KERNEL_PATH=${DATA_B}/images/vmlinux" "${MOCK_ENV_LOG}" || fail "RUNNER_KERNEL_PATH not exported"
grep -Fxq "RUNNER_ROOTFS_PATH=${DATA_B}/images/agent-base.erofs" "${MOCK_ENV_LOG}" || fail "RUNNER_ROOTFS_PATH not exported"
grep -Fxq "runner -- extra-flag" "${MOCK_LOG}" || fail "expected forwarded args to vesper runner"
rm -f "${MOCK_LOG}" "${MOCK_ENV_LOG}"

# (b2) Cached artifacts are reused without re-downloading even if source URL becomes unreachable
VESPER_BIN="${MOCK_BIN}" \
RUNNER_DATA_DIR="${DATA_B}" \
RUNNER_KERNEL_URL="file://${SRC_DIR}/nonexistent-vmlinux" \
RUNNER_KERNEL_SHA256="${BAD_SHA}" \
  "${ENTRYPOINT_SH}"
grep -Fxq "RUNNER_KERNEL_PATH=${DATA_B}/images/vmlinux" "${MOCK_ENV_LOG}" || fail "cached kernel not reused"
rm -f "${MOCK_LOG}" "${MOCK_ENV_LOG}"
pass "entrypoint bootstraps kernel & rootfs with valid SHA-256, atomic move, and cached reuse"

# (c) Fail-closed rejection on corrupted SHA-256 + temp file cleanup
DATA_C="${TMP_ROOT}/run-c"
if err_out="$(
  VESPER_BIN="${MOCK_BIN}" \
  RUNNER_DATA_DIR="${DATA_C}" \
  RUNNER_KERNEL_URL="file://${SRC_DIR}/vmlinux" \
  RUNNER_KERNEL_SHA256="${BAD_SHA}" \
    "${ENTRYPOINT_SH}" 2>&1
)"; then
  fail "entrypoint must fail closed on corrupted kernel SHA-256"
fi
[[ "${err_out}" == *"SHA-256 checksum mismatch"* ]] || fail "expected checksum mismatch error, got: ${err_out}"
[[ ! -e "${DATA_C}/images/vmlinux" ]] || fail "corrupted artifact must not be moved to final destination"
leftover_tmp="$(find "${DATA_C}" -name '*.tmp.*' 2>/dev/null || true)"
[[ -z "${leftover_tmp}" ]] || fail "temporary download file was not cleaned up: ${leftover_tmp}"
[[ ! -f "${MOCK_LOG}" ]] || fail "VESPER_BIN must not run after SHA-256 mismatch"
pass "entrypoint fails closed on SHA-256 mismatch and cleans up temp files"

# (c2) Fail-closed rejection when URL is set without SHA-256
DATA_C2="${TMP_ROOT}/run-c2"
if VESPER_BIN="${MOCK_BIN}" \
   RUNNER_DATA_DIR="${DATA_C2}" \
   RUNNER_ROOTFS_URL="file://${SRC_DIR}/agent-base.erofs" \
   "${ENTRYPOINT_SH}" >/dev/null 2>&1; then
  fail "entrypoint must fail closed when RUNNER_ROOTFS_URL is set without RUNNER_ROOTFS_SHA256"
fi
pass "entrypoint fails closed when artifact SHA-256 is omitted"

# (d1) Fail-closed when RUNNER_ENROLL_TOKEN_FILE is unreadable or empty
DATA_D_ERR="${TMP_ROOT}/run-d-err"
EMPTY_TOKEN_FILE="${TMP_ROOT}/empty.token"
: > "${EMPTY_TOKEN_FILE}"
if VESPER_BIN="${MOCK_BIN}" \
   RUNNER_DATA_DIR="${DATA_D_ERR}" \
   RUNNER_SERVER_URL="https://vesper.example.internal:8000" \
   RUNNER_ENROLL_TOKEN_FILE="${TMP_ROOT}/missing.token" \
   "${ENTRYPOINT_SH}" >/dev/null 2>&1; then
  fail "entrypoint must fail closed when RUNNER_ENROLL_TOKEN_FILE does not exist"
fi
if VESPER_BIN="${MOCK_BIN}" \
   RUNNER_DATA_DIR="${DATA_D_ERR}" \
   RUNNER_SERVER_URL="https://vesper.example.internal:8000" \
   RUNNER_ENROLL_TOKEN_FILE="${EMPTY_TOKEN_FILE}" \
   "${ENTRYPOINT_SH}" >/dev/null 2>&1; then
  fail "entrypoint must fail closed when RUNNER_ENROLL_TOKEN_FILE is empty"
fi
pass "entrypoint fails closed on missing or empty RUNNER_ENROLL_TOKEN_FILE"

# (d2) Node enrollment bootstrap (via RUNNER_ENROLL_TOKEN_FILE) passes token via env ONLY (no CLI argv leak)
DATA_D="${TMP_ROOT}/run-d"
TOKEN_FILE="${TMP_ROOT}/enroll.token"
printf 'one-time-enroll-token-123\n' > "${TOKEN_FILE}"

VESPER_BIN="${MOCK_BIN}" \
RUNNER_DATA_DIR="${DATA_D}" \
RUNNER_SERVER_URL="https://vesper.example.internal:8000" \
RUNNER_ENROLL_TOKEN_FILE="${TOKEN_FILE}" \
  "${ENTRYPOINT_SH}"

[[ -f "${DATA_D}/node.key" ]] || fail "enrollment should have created node.key"
mapfile -t d_calls < "${MOCK_LOG}"
[[ "${#d_calls[@]}" -eq 2 ]] || fail "expected 2 invocations (enroll + runner), got ${#d_calls[@]}: ${d_calls[*]:-}"
[[ "${d_calls[0]}" == "runner enroll --server-url https://vesper.example.internal:8000 --data-dir ${DATA_D}" ]] \
  || fail "unexpected enroll invocation (must not leak token in CLI argv): ${d_calls[0]}"
[[ "${d_calls[0]}" != *"--token"* && "${d_calls[0]}" != *"one-time-enroll-token-123"* ]] \
  || fail "enrollment token leaked into CLI argv: ${d_calls[0]}"
grep -Fxq "RUNNER_ENROLL_TOKEN=one-time-enroll-token-123" "${MOCK_ENROLL_ENV_LOG}" \
  || fail "RUNNER_ENROLL_TOKEN was not passed in enroll child process environment"
grep -Fxq "RUNNER_ENROLL_TOKEN=" "${MOCK_ENV_LOG}" \
  || fail "RUNNER_ENROLL_TOKEN should be scrubbed before exec'ing long-lived vesper runner"
grep -Fxq "RUNNER_ENROLL_TOKEN_FILE=" "${MOCK_ENV_LOG}" \
  || fail "RUNNER_ENROLL_TOKEN_FILE should be scrubbed before exec'ing long-lived vesper runner"
[[ "${d_calls[1]}" == "runner" ]] || fail "unexpected runner exec invocation: ${d_calls[1]}"
rm -f "${MOCK_LOG}" "${MOCK_ENV_LOG}" "${MOCK_ENROLL_ENV_LOG}"

# (d3) Direct RUNNER_ENROLL_TOKEN env enrollment also passes via env only and scrubs post-enrollment
DATA_D3="${TMP_ROOT}/run-d3"
VESPER_BIN="${MOCK_BIN}" \
RUNNER_DATA_DIR="${DATA_D3}" \
RUNNER_SERVER_URL="https://vesper.example.internal:8000" \
RUNNER_ENROLL_TOKEN="env-enroll-token-456" \
  "${ENTRYPOINT_SH}"
grep -Fxq "RUNNER_ENROLL_TOKEN=env-enroll-token-456" "${MOCK_ENROLL_ENV_LOG}" \
  || fail "direct RUNNER_ENROLL_TOKEN was not passed to enroll process"
grep -Fxq "RUNNER_ENROLL_TOKEN=" "${MOCK_ENV_LOG}" \
  || fail "direct RUNNER_ENROLL_TOKEN was not scrubbed before exec'ing vesper runner"
if grep -q "env-enroll-token-456" "${MOCK_LOG}"; then
  fail "direct RUNNER_ENROLL_TOKEN leaked into CLI argv"
fi
rm -f "${MOCK_LOG}" "${MOCK_ENV_LOG}" "${MOCK_ENROLL_ENV_LOG}"

# Second start with existing node.key skips enrollment and cleanly execs `vesper runner`,
# even if the one-time enrollment secret file has since been rotated/emptied or deleted.
VESPER_BIN="${MOCK_BIN}" \
RUNNER_DATA_DIR="${DATA_D}" \
RUNNER_SERVER_URL="https://vesper.example.internal:8000" \
RUNNER_ENROLL_TOKEN_FILE="${TMP_ROOT}/deleted-after-enroll.token" \
  "${ENTRYPOINT_SH}"

mapfile -t d2_calls < "${MOCK_LOG}"
[[ "${#d2_calls[@]}" -eq 1 && "${d2_calls[0]}" == "runner" ]] \
  || fail "expected single 'runner' exec when node.key already exists and token file was deleted, got: ${d2_calls[*]:-}"
grep -Fxq "RUNNER_ENROLL_TOKEN_FILE=" "${MOCK_ENV_LOG}" \
  || fail "RUNNER_ENROLL_TOKEN_FILE should be scrubbed on restart with existing node.key"
rm -f "${MOCK_LOG}" "${MOCK_ENV_LOG}"

VESPER_BIN="${MOCK_BIN}" \
RUNNER_DATA_DIR="${DATA_D}" \
RUNNER_SERVER_URL="https://vesper.example.internal:8000" \
RUNNER_ENROLL_TOKEN_FILE="${EMPTY_TOKEN_FILE}" \
  "${ENTRYPOINT_SH}"

mapfile -t d2_empty_calls < "${MOCK_LOG}"
[[ "${#d2_empty_calls[@]}" -eq 1 && "${d2_empty_calls[0]}" == "runner" ]] \
  || fail "expected single 'runner' exec when node.key already exists and token file is empty, got: ${d2_empty_calls[*]:-}"
pass "entrypoint enrolls node once via RUNNER_ENROLL_TOKEN env (zero CLI argv leak) and cleanly restarts after secret rotation"

echo "All ${pass_count} container packaging checks passed."
