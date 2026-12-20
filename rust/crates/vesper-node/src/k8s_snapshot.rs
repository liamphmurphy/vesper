//! Node-side [`NodeJobHandler`] for [`NodeJobKind::K8sSnapshot`].
//!
//! Runs the host's `kubectl` binary with an isolated environment and the
//! node's resolved login-shell `PATH` (so exec credential plugins such as
//! `gke-gcloud-auth-plugin` and `aws` resolve cleanly when Vesper launches from
//! Finder/launchd), then reduces raw Kubernetes `List` JSON into a compact,
//! zero-secret [`K8sClusterSnapshot`] before anything crosses Node Link.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::Utc;
use serde_json::Value;
use tokio::io::AsyncReadExt as _;
use tokio::process::Command;
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;
use vesper_node_proto::{
    K8sClusterSnapshot, K8sContextSummary, K8sDeploymentSummary, K8sIngressRouteSummary,
    K8sIngressSummary, K8sNodeSummary, K8sPodSummary, K8sReplicaSetSummary, K8sServicePortSummary,
    K8sServiceSummary, K8sSnapshotRequest, MAX_K8S_SNAPSHOT_ITEMS_PER_KIND, MAX_K8S_SNAPSHOT_PODS,
    NodeJobKind, NodeJobRequest, NodeJobResult, classify_k8s_provider, validate_k8s_context_name,
    validate_k8s_namespace,
};

use crate::executor::find_executable_on_path;
use crate::jobs::{BoxNodeFuture, NodeJobContext, NodeJobHandler};

/// Environment variable pinning an explicit `kubectl` binary on a runner node.
pub const RUNNER_KUBECTL_BIN_ENV: &str = "RUNNER_KUBECTL_BIN";

/// Maximum concurrent `kubectl` snapshot invocations per runner node.
const MAX_CONCURRENT_SNAPSHOTS: usize = 2;
/// Hard ceiling on raw `kubectl -o json` stdout buffered on the node (32 MiB).
const MAX_KUBECTL_STDOUT_BYTES: usize = 32 * 1024 * 1024;
/// Hard ceiling on `kubectl` stderr read for diagnostics (16 KiB).
const MAX_KUBECTL_STDERR_BYTES: usize = 16 * 1024;
/// Default wall-clock budget for a single `kubectl` snapshot job.
const DEFAULT_SNAPSHOT_TIMEOUT: Duration = Duration::from_secs(25);

/// Non-secret host environment variables forwarded to `kubectl` so cloud
/// exec-auth plugins (`gke-gcloud-auth-plugin`, `aws eks get-token`,
/// `kubelogin`) and corporate TLS/proxy settings continue working while
/// Vesper's own node/server tokens stay excluded.
const KUBECTL_PASSTHROUGH_ENV: &[&str] = &[
    "LANG",
    "LC_ALL",
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "NO_PROXY",
    "http_proxy",
    "https_proxy",
    "no_proxy",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
    "CLOUDSDK_CONFIG",
    "GOOGLE_APPLICATION_CREDENTIALS",
    "USE_GKE_GCLOUD_AUTH_PLUGIN",
    "AWS_CONFIG_FILE",
    "AWS_SHARED_CREDENTIALS_FILE",
    "AWS_PROFILE",
    "AWS_DEFAULT_REGION",
    "AWS_REGION",
    "AZURE_CONFIG_DIR",
    "XDG_CONFIG_HOME",
    "XDG_CACHE_HOME",
];

const FULL_RESOURCE_LIST: &str = "nodes,deployments,replicasets,pods,services,ingresses";
const NAMESPACE_FALLBACK_RESOURCE_LIST: &str = "deployments,replicasets,pods,services";

/// Configuration for [`KubectlSnapshotHandler`].
#[derive(Debug, Clone)]
pub struct KubectlSnapshotConfig {
    pub kubectl_bin: PathBuf,
    pub path_env: String,
    pub home_dir: Option<PathBuf>,
    pub kubeconfig_env: Option<String>,
    pub timeout: Duration,
}

impl KubectlSnapshotConfig {
    /// Discovers `kubectl` from `RUNNER_KUBECTL_BIN` or `path_env`.
    /// Returns `None` when `kubectl` is unavailable so the node omits
    /// `job:k8s_snapshot` from its advertised capabilities.
    #[must_use]
    pub fn discover(path_env: &str) -> Option<Self> {
        let kubectl_bin = match std::env::var(RUNNER_KUBECTL_BIN_ENV) {
            Ok(raw) if !raw.trim().is_empty() => {
                let candidate = PathBuf::from(raw.trim());
                if is_executable_file(&candidate) {
                    candidate
                } else {
                    tracing::warn!(
                        path = %candidate.display(),
                        "{RUNNER_KUBECTL_BIN_ENV} does not point to an executable file; disabling job:k8s_snapshot"
                    );
                    return None;
                }
            }
            _ => find_executable_on_path("kubectl", path_env)?,
        };
        let home_dir = std::env::var_os("HOME").map(PathBuf::from);
        let kubeconfig_env = std::env::var("KUBECONFIG")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        Some(Self {
            kubectl_bin,
            path_env: path_env.to_owned(),
            home_dir,
            kubeconfig_env,
            timeout: DEFAULT_SNAPSHOT_TIMEOUT,
        })
    }
}

fn is_executable_file(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    {
        std::fs::metadata(path).is_ok_and(|m| m.is_file())
    }
}

/// Node-side handler executing read-only `kubectl` cluster snapshots and
/// reducing them to [`K8sClusterSnapshot`].
pub struct KubectlSnapshotHandler {
    cfg: KubectlSnapshotConfig,
    slots: Arc<Semaphore>,
}

impl KubectlSnapshotHandler {
    #[must_use]
    pub fn new(cfg: KubectlSnapshotConfig) -> Self {
        Self {
            cfg,
            slots: Arc::new(Semaphore::new(MAX_CONCURRENT_SNAPSHOTS)),
        }
    }

    #[must_use]
    pub fn discover(path_env: &str) -> Option<Self> {
        KubectlSnapshotConfig::discover(path_env).map(Self::new)
    }
}

impl NodeJobHandler for KubectlSnapshotHandler {
    fn handle(&self, ctx: NodeJobContext, req: NodeJobRequest) -> BoxNodeFuture<NodeJobResult> {
        let cfg = self.cfg.clone();
        let slots = Arc::clone(&self.slots);
        Box::pin(async move {
            let err_out = |msg: String| NodeJobResult {
                job_id: req.job_id.clone(),
                kind: req.kind,
                ok: false,
                output: Value::Null,
                error: Some(msg),
            };
            if req.kind != NodeJobKind::K8sSnapshot {
                return err_out("unexpected job kind for k8s_snapshot handler".into());
            }
            if !req.secrets.is_empty() {
                return err_out("k8s_snapshot does not accept server-supplied secrets".into());
            }
            let parsed_req: K8sSnapshotRequest = if req.payload.is_null() {
                K8sSnapshotRequest::default()
            } else {
                match serde_json::from_value(req.payload.clone()) {
                    Ok(v) => v,
                    Err(err) => return err_out(format!("invalid k8s_snapshot payload: {err}")),
                }
            };

            let requested_context = match parsed_req
                .context
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(raw) => match validate_k8s_context_name(raw) {
                    Ok(c) => Some(c),
                    Err(msg) => return err_out(msg.to_owned()),
                },
                None => None,
            };

            let namespace_scope = match parsed_req
                .namespace
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(raw) => match validate_k8s_namespace(raw) {
                    Ok(ns) => Some(ns),
                    Err(msg) => return err_out(msg.to_owned()),
                },
                None => None,
            };

            let acquire = tokio::select! {
                () = ctx.cancel.cancelled() => return err_out("cancelled".into()),
                permit = slots.acquire_owned() => permit,
            };
            let Ok(_permit) = acquire else {
                return err_out("k8s_snapshot semaphore closed".into());
            };

            match collect_snapshot(
                &cfg,
                &ctx.cancel,
                requested_context.as_deref(),
                namespace_scope.as_deref(),
            )
            .await
            {
                Ok(snapshot) => match serde_json::to_value(snapshot) {
                    Ok(output) => NodeJobResult {
                        job_id: req.job_id,
                        kind: req.kind,
                        ok: true,
                        output,
                        error: None,
                    },
                    Err(err) => err_out(format!("serialize k8s_snapshot: {err}")),
                },
                Err(msg) => err_out(msg),
            }
        })
    }
}

/// Discovers kubeconfig contexts in strictly read-only metadata mode without
/// retaining any tokens, client keys, certificates, or exec env values.
#[must_use]
pub fn discover_kubeconfig_contexts(
    home_dir: Option<&Path>,
    kubeconfig_env: Option<&str>,
) -> (Vec<K8sContextSummary>, Option<String>) {
    let paths: Vec<PathBuf> = match kubeconfig_env.map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => raw
            .split(':')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .collect(),
        None => match home_dir {
            Some(home) => vec![home.join(".kube/config")],
            None => Vec::new(),
        },
    };

    struct RawKubeContext {
        name: String,
        cluster: Option<String>,
        user: Option<String>,
        default_namespace: Option<String>,
    }

    let mut current_context: Option<String> = None;
    let mut cluster_servers: BTreeMap<String, String> = BTreeMap::new();
    let mut user_auth_kinds: BTreeMap<String, &'static str> = BTreeMap::new();
    let mut raw_contexts: Vec<RawKubeContext> = Vec::new();
    let mut seen_contexts = BTreeSet::new();

    for path in paths {
        let Ok(raw) = std::fs::read_to_string(&path) else {
            continue;
        };
        let Ok(doc) = serde_yaml::from_str::<serde_yaml::Value>(&raw) else {
            continue;
        };

        if current_context.is_none()
            && let Some(cur) = doc
                .get("current-context")
                .and_then(serde_yaml::Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        {
            current_context = Some(cur.to_owned());
        }

        if let Some(clusters) = doc.get("clusters").and_then(serde_yaml::Value::as_sequence) {
            for entry in clusters {
                if let (Some(name), Some(server)) = (
                    entry.get("name").and_then(serde_yaml::Value::as_str),
                    entry
                        .get("cluster")
                        .and_then(|c| c.get("server"))
                        .and_then(serde_yaml::Value::as_str),
                ) {
                    let name = name.trim();
                    let server = sanitize_server_url(server.trim());
                    if !name.is_empty() && !server.is_empty() {
                        cluster_servers.entry(name.to_owned()).or_insert(server);
                    }
                }
            }
        }

        if let Some(users) = doc.get("users").and_then(serde_yaml::Value::as_sequence) {
            for entry in users {
                let Some(name) = entry
                    .get("name")
                    .and_then(serde_yaml::Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    continue;
                };
                if user_auth_kinds.contains_key(name) {
                    continue;
                }
                let user = entry.get("user");
                let kind = if user.and_then(|u| u.get("exec")).is_some() {
                    "exec"
                } else if user
                    .and_then(|u| u.get("auth-provider"))
                    .and_then(|p| p.get("name"))
                    .and_then(serde_yaml::Value::as_str)
                    == Some("oidc")
                {
                    "oidc"
                } else if user
                    .and_then(|u| {
                        u.get("client-certificate-data")
                            .or_else(|| u.get("client-certificate"))
                            .or_else(|| u.get("client-key-data"))
                            .or_else(|| u.get("client-key"))
                    })
                    .is_some()
                {
                    "client_cert"
                } else if user
                    .and_then(|u| u.get("token").or_else(|| u.get("tokenFile")))
                    .is_some()
                {
                    "token"
                } else {
                    "unknown"
                };
                user_auth_kinds.insert(name.to_owned(), kind);
            }
        }

        if let Some(contexts) = doc.get("contexts").and_then(serde_yaml::Value::as_sequence) {
            for entry in contexts {
                let Some(ctx_name) = entry
                    .get("name")
                    .and_then(serde_yaml::Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    continue;
                };
                if !seen_contexts.insert(ctx_name.to_owned()) {
                    continue;
                }
                let ctx = entry.get("context");
                let cluster = ctx
                    .and_then(|c| c.get("cluster"))
                    .and_then(serde_yaml::Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned);
                let user = ctx
                    .and_then(|c| c.get("user"))
                    .and_then(serde_yaml::Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned);
                let default_ns = ctx
                    .and_then(|c| c.get("namespace"))
                    .and_then(serde_yaml::Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned);
                raw_contexts.push(RawKubeContext {
                    name: ctx_name.to_owned(),
                    cluster,
                    user,
                    default_namespace: default_ns,
                });
            }
        }
    }

    let summaries = raw_contexts
        .into_iter()
        .map(
            |RawKubeContext {
                 name,
                 cluster,
                 user,
                 default_namespace,
             }| {
                let server_url = cluster
                    .as_deref()
                    .and_then(|c| cluster_servers.get(c))
                    .cloned();
                let auth_kind = user
                    .as_deref()
                    .and_then(|u| user_auth_kinds.get(u).copied())
                    .unwrap_or("unknown")
                    .to_owned();
                let provider_hint =
                    classify_k8s_provider(None, server_url.as_deref(), Some(&name)).to_owned();
                let is_current = current_context.as_deref() == Some(name.as_str());
                K8sContextSummary {
                    name,
                    cluster,
                    default_namespace,
                    server_url,
                    auth_kind,
                    provider_hint,
                    is_current,
                }
            },
        )
        .collect();

    (summaries, current_context)
}

/// Strips embedded basic-auth userinfo from a kubeconfig cluster server URL
/// so credentials in a server endpoint never cross Node Link.
fn sanitize_server_url(raw: &str) -> String {
    if let Ok(mut parsed) = url::Url::parse(raw) {
        if !parsed.username().is_empty() || parsed.password().is_some() {
            let _ = parsed.set_username("");
            let _ = parsed.set_password(None);
        }
        return parsed.to_string().trim_end_matches('/').to_owned();
    }
    raw.to_owned()
}

async fn collect_snapshot(
    cfg: &KubectlSnapshotConfig,
    cancel: &CancellationToken,
    requested_context: Option<&str>,
    namespace_scope: Option<&str>,
) -> Result<K8sClusterSnapshot, String> {
    let started = Instant::now();
    let (contexts, current_context) = tokio::task::spawn_blocking({
        let home = cfg.home_dir.clone();
        let kc = cfg.kubeconfig_env.clone();
        move || discover_kubeconfig_contexts(home.as_deref(), kc.as_deref())
    })
    .await
    .map_err(|e| format!("kubeconfig discovery task failed: {e}"))?;

    let active_context = requested_context
        .map(ToOwned::to_owned)
        .or(current_context)
        .or_else(|| contexts.first().map(|c| c.name.clone()));

    let Some(target_ctx) = active_context else {
        return Ok(K8sClusterSnapshot {
            contexts,
            active_context: None,
            server_url: None,
            provider: "unknown".to_owned(),
            regions: Vec::new(),
            zones: Vec::new(),
            namespace_scope: namespace_scope.map(ToOwned::to_owned),
            collected_at: Utc::now().to_rfc3339(),
            elapsed_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            nodes: Vec::new(),
            deployments: Vec::new(),
            replica_sets: Vec::new(),
            pods: Vec::new(),
            services: Vec::new(),
            ingresses: Vec::new(),
            total_pods: 0,
            truncated: false,
            warnings: vec!["no kubeconfig contexts configured on runner node".to_owned()],
        });
    };

    let server_url = contexts
        .iter()
        .find(|c| c.name == target_ctx)
        .and_then(|c| c.server_url.clone());

    let mut warnings = Vec::new();
    let raw_json = match run_kubectl_get(
        cfg,
        cancel,
        &target_ctx,
        namespace_scope,
        FULL_RESOURCE_LIST,
    )
    .await
    {
        Ok(bytes) => bytes,
        Err(err) if is_rbac_or_missing_kind_error(&err) => {
            warnings.push(
                "cluster-scoped nodes or ingresses unavailable (RBAC or API version); showing namespace workloads only"
                    .to_owned(),
            );
            run_kubectl_get(
                cfg,
                cancel,
                &target_ctx,
                namespace_scope,
                NAMESPACE_FALLBACK_RESOURCE_LIST,
            )
            .await?
        }
        Err(err) => return Err(err),
    };

    let list_doc: Value =
        serde_json::from_slice(&raw_json).map_err(|e| format!("parse kubectl JSON output: {e}"))?;
    let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);

    let mut snapshot = reduce_kubectl_list(
        &list_doc,
        contexts,
        Some(target_ctx),
        server_url,
        namespace_scope.map(ToOwned::to_owned),
        elapsed_ms,
    );
    snapshot.warnings.splice(0..0, warnings);
    Ok(snapshot)
}

fn is_rbac_or_missing_kind_error(err: &str) -> bool {
    let lower = err.to_ascii_lowercase();
    (lower.contains("forbidden") && (lower.contains("nodes") || lower.contains("ingresses")))
        || lower.contains("doesn't have a resource type \"ingresses\"")
        || lower.contains("no matches for kind \"ingress\"")
}

pub(crate) fn cluster_command(cfg: &KubectlSnapshotConfig, bin: &Path) -> Command {
    let mut cmd = Command::new(bin);
    cmd.env_clear();
    cmd.env("PATH", &cfg.path_env);
    if let Some(home) = &cfg.home_dir {
        cmd.env("HOME", home);
    }
    if let Some(kc) = &cfg.kubeconfig_env {
        cmd.env("KUBECONFIG", kc);
    }
    for key in KUBECTL_PASSTHROUGH_ENV {
        if let Some(val) = std::env::var_os(key) {
            cmd.env(key, val);
        }
    }

    cmd
}

async fn run_kubectl_get(
    cfg: &KubectlSnapshotConfig,
    cancel: &CancellationToken,
    context_name: &str,
    namespace_scope: Option<&str>,
    resources: &str,
) -> Result<Vec<u8>, String> {
    let mut cmd = cluster_command(cfg, &cfg.kubectl_bin);
    cmd.arg(format!("--context={context_name}"))
        .arg("--request-timeout=15s")
        .arg("get")
        .arg(resources);
    match namespace_scope {
        Some(ns) => {
            cmd.arg("-n").arg(ns);
        }
        None => {
            cmd.arg("-A");
        }
    }
    cmd.arg("-o")
        .arg("json")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("spawn kubectl ({}): {e}", cfg.kubectl_bin.display()))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "capture kubectl stdout".to_owned())?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| "capture kubectl stderr".to_owned())?;

    let work = async {
        tokio::join!(
            read_bounded(stdout, MAX_KUBECTL_STDOUT_BYTES),
            read_bounded(stderr, MAX_KUBECTL_STDERR_BYTES),
            child.wait(),
        )
    };

    let (stdout_res, stderr_res, status_res) = tokio::select! {
        () = cancel.cancelled() => return Err("cancelled".into()),
        timed = tokio::time::timeout(cfg.timeout, work) => match timed {
            Ok(tuple) => tuple,
            Err(_) => return Err(format!("kubectl timed out after {}s", cfg.timeout.as_secs())),
        },
    };

    let status = status_res.map_err(|e| format!("wait for kubectl: {e}"))?;
    let (stderr_bytes, _) = stderr_res.unwrap_or_default();
    if !status.success() {
        let stderr_text = sanitize_kubectl_stderr(&String::from_utf8_lossy(&stderr_bytes));
        if stderr_text.is_empty() {
            return Err(format!("kubectl exited with status {status}"));
        }
        return Err(format!("kubectl failed: {stderr_text}"));
    }

    let (stdout_bytes, truncated) = stdout_res.map_err(|e| format!("read kubectl stdout: {e}"))?;
    if truncated {
        return Err(format!(
            "kubectl output exceeded {} MiB safety limit; filter by namespace",
            MAX_KUBECTL_STDOUT_BYTES / (1024 * 1024)
        ));
    }
    Ok(stdout_bytes)
}

pub(crate) async fn read_bounded<R: tokio::io::AsyncRead + Unpin>(
    mut reader: R,
    max_bytes: usize,
) -> std::io::Result<(Vec<u8>, bool)> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 16 * 1024];
    let mut overflow = false;
    loop {
        let n = reader.read(&mut chunk).await?;
        if n == 0 {
            break;
        }
        let remaining = max_bytes.saturating_sub(buf.len());
        if n <= remaining {
            buf.extend_from_slice(&chunk[..n]);
        } else {
            if remaining > 0 {
                buf.extend_from_slice(&chunk[..remaining]);
            }
            overflow = true;
            // Keep draining until EOF or wait returns, without allocating further.
        }
    }
    Ok((buf, overflow))
}

fn sanitize_kubectl_stderr(raw: &str) -> String {
    let mut cleaned = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let lower = trimmed.to_ascii_lowercase();
        if lower.contains("authorization:") || lower.contains("bearer ") {
            continue;
        }
        cleaned.push(trimmed);
        if cleaned.len() >= 4 {
            break;
        }
    }
    let joined = cleaned.join(" | ");
    if joined.len() <= 512 {
        joined
    } else {
        let mut end = 512;
        while !joined.is_char_boundary(end) {
            end -= 1;
        }
        format!("{}…", &joined[..end])
    }
}

/// Pure node-side reducer turning raw Kubernetes `List` JSON into a zero-secret
/// [`K8sClusterSnapshot`].
#[must_use]
pub fn reduce_kubectl_list(
    doc: &Value,
    contexts: Vec<K8sContextSummary>,
    active_context: Option<String>,
    server_url: Option<String>,
    namespace_scope: Option<String>,
    elapsed_ms: u64,
) -> K8sClusterSnapshot {
    let items: Vec<&Value> = if doc.get("kind").and_then(Value::as_str) == Some("List") {
        doc.get("items")
            .and_then(Value::as_array)
            .map(|arr| arr.iter().collect())
            .unwrap_or_default()
    } else if doc.get("kind").is_some() {
        vec![doc]
    } else {
        Vec::new()
    };

    let mut nodes = Vec::new();
    let mut deployments = Vec::new();
    // Transient selector labels kept strictly in memory on the node for
    // resolving `Service -> Deployment` and `Service -> Pod` counts, then dropped.
    let mut deployment_template_labels: Vec<(String, String, BTreeMap<String, String>)> =
        Vec::new();
    let mut pod_labels_by_ns: HashMap<String, Vec<BTreeMap<String, String>>> = HashMap::new();
    let mut all_replica_sets: Vec<(K8sReplicaSetSummary, i32)> = Vec::new();
    let mut rs_to_deployment: HashMap<(String, String), String> = HashMap::new();
    let mut raw_pods: Vec<&Value> = Vec::new();
    let mut raw_services: Vec<&Value> = Vec::new();
    let mut ingresses = Vec::new();
    let mut warnings = Vec::new();

    for item in items {
        match item.get("kind").and_then(Value::as_str).unwrap_or_default() {
            "Node" => {
                if nodes.len() < MAX_K8S_SNAPSHOT_ITEMS_PER_KIND
                    && let Some(n) =
                        reduce_node(item, server_url.as_deref(), active_context.as_deref())
                {
                    nodes.push(n);
                }
            }
            "Deployment" => {
                if deployments.len() < MAX_K8S_SNAPSHOT_ITEMS_PER_KIND
                    && let Some((d, tpl_labels)) = reduce_deployment(item)
                {
                    deployment_template_labels.push((
                        d.namespace.clone(),
                        d.name.clone(),
                        tpl_labels,
                    ));
                    deployments.push(d);
                }
            }
            "ReplicaSet" => {
                if let Some((rs, status_replicas)) = reduce_replica_set(item) {
                    if rs.owner_kind.as_deref() == Some("Deployment")
                        && let Some(dep_name) = &rs.owner_name
                    {
                        rs_to_deployment
                            .insert((rs.namespace.clone(), rs.name.clone()), dep_name.clone());
                    }
                    all_replica_sets.push((rs, status_replicas));
                }
            }
            "Pod" => {
                raw_pods.push(item);
            }
            "Service" => {
                raw_services.push(item);
            }
            "Ingress" => {
                if ingresses.len() < MAX_K8S_SNAPSHOT_ITEMS_PER_KIND
                    && let Some(ing) = reduce_ingress(item)
                {
                    ingresses.push(ing);
                }
            }
            _ => {}
        }
    }

    let mut pods = Vec::new();
    let mut referenced_rs: BTreeSet<(String, String)> = BTreeSet::new();
    let mut total_pods = 0usize;
    let mut truncated = false;

    for item in raw_pods {
        let Some((pod, labels)) = reduce_pod(item, &rs_to_deployment) else {
            continue;
        };
        total_pods += 1;
        if pod.owner_kind.as_deref() == Some("ReplicaSet")
            && let Some(rs_name) = &pod.owner_name
        {
            referenced_rs.insert((pod.namespace.clone(), rs_name.clone()));
        }
        pod_labels_by_ns
            .entry(pod.namespace.clone())
            .or_default()
            .push(labels);
        if pods.len() < MAX_K8S_SNAPSHOT_PODS {
            pods.push(pod);
        } else {
            truncated = true;
        }
    }

    if truncated {
        warnings.push(format!(
            "pod list truncated to {MAX_K8S_SNAPSHOT_PODS} of {total_pods} pods"
        ));
    }

    // Keep only active ReplicaSets (desired > 0, current > 0, ready > 0, or
    // referenced by at least one live Pod), dropping historical scaled-to-zero revisions.
    let mut replica_sets: Vec<K8sReplicaSetSummary> = all_replica_sets
        .into_iter()
        .filter(|(rs, status_replicas)| {
            rs.desired_replicas > 0
                || rs.ready_replicas > 0
                || *status_replicas > 0
                || referenced_rs.contains(&(rs.namespace.clone(), rs.name.clone()))
        })
        .take(MAX_K8S_SNAPSHOT_ITEMS_PER_KIND)
        .map(|(rs, _)| rs)
        .collect();

    let mut services = Vec::new();
    for item in raw_services {
        if services.len() >= MAX_K8S_SNAPSHOT_ITEMS_PER_KIND {
            break;
        }
        if let Some(svc) = reduce_service(item, &deployment_template_labels, &pod_labels_by_ns) {
            services.push(svc);
        }
    }

    nodes.sort_by(|a, b| a.name.cmp(&b.name));
    deployments.sort_by(|a, b| (&a.namespace, &a.name).cmp(&(&b.namespace, &b.name)));
    replica_sets.sort_by(|a, b| (&a.namespace, &a.name).cmp(&(&b.namespace, &b.name)));
    pods.sort_by(|a, b| (&a.namespace, &a.name).cmp(&(&b.namespace, &b.name)));
    services.sort_by(|a, b| (&a.namespace, &a.name).cmp(&(&b.namespace, &b.name)));
    ingresses.sort_by(|a, b| (&a.namespace, &a.name).cmp(&(&b.namespace, &b.name)));

    let regions: Vec<String> = nodes
        .iter()
        .filter_map(|n| n.region.clone())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let zones: Vec<String> = nodes
        .iter()
        .filter_map(|n| n.zone.clone())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();

    let provider = nodes
        .iter()
        .map(|n| n.provider.as_str())
        .find(|p| *p != "unknown")
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| {
            classify_k8s_provider(None, server_url.as_deref(), active_context.as_deref()).to_owned()
        });

    K8sClusterSnapshot {
        contexts,
        active_context,
        server_url,
        provider,
        regions,
        zones,
        namespace_scope,
        collected_at: Utc::now().to_rfc3339(),
        elapsed_ms,
        nodes,
        deployments,
        replica_sets,
        pods,
        services,
        ingresses,
        total_pods,
        truncated,
        warnings,
    }
}

fn str_field<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn i32_field(v: &Value, key: &str, default: i32) -> i32 {
    v.get(key)
        .and_then(Value::as_i64)
        .and_then(|n| i32::try_from(n).ok())
        .unwrap_or(default)
}

fn extract_labels_map(meta: &Value) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    if let Some(obj) = meta.get("labels").and_then(Value::as_object) {
        for (k, v) in obj {
            if let Some(s) = v.as_str() {
                out.insert(k.clone(), s.to_owned());
            }
        }
    }
    out
}

fn selector_matches(
    selector: &BTreeMap<String, String>,
    labels: &BTreeMap<String, String>,
) -> bool {
    !selector.is_empty() && selector.iter().all(|(k, v)| labels.get(k) == Some(v))
}

fn primary_owner(meta: &Value) -> (Option<String>, Option<String>) {
    let Some(owners) = meta.get("ownerReferences").and_then(Value::as_array) else {
        return (None, None);
    };
    let chosen = owners
        .iter()
        .find(|o| o.get("controller").and_then(Value::as_bool) == Some(true))
        .or_else(|| owners.first());
    match chosen {
        Some(o) => (
            str_field(o, "kind").map(ToOwned::to_owned),
            str_field(o, "name").map(ToOwned::to_owned),
        ),
        None => (None, None),
    }
}

fn reduce_node(
    item: &Value,
    server_url: Option<&str>,
    context_name: Option<&str>,
) -> Option<K8sNodeSummary> {
    let meta = item.get("metadata")?;
    let name = str_field(meta, "name")?.to_owned();
    let labels = meta.get("labels");
    let label = |k: &str| {
        labels
            .and_then(|l| l.get(k))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
    };

    let spec = item.get("spec").unwrap_or(&Value::Null);
    let status = item.get("status").unwrap_or(&Value::Null);
    let node_info = status.get("nodeInfo").unwrap_or(&Value::Null);
    let allocatable = status.get("allocatable").unwrap_or(&Value::Null);

    let provider_id = str_field(spec, "providerID").map(ToOwned::to_owned);
    let provider =
        classify_k8s_provider(provider_id.as_deref(), server_url, context_name).to_owned();

    let region = label("topology.kubernetes.io/region")
        .or_else(|| label("failure-domain.beta.kubernetes.io/region"));
    let zone = label("topology.kubernetes.io/zone")
        .or_else(|| label("failure-domain.beta.kubernetes.io/zone"));
    let instance_type = label("node.kubernetes.io/instance-type")
        .or_else(|| label("beta.kubernetes.io/instance-type"));
    let arch = label("kubernetes.io/arch")
        .or_else(|| str_field(node_info, "architecture").map(ToOwned::to_owned));

    let mut roles = Vec::new();
    if let Some(obj) = labels.and_then(Value::as_object) {
        for key in obj.keys() {
            if let Some(role) = key.strip_prefix("node-role.kubernetes.io/")
                && !role.is_empty()
            {
                roles.push(role.to_owned());
            }
        }
    }
    roles.sort();
    roles.dedup();

    let ready = status
        .get("conditions")
        .and_then(Value::as_array)
        .is_some_and(|conds| {
            conds.iter().any(|c| {
                str_field(c, "type") == Some("Ready") && str_field(c, "status") == Some("True")
            })
        });

    Some(K8sNodeSummary {
        name,
        provider,
        provider_id,
        region,
        zone,
        instance_type,
        arch,
        os_image: str_field(node_info, "osImage").map(ToOwned::to_owned),
        kubelet_version: str_field(node_info, "kubeletVersion").map(ToOwned::to_owned),
        ready,
        roles,
        allocatable_cpu: str_field(allocatable, "cpu").map(ToOwned::to_owned),
        allocatable_memory: str_field(allocatable, "memory").map(ToOwned::to_owned),
        allocatable_pods: str_field(allocatable, "pods").map(ToOwned::to_owned),
    })
}

fn extract_container_images(spec: &Value) -> Vec<String> {
    let mut images = Vec::new();
    if let Some(containers) = spec.get("containers").and_then(Value::as_array) {
        for c in containers {
            if let Some(img) = str_field(c, "image") {
                images.push(img.to_owned());
            }
        }
    }
    images
}

fn reduce_deployment(item: &Value) -> Option<(K8sDeploymentSummary, BTreeMap<String, String>)> {
    let meta = item.get("metadata")?;
    let name = str_field(meta, "name")?.to_owned();
    let namespace = str_field(meta, "namespace").unwrap_or("default").to_owned();
    let spec = item.get("spec").unwrap_or(&Value::Null);
    let status = item.get("status").unwrap_or(&Value::Null);
    let template = spec.get("template").unwrap_or(&Value::Null);
    let tpl_meta = template.get("metadata").unwrap_or(&Value::Null);
    let tpl_spec = template.get("spec").unwrap_or(&Value::Null);

    let mut tpl_labels = extract_labels_map(tpl_meta);
    if tpl_labels.is_empty()
        && let Some(match_labels) = spec
            .get("selector")
            .and_then(|s| s.get("matchLabels"))
            .and_then(Value::as_object)
    {
        for (k, v) in match_labels {
            if let Some(s) = v.as_str() {
                tpl_labels.insert(k.clone(), s.to_owned());
            }
        }
    }

    let desired_replicas = i32_field(spec, "replicas", 1);
    let ready_replicas = i32_field(status, "readyReplicas", 0);
    let updated_replicas = i32_field(status, "updatedReplicas", 0);
    let available_replicas = i32_field(status, "availableReplicas", 0);
    let strategy = spec
        .get("strategy")
        .and_then(|s| str_field(s, "type"))
        .map(ToOwned::to_owned);

    Some((
        K8sDeploymentSummary {
            namespace,
            name,
            desired_replicas,
            ready_replicas,
            updated_replicas,
            available_replicas,
            strategy,
            images: extract_container_images(tpl_spec),
            created_at: str_field(meta, "creationTimestamp").map(ToOwned::to_owned),
        },
        tpl_labels,
    ))
}

fn reduce_replica_set(item: &Value) -> Option<(K8sReplicaSetSummary, i32)> {
    let meta = item.get("metadata")?;
    let name = str_field(meta, "name")?.to_owned();
    let namespace = str_field(meta, "namespace").unwrap_or("default").to_owned();
    let spec = item.get("spec").unwrap_or(&Value::Null);
    let status = item.get("status").unwrap_or(&Value::Null);
    let (owner_kind, owner_name) = primary_owner(meta);

    // Only accept numeric digits for `deployment.kubernetes.io/revision`; all
    // other annotations (especially `last-applied-configuration`) are ignored.
    let revision = meta
        .get("annotations")
        .and_then(|a| a.get("deployment.kubernetes.io/revision"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.len() <= 16 && s.bytes().all(|b| b.is_ascii_digit()))
        .map(ToOwned::to_owned);

    let desired_replicas = i32_field(spec, "replicas", 0);
    let ready_replicas = i32_field(status, "readyReplicas", 0);
    let status_replicas = i32_field(status, "replicas", 0);

    Some((
        K8sReplicaSetSummary {
            namespace,
            name,
            owner_kind,
            owner_name,
            revision,
            desired_replicas,
            ready_replicas,
        },
        status_replicas,
    ))
}

fn reduce_pod(
    item: &Value,
    rs_to_deployment: &HashMap<(String, String), String>,
) -> Option<(K8sPodSummary, BTreeMap<String, String>)> {
    let meta = item.get("metadata")?;
    let name = str_field(meta, "name")?.to_owned();
    let namespace = str_field(meta, "namespace").unwrap_or("default").to_owned();
    let labels = extract_labels_map(meta);
    let spec = item.get("spec").unwrap_or(&Value::Null);
    let status = item.get("status").unwrap_or(&Value::Null);

    let (owner_kind, owner_name) = primary_owner(meta);
    let deployment_name = match (owner_kind.as_deref(), owner_name.as_deref()) {
        (Some("ReplicaSet"), Some(rs_name)) => rs_to_deployment
            .get(&(namespace.clone(), rs_name.to_owned()))
            .cloned(),
        (Some("Deployment"), Some(dep_name)) => Some(dep_name.to_owned()),
        _ => None,
    };

    let spec_containers_len = spec
        .get("containers")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    let mut ready_containers = 0u32;
    let mut restarts = 0u32;
    let mut container_reason: Option<String> = None;

    let statuses = status.get("containerStatuses").and_then(Value::as_array);
    if let Some(arr) = statuses {
        for cs in arr {
            if cs.get("ready").and_then(Value::as_bool) == Some(true) {
                ready_containers = ready_containers.saturating_add(1);
            }
            if let Some(rc) = cs
                .get("restartCount")
                .and_then(Value::as_u64)
                .and_then(|n| u32::try_from(n).ok())
            {
                restarts = restarts.saturating_add(rc);
            }
            // Extract only short enum-style `reason` tokens (`CrashLoopBackOff`,
            // `OOMKilled`, `ImagePullBackOff`), never free-form `message` text.
            if container_reason.is_none()
                && let Some(state) = cs.get("state")
            {
                let raw_reason = state
                    .get("waiting")
                    .and_then(|w| str_field(w, "reason"))
                    .or_else(|| state.get("terminated").and_then(|t| str_field(t, "reason")))
                    .filter(|r| *r != "Completed");
                if let Some(clean) = raw_reason.and_then(sanitize_reason_token) {
                    container_reason = Some(clean);
                }
            }
        }
    }

    let total_containers =
        u32::try_from(statuses.map_or(spec_containers_len, |a| a.len().max(spec_containers_len)))
            .unwrap_or(0);
    let pod_reason = str_field(status, "reason")
        .and_then(sanitize_reason_token)
        .or(container_reason);

    Some((
        K8sPodSummary {
            namespace,
            name,
            node_name: str_field(spec, "nodeName").map(ToOwned::to_owned),
            owner_kind,
            owner_name,
            deployment_name,
            phase: str_field(status, "phase").unwrap_or("Unknown").to_owned(),
            ready_containers,
            total_containers,
            restarts,
            reason: pod_reason,
            images: extract_container_images(spec),
            created_at: str_field(meta, "creationTimestamp").map(ToOwned::to_owned),
        },
        labels,
    ))
}

/// Ensures a `reason` string is a short Kubernetes reason identifier (not a
/// free-form error message carrying URIs or credentials).
fn sanitize_reason_token(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 64 {
        return None;
    }
    if trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b':'))
    {
        Some(trimmed.to_owned())
    } else {
        None
    }
}

fn reduce_service(
    item: &Value,
    deployment_template_labels: &[(String, String, BTreeMap<String, String>)],
    pod_labels_by_ns: &HashMap<String, Vec<BTreeMap<String, String>>>,
) -> Option<K8sServiceSummary> {
    let meta = item.get("metadata")?;
    let name = str_field(meta, "name")?.to_owned();
    let namespace = str_field(meta, "namespace").unwrap_or("default").to_owned();
    let spec = item.get("spec").unwrap_or(&Value::Null);
    let status = item.get("status").unwrap_or(&Value::Null);

    let mut selector = BTreeMap::new();
    if let Some(obj) = spec.get("selector").and_then(Value::as_object) {
        for (k, v) in obj {
            if let Some(s) = v.as_str() {
                selector.insert(k.clone(), s.to_owned());
            }
        }
    }

    let mut target_deployments: Vec<String> = deployment_template_labels
        .iter()
        .filter(|(ns, _, tpl)| ns == &namespace && selector_matches(&selector, tpl))
        .map(|(_, dep_name, _)| dep_name.clone())
        .collect();
    target_deployments.sort();
    target_deployments.dedup();

    let matching_pods = if selector.is_empty() {
        0
    } else {
        pod_labels_by_ns.get(&namespace).map_or(0, |list| {
            u32::try_from(
                list.iter()
                    .filter(|labels| selector_matches(&selector, labels))
                    .count(),
            )
            .unwrap_or(u32::MAX)
        })
    };

    let mut ports = Vec::new();
    if let Some(arr) = spec.get("ports").and_then(Value::as_array) {
        for p in arr {
            let port = i32_field(p, "port", 0);
            if port <= 0 {
                continue;
            }
            let target_port = match p.get("targetPort") {
                Some(Value::Number(n)) => Some(n.to_string()),
                Some(Value::String(s)) if !s.trim().is_empty() => Some(s.trim().to_owned()),
                _ => None,
            };
            ports.push(K8sServicePortSummary {
                name: str_field(p, "name").map(ToOwned::to_owned),
                protocol: str_field(p, "protocol").unwrap_or("TCP").to_owned(),
                port,
                target_port,
            });
        }
    }

    let external_endpoints = extract_lb_endpoints(status);

    Some(K8sServiceSummary {
        namespace,
        name,
        service_type: str_field(spec, "type").unwrap_or("ClusterIP").to_owned(),
        cluster_ip: str_field(spec, "clusterIP").map(ToOwned::to_owned),
        external_endpoints,
        ports,
        target_deployments,
        matching_pods,
    })
}

fn extract_lb_endpoints(status: &Value) -> Vec<String> {
    let mut endpoints = Vec::new();
    if let Some(arr) = status
        .get("loadBalancer")
        .and_then(|lb| lb.get("ingress"))
        .and_then(Value::as_array)
    {
        for entry in arr {
            if let Some(ip) = str_field(entry, "ip") {
                endpoints.push(ip.to_owned());
            } else if let Some(host) = str_field(entry, "hostname") {
                endpoints.push(host.to_owned());
            }
        }
    }
    endpoints
}

fn extract_backend_service(backend: &Value) -> Option<(String, Option<String>)> {
    let svc = backend.get("service")?;
    let svc_name = str_field(svc, "name")?.to_owned();
    let svc_port = svc.get("port").and_then(|p| {
        p.get("number")
            .and_then(Value::as_i64)
            .map(|n| n.to_string())
            .or_else(|| str_field(p, "name").map(ToOwned::to_owned))
    });
    Some((svc_name, svc_port))
}

fn reduce_ingress(item: &Value) -> Option<K8sIngressSummary> {
    let meta = item.get("metadata")?;
    let name = str_field(meta, "name")?.to_owned();
    let namespace = str_field(meta, "namespace").unwrap_or("default").to_owned();
    let spec = item.get("spec").unwrap_or(&Value::Null);
    let status = item.get("status").unwrap_or(&Value::Null);

    let ingress_class = str_field(spec, "ingressClassName").map(ToOwned::to_owned);
    let endpoints = extract_lb_endpoints(status);
    let mut routes = Vec::new();

    if let Some(default_backend) = spec.get("defaultBackend")
        && let Some((service_name, service_port)) = extract_backend_service(default_backend)
    {
        routes.push(K8sIngressRouteSummary {
            host: None,
            path: Some("*".to_owned()),
            service_name,
            service_port,
        });
    }

    if let Some(rules) = spec.get("rules").and_then(Value::as_array) {
        for rule in rules {
            let host = str_field(rule, "host").map(ToOwned::to_owned);
            if let Some(paths) = rule
                .get("http")
                .and_then(|h| h.get("paths"))
                .and_then(Value::as_array)
            {
                for p in paths {
                    if let Some(backend) = p.get("backend")
                        && let Some((service_name, service_port)) = extract_backend_service(backend)
                    {
                        routes.push(K8sIngressRouteSummary {
                            host: host.clone(),
                            path: str_field(p, "path").map(ToOwned::to_owned),
                            service_name,
                            service_port,
                        });
                    }
                }
            }
        }
    }

    Some(K8sIngressSummary {
        namespace,
        name,
        ingress_class,
        endpoints,
        routes,
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use serde_json::json;
    use tokio::sync::mpsc;

    #[test]
    fn kubeconfig_discovery_merges_files_and_strips_all_credentials() {
        let dir = tempfile::tempdir().unwrap();
        let kc_a = dir.path().join("a.yaml");
        let kc_b = dir.path().join("b.yaml");
        let server_with_userinfo =
            format!("{}://admin:TOP_SECRET_BASIC_PW{}34.82.10.20", "https", "@");
        std::fs::write(
            &kc_a,
            format!(
                r#"
apiVersion: v1
kind: Config
current-context: gke_proj_us-west1-a_vesper
clusters:
  - name: gke-cluster
    cluster:
      server: {server_with_userinfo}
      certificate-authority-data: LS0tLS1CRUdJTi1DRVJUSUZJQ0FURS0tLS0t
users:
  - name: gke-user
    user:
      exec:
        apiVersion: client.authentication.k8s.io/v1beta1
        command: gke-gcloud-auth-plugin
        env:
          - name: INLINE_EXEC_SECRET
            value: NEVER_LEAK_EXEC_ENV_9911
contexts:
  - name: gke_proj_us-west1-a_vesper
    context:
      cluster: gke-cluster
      user: gke-user
      namespace: vesper
"#
            ),
        )
        .unwrap();
        std::fs::write(
            &kc_b,
            r#"
apiVersion: v1
kind: Config
current-context: orbstack
clusters:
  - name: orbstack
    cluster:
      server: https://127.0.0.1:26443
users:
  - name: orbstack-user
    user:
      token: BEARER_SUPER_SECRET_TOKEN_8822
contexts:
  - name: orbstack
    context:
      cluster: orbstack
      user: orbstack-user
"#,
        )
        .unwrap();

        let kc_env = format!("{}:{}", kc_a.display(), kc_b.display());
        let (ctxs, current) = discover_kubeconfig_contexts(Some(dir.path()), Some(&kc_env));
        assert_eq!(current.as_deref(), Some("gke_proj_us-west1-a_vesper"));
        assert_eq!(ctxs.len(), 2);
        assert_eq!(ctxs[0].name, "gke_proj_us-west1-a_vesper");
        assert_eq!(ctxs[0].auth_kind, "exec");
        assert_eq!(ctxs[0].provider_hint, "gcp");
        assert_eq!(ctxs[0].default_namespace.as_deref(), Some("vesper"));
        assert_eq!(ctxs[0].server_url.as_deref(), Some("https://34.82.10.20"));
        assert!(ctxs[0].is_current);
        assert_eq!(ctxs[1].name, "orbstack");
        assert_eq!(ctxs[1].auth_kind, "token");
        assert_eq!(ctxs[1].provider_hint, "orbstack");
        assert!(!ctxs[1].is_current);

        let dumped = serde_json::to_string(&ctxs).unwrap();
        for forbidden in [
            "TOP_SECRET_BASIC_PW",
            "NEVER_LEAK_EXEC_ENV_9911",
            "BEARER_SUPER_SECRET_TOKEN_8822",
            "LS0tLS1CRUdJTi1DRVJUSUZJQ0FURS0tLS0t",
        ] {
            assert!(
                !dumped.contains(forbidden),
                "leaked secret {forbidden} in {dumped}"
            );
        }
    }

    #[test]
    fn reducer_resolves_ownership_and_placement_while_dropping_secrets_and_dead_replicasets() {
        let fake_db_env = format!("{}://DB_PW_SECRET_333{}db/vesper", "postgres", "@");
        let fake_err_msg = format!(
            "failed connecting to {}://MSG_SECRET_555{}db:5432",
            "postgres", "@"
        );
        let list = json!({
            "apiVersion": "v1",
            "kind": "List",
            "items": [
                {
                    "apiVersion": "v1",
                    "kind": "Node",
                    "metadata": {
                        "name": "gke-vesper-pool-1",
                        "labels": {
                            "topology.kubernetes.io/region": "us-west1",
                            "topology.kubernetes.io/zone": "us-west1-a",
                            "node.kubernetes.io/instance-type": "e2-standard-2",
                            "kubernetes.io/arch": "amd64",
                            "node-role.kubernetes.io/worker": ""
                        }
                    },
                    "spec": {
                        "providerID": "gce://proj-123/us-west1-a/gke-vesper-pool-1"
                    },
                    "status": {
                        "conditions": [{"type": "Ready", "status": "True"}],
                        "nodeInfo": {
                            "osImage": "Container-Optimized OS",
                            "kubeletVersion": "v1.31.2-gke.100"
                        },
                        "allocatable": {"cpu": "1930m", "memory": "6Gi", "pods": "110"}
                    }
                },
                {
                    "apiVersion": "apps/v1",
                    "kind": "Deployment",
                    "metadata": {
                        "name": "vesper-api",
                        "namespace": "vesper",
                        "annotations": {
                            "kubectl.kubernetes.io/last-applied-configuration": "{\"env\":[{\"value\":\"LAST_APPLIED_SECRET_111\"}]}"
                        }
                    },
                    "spec": {
                        "replicas": 2,
                        "strategy": {"type": "RollingUpdate"},
                        "template": {
                            "metadata": {"labels": {"app": "vesper-api", "secret-label": "HIDDEN_LABEL_222"}},
                            "spec": {
                                "containers": [{
                                    "name": "api",
                                    "image": "ghcr.io/liamphmurphy/vesper:v0.9.8",
                                    "env": [{"name": "DATABASE_URL", "value": fake_db_env}]
                                }]
                            }
                        }
                    },
                    "status": {"readyReplicas": 1, "updatedReplicas": 2, "availableReplicas": 1}
                },
                {
                    "apiVersion": "apps/v1",
                    "kind": "ReplicaSet",
                    "metadata": {
                        "name": "vesper-api-active",
                        "namespace": "vesper",
                        "annotations": {"deployment.kubernetes.io/revision": "4"},
                        "ownerReferences": [{"kind": "Deployment", "name": "vesper-api", "controller": true}]
                    },
                    "spec": {"replicas": 2},
                    "status": {"replicas": 2, "readyReplicas": 1}
                },
                {
                    "apiVersion": "apps/v1",
                    "kind": "ReplicaSet",
                    "metadata": {
                        "name": "vesper-api-old-history",
                        "namespace": "vesper",
                        "annotations": {"deployment.kubernetes.io/revision": "3"},
                        "ownerReferences": [{"kind": "Deployment", "name": "vesper-api", "controller": true}]
                    },
                    "spec": {"replicas": 0},
                    "status": {"replicas": 0, "readyReplicas": 0}
                },
                {
                    "apiVersion": "v1",
                    "kind": "Pod",
                    "metadata": {
                        "name": "vesper-api-active-p1",
                        "namespace": "vesper",
                        "labels": {"app": "vesper-api", "secret-label": "HIDDEN_LABEL_222"},
                        "ownerReferences": [{"kind": "ReplicaSet", "name": "vesper-api-active", "controller": true}]
                    },
                    "spec": {
                        "nodeName": "gke-vesper-pool-1",
                        "containers": [{
                            "name": "api",
                            "image": "ghcr.io/liamphmurphy/vesper:v0.9.8",
                            "env": [{"name": "SECRETS_KEY", "value": "POD_ENV_SECRET_444"}]
                        }]
                    },
                    "status": {
                        "phase": "Running",
                        "containerStatuses": [{"ready": true, "restartCount": 0}]
                    }
                },
                {
                    "apiVersion": "v1",
                    "kind": "Pod",
                    "metadata": {
                        "name": "vesper-api-active-p2",
                        "namespace": "vesper",
                        "labels": {"app": "vesper-api"},
                        "ownerReferences": [{"kind": "ReplicaSet", "name": "vesper-api-active", "controller": true}]
                    },
                    "spec": {
                        "nodeName": "gke-vesper-pool-1",
                        "containers": [{"name": "api", "image": "ghcr.io/liamphmurphy/vesper:v0.9.8"}]
                    },
                    "status": {
                        "phase": "Running",
                        "containerStatuses": [{
                            "ready": false,
                            "restartCount": 3,
                            "state": {
                                "waiting": {
                                    "reason": "CrashLoopBackOff",
                                    "message": fake_err_msg
                                }
                            }
                        }]
                    }
                },
                {
                    "apiVersion": "v1",
                    "kind": "Service",
                    "metadata": {"name": "vesper-svc", "namespace": "vesper"},
                    "spec": {
                        "type": "ClusterIP",
                        "clusterIP": "10.8.1.25",
                        "selector": {"app": "vesper-api"},
                        "ports": [{"name": "http", "port": 80, "targetPort": 8000, "protocol": "TCP"}]
                    }
                },
                {
                    "apiVersion": "networking.k8s.io/v1",
                    "kind": "Ingress",
                    "metadata": {"name": "vesper-ing", "namespace": "vesper"},
                    "spec": {
                        "ingressClassName": "tailscale",
                        "rules": [{
                            "host": "vesper.tailnet.ts.net",
                            "http": {
                                "paths": [{
                                    "path": "/",
                                    "backend": {"service": {"name": "vesper-svc", "port": {"number": 80}}}
                                }]
                            }
                        }]
                    },
                    "status": {"loadBalancer": {"ingress": [{"hostname": "vesper.tailnet.ts.net"}]}}
                }
            ]
        });

        let snap = reduce_kubectl_list(
            &list,
            Vec::new(),
            Some("gke_proj_us-west1-a_vesper".into()),
            Some("https://34.82.10.20".into()),
            None,
            42,
        );

        assert_eq!(snap.provider, "gcp");
        assert_eq!(snap.regions, vec!["us-west1"]);
        assert_eq!(snap.zones, vec!["us-west1-a"]);
        assert_eq!(snap.nodes.len(), 1);
        assert!(snap.nodes[0].ready);
        assert_eq!(
            snap.nodes[0].instance_type.as_deref(),
            Some("e2-standard-2")
        );
        assert_eq!(snap.nodes[0].roles, vec!["worker"]);

        // Historical 0-replica ReplicaSet pruned; active revision preserved.
        assert_eq!(snap.replica_sets.len(), 1);
        assert_eq!(snap.replica_sets[0].name, "vesper-api-active");
        assert_eq!(snap.replica_sets[0].revision.as_deref(), Some("4"));

        // Pods carry pre-resolved Deployment ownership and sanitized reason tokens.
        assert_eq!(snap.pods.len(), 2);
        assert_eq!(snap.pods[0].deployment_name.as_deref(), Some("vesper-api"));
        assert_eq!(snap.pods[1].reason.as_deref(), Some("CrashLoopBackOff"));
        assert_eq!(snap.pods[1].restarts, 3);

        // Service selector resolved locally against Deployment + Pods without leaking labels.
        assert_eq!(snap.services.len(), 1);
        assert_eq!(snap.services[0].target_deployments, vec!["vesper-api"]);
        assert_eq!(snap.services[0].matching_pods, 2);

        // Ingress route captured cleanly.
        assert_eq!(snap.ingresses.len(), 1);
        assert_eq!(snap.ingresses[0].routes[0].service_name, "vesper-svc");

        let serialized = serde_json::to_string(&snap).unwrap();
        for secret in [
            "LAST_APPLIED_SECRET_111",
            "HIDDEN_LABEL_222",
            "DB_PW_SECRET_333",
            "POD_ENV_SECRET_444",
            "MSG_SECRET_555",
        ] {
            assert!(
                !serialized.contains(secret),
                "reducer leaked {secret} into {serialized}"
            );
        }
    }

    #[tokio::test]
    async fn handler_propagates_login_path_for_exec_plugins_and_falls_back_on_node_rbac() {
        use std::os::unix::fs::PermissionsExt as _;

        let dir = tempfile::tempdir().unwrap();
        let plugin_dir = dir.path().join("nix-bin");
        std::fs::create_dir_all(&plugin_dir).unwrap();

        let fake_plugin = plugin_dir.join("gke-gcloud-auth-plugin");
        std::fs::write(&fake_plugin, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&fake_plugin, std::fs::Permissions::from_mode(0o755)).unwrap();

        let fake_kubectl = plugin_dir.join("kubectl");
        std::fs::write(
            &fake_kubectl,
            r#"#!/bin/sh
# Simulate client-go exec credential plugin lookup on PATH.
if ! command -v gke-gcloud-auth-plugin >/dev/null 2>&1; then
  echo "exec: executable gke-gcloud-auth-plugin not found" >&2
  exit 1
fi
for arg in "$@"; do
  case "$arg" in
    nodes,*)
      echo 'Error from server (Forbidden): nodes is forbidden: User "dev" cannot list resource "nodes" at the cluster scope' >&2
      exit 1
      ;;
  esac
done
printf '%s\n' '{"apiVersion":"v1","kind":"List","items":[{"apiVersion":"v1","kind":"Pod","metadata":{"name":"web-1","namespace":"app"},"spec":{"containers":[{"name":"web","image":"nginx:1.27"}]},"status":{"phase":"Running","containerStatuses":[{"ready":true,"restartCount":0}]}}]}'
"#,
        )
        .unwrap();
        std::fs::set_permissions(&fake_kubectl, std::fs::Permissions::from_mode(0o755)).unwrap();

        let kc = dir.path().join("kubeconfig");
        std::fs::write(
            &kc,
            r#"
apiVersion: v1
kind: Config
current-context: gke_test_us-west1_dev
clusters:
  - name: c1
    cluster:
      server: https://34.82.0.1
users:
  - name: u1
    user:
      exec:
        command: gke-gcloud-auth-plugin
contexts:
  - name: gke_test_us-west1_dev
    context:
      cluster: c1
      user: u1
"#,
        )
        .unwrap();

        let handler = KubectlSnapshotHandler::new(KubectlSnapshotConfig {
            kubectl_bin: fake_kubectl,
            path_env: format!("{}:/usr/bin:/bin", plugin_dir.display()),
            home_dir: Some(dir.path().to_path_buf()),
            kubeconfig_env: Some(kc.display().to_string()),
            timeout: Duration::from_secs(5),
        });

        let make_ctx = || {
            NodeJobContext::new(
                "job-1".into(),
                NodeJobKind::K8sSnapshot,
                CancellationToken::new(),
                mpsc::unbounded_channel().1,
                mpsc::unbounded_channel().0,
            )
        };

        // Flag-injection context is rejected before spawning kubectl.
        let bad = handler
            .handle(
                make_ctx(),
                NodeJobRequest {
                    job_id: "job-1".into(),
                    workspace_id: "ws".into(),
                    kind: NodeJobKind::K8sSnapshot,
                    payload: json!({"context": "--token=stolen"}),
                    secrets: Default::default(),
                },
            )
            .await;
        assert!(!bad.ok);

        // Valid request finds exec plugin via path_env and degrades gracefully on node RBAC 403.
        let ok = handler
            .handle(
                make_ctx(),
                NodeJobRequest {
                    job_id: "job-1".into(),
                    workspace_id: "ws".into(),
                    kind: NodeJobKind::K8sSnapshot,
                    payload: json!({"namespace": "app"}),
                    secrets: Default::default(),
                },
            )
            .await;
        assert!(ok.ok, "handler failed: {:?}", ok.error);
        let snap: K8sClusterSnapshot = serde_json::from_value(ok.output).unwrap();
        assert_eq!(snap.provider, "gcp");
        assert_eq!(snap.namespace_scope.as_deref(), Some("app"));
        assert_eq!(snap.pods.len(), 1);
        assert_eq!(snap.pods[0].name, "web-1");
        assert_eq!(snap.warnings.len(), 1);
        assert!(snap.warnings[0].contains("RBAC"));
    }
}
