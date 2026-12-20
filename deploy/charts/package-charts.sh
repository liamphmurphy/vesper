#!/usr/bin/env bash
# Packages Vesper Helm charts (`vesper-control-plane`, `vesper-runner`, and
# umbrella `vesper`) into an output directory with consistent `version`,
# `appVersion`, and umbrella subchart dependency versions so the packaged
# umbrella chart embeds the newly stamped subcharts instead of stale defaults.
#
# Usage:
#   ./deploy/charts/package-charts.sh <version> <output-dir>
set -euo pipefail

if [[ $# -ne 2 ]]; then
  echo "Usage: $0 <version> <output-dir>" >&2
  exit 2
fi

CHART_VERSION="${1#v}"
OUT_DIR="$2"

if [[ -z "${CHART_VERSION}" ]]; then
  echo "ERROR: chart version must be non-empty" >&2
  exit 2
fi

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
STAGE_DIR="$(mktemp -d)"
trap 'rm -rf "${STAGE_DIR}"' EXIT

mkdir -p "${OUT_DIR}"

for chart in vesper-control-plane vesper-runner vesper; do
  cp -R "${SCRIPT_DIR}/${chart}" "${STAGE_DIR}/${chart}"
  rm -rf "${STAGE_DIR}/${chart}/charts" "${STAGE_DIR}/${chart}/Chart.lock"
done

# Stamp `version`, `appVersion`, and umbrella subchart dependency versions in the
# staged copies before running `helm dependency update` so the umbrella archive
# embeds subcharts with the exact release version and appVersion.
python3 - "${STAGE_DIR}" "${CHART_VERSION}" "${SCRIPT_DIR}/../../migrations" <<'PY'
import pathlib, re, sys

stage = pathlib.Path(sys.argv[1])
ver = sys.argv[2]

for name in ("vesper-control-plane", "vesper-runner", "vesper"):
    p = stage / name / "Chart.yaml"
    text = p.read_text(encoding="utf-8")
    text = re.sub(r"(?m)^version:\s*.*$", f"version: {ver}", text)
    text = re.sub(r'(?m)^appVersion:\s*.*$', f'appVersion: "{ver}"', text)
    if name == "vesper-control-plane":
        # Only a packaged release knows the schema bundled with its app image.
        latest = max(int(p.name.split("_", 1)[0]) for p in pathlib.Path(sys.argv[3]).glob("*.sql"))
        text = text.replace("annotations:\n", f'annotations:\n  vesper.dev/schema-version: "{latest}"\n', 1)
    if name == "vesper":
        text = re.sub(r'(?m)^(\s+version:\s*).*$', rf'\g<1>"{ver}"', text)
    p.write_text(text, encoding="utf-8")
PY

helm dependency update "${STAGE_DIR}/vesper" >/dev/null

for chart in vesper-control-plane vesper-runner vesper; do
  helm package "${STAGE_DIR}/${chart}" \
    --version "${CHART_VERSION}" \
    --app-version "${CHART_VERSION}" \
    --destination "${OUT_DIR}" >/dev/null
done

# Sanity check: verify the packaged umbrella chart renders the stamped image tags
# (not stale Chart.yaml defaults) for both planes.
rendered="$(helm template vesper "${OUT_DIR}/vesper-${CHART_VERSION}.tgz" \
  --set controlPlane.database.existingSecret=vesper-db \
  --set controlPlane.auth.existingSecret=vesper-auth \
  --set runner.enrollment.existingSecret=vesper-enroll)"

if ! grep -Fq "ghcr.io/liamphmurphy/vesper:${CHART_VERSION}" <<< "${rendered}"; then
  echo "ERROR: packaged umbrella chart did not render control-plane image tag ${CHART_VERSION}" >&2
  exit 1
fi
if ! grep -Fq "ghcr.io/liamphmurphy/vesper-runner:${CHART_VERSION}" <<< "${rendered}"; then
  echo "ERROR: packaged umbrella chart did not render runner image tag ${CHART_VERSION}" >&2
  exit 1
fi

# The reviewed schema only applies to the image bundled with this release.
render_control_plane() {
  helm template vesper "${OUT_DIR}/vesper-control-plane-${CHART_VERSION}.tgz" \
    --set database.existingSecret=vesper-db --set auth.existingSecret=vesper-auth "$@"
}
control_plane="$(render_control_plane)"
if ! grep -Fq 'vesper.dev/schema-version:' <<< "$control_plane" ||
   ! grep -Fq 'name: VESPER_CONTROL_PLANE_POD_UID' <<< "$control_plane"; then
  echo "ERROR: missing control-plane readiness metadata" >&2
  exit 1
fi
override="$(render_control_plane --set-string image.tag="${CHART_VERSION}-override")"
if grep -Fq 'vesper.dev/schema-version:' <<< "$override"; then
  echo "ERROR: mismatched image carries the packaged schema" >&2
  exit 1
fi

echo "Packaged charts for version ${CHART_VERSION} into ${OUT_DIR}"
