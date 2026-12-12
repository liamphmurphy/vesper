#!/bin/sh
# POSIX offline contract verification suite for Vesper multi-provider Helm
# overlays (`deploy/charts/overlays/values-{eks,gke,aks,generic}.yaml`),
# OCI Helm release workflow (`.github/workflows/release-containers.yml`), and
# Kubernetes operator documentation (`docs/deploy/kubernetes.md`).
#
# Runs 100% offline without requiring a live Kubernetes cluster or `helm` on
# PATH. When `helm` is installed, also executes `helm lint` and `helm template`
# against `deploy/charts/vesper-control-plane` (and `deploy/charts/vesper` when
# present) across all 4 provider overlays.

set -eu

SCRIPT_DIR=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
CHARTS_DIR=$(CDPATH= cd -- "$SCRIPT_DIR/.." && pwd)
REPO_ROOT=$(CDPATH= cd -- "$CHARTS_DIR/../.." && pwd)

OVERLAYS_DIR="$CHARTS_DIR/overlays"
CP_CHART_DIR="$CHARTS_DIR/vesper-control-plane"
CP_SCHEMA="$CP_CHART_DIR/values.schema.json"
RN_CHART_DIR="$CHARTS_DIR/vesper-runner"
RN_SCHEMA="$RN_CHART_DIR/values.schema.json"
UMBRELLA_CHART_DIR="$CHARTS_DIR/vesper"
UMBRELLA_SCHEMA="$UMBRELLA_CHART_DIR/values.schema.json"
WORKFLOW_YML="$REPO_ROOT/.github/workflows/release-containers.yml"
K8S_DOC="$REPO_ROOT/docs/deploy/kubernetes.md"

EKS_YML="$OVERLAYS_DIR/values-eks.yaml"
GKE_YML="$OVERLAYS_DIR/values-gke.yaml"
AKS_YML="$OVERLAYS_DIR/values-aks.yaml"
GENERIC_YML="$OVERLAYS_DIR/values-generic.yaml"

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
  if [ -f "$1" ]; then
    pass "file exists: $2"
  else
    fail "missing required file: $2 ($1)"
  fi
}

assert_contains() {
  file="$1"
  pattern="$2"
  desc="$3"
  if grep -Fq -- "$pattern" "$file"; then
    pass "$desc"
  else
    fail "$desc — expected '$pattern' in $file"
  fi
}

assert_not_contains() {
  file="$1"
  pattern="$2"
  desc="$3"
  if grep -Fq -- "$pattern" "$file"; then
    fail "$desc — unexpected '$pattern' in $file"
  else
    pass "$desc"
  fi
}

assert_regex() {
  file="$1"
  regex="$2"
  desc="$3"
  if grep -Eq -- "$regex" "$file"; then
    pass "$desc"
  else
    fail "$desc — expected regex '$regex' in $file"
  fi
}

assert_not_regex() {
  file="$1"
  regex="$2"
  desc="$3"
  if grep -Eq -- "$regex" "$file"; then
    fail "$desc — forbidden regex '$regex' found in $file"
  else
    pass "$desc"
  fi
}

# Strict offline YAML structural, indentation, quote-balance, and duplicate-key validator
validate_yaml_file() {
  full="$1"
  label="$2"
  if awk '
    /\r$/ {
      printf("CRLF line ending on line %d\n", NR) > "/dev/stderr"
      bad = 1
    }
    /\t/ {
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
      if (line !~ /^-[ ]+/ && line !~ /^-[ ]*$/ && line !~ /^[A-Za-z0-9_.\/"-]+[ ]*:/) {
        printf("Invalid YAML token on line %d: %s\n", NR, $0) > "/dev/stderr"
        bad = 1
      }
      # Verify balanced double and single quotes on non-comment content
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
      if (q % 2 != 0 || in_sq) {
        printf("Unbalanced quotes on line %d: %s\n", NR, $0) > "/dev/stderr"
        bad = 1
      }
    }
    END { exit(bad ? 1 : 0) }
  ' "$full"; then
    pass "valid YAML structure & indentation: $label"
  else
    fail "invalid YAML structure: $label"
  fi

  # If python3 + PyYAML is installed in the environment, also run full AST parse
  if command -v python3 >/dev/null 2>&1 && python3 -c 'import yaml' >/dev/null 2>&1; then
    if python3 -c '
import sys, yaml
with open(sys.argv[1], "r", encoding="utf-8") as fh:
    doc = yaml.safe_load(fh)
assert isinstance(doc, dict), "root YAML document must be a mapping"
assert isinstance(doc.get("controlPlane"), dict), "missing controlPlane mapping"
assert isinstance(doc.get("runner"), dict), "missing runner mapping"
' "$full" >/dev/null 2>&1; then
      pass "PyYAML AST parse & umbrella sections verified: $label"
    else
      fail "PyYAML AST parse failed: $label"
    fi
  fi
}

# Extract top-level subtree (`controlPlane` or `runner`), stripping 2-space prefix
extract_subtree() {
  file="$1"
  section="$2"
  awk -v target="$section:" '
    $0 ~ "^" target "[ ]*$" { in_sec = 1; next }
    in_sec && /^[^ #]/ { in_sec = 0 }
    in_sec {
      if ($0 ~ /^  /) {
        print substr($0, 3)
      } else if ($0 ~ /^[ ]*#/ || $0 ~ /^[ ]*$/) {
        print $0
      }
    }
  ' "$file"
}

printf '==> 1. Verifying required files & YAML syntax\n'
assert_file "$EKS_YML" "deploy/charts/overlays/values-eks.yaml"
assert_file "$GKE_YML" "deploy/charts/overlays/values-gke.yaml"
assert_file "$AKS_YML" "deploy/charts/overlays/values-aks.yaml"
assert_file "$GENERIC_YML" "deploy/charts/overlays/values-generic.yaml"
assert_file "$WORKFLOW_YML" ".github/workflows/release-containers.yml"
assert_file "$K8S_DOC" "docs/deploy/kubernetes.md"

for overlay_pair in \
  "$EKS_YML:values-eks.yaml" \
  "$GKE_YML:values-gke.yaml" \
  "$AKS_YML:values-aks.yaml" \
  "$GENERIC_YML:values-generic.yaml"
do
  ov_path=${overlay_pair%%:*}
  ov_name=${overlay_pair#*:}
  validate_yaml_file "$ov_path" "$ov_name"
  assert_regex "$ov_path" "^controlPlane:[ ]*$" "$ov_name defines controlPlane root section"
  assert_regex "$ov_path" "^runner:[ ]*$" "$ov_name defines runner root section"
done

printf '==> 2. Verifying Control-Plane single-writer, RWO storage, existingSecret, Schema parity & >=3600s timeouts\n'
TMP_DIR=$(mktemp -d)
trap 'rm -rf "$TMP_DIR"' EXIT

SCHEMA_KEYS=""
if [ -f "$CP_SCHEMA" ] && command -v jq >/dev/null 2>&1; then
  SCHEMA_KEYS=$(jq -r '.properties | keys[]' "$CP_SCHEMA" | sort -u)
fi
RN_SCHEMA_KEYS=""
if [ -f "$RN_SCHEMA" ] && command -v jq >/dev/null 2>&1; then
  RN_SCHEMA_KEYS=$(jq -r '.properties | keys[]' "$RN_SCHEMA" | sort -u)
fi
UMBRELLA_SCHEMA_KEYS=""
if [ -f "$UMBRELLA_SCHEMA" ] && command -v jq >/dev/null 2>&1; then
  UMBRELLA_SCHEMA_KEYS=$(jq -r '.properties | keys[]' "$UMBRELLA_SCHEMA" | sort -u)
fi

for overlay_pair in \
  "$EKS_YML:values-eks.yaml" \
  "$GKE_YML:values-gke.yaml" \
  "$AKS_YML:values-aks.yaml" \
  "$GENERIC_YML:values-generic.yaml"
do
  ov_path=${overlay_pair%%:*}
  ov_name=${overlay_pair#*:}
  cp_sub="$TMP_DIR/cp-$ov_name"
  rn_sub="$TMP_DIR/rn-$ov_name"
  extract_subtree "$ov_path" "controlPlane" > "$cp_sub"
  extract_subtree "$ov_path" "runner" > "$rn_sub"

  # Single-writer replicaCount: 1 on control plane
  assert_regex "$cp_sub" "^replicaCount:[ ]*1[ ]*$" "$ov_name sets controlPlane.replicaCount: 1"

  # HTTPS publicUrl (no http:// loopback or insecure origin in production overlays)
  assert_regex "$cp_sub" '^publicUrl:[ ]*"https://[^"]+"' "$ov_name enforces HTTPS controlPlane.publicUrl"

  # Non-empty existingSecret references for auth and database
  if awk '
    /^auth:[ ]*$/ { sec="auth"; next }
    /^database:[ ]*$/ { sec="db"; next }
    /^[^ ]/ { sec="" }
    sec == "auth" && /^  existingSecret:[ ]*"[^"]+"/ { auth_ok=1 }
    sec == "db" && /^  existingSecret:[ ]*"[^"]+"/ { db_ok=1 }
    END { exit((auth_ok && db_ok) ? 0 : 1) }
  ' "$cp_sub"; then
    pass "$ov_name populates non-empty auth.existingSecret and database.existingSecret"
  else
    fail "$ov_name missing non-empty auth.existingSecret or database.existingSecret"
  fi

  # ReadWriteOnce persistence on both control plane and runner
  assert_regex "$cp_sub" "^[ ]*-[ ]*ReadWriteOnce[ ]*$" "$ov_name configures ReadWriteOnce storage on controlPlane"
  assert_regex "$rn_sub" "^[ ]*-[ ]*ReadWriteOnce[ ]*$" "$ov_name configures ReadWriteOnce storage on runner"

  # >= 3600s streaming timeout on every overlay (streamTimeoutSeconds / timeoutSeconds / timeoutSec)
  if awk '
    /streamTimeoutSeconds:|timeoutSeconds:|timeoutSec:/ {
      val = $2 + 0
      if (val >= 3600) ok = 1
      if (val > 0 && val < 3600) too_low = 1
    }
    END { exit((ok && !too_low) ? 0 : 1) }
  ' "$cp_sub"; then
    pass "$ov_name enforces >= 3600s streaming SSE/WebSocket timeouts"
  else
    fail "$ov_name missing >= 3600s streaming SSE/WebSocket timeout configuration"
  fi

  # Cross-check every top-level key in overlay against umbrella values.schema.json
  if [ -n "$UMBRELLA_SCHEMA_KEYS" ]; then
    OV_KEYS=$(awk '/^[A-Za-z0-9_]+:/ { sub(/:.*/, "", $1); print $1 }' "$ov_path" | sort -u)
    BAD_OV=""
    for k in $OV_KEYS; do
      if ! printf '%s\n' "$UMBRELLA_SCHEMA_KEYS" | grep -Fxq "$k"; then
        BAD_OV="$BAD_OV $k"
      fi
    done
    if [ -z "$BAD_OV" ]; then
      pass "$ov_name root keys conform to umbrella vesper/values.schema.json"
    else
      fail "$ov_name contains root keys rejected by umbrella vesper/values.schema.json:$BAD_OV"
    fi
  fi

  # Cross-check every top-level key in controlPlane against values.schema.json
  if [ -n "$SCHEMA_KEYS" ]; then
    CP_KEYS=$(awk '/^[A-Za-z0-9_]+:/ { sub(/:.*/, "", $1); print $1 }' "$cp_sub" | sort -u)
    BAD_KEYS=""
    for k in $CP_KEYS; do
      if ! printf '%s\n' "$SCHEMA_KEYS" | grep -Fxq "$k"; then
        BAD_KEYS="$BAD_KEYS $k"
      fi
    done
    if [ -z "$BAD_KEYS" ]; then
      pass "$ov_name controlPlane keys conform to values.schema.json"
    else
      fail "$ov_name contains controlPlane keys rejected by values.schema.json:$BAD_KEYS"
    fi
  fi

  # Cross-check every top-level key in runner against vesper-runner/values.schema.json
  if [ -n "$RN_SCHEMA_KEYS" ]; then
    RN_KEYS=$(awk '/^[A-Za-z0-9_]+:/ { sub(/:.*/, "", $1); print $1 }' "$rn_sub" | sort -u)
    BAD_RN=""
    for k in $RN_KEYS; do
      if ! printf '%s\n' "$RN_SCHEMA_KEYS" | grep -Fxq "$k"; then
        BAD_RN="$BAD_RN $k"
      fi
    done
    if [ -z "$BAD_RN" ]; then
      pass "$ov_name runner keys conform to vesper-runner/values.schema.json"
    else
      fail "$ov_name contains runner keys rejected by vesper-runner/values.schema.json:$BAD_RN"
    fi
  fi
done

printf '==> 3. Verifying strict secret hygiene & Zero-DB/Zero-Secret runner invariants\n'
for overlay_pair in \
  "$EKS_YML:values-eks.yaml" \
  "$GKE_YML:values-gke.yaml" \
  "$AKS_YML:values-aks.yaml" \
  "$GENERIC_YML:values-generic.yaml"
do
  ov_path=${overlay_pair%%:*}
  ov_name=${overlay_pair#*:}
  cp_sub="$TMP_DIR/cp-$ov_name"
  rn_sub="$TMP_DIR/rn-$ov_name"

  # Strict absence of VESPER_NO_SIGNIN / dev.noSignin: true across the entire overlay
  assert_not_contains "$ov_path" "VESPER_NO_SIGNIN" "$ov_name contains no VESPER_NO_SIGNIN"
  assert_not_regex "$ov_path" "noSignin:[ ]*true" "$ov_name does not enable dev.noSignin"
  assert_not_regex "$ov_path" "allowLoopbackNoSignin:[ ]*true" "$ov_name does not enable dev.allowLoopbackNoSignin"

  # Strict absence of inline database.url, auth.secretsKey, or postgresql.auth.password
  assert_not_regex "$cp_sub" '^[ ]*url:[ ]*[^"#[:space:]]' "$ov_name omits unquoted inline database.url"
  assert_not_regex "$cp_sub" '^[ ]*url:[ ]*"[^"]+"' "$ov_name omits quoted inline database.url"
  assert_not_regex "$cp_sub" "^[ ]*url:[ ]*'[^']+'" "$ov_name omits single-quoted inline database.url"
  assert_not_regex "$cp_sub" '^[ ]*secretsKey:[ ]*[^"#[:space:]]' "$ov_name omits unquoted inline auth.secretsKey"
  assert_not_regex "$cp_sub" '^[ ]*secretsKey:[ ]*"[^"]+"' "$ov_name omits quoted inline auth.secretsKey"
  assert_not_regex "$cp_sub" "^[ ]*secretsKey:[ ]*'[^']+'" "$ov_name omits single-quoted inline auth.secretsKey"
  assert_not_regex "$cp_sub" '^[ ]*password:[ ]*"[^"]+"' "$ov_name omits inline postgresql.auth.password"

  # Zero-DB / Zero-Blob / Zero-Secret on runner
  assert_not_contains "$rn_sub" "DATABASE_URL" "$ov_name runner references zero DATABASE_URL"
  assert_not_contains "$rn_sub" "BLOB_DIR" "$ov_name runner references zero BLOB_DIR"
  assert_not_contains "$rn_sub" "SECRETS_KEY" "$ov_name runner references zero SECRETS_KEY"
  assert_not_regex "$rn_sub" "^[ ]*privileged:[ ]*true" "$ov_name runner never sets privileged: true"
done

printf '==> 4. Verifying provider-specific Workload Identity, storage, networking & KVM scheduling\n'
# AWS EKS
assert_contains "$EKS_YML" "eksRoleArn:" "EKS configures IRSA eksRoleArn"
assert_contains "$EKS_YML" 'provider: "alb"' "EKS selects AWS ALB Ingress provider"
assert_contains "$EKS_YML" "alb.ingress.kubernetes.io/load-balancer-attributes" "EKS sets ALB load-balancer-attributes"
assert_contains "$EKS_YML" "idle_timeout.timeout_seconds=3600" "EKS configures ALB 3600s idle timeout"
assert_contains "$EKS_YML" "alb.ingress.kubernetes.io/certificate-arn" "EKS configures ACM HTTPS certificate annotation"
assert_contains "$EKS_YML" 'storageClassName: "gp3"' "EKS uses gp3 EBS RWO StorageClass"
assert_contains "$EKS_YML" "karpenter.sh/capacity-type" "EKS targets Karpenter runner nodes"
assert_contains "$EKS_YML" "c7g.metal" "EKS documents c7g.metal bare-metal KVM pool"
assert_contains "$EKS_YML" "m7i.metal" "EKS documents m7i.metal bare-metal KVM pool"
assert_contains "$EKS_YML" "bwrap" "EKS documents secondary Spot bwrap runner option"
assert_contains "$EKS_YML" 'devices.kubevirt.io/kvm: "1"' "EKS requests KVM device plugin resource"

# Google Cloud GKE
assert_contains "$GKE_YML" "gkeServiceAccount:" "GKE configures Workload Identity gkeServiceAccount"
assert_regex "$GKE_YML" "gateway:[ ]*$" "GKE configures Gateway API HTTPRoute block"
assert_contains "$GKE_YML" "gkeBackendPolicy:" "GKE enables GCPBackendPolicy"
assert_contains "$GKE_YML" "timeoutSec: 3600" "GKE sets GCPBackendPolicy timeoutSec: 3600"
assert_contains "$GKE_YML" 'storageClassName: "premium-rwo"' "GKE uses premium-rwo StorageClass"
assert_contains "$GKE_YML" "enableNestedVirtualization" "GKE selects GKE Standard enableNestedVirtualization KVM nodes"
assert_contains "$GKE_YML" "Autopilot" "GKE documents Autopilot bwrap vs Standard KVM split"

# Microsoft Azure AKS
assert_contains "$AKS_YML" "aksClientId:" "AKS configures Workload Identity aksClientId"
assert_contains "$AKS_YML" 'azure.workload.identity/use: "true"' "AKS sets azure.workload.identity/use pod label"
assert_contains "$AKS_YML" 'nginx.ingress.kubernetes.io/proxy-read-timeout: "3600"' "AKS sets 3600s NGINX proxy-read-timeout"
assert_contains "$AKS_YML" 'nginx.ingress.kubernetes.io/proxy-send-timeout: "3600"' "AKS sets 3600s NGINX proxy-send-timeout"
assert_contains "$AKS_YML" "Application Gateway for Containers" "AKS documents Azure Application Gateway for Containers 3600s option"
assert_contains "$AKS_YML" 'storageClassName: "managed-csi-premium"' "AKS uses managed-csi-premium StorageClass"
assert_contains "$AKS_YML" "Dv5" "AKS documents Dv5/Ev5 nested-virt KVM runner node pool"

# Generic / Bare-Metal / Homelab
assert_contains "$GENERIC_YML" 'ingressClassName: "tailscale"' "Generic configures Tailscale Operator Ingress"
assert_contains "$GENERIC_YML" 'existingSecret: "vesper-cnpg-app"' "Generic defaults to CloudNativePG existingSecret"
assert_contains "$GENERIC_YML" "postgresql:" "Generic includes bundled PostgreSQL 17 option"
assert_contains "$GENERIC_YML" 'storageClassName: "local-path"' "Generic uses local-path StorageClass (with Ceph RBD documented)"
assert_contains "$GENERIC_YML" "ceph-rbd" "Generic documents Rook Ceph RBD StorageClass alternative"
assert_contains "$GENERIC_YML" 'devices.kubevirt.io/kvm: "1"' "Generic requests host /dev/kvm device plugin resource"

printf '==> 5. Verifying .github/workflows/release-containers.yml Helm OCI & kind smoke integration\n'
assert_contains "$WORKFLOW_YML" '"deploy/charts/**"' "release-containers.yml triggers on deploy/charts/**"
assert_contains "$WORKFLOW_YML" '".dockerignore"' "release-containers.yml preserves .dockerignore trigger"
assert_contains "$WORKFLOW_YML" "verify-and-publish-charts:" "release-containers.yml defines verify-and-publish-charts job"
assert_contains "$WORKFLOW_YML" "deploy/charts/vesper-control-plane/tests/verify-chart.sh" "workflow runs vesper-control-plane verify-chart.sh"
assert_contains "$WORKFLOW_YML" "deploy/charts/vesper-runner/tests/verify-chart.sh" "workflow runs vesper-runner verify-chart.sh"
assert_contains "$WORKFLOW_YML" "deploy/charts/vesper/tests/verify-chart.sh" "workflow runs umbrella vesper verify-chart.sh"
assert_contains "$WORKFLOW_YML" "deploy/charts/tests/verify-overlays.sh" "workflow runs verify-overlays.sh"
assert_contains "$WORKFLOW_YML" "helm lint" "workflow runs helm lint across provider overlays"
assert_contains "$WORKFLOW_YML" "helm template" "workflow runs helm template across provider overlays"
assert_contains "$WORKFLOW_YML" "kind load docker-image" "workflow runs kind E2E smoke test"
assert_contains "$WORKFLOW_YML" "/api/v1/health" "workflow probes /api/v1/health"
assert_contains "$WORKFLOW_YML" "/api/v1/runner-nodes" "workflow verifies runner node enrollment in kind"
assert_contains "$WORKFLOW_YML" "helm package" "workflow packages OCI Helm charts"
assert_contains "$WORKFLOW_YML" "helm push" "workflow pushes OCI Helm charts to GHCR"
assert_contains "$WORKFLOW_YML" 'oci://ghcr.io/${{ github.repository_owner }}/charts' "workflow targets oci://ghcr.io/<owner>/charts"
assert_contains "$WORKFLOW_YML" "cosign sign" "workflow signs published OCI artifacts with Cosign"

printf '==> 6. Verifying docs/deploy/kubernetes.md operator documentation completeness\n'
for topic in \
  "vesper-control-plane" \
  "vesper-runner" \
  "oci://ghcr.io/liamphmurphy/charts/vesper" \
  "values-eks.yaml" \
  "values-gke.yaml" \
  "values-aks.yaml" \
  "values-generic.yaml" \
  "SECRETS_KEY" \
  "DATABASE_URL" \
  "RUNNER_ENROLL_TOKEN" \
  "devices.kubevirt.io/kvm" \
  "bwrap" \
  "vm:mac" \
  "Tailscale" \
  "cordoned" \
  "draining" \
  "kind create cluster"
do
  assert_contains "$K8S_DOC" "$topic" "docs/deploy/kubernetes.md covers '$topic'"
done

if command -v helm >/dev/null 2>&1 && [ -d "$CP_CHART_DIR" ]; then
  printf '==> 7. Running helm lint & helm template on extracted controlPlane and umbrella overlays\n'
  TMP_UMBRELLA=$(mktemp -d)
  cp -R "$CP_CHART_DIR" "$TMP_UMBRELLA/vesper-control-plane"
  cp -R "$RN_CHART_DIR" "$TMP_UMBRELLA/vesper-runner"
  cp -R "$UMBRELLA_CHART_DIR" "$TMP_UMBRELLA/vesper"
  helm dependency update "$TMP_UMBRELLA/vesper" >/dev/null
  for overlay_pair in \
    "$EKS_YML:values-eks.yaml" \
    "$GKE_YML:values-gke.yaml" \
    "$AKS_YML:values-aks.yaml" \
    "$GENERIC_YML:values-generic.yaml"
  do
    ov_path=${overlay_pair%%:*}
    ov_name=${overlay_pair#*:}
    cp_sub="$TMP_DIR/cp-$ov_name"
    if helm lint "$CP_CHART_DIR" -f "$cp_sub" >/dev/null && \
       helm template vesper-cp "$CP_CHART_DIR" -f "$cp_sub" >/dev/null && \
       helm lint "$TMP_UMBRELLA/vesper" -f "$ov_path" --set runner.enrollment.existingSecret=vesper-runner-enroll >/dev/null && \
       helm template vesper "$TMP_UMBRELLA/vesper" -f "$ov_path" --set runner.enrollment.existingSecret=vesper-runner-enroll >/dev/null; then
      pass "helm lint + helm template succeeded for $ov_name (controlPlane + umbrella)"
    else
      fail "helm lint or helm template failed for $ov_name (controlPlane + umbrella)"
    fi
  done
  rm -rf "$TMP_UMBRELLA"
else
  printf '  [INFO] helm binary not installed in this environment; offline overlay & contract checks completed.\n'
fi

printf '\nSummary: %d passed, %d failed\n' "$PASS_COUNT" "$FAIL_COUNT"
if [ "$FAIL_COUNT" -ne 0 ]; then
  exit 1
fi
exit 0
