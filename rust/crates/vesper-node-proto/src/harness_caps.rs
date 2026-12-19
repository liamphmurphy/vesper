//! Which harnesses a runner node can run, advertised as `harness:<name>`
//! capabilities (`harness:claude-code`, `harness:codex`, `harness:antigravity`,
//! `harness:local`).
//!
//! A node that advertises none (a microVM node, whose image carries every
//! harness, or a node from before these capabilities) may run any harness.
//! Callers drop the requirement when no live candidate advertises the harness,
//! so a harness nothing can run still fails with the CLI's own error rather
//! than waiting forever for a node.

/// Prefix of a harness capability.
pub const HARNESS_CAPABILITY_PREFIX: &str = "harness:";

/// The capability a node advertises when it can run `harness`.
#[must_use]
pub fn harness_capability(harness: &str) -> String {
    format!("{HARNESS_CAPABILITY_PREFIX}{}", harness.trim())
}

/// Whether `capabilities` lists which harnesses the node runs.
#[must_use]
pub fn advertises_harnesses(capabilities: &[String]) -> bool {
    capabilities
        .iter()
        .any(|c| c.trim().starts_with(HARNESS_CAPABILITY_PREFIX))
}

/// Whether `capabilities` name `harness` exactly.
#[must_use]
pub fn advertises_harness(capabilities: &[String], harness: &str) -> bool {
    let want = harness_capability(harness);
    capabilities
        .iter()
        .any(|c| c.trim().eq_ignore_ascii_case(&want))
}

/// Whether a node with `capabilities` may run `harness`: it lists `harness`,
/// or lists no harnesses at all. An empty `harness` needs nothing.
#[must_use]
pub fn harness_compatible(capabilities: &[String], harness: &str) -> bool {
    harness.trim().is_empty()
        || !advertises_harnesses(capabilities)
        || advertises_harness(capabilities, harness)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn caps(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn nodes_without_harness_capabilities_run_anything() {
        let microvm = caps(&["vm:mac", "backend:microvm"]);
        assert!(!advertises_harnesses(&microvm));
        assert!(harness_compatible(&microvm, "codex"));
    }

    #[test]
    fn nodes_with_harness_capabilities_run_only_those() {
        let pod = caps(&["bwrap", "harness:claude-code", "harness:local"]);
        assert!(harness_compatible(&pod, "claude-code"));
        assert!(harness_compatible(&pod, " Claude-Code "));
        assert!(!harness_compatible(&pod, "codex"));
        assert!(harness_compatible(&pod, ""));
        assert_eq!(harness_capability("codex"), "harness:codex");
    }
}
