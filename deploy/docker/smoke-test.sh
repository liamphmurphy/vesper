#!/usr/bin/env bash
# Live read-only smoke test for Vesper control-plane and execution-plane OCI images.
# Shared by .github/workflows/ci.yml (PR checks) and .github/workflows/release.yml (tags).
set -euo pipefail

vesper_image="${1:-vesper:smoke}"
runner_image="${2:-vesper-runner:smoke}"

net_name="vesper-smoke-net"
pg_name="vesper-smoke-pg"
api_name="vesper-smoke-api"
blob_dir="$(mktemp -d)"
chmod 0777 "${blob_dir}"

cleanup() {
  docker logs "${api_name}" 2>&1 | tail -n 50 || true
  docker rm -f "${api_name}" "${pg_name}" >/dev/null 2>&1 || true
  docker network rm "${net_name}" >/dev/null 2>&1 || true
  rm -rf "${blob_dir}" || true
}
trap cleanup EXIT

# 1. Verify non-root UID/GID 65532:65532 and VMM runtime linking on both images
test "$(docker run --rm --entrypoint id "${vesper_image}" -u)" = "65532"
test "$(docker run --rm --entrypoint id "${vesper_image}" -g)" = "65532"
test "$(docker run --rm --entrypoint id "${runner_image}" -u)" = "65532"
test "$(docker run --rm --entrypoint id "${runner_image}" -g)" = "65532"
docker run --rm --entrypoint /usr/libexec/virtiofsd "${runner_image}" --version
docker run --rm --entrypoint /usr/local/bin/cloud-hypervisor "${runner_image}" --version
docker run --rm --entrypoint /usr/local/bin/firecracker "${runner_image}" --version
docker run --rm --entrypoint bwrap "${runner_image}" --version
# The harness CLIs come from agent-base and start for the runner's user.
for cli in claude codex agy; do
  docker run --rm --entrypoint sh -e HOME=/tmp "${runner_image}" -c "${cli} --version"
done

# 2. Verify Zero-DB / Zero-Secret enforcement inside vesper-runner image
if docker run --rm --read-only --tmpfs /tmp -e SECRETS_KEY=leaked "${runner_image}" >/dev/null 2>&1; then
  echo "ERROR: vesper-runner unexpectedly accepted SECRETS_KEY" >&2
  exit 1
fi
if docker run --rm --read-only --tmpfs /tmp -e DATABASE_URL=postgres://vesper:vesper@localhost:5432/vesper "${runner_image}" >/dev/null 2>&1; then
  echo "ERROR: vesper-runner unexpectedly accepted DATABASE_URL" >&2
  exit 1
fi

# 3. Boot Postgres 17 + run `vesper migrate` + boot read-only `vesper serve`
docker network create "${net_name}"
docker run -d \
  --name "${pg_name}" \
  --network "${net_name}" \
  -e POSTGRES_USER=vesper \
  -e POSTGRES_PASSWORD=vesper \
  -e POSTGRES_DB=vesper \
  postgres:17-alpine

# Probe over TCP: the image's entrypoint first runs a temporary
# socket-only server for initdb, then restarts. A socket probe can
# catch that server just before it stops.
for _ in $(seq 1 30); do
  if docker exec "${pg_name}" pg_isready -h 127.0.0.1 -U vesper -d vesper >/dev/null 2>&1; then
    break
  fi
  sleep 1
done
docker exec "${pg_name}" pg_isready -h 127.0.0.1 -U vesper -d vesper

db_url="postgres://vesper:vesper@${pg_name}:5432/vesper?sslmode=disable"

docker run --rm \
  --network "${net_name}" \
  --read-only \
  --tmpfs /tmp \
  --cap-drop ALL \
  --security-opt no-new-privileges:true \
  -e DATABASE_URL="${db_url}" \
  "${vesper_image}" migrate

docker run -d \
  --name "${api_name}" \
  --network "${net_name}" \
  --read-only \
  --tmpfs /tmp \
  --cap-drop ALL \
  --security-opt no-new-privileges:true \
  -v "${blob_dir}:/var/lib/vesper/blobs" \
  -p 127.0.0.1:18000:8000 \
  -e DATABASE_URL="${db_url}" \
  -e PUBLIC_URL="https://vesper.smoke.example" \
  "${vesper_image}"

healthy=0
for _ in $(seq 1 40); do
  if curl -fsS http://127.0.0.1:18000/api/v1/health >/dev/null 2>&1; then
    healthy=1
    break
  fi
  sleep 1
done
if [[ "${healthy}" -ne 1 ]]; then
  echo "ERROR: vesper control-plane failed GET /api/v1/health check" >&2
  exit 1
fi

test "$(docker exec "${api_name}" id -u)" = "65532"
docker exec "${api_name}" /usr/local/bin/vesper healthcheck
curl -fsS http://127.0.0.1:18000/api/v1/health
