//! Checkpoint ref naming helpers, ported from `server/internal/pushreq/refs.go`.

/// Holds the refs Vesper pushes on its own behalf: checkpoints of a run's
/// unsaved work and commits staged for the person's approval.
pub const CHECKPOINT_REF_PREFIX: &str = "refs/vesper/checkpoints/";

/// The branch namespace Vesper pushed these to before [`CHECKPOINT_REF_PREFIX`].
pub const LEGACY_CHECKPOINT_PREFIX: &str = "vesper-checkpoint/";

/// Lists where a stored checkpoint or staging name may be on the remote, most
/// likely first.
pub fn checkpoint_refs(name: &str) -> Vec<String> {
    if name.starts_with("refs/") {
        return vec![name.to_owned()];
    }
    let mut refs = vec![format!("refs/heads/{name}")];
    if let Some(rest) = name.strip_prefix(LEGACY_CHECKPOINT_PREFIX) {
        refs.push(format!("{CHECKPOINT_REF_PREFIX}{rest}"));
    }
    refs
}
