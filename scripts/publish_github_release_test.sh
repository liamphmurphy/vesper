#!/bin/bash
# Regression tests for scripts/publish-github-release.sh and independent
# Linux/macOS release publishing in .github/workflows/release.yml.
set -euo pipefail

repo_root="$(cd "$(dirname "$0")/.." && pwd)"
script="${repo_root}/scripts/publish-github-release.sh"
workflow="${repo_root}/.github/workflows/release.yml"

/bin/bash -n "${script}"

work="$(mktemp -d)"
trap 'rm -rf "${work}"' EXIT

asset="${work}/Vesper-x86_64.AppImage"
printf 'stub-asset\n' > "${asset}"

# Build a fake `gh` CLI controlled by GH_MODE + a state file so we can test
# create, prerelease, upload, concurrent-create race recovery, and real errors.
fake_bin="${work}/bin"
mkdir -p "${fake_bin}"
if [[ -x /bin/bash ]]; then
  ln -s /bin/bash "${fake_bin}/bash"
fi

cat > "${fake_bin}/gh" <<'EOF'
#!/bin/bash
set -euo pipefail
log_file="${FAKE_GH_LOG}"
state_file="${FAKE_GH_STATE}"
printf '%s\n' "$*" >> "${log_file}"

case "${1:-}:${2:-}" in
  release:view)
    if [[ -f "${state_file}" ]]; then
      exit 0
    fi
    exit 1
    ;;
  release:create)
    if [[ "${FAKE_GH_MODE}" == "race" ]]; then
      # Simulate a sibling publish lane creating the release first.
      printf 'created-by-sibling\n' > "${state_file}"
      echo "HTTP 422: Release already exists" >&2
      exit 1
    elif [[ "${FAKE_GH_MODE}" == "fail" ]]; then
      echo "HTTP 403: Forbidden" >&2
      exit 1
    fi
    printf 'created\n' > "${state_file}"
    exit 0
    ;;
  release:upload)
    [[ -f "${state_file}" ]] || { echo "release does not exist" >&2; exit 1; }
    exit 0
    ;;
  *)
    echo "unexpected gh invocation: $*" >&2
    exit 99
    ;;
esac
EOF
chmod 0755 "${fake_bin}/gh"

test_path="${fake_bin}:/usr/bin:/bin:/usr/sbin:/sbin"

# 1. Creating a brand-new stable release (no --prerelease flag; Bash 3.2 empty array safe).
log1="${work}/log1"
state1="${work}/state1"
env -i PATH="${test_path}" FAKE_GH_LOG="${log1}" FAKE_GH_STATE="${state1}" FAKE_GH_MODE="ok" \
  "${script}" "v1.2.3" "1.2.3" "false" "${asset}" >/dev/null
grep -q "^release create v1.2.3 ${asset} --verify-tag --title Vesper 1.2.3 --generate-notes$" "${log1}"

# 2. Uploading to an already-existing release uses `gh release upload --clobber`.
log2="${work}/log2"
env -i PATH="${test_path}" FAKE_GH_LOG="${log2}" FAKE_GH_STATE="${state1}" FAKE_GH_MODE="ok" \
  "${script}" "v1.2.3" "1.2.3" "false" "${asset}" >/dev/null
grep -q "^release upload v1.2.3 ${asset} --clobber$" "${log2}"
if grep -q "^release create " "${log2}"; then
  echo "unexpected gh release create when release already existed" >&2
  exit 1
fi

# 3. Creating a prerelease passes --prerelease.
log3="${work}/log3"
state3="${work}/state3"
env -i PATH="${test_path}" FAKE_GH_LOG="${log3}" FAKE_GH_STATE="${state3}" FAKE_GH_MODE="ok" \
  "${script}" "v1.2.4-rc.1" "1.2.4-rc.1" "true" "${asset}" >/dev/null
grep -q "^release create v1.2.4-rc.1 ${asset} --verify-tag --title Vesper 1.2.4-rc.1 --generate-notes --prerelease$" "${log3}"

# 4. Concurrent create race falls back to `gh release upload --clobber`.
log4="${work}/log4"
state4="${work}/state4"
env -i PATH="${test_path}" VESPER_RELEASE_RETRY_DELAY=0 \
  FAKE_GH_LOG="${log4}" FAKE_GH_STATE="${state4}" FAKE_GH_MODE="race" \
  "${script}" "v1.2.5" "1.2.5" "false" "${asset}" >/dev/null 2>&1
grep -q "^release create v1.2.5 " "${log4}"
grep -q "^release upload v1.2.5 ${asset} --clobber$" "${log4}"

# 5. Real `gh release create` failure (when release still doesn't exist) exits non-zero.
log5="${work}/log5"
state5="${work}/state5"
set +e
env -i PATH="${test_path}" VESPER_RELEASE_RETRY_DELAY=0 \
  FAKE_GH_LOG="${log5}" FAKE_GH_STATE="${state5}" FAKE_GH_MODE="fail" \
  "${script}" "v1.2.6" "1.2.6" "false" "${asset}" >/dev/null 2>&1
fail_rc=$?
set -e
if [[ "${fail_rc}" -eq 0 ]]; then
  echo "expected real gh release create failure to exit non-zero" >&2
  exit 1
fi

# 6. Verify release.yml decouples Linux and macOS publishing and exposes `linux` target.
python3 - "${workflow}" <<'PY'
import re
import sys
from pathlib import Path

text = Path(sys.argv[1]).read_text(encoding="utf-8")

# Check workflow_dispatch target options include linux alongside dmg.
if not re.search(r"^\s+-\s+linux\s*$", text, re.MULTILINE):
    sys.exit("release.yml workflow_dispatch target options missing 'linux'")
if not re.search(r"^\s+linux\)\s*\n\s+run_linux=true\s*$", text, re.MULTILINE):
    sys.exit("release.yml version job missing 'linux)' target branch")

def job_needs(job_name: str) -> str:
    m = re.search(
        rf"^  {re.escape(job_name)}:\n(?:    .*\n)*?    needs:\s*(\[[^\]]+\])",
        text,
        re.MULTILINE,
    )
    if not m:
        sys.exit(f"release.yml missing job '{job_name}' with needs list")
    return m.group(1)

linux_needs = job_needs("publish-linux")
macos_needs = job_needs("publish-macos")

if "dmg" in linux_needs or "microvm-images" in linux_needs:
    sys.exit(f"publish-linux must not depend on macOS/microvm jobs: {linux_needs}")
if "linux-desktop" not in linux_needs:
    sys.exit(f"publish-linux must depend on linux-desktop: {linux_needs}")

if "linux-desktop" in macos_needs:
    sys.exit(f"publish-macos must not depend on linux-desktop: {macos_needs}")
if "dmg" not in macos_needs or "microvm-images" not in macos_needs:
    sys.exit(f"publish-macos must depend on dmg and microvm-images: {macos_needs}")
PY

echo "GitHub release publishing and workflow decoupling tests passed"
