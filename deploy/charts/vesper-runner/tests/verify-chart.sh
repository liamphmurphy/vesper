#!/bin/sh
# POSIX verification suite for deploy/charts/vesper-runner.
# Works offline without `helm` installed by validating JSON Schema Draft-07
# syntax/rules, YAML structure, Go-template brace & block balance, and every
# Vesper Plane 2 Zero-DB / Zero-Blob / Zero-Secret runtime/security/networking
# contract invariant. When `helm` is available on PATH, also executes `helm lint`
# and `helm template` positive + fail-fast guard checks.

set -eu

SCRIPT_DIR=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
CHART_DIR=$(CDPATH= cd -- "$SCRIPT_DIR/.." && pwd)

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

assert_no_file() {
  if [ -e "$CHART_DIR/$1" ]; then
    fail "forbidden file exists: $1"
  else
    pass "forbidden file absent: $1"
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

assert_not_contains() {
  file="$1"
  pattern="$2"
  desc="$3"
  if grep -Fq -- "$pattern" "$CHART_DIR/$file"; then
    fail "$desc — unexpected '$pattern' in $file"
  else
    pass "$desc ($file)"
  fi
}

assert_regex() {
  file="$1"
  regex="$2"
  desc="$3"
  if grep -Eq -- "$regex" "$CHART_DIR/$file"; then
    pass "$desc ($file)"
  else
    fail "$desc — expected regex '$regex' in $file"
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

printf '==> Verifying chart layout in %s\n' "$CHART_DIR"
for required_file in \
  Chart.yaml \
  values.yaml \
  values.schema.json \
  templates/_helpers.tpl \
  templates/serviceaccount.yaml \
  templates/statefulset.yaml \
  templates/pdb.yaml \
  templates/networkpolicy.yaml \
  templates/NOTES.txt
do
  assert_file "$required_file"
done

# Zero inbound Service invariant
assert_no_file "templates/service.yaml"
assert_no_file "templates/ingress.yaml"
assert_no_file "templates/httproute.yaml"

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
    .properties.replicaCount.type == "integer" and
    .properties.replicaCount.minimum == 1 and
    (.properties | has("image")) and
    (.properties | has("controlPlane")) and
    (.properties | has("enrollment")) and
    (.properties | has("runner")) and
    (.properties | has("persistence")) and
    (.properties | has("lifecycle")) and
    (.properties | has("pdb")) and
    (.properties | has("networkPolicy")) and
    (.properties | has("serviceAccount")) and
    (.properties | has("resources")) and
    (.properties | has("podSecurityContext")) and
    (.properties | has("securityContext")) and
    .properties.runner.properties.profile.enum == ["kvm", "bwrap"] and
    .properties.securityContext.properties.readOnlyRootFilesystem.enum == [true] and
    .properties.securityContext.properties.allowPrivilegeEscalation.enum == [false]
  ' "$CHART_DIR/values.schema.json" >/dev/null; then
    pass "values.schema.json enforces Draft-07 additionalProperties=false, profiles, and security constraints"
  else
    fail "values.schema.json missing required Draft-07 schema constraints"
  fi
else
  fail "jq is required to validate values.schema.json"
fi

validate_yaml_structure "Chart.yaml"
validate_yaml_structure "values.yaml"

# Cross-check top-level keys in values.yaml against values.schema.json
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
for tpl in \
  templates/_helpers.tpl \
  templates/serviceaccount.yaml \
  templates/statefulset.yaml \
  templates/pdb.yaml \
  templates/networkpolicy.yaml \
  templates/NOTES.txt
do
  validate_template_balance "$tpl"
done

printf '==> Verifying Chart.yaml metadata\n'
assert_contains "Chart.yaml" "apiVersion: v2" "Chart apiVersion v2"
assert_contains "Chart.yaml" "name: vesper-runner" "Chart name vesper-runner"
assert_contains "Chart.yaml" "version: 0.1.0" "Chart version 0.1.0"
assert_contains "Chart.yaml" 'appVersion: "0.7.4"' "Chart appVersion 0.7.4"
assert_contains "Chart.yaml" "type: application" "Chart type application"

printf '==> Verifying Zero-DB / Zero-Blob / Zero-Secret isolation invariants\n'
assert_contains "templates/_helpers.tpl" 'list "DATABASE_URL" "BLOB_DIR" "SECRETS_KEY"' "fail-fast extraEnv guard forbids DATABASE_URL, BLOB_DIR, and SECRETS_KEY"
assert_contains "templates/_helpers.tpl" "plaintext enrollment.enrollToken is forbidden" "fail-fast inline enrollment.enrollToken guard"
assert_contains "templates/_helpers.tpl" "plaintext enrollment.nodeToken is forbidden" "fail-fast inline enrollment.nodeToken guard"
assert_not_contains "templates/_helpers.tpl" "- name: DATABASE_URL" "_helpers.tpl never emits DATABASE_URL env var"
assert_not_contains "templates/_helpers.tpl" "- name: BLOB_DIR" "_helpers.tpl never emits BLOB_DIR env var"
assert_not_contains "templates/_helpers.tpl" "- name: SECRETS_KEY" "_helpers.tpl never emits SECRETS_KEY env var"
assert_not_contains "templates/statefulset.yaml" "DATABASE_URL" "statefulset.yaml contains zero DATABASE_URL references"
assert_not_contains "templates/statefulset.yaml" "BLOB_DIR" "statefulset.yaml contains zero BLOB_DIR references"
assert_not_contains "templates/statefulset.yaml" "SECRETS_KEY" "statefulset.yaml contains zero SECRETS_KEY references"
assert_not_contains "templates/statefulset.yaml" "containerPort" "statefulset.yaml exposes zero containerPorts"

printf '==> Verifying KVM & bubblewrap profiles, StatefulSet persistence, enrollment & preStop drain\n'
assert_contains "values.yaml" 'profile: "bwrap"' "default runner.profile is bwrap (standalone runners cannot run microVMs yet)"
assert_contains "values.yaml" 'devicePluginResource: "devices.kubevirt.io/kvm"' "configurable KVM device plugin default devices.kubevirt.io/kvm"
assert_contains "values.yaml" "squat.ai/kvm" "documented squat.ai/kvm device plugin alternative"
assert_contains "templates/_helpers.tpl" 'eq .Values.runner.profile "kvm"' "kvm profile mapping to RUNNER_BACKEND=microvm and KVM device plugin"
assert_contains "templates/_helpers.tpl" "microvm" "kvm profile emits microvm backend"
assert_contains "templates/_helpers.tpl" 'eq .Values.runner.profile "bwrap"' "bwrap profile mapping to RUNNER_BACKEND=bwrap"
assert_contains "values.yaml" "unprivileged_userns_clone" "rootless userns notes in values.yaml"
assert_contains "templates/NOTES.txt" "unprivileged_userns_clone" "rootless userns notes in NOTES.txt"
assert_contains "templates/_helpers.tpl" "RUNNER_ENROLL_TOKEN_FILE" "RUNNER_ENROLL_TOKEN_FILE env var mapping"
assert_contains "templates/_helpers.tpl" '"/var/run/secrets/vesper/enroll-token"' "RUNNER_ENROLL_TOKEN_FILE path /var/run/secrets/vesper/enroll-token"
assert_contains "templates/statefulset.yaml" "name: stage-node-key" "pre-provisioned node.key staging initContainer"
assert_contains "templates/statefulset.yaml" "kind: StatefulSet" "StatefulSet workload kind"
assert_contains "templates/statefulset.yaml" "volumeClaimTemplates:" "StatefulSet per-pod volumeClaimTemplates"
assert_contains "templates/statefulset.yaml" "if not .Values.persistence.enabled" "emptyDir fallback when persistence.enabled=false"
assert_contains "templates/statefulset.yaml" "preStop:" "preStop lifecycle hook configured"
assert_regex "templates/statefulset.yaml" "^[ ]*-[ ]*runner$" "preStop invokes vesper runner"
assert_regex "templates/statefulset.yaml" "^[ ]*-[ ]*drain$" "preStop invokes drain subcommand"
assert_contains "values.yaml" "terminationGracePeriodSeconds: 300" "terminationGracePeriodSeconds default 300s"
assert_contains "values.yaml" "runAsUser: 65532" "non-root UID 65532"
assert_contains "values.yaml" "readOnlyRootFilesystem: true" "readOnlyRootFilesystem: true"
assert_contains "values.yaml" "allowPrivilegeEscalation: false" "allowPrivilegeEscalation: false"
assert_contains "values.yaml" "- ALL" "capabilities drop ALL"

printf '==> Verifying PodDisruptionBudget & outbound-only NetworkPolicy\n'
assert_contains "templates/pdb.yaml" "kind: PodDisruptionBudget" "PodDisruptionBudget resource"
assert_contains "templates/pdb.yaml" "maxUnavailable:" "PodDisruptionBudget maxUnavailable"
assert_contains "templates/networkpolicy.yaml" "kind: NetworkPolicy" "NetworkPolicy resource"
assert_contains "templates/networkpolicy.yaml" "- Ingress" "NetworkPolicy Ingress policyType"
assert_contains "templates/networkpolicy.yaml" "- Egress" "NetworkPolicy Egress policyType"
assert_contains "templates/networkpolicy.yaml" "ingress: []" "NetworkPolicy blocks all inbound ports (ingress: [])"

if command -v helm >/dev/null 2>&1; then
  printf '==> Running helm lint & helm template checks\n'
  if helm lint "$CHART_DIR" \
    --set enrollment.existingSecret=vesper-runner-enroll >/dev/null; then
    pass "helm lint succeeded"
  else
    fail "helm lint failed"
  fi

  KVM_RENDER=$(helm template runner "$CHART_DIR" \
    --set enrollment.existingSecret=vesper-runner-enroll \
    --set runner.profile=kvm \
    --set runner.kvm.devicePluginResource=squat.ai/kvm)
  if printf '%s\n' "$KVM_RENDER" | grep -Fq 'value: "microvm"' && \
     printf '%s\n' "$KVM_RENDER" | grep -Fq 'squat.ai/kvm: 1' && \
     printf '%s\n' "$KVM_RENDER" | grep -Fq 'RUNNER_ENROLL_TOKEN_FILE' && \
     ! printf '%s\n' "$KVM_RENDER" | grep -Fq 'DATABASE_URL' && \
     ! printf '%s\n' "$KVM_RENDER" | grep -Fq 'BLOB_DIR' && \
     ! printf '%s\n' "$KVM_RENDER" | grep -Fq 'SECRETS_KEY' && \
     ! printf '%s\n' "$KVM_RENDER" | grep -Eq '^kind:[[:space:]]*Service[[:space:]]*$'; then
    pass "helm template (profile=kvm) renders microvm + KVM device plugin with zero DB/Blob/Secret env vars and zero Service"
  else
    fail "helm template (profile=kvm) check failed"
  fi

  BWRAP_RENDER=$(helm template runner "$CHART_DIR" \
    --set enrollment.nodeKeySecret=vesper-node-key \
    --set runner.profile=bwrap \
    --set persistence.enabled=false)
  if printf '%s\n' "$BWRAP_RENDER" | grep -Fq 'value: "bwrap"' && \
     printf '%s\n' "$BWRAP_RENDER" | grep -Fq 'name: stage-node-key' && \
     ! printf '%s\n' "$BWRAP_RENDER" | grep -Fq 'volumeClaimTemplates:' && \
     ! printf '%s\n' "$BWRAP_RENDER" | grep -Fq 'devices.kubevirt.io/kvm'; then
    pass "helm template (profile=bwrap, persistence=false, nodeKeySecret) renders bwrap + emptyDir + stage-node-key without KVM device"
  else
    fail "helm template (profile=bwrap) check failed"
  fi

  for forbidden_env in DATABASE_URL BLOB_DIR SECRETS_KEY; do
    if helm template runner "$CHART_DIR" \
      --set enrollment.existingSecret=vesper-runner-enroll \
      --set "runner.extraEnv[0].name=${forbidden_env}" \
      --set "runner.extraEnv[0].value=forbidden" >/dev/null 2>&1; then
      fail "helm template unexpectedly allowed forbidden env ${forbidden_env}"
    else
      pass "helm template fail-fast rejected ${forbidden_env} in runner.extraEnv"
    fi
  done
else
  printf '  [INFO] helm binary not installed in this environment; offline static & contract checks completed.\n'
fi

printf '\nSummary: %d passed, %d failed\n' "$PASS_COUNT" "$FAIL_COUNT"
if [ "$FAIL_COUNT" -ne 0 ]; then
  exit 1
fi
exit 0
