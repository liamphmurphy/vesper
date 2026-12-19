//! Zero-secret wire types and validators for [`super::NodeJobKind::K8sSnapshot`].
//!
//! Raw Kubernetes manifests carry container environment variables, volume mounts,
//! `kubectl.kubernetes.io/last-applied-configuration` annotations, and arbitrary
//! user metadata. A runner node executes `kubectl` locally and reduces the output
//! into [`K8sClusterSnapshot`] before anything crosses Node Link, keeping Plane 1
//! free of cluster credentials and inline workload secrets.

use serde::{Deserialize, Serialize};

/// Maximum number of pods included in a single [`K8sClusterSnapshot`] before
/// setting [`K8sClusterSnapshot::truncated`].
pub const MAX_K8S_SNAPSHOT_PODS: usize = 2_000;

/// Maximum number of non-pod resources per kind (`nodes`, `deployments`,
/// `replica_sets`, `services`, `ingresses`) included in a single snapshot.
pub const MAX_K8S_SNAPSHOT_ITEMS_PER_KIND: usize = 1_000;

/// Maximum number of warning messages retained in a single snapshot.
pub const MAX_K8S_SNAPSHOT_WARNINGS: usize = 16;

/// Maximum byte length of each warning message before truncation.
pub const MAX_K8S_SNAPSHOT_WARNING_CHARS: usize = 256;

/// Payload sent in [`super::NodeJobRequest::payload`] for
/// [`super::NodeJobKind::K8sSnapshot`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct K8sSnapshotRequest {
    /// Optional kubeconfig context name. Uses `current-context` when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<String>,
    /// Optional namespace filter (`-n <namespace>`). Queries all namespaces (`-A`)
    /// when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub namespace: Option<String>,
}

/// Discovered kubeconfig context summary (strictly metadata; no tokens or keys).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct K8sContextSummary {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cluster: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_namespace: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_url: Option<String>,
    /// Credential mechanism (`"exec"`, `"oidc"`, `"client_cert"`, `"token"`, `"unknown"`).
    pub auth_kind: String,
    /// Best-effort provider hint inferred from `server_url` and `name`.
    pub provider_hint: String,
    pub is_current: bool,
}

/// Placement and capacity summary for a single Kubernetes `Node`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct K8sNodeSummary {
    pub name: String,
    pub provider: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub region: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zone: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub os_image: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kubelet_version: Option<String>,
    pub ready: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub roles: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allocatable_cpu: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allocatable_memory: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allocatable_pods: Option<String>,
}

/// Reduced rollout and image summary for a Kubernetes `Deployment`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct K8sDeploymentSummary {
    pub namespace: String,
    pub name: String,
    pub desired_replicas: i32,
    pub ready_replicas: i32,
    pub updated_replicas: i32,
    pub available_replicas: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strategy: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
}

/// Reduced active `ReplicaSet` ownership link (`Deployment -> ReplicaSet -> Pod`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct K8sReplicaSetSummary {
    pub namespace: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
    pub desired_replicas: i32,
    pub ready_replicas: i32,
}

/// Reduced `Pod` placement, ownership, and health summary (never carries env,
/// volumes, command args, raw labels, or annotations).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct K8sPodSummary {
    pub namespace: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_name: Option<String>,
    /// Pre-resolved parent `Deployment` when owned via an active `ReplicaSet`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deployment_name: Option<String>,
    pub phase: String,
    pub ready_containers: u32,
    pub total_containers: u32,
    pub restarts: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
}

/// Exposed port mapping on a Kubernetes `Service`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct K8sServicePortSummary {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub protocol: String,
    pub port: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_port: Option<String>,
}

/// Reduced `Service` routing summary with node-resolved selector targets.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct K8sServiceSummary {
    pub namespace: String,
    pub name: String,
    pub service_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cluster_ip: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub external_endpoints: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ports: Vec<K8sServicePortSummary>,
    /// Names of `Deployment`s in `namespace` matched by `spec.selector`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub target_deployments: Vec<String>,
    /// Number of `Pod`s in `namespace` matched by `spec.selector`.
    pub matching_pods: u32,
}

/// HTTP route rule on a Kubernetes `Ingress` (`Ingress -> Service`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct K8sIngressRouteSummary {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    pub service_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service_port: Option<String>,
}

/// Reduced `Ingress` edge routing summary.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct K8sIngressSummary {
    pub namespace: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ingress_class: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub endpoints: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub routes: Vec<K8sIngressRouteSummary>,
}

/// Reduced, zero-secret cluster placement and workload ownership snapshot
/// returned in [`super::NodeJobResult::output`] for
/// [`super::NodeJobKind::K8sSnapshot`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct K8sClusterSnapshot {
    #[serde(default)]
    pub contexts: Vec<K8sContextSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_context: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_url: Option<String>,
    pub provider: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub regions: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub zones: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub namespace_scope: Option<String>,
    pub collected_at: String,
    pub elapsed_ms: u64,
    #[serde(default)]
    pub nodes: Vec<K8sNodeSummary>,
    #[serde(default)]
    pub deployments: Vec<K8sDeploymentSummary>,
    #[serde(default)]
    pub replica_sets: Vec<K8sReplicaSetSummary>,
    #[serde(default)]
    pub pods: Vec<K8sPodSummary>,
    #[serde(default)]
    pub services: Vec<K8sServiceSummary>,
    #[serde(default)]
    pub ingresses: Vec<K8sIngressSummary>,
    pub total_pods: usize,
    pub truncated: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

/// Validates a kubeconfig context name before passing it to `kubectl --context=<name>`.
pub fn validate_k8s_context_name(raw: &str) -> Result<String, &'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("context must not be empty");
    }
    if trimmed.len() > 256 {
        return Err("context must be at most 256 characters");
    }
    if trimmed.starts_with('-') {
        return Err("context must not start with '-'");
    }
    if trimmed.chars().any(|c| c.is_control()) {
        return Err("context must not contain control characters");
    }
    Ok(trimmed.to_owned())
}

/// Validates a Kubernetes namespace name (DNS-1123 label).
pub fn validate_k8s_namespace(raw: &str) -> Result<String, &'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("namespace must not be empty");
    }
    if trimmed.len() > 63 {
        return Err("namespace must be at most 63 characters");
    }
    let bytes = trimmed.as_bytes();
    if !bytes[0].is_ascii_lowercase() && !bytes[0].is_ascii_digit() {
        return Err("namespace must start with a lowercase letter or digit");
    }
    if !bytes[bytes.len() - 1].is_ascii_lowercase() && !bytes[bytes.len() - 1].is_ascii_digit() {
        return Err("namespace must end with a lowercase letter or digit");
    }
    if !bytes
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
    {
        return Err("namespace must be a valid DNS-1123 label (a-z, 0-9, '-')");
    }
    Ok(trimmed.to_owned())
}

/// Validates an optional workspace runner `node_id` query or tool argument.
pub fn validate_k8s_node_id(raw: &str) -> Result<String, &'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 128 || trimmed.chars().any(char::is_control) {
        return Err("must be 1..=128 printable characters");
    }
    Ok(trimmed.to_owned())
}

/// Bounds all collection lengths and warning strings on a [`K8sClusterSnapshot`]
/// received from a runner node so Plane 1 never trusts the node to bound its
/// own reply.
#[must_use]
pub fn sanitize_cluster_snapshot(mut snap: K8sClusterSnapshot) -> K8sClusterSnapshot {
    if snap.pods.len() > MAX_K8S_SNAPSHOT_PODS {
        snap.total_pods = snap.total_pods.max(snap.pods.len());
        snap.pods.truncate(MAX_K8S_SNAPSHOT_PODS);
        snap.truncated = true;
    } else {
        snap.total_pods = snap.total_pods.max(snap.pods.len());
    }
    snap.contexts.truncate(MAX_K8S_SNAPSHOT_ITEMS_PER_KIND);
    snap.nodes.truncate(MAX_K8S_SNAPSHOT_ITEMS_PER_KIND);
    snap.deployments.truncate(MAX_K8S_SNAPSHOT_ITEMS_PER_KIND);
    snap.replica_sets.truncate(MAX_K8S_SNAPSHOT_ITEMS_PER_KIND);
    snap.services.truncate(MAX_K8S_SNAPSHOT_ITEMS_PER_KIND);
    snap.ingresses.truncate(MAX_K8S_SNAPSHOT_ITEMS_PER_KIND);
    snap.regions.truncate(128);
    snap.zones.truncate(256);
    snap.warnings.truncate(MAX_K8S_SNAPSHOT_WARNINGS);
    for w in &mut snap.warnings {
        if w.len() > MAX_K8S_SNAPSHOT_WARNING_CHARS {
            let mut end = MAX_K8S_SNAPSHOT_WARNING_CHARS;
            while !w.is_char_boundary(end) {
                end -= 1;
            }
            w.truncate(end);
            w.push('…');
        }
    }
    snap
}

/// Classifies a cluster or node's cloud/runtime provider without any cloud SDK,
/// checking `node.spec.providerID` first, then API `server_url`, then `context_name`.
#[must_use]
pub fn classify_k8s_provider(
    provider_id: Option<&str>,
    server_url: Option<&str>,
    context_name: Option<&str>,
) -> &'static str {
    if let Some(pid) = provider_id.map(str::trim).filter(|s| !s.is_empty()) {
        let lower = pid.to_ascii_lowercase();
        if lower.starts_with("aws:") {
            return "aws";
        }
        if lower.starts_with("gce:") {
            return "gcp";
        }
        if lower.starts_with("azure:") {
            return "azure";
        }
        if lower.starts_with("digitalocean:") {
            return "digitalocean";
        }
        if lower.starts_with("hcloud:") {
            return "hetzner";
        }
        if lower.starts_with("linode:") {
            return "linode";
        }
        if lower.starts_with("scaleway:") || lower.starts_with("scw:") {
            return "scaleway";
        }
        if lower.starts_with("oci:") {
            return "oci";
        }
        if lower.starts_with("kind:") {
            return "kind";
        }
        if lower.starts_with("k3s:") {
            return "k3s";
        }
        if lower.starts_with("minikube:") {
            return "minikube";
        }
        if lower.starts_with("talos:") {
            return "talos";
        }
    }

    if let Some(ctx) = context_name.map(str::trim).filter(|s| !s.is_empty()) {
        let lower = ctx.to_ascii_lowercase();
        if lower.starts_with("gke_") {
            return "gcp";
        }
        if lower.starts_with("arn:aws:eks:") || lower.ends_with(".eksctl.io") {
            return "aws";
        }
        if lower == "orbstack" || lower.starts_with("orbstack-") {
            return "orbstack";
        }
        if lower == "kind" || lower.starts_with("kind-") {
            return "kind";
        }
        if lower == "minikube" {
            return "minikube";
        }
        if lower == "docker-desktop" || lower == "docker-for-desktop" {
            return "docker-desktop";
        }
        if lower == "colima" || lower.starts_with("colima-") {
            return "colima";
        }
        if lower.starts_with("k3d-") {
            return "k3s";
        }
    }

    if let Some(url) = server_url.map(str::trim).filter(|s| !s.is_empty()) {
        let lower = url.to_ascii_lowercase();
        if lower.contains(".eks.amazonaws.com") || lower.contains(".amazonaws.com") {
            return "aws";
        }
        if lower.contains(".azmk8s.io") {
            return "azure";
        }
        if lower.contains(".k8s.ondigitalocean.com") {
            return "digitalocean";
        }
        if lower.contains("container.googleapis.com") || lower.contains(".gke.io") {
            return "gcp";
        }
        if lower.contains(".orb.local") {
            return "orbstack";
        }
        if lower.contains("://127.0.0.1")
            || lower.contains("://localhost")
            || lower.contains("://[::1]")
        {
            return "local";
        }
    }

    "unknown"
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn context_and_namespace_validators_reject_injection_and_invalid_labels() {
        assert_eq!(
            validate_k8s_context_name("  gke_proj_us-west1-a_vesper ").unwrap(),
            "gke_proj_us-west1-a_vesper"
        );
        assert_eq!(
            validate_k8s_context_name("arn:aws:eks:us-east-1:123456789012:cluster/prod").unwrap(),
            "arn:aws:eks:us-east-1:123456789012:cluster/prod"
        );
        for bad in [
            "",
            "   ",
            "-n",
            "--token=secret",
            "ctx\nnewline",
            "ctx\0nul",
        ] {
            assert!(
                validate_k8s_context_name(bad).is_err(),
                "expected bad context {bad:?} to fail"
            );
        }

        assert_eq!(validate_k8s_namespace("vesper").unwrap(), "vesper");
        assert_eq!(
            validate_k8s_namespace("kube-system").unwrap(),
            "kube-system"
        );
        for bad in ["", "-leading", "trailing-", "Upper", "a/b", "ns\0"] {
            assert!(
                validate_k8s_namespace(bad).is_err(),
                "expected bad namespace {bad:?} to fail"
            );
        }
    }

    #[test]
    fn provider_classifier_prefers_provider_id_then_context_then_server_url() {
        assert_eq!(
            classify_k8s_provider(
                Some("gce://my-proj/us-west1-a/gke-node-1"),
                Some("https://34.82.1.2"),
                Some("custom")
            ),
            "gcp"
        );
        assert_eq!(
            classify_k8s_provider(Some("aws:///us-east-1a/i-0123456789abcdef0"), None, None),
            "aws"
        );
        assert_eq!(
            classify_k8s_provider(
                Some(
                    "azure:///subscriptions/sub/resourceGroups/rg/providers/Microsoft.Compute/virtualMachineScaleSets/vmss"
                ),
                None,
                None
            ),
            "azure"
        );
        assert_eq!(
            classify_k8s_provider(
                None,
                Some("https://ABC123.gr7.us-west-2.eks.amazonaws.com"),
                Some("prod")
            ),
            "aws"
        );
        assert_eq!(
            classify_k8s_provider(None, Some("https://127.0.0.1:6443"), Some("orbstack")),
            "orbstack"
        );
        assert_eq!(
            classify_k8s_provider(None, Some("https://127.0.0.1:54321"), Some("dev")),
            "local"
        );
        assert_eq!(
            classify_k8s_provider(None, Some("https://10.0.0.10:6443"), Some("homelab")),
            "unknown"
        );
    }

    #[test]
    fn node_id_validator_and_sanitizer_bound_untrusted_payloads() {
        assert_eq!(validate_k8s_node_id("  macbook-1 ").unwrap(), "macbook-1");
        assert!(validate_k8s_node_id("").is_err());
        assert!(validate_k8s_node_id("node\n1").is_err());
        assert!(validate_k8s_node_id(&"a".repeat(129)).is_err());

        let pods = (0..(MAX_K8S_SNAPSHOT_PODS + 5))
            .map(|i| K8sPodSummary {
                namespace: "default".into(),
                name: format!("p-{i}"),
                phase: "Running".into(),
                ..Default::default()
            })
            .collect();
        let snap = sanitize_cluster_snapshot(K8sClusterSnapshot {
            provider: "gcp".into(),
            pods,
            warnings: vec!["é".repeat(MAX_K8S_SNAPSHOT_WARNING_CHARS + 40)],
            ..Default::default()
        });
        assert_eq!(snap.pods.len(), MAX_K8S_SNAPSHOT_PODS);
        assert_eq!(snap.total_pods, MAX_K8S_SNAPSHOT_PODS + 5);
        assert!(snap.truncated);
        assert!(snap.warnings[0].len() <= MAX_K8S_SNAPSHOT_WARNING_CHARS + 4);
    }
}
