# Deploying Vesper on Kubernetes

Vesper ships OCI container images and signed OCI Helm charts for separated **Two-Plane** (and hybrid **Three-Plane**) deployments across Amazon EKS, Google Kubernetes Engine (GKE), Azure Kubernetes Service (AKS), and bare-metal / homelab Kubernetes (`k3s`, Talos Linux, NixOS, kubeadm).

---

## 1. Architecture & Chart Topology

Vesper separates stateful control-plane authority from untrusted agent compute execution across three composable Helm charts under `deploy/charts/` (published to `oci://ghcr.io/liamphmurphy/charts`):

| Chart | OCI Artifact | Role & Scaling Model |
| --- | --- | --- |
| `vesper-control-plane` | `oci://ghcr.io/liamphmurphy/charts/vesper-control-plane` | **Plane 1 (`vesper serve`)**: REST API, MCP endpoint (`/mcp`), SSE stream (`/events`), runner WebSocket hub (`/api/v1/runner-nodes/ws`), background workers, and `BLOB_DIR` PVC. **Strictly single-writer (`replicaCount: 1`, `Recreate` rollout)** backed by PostgreSQL 17 and a `ReadWriteOnce` volume. |
| `vesper-runner` | `oci://ghcr.io/liamphmurphy/charts/vesper-runner` | **Plane 2 (`vesper runner`)**: **Zero-DB, Zero-Secret** compute runner pool. Connects outbound over HTTPS/WSS to Plane 1 using a revocable `vrn_…` credential redeemed from a one-time `vre_…` enrollment code. Scales horizontally (`1..N` replicas across multiple node pools). Never receives `DATABASE_URL`, `BLOB_DIR`, or `SECRETS_KEY`. |
| `vesper` (Umbrella) | `oci://ghcr.io/liamphmurphy/charts/vesper` | Composes `vesper-control-plane` (`controlPlane:`) and `vesper-runner` (`runner:`) into a single Helm release while allowing either plane to be toggled independently for multi-cluster topologies. |

### Provider Overlays (`deploy/charts/overlays/`)

Pre-built production overlays configure cloud Workload Identity, RWO storage classes, `>= 3600s` SSE/WebSocket ingress/gateway timeouts, and KVM runner scheduling:

- `deploy/charts/overlays/values-eks.yaml` — Amazon EKS (RDS PostgreSQL 17, IRSA, AWS Load Balancer Controller ALB, `gp3`, Karpenter bare-metal KVM + Spot `bwrap`)
- `deploy/charts/overlays/values-gke.yaml` — Google Cloud GKE (Cloud SQL / AlloyDB, GKE Workload Identity, Gateway API `HTTPRoute` + `GCPBackendPolicy`, `premium-rwo`, GKE Standard nested-virt KVM / Autopilot `bwrap`)
- `deploy/charts/overlays/values-aks.yaml` — Microsoft Azure AKS (Azure Database for PostgreSQL Flexible Server, Entra Workload ID, NGINX / Application Gateway for Containers, `managed-csi-premium`, Dv5/Ev5 nested-virt KVM)
- `deploy/charts/overlays/values-generic.yaml` — Bare-metal / homelab / `k3s` / Talos / NixOS (CloudNativePG or bundled PostgreSQL 17, Tailscale Kubernetes Operator + NGINX option, `local-path` / Ceph RBD, host `/dev/kvm`)

All overlays target the umbrella structure (`controlPlane:` + `runner:`). For **split-plane or multi-cluster installs**, extract either subtree with `yq`:

```bash
yq '.controlPlane' deploy/charts/overlays/values-eks.yaml | \
  helm upgrade --install vesper-cp oci://ghcr.io/liamphmurphy/charts/vesper-control-plane -n vesper -f -

yq '.runner' deploy/charts/overlays/values-eks.yaml | \
  helm upgrade --install vesper-runner oci://ghcr.io/liamphmurphy/charts/vesper-runner -n vesper-runners -f -
```

### Verifying Signed OCI Releases with Cosign

Container manifests and OCI Helm charts pushed on `v*` tags are signed keyless with Sigstore Cosign OIDC:

```bash
cosign verify ghcr.io/liamphmurphy/vesper:v0.7.4 \
  --certificate-oidc-issuer https://token.actions.githubusercontent.com \
  --certificate-identity-regexp "https://github.com/liamphmurphy/vesper/.github/workflows/release-containers.yml@refs/tags/v.*"
```

---

## 2. Prerequisites: `SECRETS_KEY` & External PostgreSQL Secrets

Vesper charts **reject inline plaintext secrets** (`auth.secretsKey`, `database.url`, and `postgresql.auth.password` fail template rendering if set). Always provision Kubernetes `Secret` objects out-of-band (via External Secrets Operator, CSI Secret Store, SealedSecrets, or `kubectl create secret`).

### 2.1 Create the Master Encryption Key (`SECRETS_KEY`)

`vesper-control-plane` encrypts workspace credentials (LLM API keys, GitHub tokens, SSH keys) at rest in PostgreSQL using a 32-byte base64 `SECRETS_KEY`. Back up this value securely before first boot:

```bash
kubectl create namespace vesper

kubectl -n vesper create secret generic vesper-control-plane-auth \
  --from-literal=SECRETS_KEY="$(openssl rand -base64 32)"
```

### 2.2 Create the External PostgreSQL 17 Secret (`DATABASE_URL`)

Point `database.existingSecret` at a Kubernetes `Secret` containing a TLS-enforced PostgreSQL 17 URI:

```bash
# Example: Amazon RDS / Cloud SQL / Azure Database for PostgreSQL Flexible Server
kubectl -n vesper create secret generic vesper-rds-postgresql \
  --from-literal=DATABASE_URL='postgres://vesper:<STRONG_PASSWORD>@vesper-db.example.internal:5432/vesper?sslmode=require'
```

> **Schema Migrations (`migrations.mode: "auto"`):** When `postgresql.enabled: false` (external managed Postgres or CloudNativePG), `vesper-control-plane` runs `vesper migrate` as a `pre-install,pre-upgrade` Helm hook `Job` before rolling the `Recreate` Deployment. When `postgresql.enabled: true` (self-contained homelab / `kind`), the chart automatically switches to `wait-for-postgresql` + `migrate` `initContainers` on the Deployment.

### 2.3 Minting a Runner Enrollment Secret (`vre_…`)

Once `vesper-control-plane` is healthy, mint a single-use `vre_…` enrollment code (valid for 15 minutes) from **Settings → Compute Runners → Generate `vre_` Code** in the Vesper app or via the REST API:

```bash
ENROLL_TOKEN="$(curl -fsS -X POST https://vesper.example.com/api/v1/runner-nodes/enrollment-tokens \
  -H 'Cookie: vesper_session=<SESSION_COOKIE>' \
  -H 'Content-Type: application/json' \
  -d '{"label":"k8s-kvm-pool"}' | jq -r '.token // .enrollment_token')"

kubectl -n vesper create secret generic vesper-runner-enrollment \
  --from-literal=enroll-token="${ENROLL_TOKEN}"
```

On first boot, `vesper-runner-entrypoint.sh` reads `RUNNER_ENROLL_TOKEN_FILE` (or `RUNNER_ENROLL_TOKEN` via environment variable, never CLI `argv`), persists the long-lived `vrn_…` bearer key to `${RUNNER_DATA_DIR}/node.key` (`0600`), scrubs `RUNNER_ENROLL_TOKEN` from memory, and starts `vesper runner`.

---

## 3. Cloud & Bare-Metal Provider Installs

### 3.1 Amazon EKS (`values-eks.yaml`)

- **Database & Storage:** Amazon RDS for PostgreSQL 17 (`vesper-rds-postgresql`) + EBS CSI `gp3` `ReadWriteOnce` PVCs (`helm.sh/resource-policy: keep` on control-plane blobs).
- **Workload Identity:** IRSA (`serviceAccount.workloadIdentity.eksRoleArn` -> `eks.amazonaws.com/role-arn`).
- **Networking:** AWS Load Balancer Controller (`provider: "alb"`) terminating TLS with ACM (`alb.ingress.kubernetes.io/certificate-arn`), injecting `X-Forwarded-Proto: https` (required so `vesper_session` sets `; Secure`), and setting `idle_timeout.timeout_seconds=3600` for `/events` SSE and `/api/v1/runner-nodes/*` WebSockets.
- **Compute Runners:** Karpenter bare-metal `NodePool` provisioning `c7g.metal` (arm64) or `m7i.metal` (amd64) instances labeled `vesper.dev/kvm=true` and tainted `vesper.dev/runner-kvm=true:NoSchedule`. For burst workloads that do not require microVM isolation, deploy a secondary `vesper-runner` release with `RUNNER_BACKEND=bwrap` on standard `c7g.2xlarge` / `m7i.2xlarge` EC2 Spot nodes.

```bash
helm upgrade --install vesper oci://ghcr.io/liamphmurphy/charts/vesper \
  --namespace vesper \
  -f deploy/charts/overlays/values-eks.yaml \
  --set controlPlane.publicUrl=https://vesper.eks.yourdomain.com \
  --set controlPlane.ingress.host=vesper.eks.yourdomain.com \
  --set runner.controlPlane.serverUrl=https://vesper.eks.yourdomain.com
```

### 3.2 Google Cloud GKE (`values-gke.yaml`)

- **Database & Storage:** Cloud SQL for PostgreSQL 17 or AlloyDB (`vesper-cloudsql-postgresql`) + `premium-rwo` PD-SSD PVCs.
- **Workload Identity:** GKE Workload Identity Federation (`serviceAccount.workloadIdentity.gkeServiceAccount` -> `iam.gke.io/gcp-service-account`).
- **Networking:** Kubernetes Gateway API `HTTPRoute` + GKE `GCPBackendPolicy` (`timeoutSec: 3600`). Google Cloud Load Balancers default to a 30-second backend timeout; `GCPBackendPolicy` raises it to `3600s` so SSE and runner WebSockets are not reset every 30 seconds.
- **GKE Autopilot vs. GKE Standard:**
  - **GKE Autopilot** runs `vesper-control-plane` and rootless `RUNNER_BACKEND=bwrap` runner pools out of the box (no host device plugins required).
  - **KVM microVMs (`RUNNER_BACKEND=microvm`)** require `/dev/kvm`; create a **GKE Standard** node pool on N2 or C3 machines with `--enable-nested-virtualization` (labeled `vesper.dev/enableNestedVirtualization=true`) or attach external bare-metal/macOS runners over Tailscale/HTTPS.

```bash
helm upgrade --install vesper oci://ghcr.io/liamphmurphy/charts/vesper \
  --namespace vesper \
  -f deploy/charts/overlays/values-gke.yaml \
  --set controlPlane.publicUrl=https://vesper.gke.yourdomain.com \
  --set runner.controlPlane.serverUrl=https://vesper.gke.yourdomain.com
```

### 3.3 Microsoft Azure AKS (`values-aks.yaml`)

- **Database & Storage:** Azure Database for PostgreSQL Flexible Server (`vesper-azure-postgresql`) + Azure Disk CSI `managed-csi-premium` PVCs.
- **Workload Identity:** Microsoft Entra Workload ID (`serviceAccount.workloadIdentity.aksClientId` + pod label `azure.workload.identity/use: "true"`).
- **Networking:** AKS App Routing / `ingress-nginx` (`proxy-read-timeout: "3600"`, `proxy-send-timeout: "3600"`, `proxy-buffering: "off"`, `proxy-request-buffering: "off"`, `proxy-body-size: "0"`). Snippets stay disabled (`nginxEnableSnippets: false`) for enterprise `allow-snippet-annotations=false` compliance. To use **Azure Application Gateway for Containers** (`alb.networking.azure.io`) instead, set `ingress.enabled: false`, `gateway.enabled: true`, and `gateway.timeoutSeconds: 3600`.
- **Compute Runners:** AKS node pool using Intel/AMD **Dv5 or Ev5** VM sizes (`Standard_D8s_v5` / `Standard_E8s_v5`), which expose nested `/dev/kvm` virtualization to Linux nodes.

```bash
helm upgrade --install vesper oci://ghcr.io/liamphmurphy/charts/vesper \
  --namespace vesper \
  -f deploy/charts/overlays/values-aks.yaml \
  --set controlPlane.publicUrl=https://vesper.aks.yourdomain.com \
  --set controlPlane.ingress.host=vesper.aks.yourdomain.com \
  --set runner.controlPlane.serverUrl=https://vesper.aks.yourdomain.com
```

### 3.4 Generic / Bare-Metal / Homelab Kubernetes (`values-generic.yaml`)

- **Database:** Defaults to **CloudNativePG (CNPG)** (`database.existingSecret: "vesper-cnpg-app"`, `database.secretKey: "uri"`). For single-node `k3s` or Talos homelabs without CNPG, set `postgresql.enabled: true` and `database.existingSecret: ""` to use the bundled single-replica PostgreSQL 17 StatefulSet.
- **Storage:** `local-path` (k3s default) or Rook Ceph RBD (`ceph-rbd`) / Longhorn `ReadWriteOnce` PVCs.
- **Networking:** **Tailscale Kubernetes Operator** (`tailscale.enabled: true`, `ingressClassName: "tailscale"`) provides zero-config private MagicDNS HTTPS (`https://vesper.<tailnet>.ts.net`) with unbuffered SSE/WebSockets; an optional `ingress-nginx` block is pre-configured (`ingress.enabled: false`) if public HTTPS exposure is preferred.
- **Compute Runners:** Direct host `/dev/kvm` access on bare-metal Linux workers via the KVM device plugin (`devices.kubevirt.io/kvm: "1"`).

```bash
helm upgrade --install vesper oci://ghcr.io/liamphmurphy/charts/vesper \
  --namespace vesper \
  -f deploy/charts/overlays/values-generic.yaml \
  --set controlPlane.publicUrl=https://vesper.your-tailnet.ts.net \
  --set runner.controlPlane.serverUrl=https://vesper.your-tailnet.ts.net
```

---

## 4. Runner Sandboxing: KVM Device Plugin vs. Rootless `bwrap`

`vesper-runner` runs as non-root UID/GID `65532:65532`. **A standalone `vesper runner` cannot run microVMs yet**: it refuses to start with `RUNNER_BACKEND` unset or `microvm`, and the chart's `runner.profile` therefore defaults to `bwrap` (the image sets `RUNNER_BACKEND=auto`, which uses `bwrap`). `runner.profile=kvm` still renders the KVM device plugin request and `RUNNER_BACKEND=microvm` for a future microVM-capable runner, but the pod exits with an explanatory error today. MicroVM turns run through `vesper app`. The table compares the two designs:

| Capability | `RUNNER_BACKEND=microvm` (KVM Device Plugin) | `RUNNER_BACKEND=bwrap` (Rootless Bubblewrap) |
| --- | --- | --- |
| **Isolation boundary** | Hardware-virtualized Linux guest kernel per run/playground via Cloud Hypervisor / Firecracker + `virtiofsd` | Linux user, mount, PID, IPC, and network namespaces inside the runner container |
| **Host requirement** | `/dev/kvm` exposed via Kubernetes device plugin (`devices.kubevirt.io/kvm: "1"`, e.g. KubeVirt `kvm-device-plugin` or Smarter Device Manager) — **no `privileged: true` needed** | Standard virtualized Linux nodes (EC2 Spot, GKE Autopilot, AKS general pools) with unprivileged user namespaces enabled |
| **Playgrounds & Desktop VMs** | Full guest Docker daemon, desktop Wayland stream, and isolated egress proxy | Process-level CLI turns and build tasks without nested guest VMs |
| **Recommended use** | Primary multi-tenant / untrusted code execution, playgrounds, and desktop sessions | Cost-optimized Spot burst pools, GKE Autopilot, and CI/`kind` clusters |

> **Bootstrapping MicroVM Images:** Set `RUNNER_KERNEL_URL` + `RUNNER_KERNEL_SHA256` and `RUNNER_ROOTFS_URL` + `RUNNER_ROOTFS_SHA256` on `vesper-runner` so `vesper-runner-entrypoint.sh` downloads and verifies `vmlinux` and `agent-base.erofs` into `${RUNNER_DATA_DIR}/images/` before launching `vesper runner`.

---

## 5. Attaching External macOS (`vm:mac`) Build Nodes

Kubernetes clusters run Linux workers, while Apple Silicon Xcode, Swift, and iOS Simulator builds require macOS (`darwin/arm64`, capability `vm:mac`). Because Plane 2 runners initiate **outbound-only HTTPS + WebSocket (`WSS /api/v1/runner-nodes/ws`)** connections to `vesper-control-plane`, external Mac minis or Mac Studio hosts join the Kubernetes control plane with zero inbound firewall ports:

1. Ensure the Mac host can reach `PUBLIC_URL` (either over public HTTPS or privately via your Tailscale tailnet MagicDNS URL `https://vesper.<tailnet>.ts.net`).
2. Mint a single-use `vre_…` enrollment code in Vesper (**Settings → Compute Runners → Generate `vre_` Code**).
3. Enroll and run the macOS node as a launchd service or headless worker (passing the token via environment variable):

```bash
export RUNNER_SERVER_URL="https://vesper.your-tailnet.ts.net"
export RUNNER_ENROLL_TOKEN="vre_..."
export RUNNER_MACOS_MODE="sandbox"

vesper runner enroll \
  --server-url "${RUNNER_SERVER_URL}" \
  --data-dir "${HOME}/Library/Application Support/VesperRunner" \
  --name "mac-mini-m4-build-01" \
  --slots 2

unset RUNNER_ENROLL_TOKEN
vesper runner connect \
  --server-url "${RUNNER_SERVER_URL}" \
  --data-dir "${HOME}/Library/Application Support/VesperRunner"
```

Once connected, the Mac node advertises `os: "macos"`, `arch: "aarch64"`, and `vm:mac` capabilities in `NodeHello`, allowing runs and hybrid Linux-to-Mac builds to schedule onto it while streaming logs and artifacts back to the Kubernetes control plane's `/api/v1/runner-nodes/blobs/*` store.

---

## 6. Upgrading & Safely Draining Runner Pools

### Control-Plane Upgrades (`vesper-control-plane`)

- Because `vesper-control-plane` enforces `replicaCount: 1` and `strategy.type: Recreate`, `helm upgrade` first executes `vesper migrate` (`pre-upgrade` hook Job on external Postgres, or Deployment `initContainer` on bundled Postgres), drains active HTTP connections via `preStop` (`sleep 5`) within `terminationGracePeriodSeconds: 30`, and boots the new pod against the retained `BLOB_DIR` PVC (`helm.sh/resource-policy: keep`).
- Connected `vesper-runner` pods buffer turn events locally during the brief control-plane restart window and automatically reconnect their outbound WebSocket links.

### Cordoning & Draining `vesper-runner` Pools

Before scaling down, replacing a node pool, or rotating runner images, transition nodes through `cordoned` -> `draining` so active agent turns are never mid-turn killed:

1. **Cordon** the runner node (`state: "cordoned"`): stops new run placement while allowing warm chat turns already bound to the node's workspace disk to finish.
   ```bash
   curl -fsS -X PATCH "https://vesper.example.com/api/v1/runner-nodes/${NODE_ID}" \
     -H "Cookie: vesper_session=${SESSION_COOKIE}" \
     -H 'Content-Type: application/json' \
     -d '{"state":"cordoned"}'
   ```
2. **Drain** the runner node (`state: "draining"` or `vesper runner drain --server-url ... --timeout-secs 300`): evicts remaining leases once `active_slots == 0` and allows checkpointed workspaces to fail over cleanly to active peers.
3. Run `helm upgrade` on `vesper-runner` (or allow Kubernetes Pod lifecycle hooks + generous `terminationGracePeriodSeconds` to complete in-flight turns before `SIGTERM`).
4. To permanently decommission a compromised or retired node, **revoke** its `vrn_…` credential (`DELETE /api/v1/runner-nodes/${NODE_ID}`).

---

## 7. Local `kind` Testing & Offline Verification

### Offline Chart & Overlay Verification

Validate JSON Schemas, YAML syntax, Go-template block balance, single-writer invariants, `>= 3600s` streaming timeouts, and Zero-DB/Zero-Secret runner isolation offline:

```bash
sh deploy/charts/vesper-control-plane/tests/verify-chart.sh
sh deploy/charts/tests/verify-overlays.sh
```

### End-to-End Local Smoke Test on `kind`

```bash
# 1. Build local images and boot a kind cluster
docker build -f deploy/docker/vesper.Dockerfile -t vesper:kind .
docker build -f deploy/docker/vesper-runner.Dockerfile -t vesper-runner:kind .
kind create cluster --name vesper-local
kind load docker-image vesper:kind --name vesper-local
kind load docker-image vesper-runner:kind --name vesper-local

# 2. Create namespace and SECRETS_KEY Secret
kubectl create namespace vesper-local
kubectl -n vesper-local create secret generic vesper-auth \
  --from-literal=SECRETS_KEY="$(openssl rand -base64 32)"

# 3. Install vesper-control-plane with bundled PostgreSQL 17 and loopback no-signin
helm upgrade --install vesper-cp deploy/charts/vesper-control-plane \
  --namespace vesper-local \
  --set image.repository=vesper \
  --set image.tag=kind \
  --set image.pullPolicy=Never \
  --set auth.existingSecret=vesper-auth \
  --set postgresql.enabled=true \
  --set postgresql.persistence.size=1Gi \
  --set persistence.size=1Gi \
  --set publicUrl=http://localhost:8000 \
  --set dev.noSignin=true \
  --set dev.allowLoopbackNoSignin=true \
  --set config.seed=true \
  --wait --timeout 180s

# 4. Port-forward and verify /api/v1/health
kubectl -n vesper-local port-forward svc/vesper-cp-vesper-control-plane 8000:8000 &
curl -fsS http://localhost:8000/api/v1/health

# 5. Mint a one-time vre_ enrollment code and deploy vesper-runner (RUNNER_BACKEND=fake or bwrap)
ENROLL_CODE="$(curl -fsS -X POST http://localhost:8000/api/v1/runner-nodes/enrollment-tokens \
  -H 'Content-Type: application/json' \
  -d '{"label":"kind-local"}' | jq -r '.token // .enrollment_token')"

kubectl -n vesper-local create secret generic vesper-runner-enroll \
  --from-literal=enroll-token="${ENROLL_CODE}"
```
