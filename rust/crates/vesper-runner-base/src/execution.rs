//! Per-chat execution backends: where a chat turn runs.
//!
//! A chat turn runs in a sandbox ([`BACKEND_MICROVM`]) unless it was started
//! by the person's own message in a chat set to run on their machine
//! ([`BACKEND_HOST`], or [`BACKEND_CONTAINED`]: on that machine inside a
//! kernel sandbox), through an enrolled host runner node. Every other
//! run (scheduled tasks, workflows, research, evals, …) is always microVM.
//! A run's backend is frozen in its resolved spec's harness options
//! ([`OPTION_ISOLATION`]); a missing or unknown value means microVM, so
//! nothing widens access by accident.
//!
//! See Knowledge: Architecture/Per-chat execution backends: opt-in host runner.

use std::time::Duration;

use serde_json::Value;
pub use vesper_node_proto::{
    ISOLATION_CONTAINED as BACKEND_CONTAINED, ISOLATION_HOST as BACKEND_HOST,
    ISOLATION_MICROVM as BACKEND_MICROVM, is_host_class, isolation_class, normalize_isolation,
};

/// Harness option naming where a run executes (`microvm`, `host` or
/// `contained`).
pub const OPTION_ISOLATION: &str = "isolation";
/// Harness option pinning a host run to one host runner node.
pub const OPTION_HOST_NODE: &str = "host_node_id";
/// Harness option with a host run's tool approval mode.
pub const OPTION_HOST_APPROVALS: &str = "host_approval_mode";

/// Host tool calls that change things wait for the person's approval.
pub const APPROVAL_PROMPT: &str = "prompt";
/// Safe host tool calls are auto-approved via deterministic rules and a fast
/// classifier; risky or uncertain calls escalate to the person.
pub const APPROVAL_AUTO: &str = "auto";
/// Host tool calls run without asking.
pub const APPROVAL_YOLO: &str = "yolo";

/// How long a host tool call waits for the person's live approval.
pub const HOST_APPROVAL_WAIT: Duration = Duration::from_secs(600);
/// The approval wait a host turn's tool hook gets (the harness adds its own
/// margin on top).
pub const HOST_APPROVAL_HOOK_SECS: u64 = 600;

/// Lifecycle reason recorded when a segment ends because its backend changed.
pub const SEGMENT_REASON_BACKEND_CHANGED: &str = "execution_backend_changed";

/// Normalizes an approval mode: `yolo`, `auto`, else `prompt`.
pub fn normalize_approval_mode(raw: &str) -> &'static str {
    let trimmed = raw.trim();
    if trimmed.eq_ignore_ascii_case(APPROVAL_YOLO) {
        APPROVAL_YOLO
    } else if trimmed.eq_ignore_ascii_case(APPROVAL_AUTO) {
        APPROVAL_AUTO
    } else {
        APPROVAL_PROMPT
    }
}

/// Where a run executes, read from its resolved spec's harness options.
/// Missing or unknown means [`BACKEND_MICROVM`].
pub fn run_isolation(resolved_spec: &Value) -> &'static str {
    normalize_isolation(spec_option(resolved_spec, OPTION_ISOLATION).unwrap_or_default())
}

/// The host node a host run is pinned to, if any.
pub fn run_host_node(resolved_spec: &Value) -> Option<&str> {
    spec_option(resolved_spec, OPTION_HOST_NODE)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

/// A host run's approval mode (prompt unless the spec says yolo).
pub fn run_host_approval_mode(resolved_spec: &Value) -> &'static str {
    normalize_approval_mode(spec_option(resolved_spec, OPTION_HOST_APPROVALS).unwrap_or_default())
}

fn spec_option<'a>(resolved_spec: &'a Value, key: &str) -> Option<&'a str> {
    resolved_spec
        .get("harness_options")
        .and_then(|o| o.get(key))
        .and_then(Value::as_str)
}

/// Whether a runner node is host-class: it advertises the `host` backend.
/// Every other node is microVM-class.
pub fn node_is_host(backends: &[String]) -> bool {
    backends
        .iter()
        .any(|b| b.trim().eq_ignore_ascii_case(BACKEND_HOST))
}

/// The isolation class a node serves.
pub fn node_isolation(backends: &[String]) -> &'static str {
    if node_is_host(backends) {
        BACKEND_HOST
    } else {
        BACKEND_MICROVM
    }
}

// System-message markers. The Mac app renders these as markers, so keep the
// text exactly.

/// "Switched to host · {node}"
pub fn marker_switched_to_host(node: &str) -> String {
    format!("Switched to host · {node}")
}

/// "Switched to host · {node} · approved by you"
pub fn marker_switched_to_host_approved(node: &str) -> String {
    format!("Switched to host · {node} · approved by you")
}

/// "Switched to sandboxed host · {node}"
pub fn marker_switched_to_contained(node: &str) -> String {
    format!("Switched to sandboxed host · {node}")
}

/// "Switched to sandboxed host · {node} · approved by you"
pub fn marker_switched_to_contained_approved(node: &str) -> String {
    format!("Switched to sandboxed host · {node} · approved by you")
}

/// "Switched to microVM"
pub const MARKER_SWITCHED_TO_MICROVM: &str = "Switched to microVM";

/// "Switched to microVM · by {persona}"
pub fn marker_switched_to_microvm_by(persona: &str) -> String {
    format!("Switched to microVM · by {persona}")
}

/// "Following the Space default ({backend})"
pub fn marker_following_space_default(backend: &str) -> String {
    format!("Following the Space default ({backend})")
}

/// "Host request refused · Space is locked"
pub const MARKER_HOST_REFUSED_LOCKED: &str = "Host request refused · Space is locked";

/// "Ran in microVM instead · {node} was offline"
pub fn marker_ran_in_microvm_instead(node: &str) -> String {
    format!("Ran in microVM instead · {node} was offline")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn run_isolation_defaults_to_microvm() {
        assert_eq!(run_isolation(&json!({})), BACKEND_MICROVM);
        assert_eq!(
            run_isolation(&json!({"harness_options": {}})),
            BACKEND_MICROVM
        );
        assert_eq!(
            run_isolation(&json!({"harness_options": {"isolation": "weird"}})),
            BACKEND_MICROVM
        );
        assert_eq!(
            run_isolation(&json!({"harness_options": {"isolation": " Host "}})),
            BACKEND_HOST
        );
        let contained = json!({"harness_options": {"isolation": "contained"}});
        assert_eq!(run_isolation(&contained), BACKEND_CONTAINED);
        assert!(is_host_class(run_isolation(&contained)));
        assert_eq!(isolation_class(run_isolation(&contained)), BACKEND_HOST);
        assert_eq!(
            run_host_node(&json!({"harness_options": {"host_node_id": "mbp"}})),
            Some("mbp")
        );
        assert_eq!(
            run_host_node(&json!({"harness_options": {"host_node_id": ""}})),
            None
        );
        assert_eq!(run_host_approval_mode(&json!({})), APPROVAL_PROMPT);
        assert_eq!(
            run_host_approval_mode(&json!({"harness_options": {"host_approval_mode": "auto"}})),
            APPROVAL_AUTO
        );
        assert_eq!(
            run_host_approval_mode(&json!({"harness_options": {"host_approval_mode": " AUTO "}})),
            APPROVAL_AUTO
        );
        assert_eq!(
            run_host_approval_mode(&json!({"harness_options": {"host_approval_mode": "yolo"}})),
            APPROVAL_YOLO
        );
    }

    #[test]
    fn node_class_follows_backends() {
        assert!(node_is_host(&["HOST".to_owned()]));
        assert!(!node_is_host(&["microvm".to_owned(), "docker".to_owned()]));
        assert_eq!(node_isolation(&[]), BACKEND_MICROVM);
    }

    #[test]
    fn markers_keep_their_exact_text() {
        assert_eq!(marker_switched_to_host("MBP"), "Switched to host · MBP");
        assert_eq!(
            marker_switched_to_host_approved("MBP"),
            "Switched to host · MBP · approved by you"
        );
        assert_eq!(
            marker_switched_to_contained("MBP"),
            "Switched to sandboxed host · MBP"
        );
        assert_eq!(
            marker_switched_to_contained_approved("MBP"),
            "Switched to sandboxed host · MBP · approved by you"
        );
        assert_eq!(
            marker_switched_to_microvm_by("Ada"),
            "Switched to microVM · by Ada"
        );
        assert_eq!(
            marker_following_space_default("host"),
            "Following the Space default (host)"
        );
        assert_eq!(
            marker_ran_in_microvm_instead("MBP"),
            "Ran in microVM instead · MBP was offline"
        );
    }
}
