#!/bin/sh
# POSIX verification suite for deploy/charts/vesper-control-plane.
# Works offline without `helm` installed by validating JSON Schema Draft-07
# syntax/rules, YAML structure, Go-template brace & block balance, and every
# Vesper Control Plane runtime/security/networking contract invariant. When
# `helm` is available on PATH, also executes `helm lint` and `helm template`
# positive + fail-fast guard checks.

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
      # Check balanced unescaped double quotes on single-line values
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
      # Count Go template control blocks (`if`, `range`, `with`, `define`, `block`) vs `end`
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
    .properties.replicaCount.type == "integer" and
    .properties.replicaCount.enum == [1] and
    (.properties | has("image")) and
    (.properties | has("publicUrl")) and
    (.properties | has("auth")) and
    (.properties | has("database")) and
    (.properties | has("postgresql")) and
    (.properties | has("persistence")) and
    (.properties | has("migrations")) and
    (.properties | has("serviceAccount")) and
    (.properties | has("ingress")) and
    (.properties | has("gateway")) and
    (.properties | has("tailscale")) and
    (.properties | has("resources")) and
    (.properties | has("podSecurityContext")) and
    (.properties | has("securityContext")) and
    .properties.migrations.properties.mode.enum == ["auto", "hook", "initContainer"] and
    .properties.ingress.properties.nginxEnableSnippets.type == "boolean" and
    .properties.securityContext.properties.readOnlyRootFilesystem.enum == [true] and
    .properties.securityContext.properties.allowPrivilegeEscalation.enum == [false]
  ' "$CHART_DIR/values.schema.json" >/dev/null; then
    pass "values.schema.json enforces Draft-07 replicaCount=[1] and typed sections"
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
  templates/pvc.yaml \
  templates/postgresql.yaml \
  templates/migrate-job.yaml \
  templates/deployment.yaml \
  templates/service.yaml \
  templates/httproute.yaml \
  templates/ingress.yaml \
  templates/NOTES.txt
do
  validate_template_balance "$tpl"
done

printf '==> Verifying Chart.yaml metadata\n'
assert_contains "Chart.yaml" "apiVersion: v2" "Chart apiVersion v2"
assert_contains "Chart.yaml" "name: vesper-control-plane" "Chart name vesper-control-plane"
assert_contains "Chart.yaml" "version: 0.1.0" "Chart version 0.1.0"
assert_contains "Chart.yaml" 'appVersion: "0.7.4"' "Chart appVersion 0.7.4"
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
assert_contains "templates/_helpers.tpl" 'define "vesper-control-plane.migrationsMode"' "migrationsMode auto-resolution helper"
assert_contains "templates/_helpers.tpl" 'list "auto" "hook" "initContainer"' "migrations.mode enum guard supports auto/hook/initContainer"
assert_contains "templates/_helpers.tpl" 'and .Values.postgresql.enabled (eq .Values.migrations.mode "hook")' "bundled PostgreSQL + explicit hook fail-fast guard"
assert_contains "templates/_helpers.tpl" "pre-install hooks run before in-chart Secret and StatefulSet resources exist" "bundled PostgreSQL hook ordering fail explanation"
assert_contains "templates/_helpers.tpl" "API_ADDR" "API_ADDR env mapping"
assert_contains "templates/_helpers.tpl" "DATABASE_URL" "DATABASE_URL env mapping"
assert_contains "templates/_helpers.tpl" "BLOB_DIR" "BLOB_DIR env mapping"
assert_contains "templates/_helpers.tpl" "PUBLIC_URL" "PUBLIC_URL env mapping"
assert_contains "templates/_helpers.tpl" "SECRETS_KEY" "SECRETS_KEY env mapping"

printf '==> Verifying single-writer Deployment, security posture, probes & drain\n'
assert_contains "templates/deployment.yaml" "replicas: 1" "fixed replicas: 1"
assert_contains "templates/deployment.yaml" "type: Recreate" "Recreate rollout strategy"
assert_contains "templates/deployment.yaml" "runAsNonRoot: true" "runAsNonRoot: true"
assert_contains "templates/deployment.yaml" "65532" "non-root UID/GID/fsGroup 65532"
assert_contains "values.yaml" "runAsUser: 65532" "values.yaml runAsUser: 65532"
assert_contains "values.yaml" "fsGroup: 65532" "values.yaml fsGroup: 65532"
assert_contains "templates/deployment.yaml" "RuntimeDefault" "seccompProfile RuntimeDefault"
assert_contains "templates/deployment.yaml" "readOnlyRootFilesystem: true" "readOnlyRootFilesystem: true"
assert_contains "templates/deployment.yaml" "allowPrivilegeEscalation: false" "allowPrivilegeEscalation: false"
assert_contains "templates/deployment.yaml" "- ALL" "capabilities drop ALL"
assert_contains "templates/deployment.yaml" "containerPort: 8000" "HTTP port 8000"
assert_contains "templates/deployment.yaml" "startupProbe:" "startupProbe configured"
assert_contains "templates/deployment.yaml" "readinessProbe:" "readinessProbe configured"
assert_contains "templates/deployment.yaml" "livenessProbe:" "livenessProbe configured"
assert_contains "templates/deployment.yaml" "path: /api/v1/health" "health probe path /api/v1/health"
assert_contains "templates/deployment.yaml" "terminationGracePeriodSeconds:" "terminationGracePeriodSeconds configured"
assert_contains "values.yaml" "terminationGracePeriodSeconds: 30" "terminationGracePeriodSeconds default 30s"
assert_contains "templates/deployment.yaml" "preStop:" "preStop drain hook configured"
assert_contains "values.yaml" "preStopSleepSeconds: 5" "preStop sleep 5s default"
assert_contains "templates/deployment.yaml" "mountPath: /tmp" "/tmp emptyDir mount"

printf '==> Verifying PVC, Migrations, Bundled PostgreSQL & Cloud Workload Identity\n'
assert_contains "values.yaml" 'mountPath: "/var/lib/vesper/blobs"' "BLOB_DIR mountPath /var/lib/vesper/blobs"
assert_contains "values.yaml" "- ReadWriteOnce" "ReadWriteOnce PVC accessMode"
assert_contains "templates/pvc.yaml" '"helm.sh/resource-policy": keep' "PVC helm.sh/resource-policy: keep"
assert_contains "templates/migrate-job.yaml" '"helm.sh/hook": pre-install,pre-upgrade' "migrate pre-install,pre-upgrade hook"
assert_contains "templates/migrate-job.yaml" '"helm.sh/hook-delete-policy": before-hook-creation,hook-succeeded' "migrate hook-delete-policy"
assert_contains "templates/migrate-job.yaml" 'eq (include "vesper-control-plane.migrationsMode" .) "hook"' "migrate job uses resolved migrationsMode helper"
assert_regex "templates/migrate-job.yaml" "^[ ]*-[ ]*vesper$" "migrate job invokes vesper binary"
assert_regex "templates/migrate-job.yaml" "^[ ]*-[ ]*migrate$" "migrate job passes migrate subcommand"
assert_contains "values.yaml" 'mode: "auto"' "migrations.mode defaults to auto"
assert_contains "templates/deployment.yaml" 'include "vesper-control-plane.migrationsMode" .' "Deployment resolves migrationsMode helper"
assert_contains "templates/deployment.yaml" 'eq $migrationsMode "initContainer"' "initContainer migration mode toggle"
assert_contains "templates/deployment.yaml" "name: wait-for-postgresql" "bundled PostgreSQL readiness initContainer"
assert_contains "templates/deployment.yaml" "pg_isready" "wait-for-postgresql checks pg_isready TCP readiness"
assert_contains "values.yaml" 'tag: "17-alpine"' "PostgreSQL 17-alpine default tag"
assert_contains "templates/postgresql.yaml" "kind: StatefulSet" "PostgreSQL single-replica StatefulSet"
assert_contains "templates/postgresql.yaml" "replicas: 1" "PostgreSQL replicas: 1"
assert_contains "templates/serviceaccount.yaml" "eks.amazonaws.com/role-arn:" "EKS IRSA annotation support"
assert_contains "templates/serviceaccount.yaml" "iam.gke.io/gcp-service-account:" "GKE Workload Identity annotation support"
assert_contains "templates/serviceaccount.yaml" "azure.workload.identity/client-id:" "AKS Workload Identity annotation support"
assert_contains "templates/service.yaml" "type: {{ .Values.service.type }}" "Service type template"
assert_contains "values.yaml" "port: 8000" "Service port 8000"

printf '==> Verifying Ingress, Gateway API HTTPRoute, GCPBackendPolicy & Tailscale\n'
assert_contains "templates/httproute.yaml" "kind: HTTPRoute" "Gateway API HTTPRoute"
assert_contains "templates/httproute.yaml" "kind: GCPBackendPolicy" "GKE GCPBackendPolicy"
assert_contains "templates/httproute.yaml" "timeoutSec:" "GCPBackendPolicy timeoutSec"
assert_contains "values.yaml" "timeoutSec: 3600" "GCPBackendPolicy default 3600s"
assert_contains "templates/httproute.yaml" "X-Forwarded-Proto" "HTTPRoute X-Forwarded-Proto header"
assert_contains "templates/ingress.yaml" "X-Forwarded-Proto" "Ingress X-Forwarded-Proto: https"
assert_contains "templates/ingress.yaml" "use-forwarded-headers" "NGINX use-forwarded-headers guidance comment"
assert_contains "values.yaml" "nginxEnableSnippets: false" "NGINX configuration-snippet disabled by default"
assert_not_contains "templates/ingress.yaml" "proxy-set-headers" "no empty NGINX proxy-set-headers ConfigMap ref"
assert_not_contains "templates/ingress.yaml" "if not .Values.ingress.splitRouteIngresses" "standard NGINX annotations always present on primary Ingress"
assert_contains "templates/ingress.yaml" "nginx.ingress.kubernetes.io/proxy-read-timeout:" "NGINX >=3600s proxy-read-timeout"
assert_contains "templates/ingress.yaml" "nginx.ingress.kubernetes.io/proxy-send-timeout:" "NGINX >=3600s proxy-send-timeout"
assert_contains "templates/ingress.yaml" 'nginx.ingress.kubernetes.io/proxy-buffering: "off"' "NGINX unbuffered SSE"
assert_contains "templates/ingress.yaml" 'nginx.ingress.kubernetes.io/proxy-request-buffering: "off"' "NGINX unbuffered streaming uploads"
assert_contains "templates/ingress.yaml" 'nginx.ingress.kubernetes.io/proxy-body-size: "0"' "NGINX unlimited upload body size"
if awk '
  /nginx\.ingress\.kubernetes\.io\/configuration-snippet:/ {
    count++
    if (prev !~ /if \.Values\.ingress\.nginxEnableSnippets/) {
      printf("Ungated configuration-snippet on line %d (prev: %s)\n", NR, prev) > "/dev/stderr"
      bad = 1
    }
  }
  { prev = $0 }
  END {
    if (count == 0) {
      printf("Expected gated configuration-snippet blocks in templates/ingress.yaml\n") > "/dev/stderr"
      exit 1
    }
    exit(bad ? 1 : 0)
  }
' "$CHART_DIR/templates/ingress.yaml"; then
  pass "every NGINX configuration-snippet in templates/ingress.yaml is gated by ingress.nginxEnableSnippets"
else
  fail "found ungated NGINX configuration-snippet in templates/ingress.yaml"
fi
assert_contains "templates/ingress.yaml" "idle_timeout.timeout_seconds=" "AWS ALB >=3600s idle timeout"
assert_contains "values.yaml" "streamTimeoutSeconds: 3600" "Ingress 3600s streaming timeout default"
assert_contains "templates/ingress.yaml" "/events" "SSE /events route"
assert_contains "templates/ingress.yaml" "/api/v1/runner-nodes/connect" "runner-nodes WebSocket route"
assert_contains "templates/ingress.yaml" "/api/v1/desktops/" "desktop stream WebSocket route"
assert_contains "templates/ingress.yaml" "/api/v1/runner-nodes/blobs" "runner-nodes blobs upload route"
assert_contains "templates/ingress.yaml" "/api/v1/instance/import" "instance import upload route"
assert_contains "values.yaml" 'ingressClassName: "tailscale"' "Tailscale Operator ingressClassName"
assert_contains "templates/ingress.yaml" "-tailscale" "Tailscale Ingress resource"

if command -v helm >/dev/null 2>&1; then
  printf '==> Running helm lint & helm template checks\n'
  if helm lint "$CHART_DIR" \
    --set database.existingSecret=vesper-db \
    --set auth.existingSecret=vesper-auth >/dev/null; then
    pass "helm lint succeeded"
  else
    fail "helm lint failed"
  fi

  if helm template vesper "$CHART_DIR" \
    --set database.existingSecret=vesper-db \
    --set auth.existingSecret=vesper-auth \
    --set ingress.enabled=true \
    --set gateway.enabled=true \
    --set gateway.gkeBackendPolicy.enabled=true \
    --set tailscale.enabled=true >/dev/null; then
    pass "helm template rendered full topology"
  else
    fail "helm template failed on valid configuration"
  fi

  EXT_RENDER=$(helm template vesper "$CHART_DIR" \
    --set database.existingSecret=vesper-db \
    --set auth.existingSecret=vesper-auth \
    --set ingress.enabled=true)
  if printf '%s\n' "$EXT_RENDER" | grep -Fq '"helm.sh/hook": pre-install,pre-upgrade' && \
     ! printf '%s\n' "$EXT_RENDER" | grep -Fq 'initContainers:'; then
    pass "helm template (migrations.mode=auto, external DB) renders pre-install hook Job without initContainers"
  else
    fail "helm template (migrations.mode=auto, external DB) did not select hook Job mode"
  fi

  if ! printf '%s\n' "$EXT_RENDER" | grep -Eq '^[[:space:]]*nginx\.ingress\.kubernetes\.io/configuration-snippet:' && \
     ! printf '%s\n' "$EXT_RENDER" | grep -Eq '^[[:space:]]*nginx\.ingress\.kubernetes\.io/proxy-set-headers:' && \
     printf '%s\n' "$EXT_RENDER" | grep -Fq 'nginx.ingress.kubernetes.io/proxy-read-timeout: "3600"' && \
     printf '%s\n' "$EXT_RENDER" | grep -Fq 'nginx.ingress.kubernetes.io/proxy-send-timeout: "3600"' && \
     printf '%s\n' "$EXT_RENDER" | grep -Fq 'nginx.ingress.kubernetes.io/proxy-buffering: "off"' && \
     printf '%s\n' "$EXT_RENDER" | grep -Fq 'nginx.ingress.kubernetes.io/proxy-request-buffering: "off"' && \
     printf '%s\n' "$EXT_RENDER" | grep -Fq 'nginx.ingress.kubernetes.io/proxy-body-size: "0"'; then
    pass "helm template default NGINX Ingress omits snippets/proxy-set-headers and includes all standard streaming/upload annotations"
  else
    fail "helm template default NGINX Ingress annotations check failed"
  fi

  SNIPPET_RENDER=$(helm template vesper "$CHART_DIR" \
    --set database.existingSecret=vesper-db \
    --set auth.existingSecret=vesper-auth \
    --set ingress.enabled=true \
    --set ingress.nginxEnableSnippets=true)
  if printf '%s\n' "$SNIPPET_RENDER" | grep -Fq 'nginx.ingress.kubernetes.io/configuration-snippet:'; then
    pass "helm template emits NGINX configuration-snippet when ingress.nginxEnableSnippets=true"
  else
    fail "helm template missing NGINX configuration-snippet when ingress.nginxEnableSnippets=true"
  fi

  BUNDLED_RENDER=$(helm template vesper "$CHART_DIR" \
    --set postgresql.enabled=true \
    --set auth.existingSecret=vesper-auth)
  if ! printf '%s\n' "$BUNDLED_RENDER" | grep -Fq '"helm.sh/hook": pre-install,pre-upgrade' && \
     printf '%s\n' "$BUNDLED_RENDER" | grep -Fq 'name: wait-for-postgresql' && \
     printf '%s\n' "$BUNDLED_RENDER" | grep -Fq 'name: migrate'; then
    pass "helm template (migrations.mode=auto, postgresql.enabled=true) auto-switches to wait-for-postgresql + migrate initContainers"
  else
    fail "helm template (migrations.mode=auto, postgresql.enabled=true) failed to switch from hook Job to initContainers"
  fi

  if helm template vesper "$CHART_DIR" \
    --set postgresql.enabled=true \
    --set migrations.mode=hook \
    --set auth.existingSecret=vesper-auth >/dev/null 2>&1; then
    fail "helm template unexpectedly allowed postgresql.enabled=true with migrations.mode=hook"
  else
    pass "helm template rejected postgresql.enabled=true with explicit migrations.mode=hook"
  fi

  if helm template vesper "$CHART_DIR" \
    --set database.existingSecret=vesper-db \
    --set auth.existingSecret=vesper-auth \
    --set dev.noSignin=true >/dev/null 2>&1; then
    fail "helm template unexpectedly allowed dev.noSignin=true on non-loopback publicUrl"
  else
    pass "helm template rejected dev.noSignin=true without loopback publicUrl"
  fi
else
  printf '  [INFO] helm binary not installed in this environment; offline static & contract checks completed.\n'
fi

printf '\nSummary: %d passed, %d failed\n' "$PASS_COUNT" "$FAIL_COUNT"
if [ "$FAIL_COUNT" -ne 0 ]; then
  exit 1
fi
exit 0
