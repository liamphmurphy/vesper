#!/usr/bin/env bash
# End-to-end Helm smoke test in a kind Kubernetes cluster:
# installs vesper-control-plane, mints a single-use runner enrollment token,
# installs vesper-runner, and verifies live WebSocket enrollment.
# Shared by .github/workflows/ci.yml (PR checks) and .github/workflows/release.yml (tags).
set -euo pipefail

vesper_image="${1:-vesper:kind}"
runner_image="${2:-vesper-runner:kind}"
cluster_name="${3:-vesper-e2e}"

vesper_repo="${vesper_image%:*}"
vesper_tag="${vesper_image##*:}"
runner_repo="${runner_image%:*}"
runner_tag="${runner_image##*:}"

kind load docker-image "${vesper_image}" --name "${cluster_name}"
kind load docker-image "${runner_image}" --name "${cluster_name}"

ns="vesper-smoke"
kubectl create namespace "${ns}"

pf_pid=""
cleanup_kind_debug() {
  if [[ -n "${pf_pid}" ]]; then
    kill "${pf_pid}" >/dev/null 2>&1 || true
  fi
  kubectl -n "${ns}" get pods,svc,pvc -o wide || true
  if [[ -f /tmp/vesper-pf.log ]]; then
    echo "--- kubectl port-forward log ---"
    cat /tmp/vesper-pf.log || true
  fi
  kubectl -n "${ns}" logs -l app.kubernetes.io/name=vesper-control-plane --all-containers --tail=80 || true
  kubectl -n "${ns}" logs -l app.kubernetes.io/name=vesper-runner --all-containers --tail=80 || true
}
trap cleanup_kind_debug EXIT

kubectl -n "${ns}" create secret generic vesper-auth \
  --from-literal=SECRETS_KEY="$(openssl rand -base64 32)"

helm upgrade --install vesper-cp deploy/charts/vesper-control-plane \
  --namespace "${ns}" \
  --set "image.repository=${vesper_repo}" \
  --set "image.tag=${vesper_tag}" \
  --set image.pullPolicy=Never \
  --set auth.existingSecret=vesper-auth \
  --set postgresql.enabled=true \
  --set postgresql.persistence.size=1Gi \
  --set persistence.size=1Gi \
  --set publicUrl=http://localhost:8000 \
  --set dev.noSignin=true \
  --set dev.allowLoopbackNoSignin=true \
  --wait --timeout 180s

cp_svc="$(kubectl -n "${ns}" get svc -l app.kubernetes.io/name=vesper-control-plane,app.kubernetes.io/component=control-plane -o jsonpath='{.items[0].metadata.name}')"
kubectl -n "${ns}" port-forward "svc/${cp_svc}" 18080:8000 >/tmp/vesper-pf.log 2>&1 &
pf_pid="$!"

healthy=0
for _ in $(seq 1 30); do
  if curl -fsS http://127.0.0.1:18080/api/v1/health >/dev/null 2>&1; then
    healthy=1
    break
  fi
  sleep 1
done
if [[ "${healthy}" -ne 1 ]]; then
  echo "ERROR: kind vesper-control-plane failed /api/v1/health probe" >&2
  exit 1
fi

# Mint a single-use vre_ runner enrollment token via the live control-plane API.
mint_json="$(curl -fsS -X POST http://127.0.0.1:18080/api/v1/runner-nodes/enrollment-tokens \
  -H 'Content-Type: application/json' \
  -d '{"label":"kind-e2e"}')"
enroll_token="$(jq -r '.token // .enrollment_token // .plaintext_token // .code // empty' <<< "${mint_json}")"
if [[ ! "${enroll_token}" =~ ^vre_ ]]; then
  echo "ERROR: failed to mint vre_ enrollment token from control plane" >&2
  exit 1
fi

kubectl -n "${ns}" create secret generic vesper-runner-enroll \
  --from-literal=enroll-token="${enroll_token}" \
  --from-literal=RUNNER_ENROLL_TOKEN="${enroll_token}" \
  --from-literal=ENROLL_TOKEN="${enroll_token}" \
  --from-literal=token="${enroll_token}"

cp_cluster_url="http://${cp_svc}.${ns}.svc.cluster.local:8000"
runner_args=(
  --set "image.repository=${runner_repo}"
  --set "image.tag=${runner_tag}"
  --set image.pullPolicy=Never
  --set replicaCount=1
  --set runner.profile=bwrap
  --set "controlPlane.serverUrl=${cp_cluster_url}"
  --set enrollment.existingSecret=vesper-runner-enroll
  --set enrollment.secretKey=enroll-token
  --set persistence.size=1Gi
  --set 'runner.extraEnv[0].name=VESPER_ALLOW_INSECURE_ENROLL'
  --set-string 'runner.extraEnv[0].value=1'
)

helm upgrade --install vesper-runner deploy/charts/vesper-runner \
  --namespace "${ns}" \
  "${runner_args[@]}" \
  --wait --timeout 180s

enrolled=0
nodes_json='{}'
for _ in $(seq 1 45); do
  nodes_json="$(curl -fsS http://127.0.0.1:18080/api/v1/runner-nodes || echo '{}')"
  active_count="$(jq '[(.nodes // .runner_nodes // .)[]? | select(.state == "active" and .connected == true)] | length' <<< "${nodes_json}" 2>/dev/null || echo 0)"
  if [[ "${active_count}" -ge 1 ]]; then
    enrolled=1
    break
  fi
  sleep 2
done
if [[ "${enrolled}" -ne 1 ]]; then
  echo "ERROR: vesper-runner failed to enroll and connect (state=active, connected=true) in kind E2E" >&2
  echo "Last /api/v1/runner-nodes response: ${nodes_json}" >&2
  exit 1
fi
