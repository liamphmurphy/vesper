# Deploying Vesper on Kubernetes

Vesper ships OCI container images and signed, vendor-agnostic OCI Helm charts under `deploy/charts/` (published to `oci://ghcr.io/liamphmurphy/charts`). The charts stick to standard Kubernetes primitives so you can layer your own cluster- or cloud-specific networking, identity, and storage configuration on top via values files and `extraObjects`.

---

## 1. Chart Topology

| Chart | OCI Artifact | Role & Scaling Model |
| --- | --- | --- |
| `vesper-control-plane` | `oci://ghcr.io/liamphmurphy/charts/vesper-control-plane` | **Plane 1 (`vesper serve`)**: REST API, MCP (`/mcp`), SSE (`/events`), runner WebSocket hub (`/api/v1/runner-nodes/ws`), background workers, `BLOB_DIR`, and `SEARCH_INDEX_DIR`. **Strictly single-writer (`replicaCount: 1`, `Recreate` rollout)** backed by PostgreSQL 17 and a `ReadWriteOnce` PVC. |
| `vesper-runner` | `oci://ghcr.io/liamphmurphy/charts/vesper-runner` | **Plane 2 (`vesper runner`)**: **Zero-DB, Zero-Secret** compute runner pool. Connects outbound over HTTPS/WSS to Plane 1 using a revocable `vrn_…` credential redeemed from a single-use `vre_…` enrollment code. Never receives `DATABASE_URL`, `BLOB_DIR`, or `SECRETS_KEY`. |
| `vesper` (Umbrella) | `oci://ghcr.io/liamphmurphy/charts/vesper` | Composes `vesper-control-plane` (`controlPlane:`) and `vesper-runner` (`runner:`) into a single Helm release with independent `enabled` toggles. |

### Preview a release in Clusters

Select a runner and kubeconfig context in **Clusters**, then open **Releases**. This reads the
`vesper` and `vesper-runner` Helm releases in the `vesper` namespace. The resource table’s
namespace filter has no effect here. Opening a resource table or Topology does not run Helm.

1. Make `kubectl` and `helm` available on the host or process runner’s PATH. Reconnect the
   runner to advertise `job:helm_review`. The selected context needs read access to Helm’s
   release storage, normally Kubernetes Secrets. That access is sensitive. Use a trusted
   runner and an appropriately scoped context.
2. To enable previews, set `RUNNER_VESPER_INFRA_DIR` in the runner environment to the absolute
   path of a trusted local `vesper-infra` checkout and restart the runner. Review uses the
   current files on disk, including uncommitted changes. It never checks out or fetches Git.
3. Enter a stable chart version such as `0.9.9` or leave the field blank for the latest stable
   chart on GHCR. Choose **Preview control plane** or **Preview runner**. The runner needs
   read access to the corresponding OCI chart.

The runner compares the installed revision’s stored manifest against a local `helm template`
render using `k8s/vesper/control-plane-values.yaml` or `k8s/vesper/runner-values.yaml`.
The runner preview also compares the separate `k8s/vesper/runner-networkpolicy.yaml` spec
with the live `vesper-runner-to-control-plane` NetworkPolicy. That requires permission to read
the policy. A first install shows additions. The API returns release metadata, chart archive
and values file SHA-256 digests, and the action, kind and name of each changed resource.
Raw values, manifests, Secret objects and command output stay on the runner.

This is a read-only comparison. It excludes Helm hooks, image tag overrides and live drift
in Helm-managed resources. Template lookups, admission and server defaults can change the
actual result. A digest identifies the reviewed bytes and does not verify publisher identity.
Before upgrading the single control plane, check backups, database migrations and the impact
of the Recreate rollout. A separate approval is required to upgrade the control plane.

### Check control-plane readiness

Select **Preview control plane** to review a proposed upgrade of release `vesper` in
namespace `vesper`. **Check again** repeats the review for that exact chart version.
**Back to releases** returns to the version field and preserves your edits. A check is
a point-in-time observation. Preview and recheck are read-only.

| Check | Evidence and limits |
| --- | --- |
| Rollout | Helm reports a deployed release. The live Deployment belongs to that release and has one updated, ready, available replica at the observed generation. The current and proposed deployments use one replica and `Recreate`. |
| Blob storage | The installed, live and proposed Deployment refer to the same blob PVC and the claim is bound. Check capacity and storage provider health separately. |
| Host access | The host asks `kubectl auth can-i` about patching Deployments and creating, getting, listing and updating Helm release Secrets. This samples upgrade permissions. Additional chart resources and admission policies may require more. Do not widen permissions to clear a warning. |
| Backup | A trusted operator has reported a successful test restore from a recent backup of this target. See the receipt format below. |
| Chart and image signatures | Install `crane` and `cosign` on the host PATH. The host resolves the official GHCR tags, verifies the pinned OCI digests against the exact GitHub release workflow and version, and checks the signed chart layer against the downloaded archive. An image override outside that release remains unverified. The host verifies the digests again before upgrading. |
| Migrations | The review inspects the rendered migration init container and pre-upgrade hooks separately from the resource diff. Release packaging stamps the highest bundled migration number on the Deployment for the matching app version. Compare it with the applied database version. Review the actual SQL for compatibility before proceeding. |
| Workspace | Counts pending and running turns, starting and running background runs, running workflows and running scheduled tasks in the signed-in workspace. Counts can overlap. Check other workspaces separately. An instance import blocks review of database activity. |

The host needs read access to the namespace, Deployment, PVC and control-plane pods.
It sends a hash of the single selected pod UID to the API. The server only adds local
schema and activity data if that matches its own downward-API `VESPER_CONTROL_PLANE_POD_UID`.
Older charts, another cluster, multiple matching pods, missing tools and insufficient
access can leave checks **Unknown**. Treat missing evidence as unresolved. No raw pod
data, backup paths, credentials or verification logs appear in the response.

#### Restore receipt for the infrastructure operator

Set `RUNNER_VESPER_BACKUP_RECEIPT` on the trusted host to the absolute path of a
regular JSON file outside the checkout. Protect the file and parent directory from
untrusted writers. Have the backup system replace it atomically **only after testing
a restore**. The file is an operator attestation. Vesper does not execute a restore
or contact the backup provider during preview.

Use the selected context, the UID of namespace `vesper`, the UID of the bound blob PVC
and the installed Helm revision. Times are UTC Unix seconds. The backup must be no
more than 24 hours old and the restore must have completed after capture. Example
values below are illustrative.

```json
{
  "context": "example-production",
  "namespace_uid": "example-namespace-uid",
  "claim_uid": "example-pvc-uid",
  "release_revision": 4,
  "captured_at": 1797746400,
  "restored_at": 1797748200,
  "database_restored": true,
  "blobs_restored": true,
  "secrets_key_verified": true
}
```

Never put a key, password, archive or database URL in the receipt. A completed download
alone cannot establish recoverability. For Vesper instance exports, keep the original
`SECRETS_KEY` and any backup password separately. Test the archive on an isolated,
empty instance. The HTTP export streams the ZIP and optional encryption in bounded
chunks. Discard interrupted downloads. Large archives still need memory for the
manifest and ZIP directory.

### Upgrade the running control plane from Clusters

Use this path for a **version-only** upgrade of an existing release named
`vesper` in namespace `vesper`. The installed server and external host must
already include this API and job handler. Bootstrap them through the existing
infrastructure workflow. Use that workflow for configuration changes too.

On a trusted, separately enrolled host runner with HTTPS access to the API,
configure the checkout and restore receipt above. Set
`RUNNER_VESPER_DEPLOY_CONTEXT` to one exact context and
`RUNNER_VESPER_CONTROL_PLANE_UPGRADE=1`, then reconnect. The context setting
also enables runner deployments. The additional opt-in advertises
`job:control_plane_upgrade` only in external host mode. Keep this host running.
Use one deployment host and avoid concurrent manual Helm operations.

1. Arrange a quiet window. Pause schedulers and new work. The API checks for
   imports and active work across the instance at review and approval time.
   These are point-in-time checks. They do not prevent new work from starting.
2. In **Clusters → Releases**, select **Preview control plane**, then
   **Review upgrade**. The host requires a newer stable release, a matching
   running pod, all readiness checks, an init container migration and a target
   schema at least as new as the database. Review the SQL separately.
3. The host verifies the signed archive and image. It renders the chart with
   server lookup and pins both the migration and API images by digest. The
   target chart must support `image.digest`. Changes to storage, bundled
   PostgreSQL credentials, routing or other configuration block approval.
   Keep the official image repository and leave image overrides unset.
4. **Upgrade vesper once** accepts downtime for this review. Approval expires
   after ten minutes. The host records the operation locally, repeats the
   checks and compares inputs before calling Helm. The upgrade skips hooks
   and CRDs and cannot install a missing release. There is no automatic rollback.
5. Expect the API to disconnect. Leave Releases open for status checks every
   five seconds, or return to Releases after reconnecting. The desktop only
   repeats history reads. The host verifies the next Helm revision, rollout,
   replacement pod and image, a fresh Node Link handshake and the expected
   version and database and blob checks at `/api/v1/health`. If verification
   times out or the host restarts, inspect the cluster before any further action.
   A lost connection alone does not establish the outcome.

The owner-only API exposes `GET /api/v1/k8s/control-plane-upgrades` and
`POST` actions under `/prepare` and `/approve`. History is scoped to the workspace,
owner, node and context and uses the same host lock as runner deployments.
Only the last ten receipts are retained. Keep an independent backup and host shell.

#### Recovery during a control-plane upgrade

1. Record the installed revision, image, context and verified restore point. Wait for
   active work to settle. Keep a host shell with independent cluster access available.
2. Expect the API and Node Link to disconnect during `Recreate`. If they stay offline,
   inspect Helm history, rollout status, pod events and migration logs on the host.
   Check for a failed migration or detached volume before retrying.
3. Only roll back an application revision if it can read the current schema. Helm cannot
   undo SQL changes. If restoration is necessary, stop writers, restore PostgreSQL and
   blobs from the same recovery point and use the original secrets key.
4. Verify the expected version and checks at `/api/v1/health`, runner reconnection and a
   test turn before resuming work.

### Deploy the in-cluster runner from Clusters

Deployment is optional. Only a trusted external host runner can advertise
`job:runner_deploy`. Configure the following on that host before reconnecting it.

- Set `RUNNER_VESPER_INFRA_DIR` to the absolute path of the trusted local checkout.
- Set `RUNNER_VESPER_DEPLOY_CONTEXT` to one exact kubeconfig context name. Leaving it unset
  preserves read-only access. Browsing and previewing still work across the other contexts.
- Make Helm and kubectl available to the host runner. Use a dedicated context with read
  access to the `vesper` namespace identity, release storage and rollout status, and write
  access for the namespaced runner resources and Helm release storage. Keep the host and
  checkout restricted to trusted users. Host processes can access local cluster credentials.

The `vesper` namespace must exist. For a first install, provision the runner enrollment
Secret as described below. The in-cluster runner cannot approve or deploy itself through
this capability. Sign-in is required. Anonymous servers and non-owner companions are denied.

1. Select the host and context in **Clusters → Releases**, then choose **Preview runner**.
   An empty version resolves to a stable chart version. Review uses that exact version.
2. Optionally enter a runner image tag, then choose **Review deployment**. The host
   renders the chart with the override and compares it to the installed revision. Review
   the named target, chart and values digests, policy digest, and resource changes.
3. **Deploy vesper-runner once** authorizes only this plan. It expires after ten minutes.
   A newer plan replaces the previous one. The host compares the namespace UID, installed
   revision, rendered resources, live policy spec and input digests again before writing.
   A mismatch requires a fresh review.
4. The host applies the separate runner NetworkPolicy, then runs a Helm install or upgrade
   from the checked local archive and values. It resets prior overrides and disables hooks
   and CRD installation. The ten-minute Helm wait allows for runner drain. Success requires
   a successful StatefulSet rollout and the expected deployed chart version and next
   revision. This does not prove a chat turn can run on the new node.

The app polls the host while Releases is open. Closing the app, dropping the network
connection or restarting the API does not cancel a deployment accepted by a still-running
external host. Reopen Releases on the same host and context to check the latest ten
operations. The journal under the host data directory, in `runner-deployments/`, stores
operation metadata only. Pending reviews are held in memory. A lost approval response
can be checked in history. Sending the same plan again returns its recorded status.

If the host process stops, inspect the release before starting another deployment. The
next history read marks unfinished work as interrupted and never replays it. Check
`helm history vesper-runner`, the `vesper-runner` StatefulSet and the separate
`vesper-runner-to-control-plane` NetworkPolicy using the reviewed context and namespace.
The policy can remain applied after a Helm failure. There is no automatic rollback.
Avoid concurrent external changes to the same release or kubeconfig during deployment.

### Verifying Signed OCI Releases with Cosign

Container manifests and OCI Helm charts pushed on `v*` tags are signed keyless with Sigstore Cosign OIDC:

```bash
cosign verify ghcr.io/liamphmurphy/vesper:v0.8.0 \
  --certificate-oidc-issuer https://token.actions.githubusercontent.com \
  --certificate-identity-regexp "https://github.com/liamphmurphy/vesper/.github/workflows/(release|release-containers).yml@refs/tags/v.*"
```

---

## 2. Prerequisites: Secrets (`SECRETS_KEY` & `DATABASE_URL`)

The charts **reject inline plaintext secrets** (`auth.secretsKey`, `database.url`, `postgresql.auth.password`, `enrollment.enrollToken`, `enrollment.nodeToken`). Provision Kubernetes `Secret` objects out-of-band (External Secrets Operator, Secret Manager CSI, SealedSecrets, or `kubectl create secret`).

### 2.1 Master Encryption Key (`SECRETS_KEY`)

`vesper-control-plane` encrypts workspace credentials at rest in PostgreSQL using a 32-byte base64 `SECRETS_KEY`. Back this value up securely before first boot:

```bash
kubectl create namespace vesper

kubectl -n vesper create secret generic vesper-auth \
  --from-literal=SECRETS_KEY="$(openssl rand -base64 32)"
```

### 2.2 PostgreSQL 17 (`DATABASE_URL`)

Point `database.existingSecret` at a Kubernetes `Secret` containing `DATABASE_URL`. `vesper` is built with `sqlx` rustls TLS (`tls-rustls-aws-lc-rs`), so `?sslmode=require` works directly against managed PostgreSQL (Cloud SQL, RDS, Azure, CloudNativePG, etc.):

```bash
kubectl -n vesper create secret generic vesper-db \
  --from-literal=DATABASE_URL='postgres://vesper:<STRONG_PASSWORD>@pg.example.internal:5432/vesper?sslmode=require'
```

Alternatively, for self-contained dev / homelab / `kind` clusters, set `postgresql.enabled: true` and leave `database.existingSecret: ""` to run the bundled single-replica PostgreSQL 17 StatefulSet.

> **Schema Migrations (`migrations.mode: "initContainer"`):** By default, `vesper-control-plane` runs `vesper migrate` as a Deployment `initContainer` before `vesper serve` starts. This runs after chart-managed ServiceAccounts, Secrets, PVCs, and any native sidecars in `extraInitContainers` (such as a Cloud SQL Auth Proxy) are ready. If you prefer a `pre-install,pre-upgrade` Helm hook Job (`migrations.mode: "hook"`), you must use an external database (`postgresql.enabled: false`) and a pre-existing ServiceAccount (`serviceAccount.create: false` or `migrations.serviceAccountName`).

> **Writable Search Index (`SEARCH_INDEX_DIR`):** Under `readOnlyRootFilesystem: true`, the chart defaults `SEARCH_INDEX_DIR` to `<persistence.mountPath>/.search-index` (e.g., `/var/lib/vesper/blobs/.search-index`) so the search index persists on the PVC without interfering with blob buckets. Override via `config.searchIndexDir` if desired.

---

## 3. Layering Cluster- & Cloud-Specific Configuration

Keep your cloud- or cluster-specific config in your own `values.yaml` (or GitOps repo) and layer it onto the standard charts:

### 3.1 Minimal Control-Plane Install (External Postgres, External Runners)

```bash
helm upgrade --install vesper oci://ghcr.io/liamphmurphy/charts/vesper-control-plane \
  --namespace vesper --create-namespace \
  -f my-values.yaml
```

```yaml
# my-values.yaml
publicUrl: "https://vesper.example.com"

auth:
  existingSecret: "vesper-auth"

database:
  existingSecret: "vesper-db"

persistence:
  size: "100Gi"
  storageClassName: "premium-rwo" # or gp3, managed-csi-premium, local-path, etc.

# Cloud Workload Identity (GKE / EKS / AKS) via standard ServiceAccount fields:
serviceAccount:
  create: true
  automountServiceAccountToken: true
  annotations:
    iam.gke.io/gcp-service-account: "vesper@my-project.iam.gserviceaccount.com"
```

### 3.2 Ingress, Gateway API, and Reverse Proxy Requirements

Vesper relies on four proxy behaviors:
1. **`X-Forwarded-Proto: https`** forwarded on TLS requests so `vesper_session` cookies carry `; Secure`.
2. **Health checks on `GET /api/v1/health`** (returns HTTP `200`; unauthenticated `GET /` redirects `303` to `/sign-in` rather than returning `200`).
3. **Long timeouts (`>= 3600s`) and unbuffered streaming** for SSE (`/events`) and WebSockets (`/api/v1/runner-nodes/ws`, `/api/v1/desktops/*/stream`).
4. **Unlimited / unbuffered request bodies** for blob and backup uploads (`/api/v1/runner-nodes/blobs/*`, `/api/v1/instance/import/*`).

Use either standard `ingress` (`networking.k8s.io/v1`) or standard `gateway` (`gateway.networking.k8s.io/v1` `HTTPRoute`), and attach any cloud-specific policy CRDs via `extraObjects` (or your own manifests):

- **Private Tailscale-only Ingress (no public load balancer):**
  ```yaml
  publicUrl: "https://vesper.your-tailnet.ts.net"
  ingress:
    enabled: true
    className: "tailscale"
    hosts:
      - host: ""
        paths:
          - path: /
            pathType: Prefix
    tls:
      - hosts:
          - vesper
  ```
- **Gateway API + provider policies (e.g. GKE `GCPBackendPolicy` + `HealthCheckPolicy`):**
  ```yaml
  gateway:
    enabled: true
    parentRefs:
      - name: "vesper-gateway"
        namespace: "vesper"
        sectionName: "https"
    hostnames:
      - "vesper.example.com"
  extraObjects:
    - apiVersion: networking.gke.io/v1
      kind: GCPBackendPolicy
      metadata:
        name: '{{ include "vesper-control-plane.fullname" . }}'
        namespace: '{{ .Release.Namespace }}'
      spec:
        default:
          timeoutSec: 3600
        targetRef:
          group: ""
          kind: Service
          name: '{{ include "vesper-control-plane.fullname" . }}'
    - apiVersion: networking.gke.io/v1
      kind: HealthCheckPolicy
      metadata:
        name: '{{ include "vesper-control-plane.fullname" . }}'
        namespace: '{{ .Release.Namespace }}'
      spec:
        default:
          config:
            type: HTTP
            httpHealthCheck:
              requestPath: /api/v1/health
              port: 8000
        targetRef:
          group: ""
          kind: Service
          name: '{{ include "vesper-control-plane.fullname" . }}'
  ```
- **Sidecars (e.g. Cloud SQL Auth Proxy):** Add a native sidecar (`restartPolicy: Always`) in `extraInitContainers` plus shared socket `extraVolumes` / `extraVolumeMounts` so both the `migrate` initContainer and `vesper serve` can dial the proxy socket.

---

## 4. Compute Runners (`vesper-runner` & External macOS Nodes)

### 4.1 Minting an Enrollment Secret (`vre_…`)

Once `vesper-control-plane` is healthy, sign in at `/` (which redirects unauthenticated browsers to `/sign-in`) and mint a single-use `vre_…` enrollment code from the control-plane UI (**Mint enrollment token**), or via the API:

```bash
ENROLL_TOKEN="$(curl -fsS -X POST https://vesper.example.com/api/v1/runner-nodes/enrollment-tokens \
  -H 'Cookie: vesper_session=<SESSION_COOKIE>' \
  -H 'Content-Type: application/json' \
  -d '{"label":"k8s-runner-0"}' | jq -r '.token // .enrollment_token')"

kubectl -n vesper create secret generic vesper-runner-enroll \
  --from-literal=enroll-token="${ENROLL_TOKEN}"
```

- **Single-use scaling:** `vesper-runner` defaults to `replicaCount: 1` because each `vre_` code can only be redeemed once. Once pod-0 writes `${RUNNER_DATA_DIR}/node.key` onto its PVC, you may delete the one-time Secret (mounted `optional: true`, and `vesper-runner-entrypoint.sh` skips reading it when `node.key` exists). To scale up, rotate the Secret with a fresh `vre_` code for each new replica.
- **Execution profiles (`runner.profile`):**
  - `bwrap` (default): rootless bubblewrap (`RUNNER_BACKEND=bwrap`); requires unprivileged user namespaces (`CLONE_NEWUSER`) on the host kernel.
  - `host`: runs turns directly inside the pod container (`RUNNER_BACKEND=host`) when Kubernetes runtime isolation (e.g. gVisor/Kata/hardened pod) already isolates the container and restricts nested user namespaces.
  - `fake`: synthetic test harness mode (`RUNNER_BACKEND=fake`).
  - `kvm`: reserves KVM device plugin resources and sets `RUNNER_BACKEND=microvm`. A standalone `vesper runner` runs microVMs only on macOS, so on Linux it exits with an error.
- **Harness CLIs:** the `vesper-runner` image is built on `agent-base` (`deploy/agent-base/Dockerfile`), the image microVM turns boot, so `bwrap` and `host` turns get the same pinned `claude`, `codex` and `agy`, plus `git`, `gh`, Nix and Playwright's browser. The image build fails if any of the three CLIs doesn't start. Nix installs during a turn (`nix profile install …`) need the Nix daemon, which runner pods don't run, so they work only on microVM nodes for now.
- **NetworkPolicy:** Blocks all inbound traffic (`ingress: []`) and excludes link-local metadata `169.254.169.254/32` from `0.0.0.0/0` egress by default (`networkPolicy.egressExceptCidrs`).

### 4.2 Attaching External macOS (`vm:mac`) Nodes

External Mac hosts connect outbound-only over HTTPS/WSS (`WSS /api/v1/runner-nodes/ws`) with zero inbound ports:

```bash
export RUNNER_SERVER_URL="https://vesper.example.com"
export RUNNER_ENROLL_TOKEN="vre_..."
export RUNNER_MACOS_MODE="sandbox"

vesper runner enroll \
  --server-url "${RUNNER_SERVER_URL}" \
  --data-dir "${HOME}/Library/Application Support/VesperRunner" \
  --name "mac-build-01" \
  --slots 2

unset RUNNER_ENROLL_TOKEN
vesper runner connect \
  --server-url "${RUNNER_SERVER_URL}" \
  --data-dir "${HOME}/Library/Application Support/VesperRunner"
```

---

## 5. Offline Verification & Local `kind` Smoke Test

### Offline Chart Verification

```bash
sh deploy/charts/vesper-control-plane/tests/verify-chart.sh
sh deploy/charts/vesper-runner/tests/verify-chart.sh
sh deploy/charts/vesper/tests/verify-chart.sh
./deploy/docker/test-packaging.sh
```

### Local `kind` Smoke Test

```bash
docker build -f deploy/docker/vesper.Dockerfile -t vesper:kind .
# vesper-runner is built on agent-base, so build it with Bake (it builds agent-base too):
docker buildx bake -f deploy/docker/docker-bake.hcl vesper-runner --set vesper-runner.tags=vesper-runner:kind --load
kind create cluster --name vesper-local
kind load docker-image vesper:kind --name vesper-local
kind load docker-image vesper-runner:kind --name vesper-local

kubectl create namespace vesper-local
kubectl -n vesper-local create secret generic vesper-auth \
  --from-literal=SECRETS_KEY="$(openssl rand -base64 32)"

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

kubectl -n vesper-local port-forward svc/vesper-cp-vesper-control-plane 8000:8000 &
curl -fsS http://localhost:8000/api/v1/health
```
