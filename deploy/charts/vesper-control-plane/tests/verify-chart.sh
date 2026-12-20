#!/bin/sh
# POSIX verification suite for deploy/charts/vesper-control-plane.
# Validates JSON Schema Draft-07 syntax/rules, YAML structure, Go-template
# brace & block balance, and Vesper Control Plane runtime/security invariants.
# When `helm` is available on PATH, also executes `helm lint` and `helm template`
# across default, bundled Postgres, hook migration, Ingress, Gateway HTTPRoute,
# and extensibility (`extraObjects`, sidecars) configurations.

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
  templates/pvc.yaml \
  templates/postgresql.yaml \
  templates/migrate-job.yaml \
  templates/deployment.yaml \
  templates/service.yaml \
  templates/httproute.yaml \
  templates/ingress.yaml \
  templates/extra-objects.yaml \
  templates/NOTES.txt
do
  assert_file "$required_file"
done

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
    .properties.replicaCount.enum == [1] and
    (.properties | has("image")) and
    (.properties | has("publicUrl")) and
    (.properties | has("auth")) and
    (.properties | has("database")) and
    (.properties | has("postgresql")) and
    (.properties | has("persistence")) and
    (.properties | has("migrations")) and
    (.properties | has("serviceAccount")) and
    (.properties | has("service")) and
    (.properties | has("ingress")) and
    (.properties | has("gateway")) and
    (.properties | has("extraObjects")) and
    (.properties | has("resources")) and
    (.properties | has("podSecurityContext")) and
    (.properties | has("securityContext")) and
    .properties.migrations.properties.mode.enum == ["initContainer", "hook", "auto"] and
    .properties.securityContext.properties.readOnlyRootFilesystem.enum == [true] and
    .properties.securityContext.properties.allowPrivilegeEscalation.enum == [false]
  ' "$CHART_DIR/values.schema.json" >/dev/null; then
    pass "values.schema.json enforces Draft-07 replicaCount=[1] and generalized sections"
  else
    fail "values.schema.json missing required Draft-07 schema constraints"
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
for tpl in \
  templates/_helpers.tpl \
  templates/serviceaccount.yaml \
  templates/pvc.yaml \
  templates/postgresql.yaml \
  templates/migrate-job.yaml \
  templates/deployment.yaml \
  templates/service.yaml \
  templates/httproute.yaml \
  templates/ingress.yaml \
  templates/extra-objects.yaml \
  templates/NOTES.txt
do
  validate_template_balance "$tpl"
done

printf '==> Verifying Chart.yaml metadata\n'
assert_contains "Chart.yaml" "apiVersion: v2" "Chart apiVersion v2"
assert_contains "Chart.yaml" "name: vesper-control-plane" "Chart name vesper-control-plane"
assert_contains "Chart.yaml" "version: 0.1.0" "Chart version 0.1.0"
assert_contains "Chart.yaml" 'appVersion: "latest"' "Chart appVersion latest"
assert_contains "Chart.yaml" "type: application" "Chart type application"

printf '==> Verifying fail-fast helpers (_helpers.tpl) & Rust config parity\n'
assert_contains "templates/_helpers.tpl" "ne (int .Values.replicaCount) 1" "replicaCount != 1 fail guard"
assert_contains "templates/_helpers.tpl" "VESPER_NO_SIGNIN" "VESPER_NO_SIGNIN guard message & env"
assert_contains "templates/_helpers.tpl" 'hasPrefix "http://localhost" .Values.publicUrl' "loopback localhost guard"
assert_contains "templates/_helpers.tpl" 'hasPrefix "http://127.0.0.1" .Values.publicUrl' "loopback 127.0.0.1 guard"
assert_contains "templates/_helpers.tpl" ".Values.dev.allowLoopbackNoSignin" "allowLoopbackNoSignin opt-in guard"
assert_contains "templates/_helpers.tpl" "database.existingSecret" "database.existingSecret guard"
assert_contains "templates/_helpers.tpl" "auth.existingSecret" "auth.existingSecret guard"
assert_contains "templates/_helpers.tpl" "plaintext database.url is forbidden" "inline database.url fail guard"
assert_contains "templates/_helpers.tpl" "plaintext auth.secretsKey is forbidden" "inline auth.secretsKey fail guard"
assert_contains "templates/_helpers.tpl" 'define "vesper-control-plane.migrationsMode"' "migrationsMode helper"
assert_contains "templates/_helpers.tpl" 'define "vesper-control-plane.searchIndexDir"' "searchIndexDir helper"
assert_contains "templates/_helpers.tpl" "API_ADDR" "API_ADDR env mapping"
assert_contains "templates/_helpers.tpl" "DATABASE_URL" "DATABASE_URL env mapping"
assert_contains "templates/_helpers.tpl" "BLOB_DIR" "BLOB_DIR env mapping"
assert_contains "templates/_helpers.tpl" "SEARCH_INDEX_DIR" "SEARCH_INDEX_DIR env mapping"
assert_contains "templates/_helpers.tpl" "PUBLIC_URL" "PUBLIC_URL env mapping"
assert_contains "templates/_helpers.tpl" "SECRETS_KEY" "SECRETS_KEY env mapping"

printf '==> Verifying single-writer Deployment, security posture, probes & vendor-agnostic templates\n'
assert_contains "templates/deployment.yaml" "replicas: 1" "fixed replicas: 1"
assert_contains "templates/deployment.yaml" "type: Recreate" "Recreate rollout strategy"
assert_contains "templates/deployment.yaml" "runAsNonRoot: true" "runAsNonRoot: true"
assert_contains "templates/deployment.yaml" "65532" "non-root UID/GID/fsGroup 65532"
assert_contains "templates/deployment.yaml" "RuntimeDefault" "seccompProfile RuntimeDefault"
assert_contains "templates/deployment.yaml" "readOnlyRootFilesystem: true" "readOnlyRootFilesystem: true"
assert_contains "templates/deployment.yaml" "allowPrivilegeEscalation: false" "allowPrivilegeEscalation: false"
assert_contains "templates/deployment.yaml" "- ALL" "capabilities drop ALL"
assert_contains "templates/deployment.yaml" "containerPort: 8000" "HTTP port 8000"
assert_contains "templates/deployment.yaml" "path: /api/v1/health" "health probe path /api/v1/health"
assert_contains "templates/deployment.yaml" "extraInitContainers" "extraInitContainers hook"
assert_contains "templates/deployment.yaml" "extraContainers" "extraContainers hook"
assert_contains "templates/deployment.yaml" "extraVolumes" "extraVolumes hook"
assert_contains "templates/deployment.yaml" "extraVolumeMounts" "extraVolumeMounts hook"
assert_contains "templates/service.yaml" "app.kubernetes.io/component: control-plane" "Service selector scopes to control-plane component"
assert_not_contains "templates/serviceaccount.yaml" "eks.amazonaws.com" "no cloud-vendor hardcoding in ServiceAccount"
assert_not_contains "templates/serviceaccount.yaml" "iam.gke.io" "no GKE hardcoding in ServiceAccount"
assert_not_contains "templates/httproute.yaml" "GCPBackendPolicy" "no GKE CRD hardcoding in HTTPRoute"
assert_not_contains "templates/ingress.yaml" "traefik.io" "no third-party CRD hardcoding in Ingress"
assert_not_contains "templates/deployment.yaml" "azure.workload.identity" "no AKS hardcoding in Deployment"

if command -v helm >/dev/null 2>&1; then
  printf '==> Running helm lint & helm template checks\n'
  if helm lint "$CHART_DIR" \
    --set database.existingSecret=vesper-db \
    --set auth.existingSecret=vesper-auth >/dev/null; then
    pass "helm lint succeeded"
  else
    fail "helm lint failed"
  fi

  DIGEST="sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
  PINNED=$(helm template vesper "$CHART_DIR" --is-upgrade \
    --set database.existingSecret=vesper-db --set auth.existingSecret=vesper-auth \
    --set-string image.tag=1.2.3 --set-string image.digest="$DIGEST")
  if [ "$(printf '%s\n' "$PINNED" | grep -Fc "vesper@$DIGEST")" = 2 ] && \
     printf '%s\n' "$PINNED" | grep -Fq 'value: "1.2.3"'; then
    pass "pinned API and migration images retain the advertised version"
  else
    fail "pinned API and migration images"
  fi
  if helm template vesper "$CHART_DIR" --is-upgrade --set postgresql.enabled=true \
      --set auth.existingSecret=vesper-auth --set-string image.digest="$DIGEST" 2>&1 | \
      grep -Fq 'Pinned upgrades require the existing PostgreSQL password'; then
    pass "missing PostgreSQL password blocks a pinned upgrade"
  else
    fail "pinned upgrade must stop before generating a PostgreSQL password"
  fi

  DEFAULT_RENDER=$(helm template vesper "$CHART_DIR" \
    --set database.existingSecret=vesper-db \
    --set auth.existingSecret=vesper-auth \
    --set ingress.enabled=true \
    --set gateway.enabled=true)
  if printf '%s\n' "$DEFAULT_RENDER" | grep -Fq 'name: SEARCH_INDEX_DIR' && \
     printf '%s\n' "$DEFAULT_RENDER" | grep -Fq 'value: "/var/lib/vesper/blobs/.search-index"' && \
     printf '%s\n' "$DEFAULT_RENDER" | grep -Fq 'name: migrate' && \
     printf '%s\n' "$DEFAULT_RENDER" | grep -Fq 'kind: Ingress' && \
     printf '%s\n' "$DEFAULT_RENDER" | grep -Fq 'kind: HTTPRoute' && \
     ! printf '%s\n' "$DEFAULT_RENDER" | grep -Fq '"helm.sh/hook": pre-install,pre-upgrade'; then
    pass "helm template default renders writable SEARCH_INDEX_DIR, initContainer migrate, standard Ingress & HTTPRoute"
  else
    fail "helm template default rendering check failed"
  fi

  # Hook mode must fail fast when referencing a chart-created ServiceAccount (pre-install race)
  if helm template vesper "$CHART_DIR" \
    --set database.existingSecret=vesper-db \
    --set auth.existingSecret=vesper-auth \
    --set migrations.mode=hook >/dev/null 2>&1; then
    fail "helm template unexpectedly allowed migrations.mode=hook with chart-created ServiceAccount"
  else
    pass "helm template rejected migrations.mode=hook with chart-created ServiceAccount"
  fi

  # Hook mode succeeds when using a pre-existing ServiceAccount
  HOOK_RENDER=$(helm template vesper "$CHART_DIR" \
    --set database.existingSecret=vesper-db \
    --set auth.existingSecret=vesper-auth \
    --set migrations.mode=hook \
    --set serviceAccount.create=false \
    --set serviceAccount.name=preexisting-sa)
  if printf '%s\n' "$HOOK_RENDER" | grep -Fq '"helm.sh/hook": pre-install,pre-upgrade' && \
     printf '%s\n' "$HOOK_RENDER" | grep -Fq 'serviceAccountName: preexisting-sa'; then
    pass "helm template (migrations.mode=hook, preexisting SA) renders pre-install/pre-upgrade hook Job"
  else
    fail "helm template (migrations.mode=hook, preexisting SA) check failed"
  fi

  # Bundled PostgreSQL switches on wait-for-postgresql + migrate initContainers
  BUNDLED_RENDER=$(helm template vesper "$CHART_DIR" \
    --set postgresql.enabled=true \
    --set auth.existingSecret=vesper-auth)
  if ! printf '%s\n' "$BUNDLED_RENDER" | grep -Fq '"helm.sh/hook": pre-install,pre-upgrade' && \
     printf '%s\n' "$BUNDLED_RENDER" | grep -Fq 'name: wait-for-postgresql' && \
     printf '%s\n' "$BUNDLED_RENDER" | grep -Fq 'name: migrate'; then
    pass "helm template (postgresql.enabled=true) renders wait-for-postgresql + migrate initContainers"
  else
    fail "helm template (postgresql.enabled=true) check failed"
  fi

  # Control-plane Service and Deployment selectors must match control-plane pods and
  # must NOT match bundled PostgreSQL pods (which share app.kubernetes.io/name + instance).
  if printf '%s\n' "$BUNDLED_RENDER" | awk '
    function trim(s) { gsub(/^[ \t]+|[ \t]+$/, "", s); return s }
    function matches_all(sel, labels,    k, count) {
      count = 0
      for (k in sel) {
        count++
        if (!(k in labels) || labels[k] != sel[k]) return 0
      }
      return count > 0
    }
    /^---/ { kind = ""; name = ""; section = ""; next }
    /^kind:[ \t]*/ { kind = trim(substr($0, 6)); next }
    /^  name:[ \t]*/ && name == "" { name = trim(substr($0, 8)); next }
    /^  selector:[ \t]*$/ {
      if (kind == "Service" && name == "vesper-vesper-control-plane") section = "svc_sel"
      else section = ""
      next
    }
    /^    matchLabels:[ \t]*$/ {
      if (kind == "Deployment" && name == "vesper-vesper-control-plane") section = "dep_sel"
      else section = ""
      next
    }
    /^      labels:[ \t]*$/ {
      if (kind == "Deployment" && name == "vesper-vesper-control-plane") section = "cp_pod"
      else if (kind == "StatefulSet" && name == "vesper-vesper-control-plane-postgresql") section = "pg_pod"
      else section = ""
      next
    }
    section == "svc_sel" {
      if ($0 ~ /^    [^ \t][^:]*:/) {
        idx = index($0, ":")
        svc_sel[trim(substr($0, 1, idx - 1))] = trim(substr($0, idx + 1))
      } else {
        section = ""
      }
      next
    }
    section == "dep_sel" {
      if ($0 ~ /^      [^ \t][^:]*:/) {
        idx = index($0, ":")
        dep_sel[trim(substr($0, 1, idx - 1))] = trim(substr($0, idx + 1))
      } else {
        section = ""
      }
      next
    }
    section == "cp_pod" {
      if ($0 ~ /^        [^ \t][^:]*:/) {
        idx = index($0, ":")
        cp_pod[trim(substr($0, 1, idx - 1))] = trim(substr($0, idx + 1))
      } else {
        section = ""
      }
      next
    }
    section == "pg_pod" {
      if ($0 ~ /^        [^ \t][^:]*:/) {
        idx = index($0, ":")
        pg_pod[trim(substr($0, 1, idx - 1))] = trim(substr($0, idx + 1))
      } else {
        section = ""
      }
      next
    }
    END {
      if (!matches_all(svc_sel, cp_pod)) {
        print "control-plane Service selector does not match control-plane pod labels" > "/dev/stderr"
        exit 1
      }
      if (matches_all(svc_sel, pg_pod)) {
        print "control-plane Service selector collides with bundled PostgreSQL pod labels" > "/dev/stderr"
        exit 1
      }
      if (!matches_all(dep_sel, cp_pod)) {
        print "control-plane Deployment selector does not match control-plane pod labels" > "/dev/stderr"
        exit 1
      }
      if (matches_all(dep_sel, pg_pod)) {
        print "control-plane Deployment selector collides with bundled PostgreSQL pod labels" > "/dev/stderr"
        exit 1
      }
      exit 0
    }
  '; then
    pass "helm template (postgresql.enabled=true) control-plane Service & Deployment selectors exclude bundled PostgreSQL pods"
  else
    fail "helm template (postgresql.enabled=true) control-plane Service or Deployment selector collides with bundled PostgreSQL pods"
  fi

  if helm template vesper "$CHART_DIR" \
    --set postgresql.enabled=true \
    --set migrations.mode=hook \
    --set serviceAccount.create=false \
    --set auth.existingSecret=vesper-auth >/dev/null 2>&1; then
    fail "helm template unexpectedly allowed postgresql.enabled=true with migrations.mode=hook"
  else
    pass "helm template rejected postgresql.enabled=true with migrations.mode=hook"
  fi

  if helm template vesper "$CHART_DIR" \
    --set database.existingSecret=vesper-db \
    --set auth.existingSecret=vesper-auth \
    --set dev.noSignin=true >/dev/null 2>&1; then
    fail "helm template unexpectedly allowed dev.noSignin=true on non-loopback publicUrl"
  else
    pass "helm template rejected dev.noSignin=true without loopback publicUrl"
  fi

  # Verify extraObjects templating works cleanly
  EXTRA_VALS=$(mktemp)
  cat > "$EXTRA_VALS" <<'EOF'
database:
  existingSecret: vesper-db
auth:
  existingSecret: vesper-auth
extraObjects:
  - apiVersion: v1
    kind: ConfigMap
    metadata:
      name: '{{ include "vesper-control-plane.fullname" . }}-extra'
      namespace: '{{ .Release.Namespace }}'
    data:
      example: "ok"
EOF
  EXTRA_RENDER=$(helm template vesper "$CHART_DIR" -f "$EXTRA_VALS")
  rm -f "$EXTRA_VALS"
  if printf '%s\n' "$EXTRA_RENDER" | grep -Fq 'kind: ConfigMap' && \
     printf '%s\n' "$EXTRA_RENDER" | grep -Fq 'vesper-vesper-control-plane-extra'; then
    pass "helm template renders templated extraObjects"
  else
    fail "helm template failed to render templated extraObjects"
  fi
else
  printf '  [INFO] helm binary not installed in this environment; offline static & contract checks completed.\n'
fi

printf '\nSummary: %d passed, %d failed\n' "$PASS_COUNT" "$FAIL_COUNT"
if [ "$FAIL_COUNT" -ne 0 ]; then
  exit 1
fi
exit 0
