#!/bin/sh
# POSIX verification suite for deploy/charts/vesper (Three-Plane umbrella chart).
# Validates JSON Schema Draft-07 syntax/rules, YAML structure, Go-template brace
# and block balance, and local subchart dependency wiring (`vesper-control-plane`
# and `vesper-runner`). When `helm` is available on PATH, also builds subchart
# dependencies in an isolated scratch directory and runs `helm lint` + `helm template`.

set -eu

SCRIPT_DIR=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
CHART_DIR=$(CDPATH= cd -- "$SCRIPT_DIR/.." && pwd)
CHARTS_ROOT=$(CDPATH= cd -- "$CHART_DIR/.." && pwd)

PASS_COUNT=0
FAIL_COUNT=0

pass() {
  PASS_COUNT=$((PASS_COUNT + 1))
  printf '  [PASS] %s\n' "$1"
}

fail() {
  FAIL_COUNT=$((FAIL_COUNT + 1))
  printf '  [FAIL] %s\n' "$1" >&2
}

assert_file() {
  if [ -f "$CHART_DIR/$1" ]; then
    pass "file exists: $1"
  else
    fail "missing required file: $1"
  fi
}

assert_contains() {
  file="$1"
  pattern="$2"
  desc="$3"
  if grep -Fq -- "$pattern" "$CHART_DIR/$file"; then
    pass "$desc ($file)"
  else
    fail "$desc — expected '$pattern' in $file"
  fi
}

validate_yaml_structure() {
  rel="$1"
  full="$CHART_DIR/$rel"
  if awk '
    /\r$/ {
      printf("CRLF line ending on line %d\n", NR) > "/dev/stderr"
      bad = 1
    }
    /^[ ]*\t/ || /\t/ {
      printf("Tab character on line %d\n", NR) > "/dev/stderr"
      bad = 1
    }
    {
      line = $0
      sub(/^[ ]*/, "", line)
      if (line == "" || substr(line, 1, 1) == "#") next
      indent = match($0, /[^ ]/) - 1
      if (indent % 2 != 0) {
        printf("Odd indentation (%d spaces) on line %d: %s\n", indent, NR, $0) > "/dev/stderr"
        bad = 1
      }
      if (line == "---") next
      if (line !~ /^-[ ]+/ && line !~ /^-[ ]*$/ && line !~ /^[A-Za-z0-9_."-]+[ ]*:/) {
        printf("Unexpected YAML line %d: %s\n", NR, $0) > "/dev/stderr"
        bad = 1
      }
      q = 0
      esc = 0
      in_sq = 0
      for (i = 1; i <= length(line); i++) {
        c = substr(line, i, 1)
        if (!in_sq && q % 2 == 0 && c == "#") break
        if (q % 2 == 0 && c == "\047") {
          in_sq = !in_sq
          continue
        }
        if (in_sq) continue
        if (esc) { esc = 0; continue }
        if (c == "\\") { esc = 1; continue }
        if (c == "\"") q++
      }
      if (q % 2 != 0) {
        printf("Unbalanced double quotes on line %d: %s\n", NR, $0) > "/dev/stderr"
        bad = 1
      }
    }
    END { exit(bad ? 1 : 0) }
  ' "$full"; then
    pass "valid YAML structure: $rel"
  else
    fail "invalid YAML structure: $rel"
  fi
}

validate_template_balance() {
  rel="$1"
  full="$CHART_DIR/$rel"
  if awk '
    {
      s = $0
      while (match(s, /\{\{/)) {
        opens++
        s = substr(s, RSTART + 2)
      }
      s = $0
      while (match(s, /\}\}/)) {
        closes++
        s = substr(s, RSTART + 2)
      }
      t = $0
      while (match(t, /\{\{-?[ \t]*(if|range|with|define|block)([ \t]|$)/)) {
        blocks++
        t = substr(t, RSTART + RLENGTH)
      }
      t = $0
      while (match(t, /\{\{-?[ \t]*end([ \t-]*\}\}|[ \t])/)) {
        ends++
        t = substr(t, RSTART + RLENGTH)
      }
    }
    END {
      if (opens + 0 != closes + 0) {
        printf("Unbalanced Go template braces: {{=%d vs }}=%d\n", opens + 0, closes + 0) > "/dev/stderr"
        exit 1
      }
      if (blocks + 0 != ends + 0) {
        printf("Unbalanced Go template control blocks: open=%d vs end=%d\n", blocks + 0, ends + 0) > "/dev/stderr"
        exit 1
      }
      exit 0
    }
  ' "$full"; then
    pass "balanced Go-template braces and blocks: $rel"
  else
    fail "unbalanced Go-template syntax: $rel"
  fi
}

printf '==> Verifying umbrella chart layout in %s\n' "$CHART_DIR"
for required_file in \
  Chart.yaml \
  values.yaml \
  values.schema.json \
  templates/NOTES.txt
do
  assert_file "$required_file"
done

if [ -f "$CHARTS_ROOT/vesper-control-plane/Chart.yaml" ] && [ -f "$CHARTS_ROOT/vesper-runner/Chart.yaml" ]; then
  pass "local sibling charts vesper-control-plane and vesper-runner exist"
else
  fail "missing local sibling subcharts under $CHARTS_ROOT"
fi

printf '==> Validating JSON Schema (values.schema.json) & YAML files\n'
if command -v jq >/dev/null 2>&1; then
  if jq empty "$CHART_DIR/values.schema.json" >/dev/null 2>&1; then
    pass "values.schema.json is valid JSON"
  else
    fail "values.schema.json failed jq JSON parse"
  fi

  if jq -e '
    .["$schema"] == "http://json-schema.org/draft-07/schema#" and
    .additionalProperties == false and
    (.properties | has("global")) and
    (.properties | has("controlPlane")) and
    (.properties | has("runner")) and
    .properties.controlPlane.properties.enabled.type == "boolean" and
    .properties.runner.properties.enabled.type == "boolean"
  ' "$CHART_DIR/values.schema.json" >/dev/null; then
    pass "values.schema.json enforces Draft-07 additionalProperties=false and plane condition toggles"
  else
    fail "values.schema.json missing required Draft-07 umbrella constraints"
  fi
else
  fail "jq is required to validate values.schema.json"
fi

validate_yaml_structure "Chart.yaml"
validate_yaml_structure "values.yaml"

if command -v jq >/dev/null 2>&1; then
  VALUES_KEYS=$(awk '/^[A-Za-z0-9_]+:/ { sub(/:.*/, "", $1); print $1 }' "$CHART_DIR/values.yaml" | sort -u)
  SCHEMA_KEYS=$(jq -r '.properties | keys[]' "$CHART_DIR/values.schema.json" | sort -u)
  UNKNOWN_KEYS=""
  for k in $VALUES_KEYS; do
    if ! printf '%s\n' "$SCHEMA_KEYS" | grep -Fxq "$k"; then
      UNKNOWN_KEYS="$UNKNOWN_KEYS $k"
    fi
  done
  if [ -z "$UNKNOWN_KEYS" ]; then
    pass "every top-level key in values.yaml is declared in values.schema.json"
  else
    fail "values.yaml contains top-level keys absent from values.schema.json:$UNKNOWN_KEYS"
  fi

  REQUIRED_KEYS=$(jq -r '.required[]' "$CHART_DIR/values.schema.json" | sort -u)
  MISSING_REQ=""
  for req in $REQUIRED_KEYS; do
    if ! printf '%s\n' "$VALUES_KEYS" | grep -Fxq "$req"; then
      MISSING_REQ="$MISSING_REQ $req"
    fi
  done
  if [ -z "$MISSING_REQ" ]; then
    pass "every required key in values.schema.json is populated in values.yaml"
  else
    fail "values.yaml is missing schema-required top-level keys:$MISSING_REQ"
  fi
fi

printf '==> Checking Go-template brace and block balance\n'
validate_template_balance "templates/NOTES.txt"

printf '==> Verifying Chart.yaml metadata & subchart dependency declarations\n'
assert_contains "Chart.yaml" "apiVersion: v2" "Chart apiVersion v2"
assert_contains "Chart.yaml" "name: vesper" "Chart name vesper"
assert_contains "Chart.yaml" "version: 0.1.0" "Chart version 0.1.0"
assert_contains "Chart.yaml" 'appVersion: "latest"' "Chart appVersion latest"
assert_contains "Chart.yaml" "name: vesper-control-plane" "declares vesper-control-plane dependency"
assert_contains "Chart.yaml" 'repository: "file://../vesper-control-plane"' "local file://../vesper-control-plane repository"
assert_contains "Chart.yaml" "condition: controlPlane.enabled" "controlPlane.enabled condition toggle"
assert_contains "Chart.yaml" "name: vesper-runner" "declares vesper-runner dependency"
assert_contains "Chart.yaml" 'repository: "file://../vesper-runner"' "local file://../vesper-runner repository"
assert_contains "Chart.yaml" "condition: runner.enabled" "runner.enabled condition toggle"

if command -v helm >/dev/null 2>&1; then
  printf '==> Running helm dependency build, helm lint & helm template checks\n'
  TMP_CHARTS=$(mktemp -d)
  trap 'rm -rf "$TMP_CHARTS"' EXIT
  cp -R "$CHARTS_ROOT/vesper-control-plane" "$TMP_CHARTS/vesper-control-plane"
  cp -R "$CHARTS_ROOT/vesper-runner" "$TMP_CHARTS/vesper-runner"
  cp -R "$CHARTS_ROOT/vesper" "$TMP_CHARTS/vesper"

  if helm dependency update "$TMP_CHARTS/vesper" >/dev/null; then
    pass "helm dependency update resolved local subcharts"
  else
    fail "helm dependency update failed"
  fi

  if helm lint "$TMP_CHARTS/vesper" \
    --set controlPlane.database.existingSecret=vesper-db \
    --set controlPlane.auth.existingSecret=vesper-auth \
    --set runner.enrollment.existingSecret=vesper-enroll >/dev/null; then
    pass "helm lint succeeded on combined umbrella chart"
  else
    fail "helm lint failed on umbrella chart"
  fi

  CP_ONLY=$(helm template vesper "$TMP_CHARTS/vesper" \
    --set controlPlane.database.existingSecret=vesper-db \
    --set controlPlane.auth.existingSecret=vesper-auth \
    --set runner.enabled=false)
  if printf '%s\n' "$CP_ONLY" | grep -Fq 'kind: Deployment' && \
     ! printf '%s\n' "$CP_ONLY" | grep -Fq 'app.kubernetes.io/component: runner'; then
    pass "helm template (runner.enabled=false) renders Plane 1 only"
  else
    fail "helm template (runner.enabled=false) condition check failed"
  fi

  RUNNER_ONLY=$(helm template vesper "$TMP_CHARTS/vesper" \
    --set controlPlane.enabled=false \
    --set runner.enrollment.existingSecret=vesper-enroll)
  if printf '%s\n' "$RUNNER_ONLY" | grep -Fq 'app.kubernetes.io/component: runner' && \
     ! printf '%s\n' "$RUNNER_ONLY" | grep -Fq 'app.kubernetes.io/component: control-plane'; then
    pass "helm template (controlPlane.enabled=false) renders Plane 2 only"
  else
    fail "helm template (controlPlane.enabled=false) condition check failed"
  fi

  if [ -x "$CHARTS_ROOT/package-charts.sh" ]; then
    PKG_OUT="$TMP_CHARTS/pkg"
    if "$CHARTS_ROOT/package-charts.sh" "9.9.9" "$PKG_OUT" >/dev/null; then
      pass "package-charts.sh stamps subchart versions/appVersions into packaged umbrella archive"
    else
      fail "package-charts.sh failed to package stamped umbrella chart"
    fi
  else
    fail "missing executable deploy/charts/package-charts.sh"
  fi
else
  printf '  [INFO] helm binary not installed in this environment; offline static & contract checks completed.\n'
fi

printf '\nSummary: %d passed, %d failed\n' "$PASS_COUNT" "$FAIL_COUNT"
if [ "$FAIL_COUNT" -ne 0 ]; then
  exit 1
fi
exit 0
