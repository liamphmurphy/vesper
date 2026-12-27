//! An aside's turn inside its parent's run VM, so it reads the checkout the
//! parent's reply is working in. It runs like a guest process beside the
//! parent's turn (as a subagent does): in a scratch folder of its own,
//! `/workspace/.vesper-run/asides/<run_id>`, with `/workspace` as a read dir
//! and the aside's own identity, token, events and settlement. Only a VM
//! that is already up is joined; one is never booted for an aside, which
//! otherwise runs in its own VM as before.

use std::collections::HashMap;

use tokio_util::sync::CancellationToken;
use vesper_node_proto::PreparedTurnSpec;
use vesper_runner::engine::backend::ExecSpec;

use super::MicroVmNodeTurnExecutor;

/// Where an aside's turn runs in its parent's VM.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct MicroVmAside {
    /// The run whose VM it joins; every VM operation is keyed by it.
    pub parent_run_id: String,
    /// The scratch folder, relative to the guest's `/workspace`.
    pub exec_dir: String,
}

impl MicroVmAside {
    /// The guest path of the scratch folder.
    fn guest_dir(&self, workspace: &str) -> String {
        format!("{workspace}/{}", self.exec_dir)
    }
}

/// The VM process name of an aside's harness. Unique per turn: processes
/// that share a name share a cgroup, and the first to finish kills the rest
/// (here, the parent's own turn).
pub(super) fn process_name(turn_id: &str) -> String {
    format!("vesper-aside-{turn_id}")
}

impl MicroVmNodeTurnExecutor {
    /// The parent VM an aside's turn joins, with its scratch folder made;
    /// `None` when the turn isn't an aside's, or its parent's VM isn't up.
    pub(super) async fn aside_placement(&self, spec: &PreparedTurnSpec) -> Option<MicroVmAside> {
        let parent = vesper_node::turn_common::aside_parent_run(spec)?;
        if !self.mv.has_live_vm(parent).await {
            return None;
        }
        let aside = MicroVmAside {
            parent_run_id: parent.to_owned(),
            exec_dir: vesper_node::turn_common::aside_scratch_rel(&spec.run_id),
        };
        let dir = aside.guest_dir(&self.guest_workspace());
        match self
            .run_exec_capture(
                &CancellationToken::new(),
                parent,
                ExecSpec {
                    name: format!("aside-setup-{}", spec.turn_id),
                    argv: vec![
                        "sh".into(),
                        "-c".into(),
                        r#"rm -rf -- "$1" && mkdir -p -- "$1""#.into(),
                        "vesper-aside".into(),
                        dir,
                    ],
                    env: HashMap::new(),
                    dir: String::new(),
                    files: HashMap::new(),
                    networks: Vec::new(),
                },
                Some(30),
            )
            .await
        {
            Ok((0, _)) => Some(aside),
            Ok((code, out)) => {
                tracing::warn!(code, out = %out.trim(), "aside scratch in the parent VM; using the aside's own VM");
                None
            }
            Err(err) => {
                tracing::warn!(%err, "aside scratch in the parent VM; using the aside's own VM");
                None
            }
        }
    }

    /// Removes the aside's scratch folder, best effort, while the parent's
    /// VM is still up (a stopped one isn't booted for it; a later aside of
    /// the same run starts by clearing it anyway).
    pub(super) async fn remove_aside_scratch(&self, aside: &MicroVmAside, turn_id: &str) {
        if !self.mv.has_live_vm(&aside.parent_run_id).await {
            return;
        }
        let res = self
            .run_exec_capture(
                &CancellationToken::new(),
                &aside.parent_run_id,
                ExecSpec {
                    name: format!("aside-cleanup-{turn_id}"),
                    argv: vec![
                        "rm".into(),
                        "-rf".into(),
                        "--".into(),
                        aside.guest_dir(&self.guest_workspace()),
                    ],
                    env: HashMap::new(),
                    dir: String::new(),
                    files: HashMap::new(),
                    networks: Vec::new(),
                },
                Some(30),
            )
            .await;
        if !matches!(res, Ok((0, _))) {
            tracing::warn!(
                ?res,
                "could not remove an aside's scratch folder in its parent's VM"
            );
        }
    }

    fn guest_workspace(&self) -> String {
        vesper_runner::engine::backend::Backend::workspace_dir(self.mv.as_ref(), "")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aside_scratch_and_process_are_its_own() {
        let aside = MicroVmAside {
            parent_run_id: "p1".into(),
            exec_dir: vesper_node::turn_common::aside_scratch_rel("a1"),
        };
        assert_eq!(
            aside.guest_dir("/workspace"),
            "/workspace/.vesper-run/asides/a1"
        );
        // Relative, so the backend resolves it inside /workspace.
        assert_eq!(
            vesper_runner::engine::microvm_backend::resolve_workspace_dir(&aside.exec_dir)
                .unwrap_or_default(),
            "/workspace/.vesper-run/asides/a1"
        );
        assert_ne!(
            process_name("t1"),
            super::super::microvm_subagent::process_name("t1")
        );
        assert_ne!(process_name("t1"), process_name("t2"));
    }
}
