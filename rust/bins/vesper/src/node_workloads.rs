//! Node-side [`WorkloadHandler`] backed by [`MicroVm`] for executing
//! `ServerFrame::ManageWorkload` (`Playground`, `CustomApp`, `DesktopVm`).

use std::collections::BTreeMap;
use std::sync::Arc;

use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use vesper_customapps::customapps::{VmAppSpec, VmBackend as _};
use vesper_node::{BoxNodeFuture, WorkloadHandler, WorkloadStatusOutcome};
use vesper_proto::runner_node::{WorkloadAction, WorkloadKind, WorkloadSpec, WorkloadState};
use vesper_runner::engine::desktop_vm::DesktopVmBackend as _;
use vesper_runner::engine::execution::Ctx;
use vesper_runner::engine::microvm_backend::MicroVm;
use vesper_runner::engine::runner_lifecycle::Runner;

use crate::app_wiring::MicroVmCustomAppAdapter;

/// Executes managed non-turn workloads on a microVM-capable compute node.
pub struct MicroVmWorkloadHandler {
    mv: Arc<MicroVm>,
    /// Owns the playground gateway ports and launch path; without it playgrounds can't start.
    runner: Option<Arc<Runner>>,
    /// Ends with the process; the gateway port listeners live under it.
    cancel: CancellationToken,
}

impl MicroVmWorkloadHandler {
    #[must_use]
    pub fn new(mv: Arc<MicroVm>, runner: Option<Arc<Runner>>, cancel: CancellationToken) -> Self {
        Self { mv, runner, cancel }
    }
}

/// The outcome for a Start/Restart this node can't carry out, or `None` when it can try.
/// Never claims Running for something that wasn't launched.
fn unsupported_launch(
    kind: WorkloadKind,
    action: WorkloadAction,
    has_runner: bool,
) -> Option<WorkloadStatusOutcome> {
    if action == WorkloadAction::Stop {
        return None;
    }
    let label = match kind {
        WorkloadKind::DevSession => "dev session",
        WorkloadKind::TestEnvironment => "test environment",
        WorkloadKind::Playground if !has_runner => "playground",
        _ => return None,
    };
    Some(WorkloadStatusOutcome {
        state: WorkloadState::Failed,
        endpoints: BTreeMap::new(),
        message: Some(format!("{label} launch isn't supported on this node")),
    })
}

impl WorkloadHandler for MicroVmWorkloadHandler {
    fn manage(
        &self,
        action: WorkloadAction,
        spec: WorkloadSpec,
    ) -> BoxNodeFuture<WorkloadStatusOutcome> {
        let mv = Arc::clone(&self.mv);
        let runner = self.runner.clone();
        let cancel = self.cancel.clone();
        Box::pin(async move {
            if let Some(out) = unsupported_launch(spec.kind, action, runner.is_some()) {
                return out;
            }
            match spec.kind {
                WorkloadKind::Playground => {
                    handle_playground(&mv, runner.as_ref(), &cancel, action, &spec).await
                }
                WorkloadKind::DesktopVm => handle_desktop_vm(&mv, action, &spec).await,
                WorkloadKind::CustomApp => handle_custom_app(&mv, action, &spec).await,
                WorkloadKind::DevSession | WorkloadKind::TestEnvironment => {
                    // Only Stop reaches here: nothing was ever launched for these.
                    WorkloadStatusOutcome {
                        state: WorkloadState::Stopped,
                        endpoints: BTreeMap::new(),
                        message: None,
                    }
                }
            }
        })
    }
}

fn failed(message: String) -> WorkloadStatusOutcome {
    WorkloadStatusOutcome {
        state: WorkloadState::Failed,
        endpoints: BTreeMap::new(),
        message: Some(message),
    }
}

async fn handle_playground(
    mv: &Arc<MicroVm>,
    runner: Option<&Arc<Runner>>,
    cancel: &CancellationToken,
    action: WorkloadAction,
    spec: &WorkloadSpec,
) -> WorkloadStatusOutcome {
    let uuid_at = |s: Option<&str>| s.and_then(|s| Uuid::parse_str(s).ok());
    let chat_id = uuid_at(spec.config.get("chat_id").and_then(|v| v.as_str()));
    let pg_id = uuid_at(spec.config.get("playground_id").and_then(|v| v.as_str()))
        .or(chat_id)
        .or_else(|| uuid_at(spec.run_id.as_deref()));
    let Some(pg_id) = pg_id else {
        return failed("playground workload missing playground_id/chat_id".to_owned());
    };
    let ctx = Ctx::new(cancel.clone());
    match action {
        WorkloadAction::Stop => {
            if let (Some(runner), Some(chat_id), Some(ws)) =
                (runner, chat_id, uuid_at(Some(spec.workspace_id.as_str())))
                && let Err(err) = runner.stop_playground_for_node(&ctx, ws, chat_id).await
            {
                return failed(format!("stop playground: {err}"));
            }
            if let Err(err) = mv.stop_playground(&ctx.cancel, pg_id).await {
                return failed(format!("stop playground: {err}"));
            }
            WorkloadStatusOutcome {
                state: WorkloadState::Stopped,
                endpoints: BTreeMap::new(),
                message: None,
            }
        }
        WorkloadAction::Start | WorkloadAction::Restart => {
            // `unsupported_launch` guarantees a runner here.
            let Some(runner) = runner else {
                return failed("playground launch isn't supported on this node".to_owned());
            };
            let (Some(chat_id), Some(ws)) = (chat_id, uuid_at(Some(spec.workspace_id.as_str())))
            else {
                return failed("playground workload missing chat_id/workspace_id".to_owned());
            };
            match runner
                .launch_playground_for_node(&ctx, ws, chat_id, action == WorkloadAction::Restart)
                .await
            {
                Ok(port) => WorkloadStatusOutcome {
                    state: WorkloadState::Running,
                    endpoints: BTreeMap::from([(
                        "http".to_owned(),
                        format!("http://127.0.0.1:{port}"),
                    )]),
                    message: None,
                },
                Err(err) => failed(err),
            }
        }
    }
}

async fn handle_desktop_vm(
    mv: &Arc<MicroVm>,
    action: WorkloadAction,
    spec: &WorkloadSpec,
) -> WorkloadStatusOutcome {
    let Some(mgr) = mv.desktop_vm_manager() else {
        return WorkloadStatusOutcome {
            state: WorkloadState::Failed,
            endpoints: BTreeMap::new(),
            message: Some("desktop VM manager not enabled on this node".to_owned()),
        };
    };
    let desktop_id = spec
        .config
        .get("desktop_id")
        .and_then(|v| v.as_str())
        .map(str::to_owned)
        .unwrap_or_else(|| {
            spec.workload_id
                .strip_prefix("desktop:")
                .unwrap_or(&spec.workload_id)
                .to_owned()
        });
    match action {
        WorkloadAction::Start => match mgr.start_desktop(&desktop_id).await {
            Ok(info) => WorkloadStatusOutcome {
                state: WorkloadState::Running,
                endpoints: BTreeMap::new(),
                message: Some(format!("desktop {} {:?}", info.id, info.state)),
            },
            Err(err) => WorkloadStatusOutcome {
                state: WorkloadState::Failed,
                endpoints: BTreeMap::new(),
                message: Some(err.to_string()),
            },
        },
        WorkloadAction::Restart => {
            let _ = mgr.stop_desktop(&desktop_id).await;
            match mgr.start_desktop(&desktop_id).await {
                Ok(info) => WorkloadStatusOutcome {
                    state: WorkloadState::Running,
                    endpoints: BTreeMap::new(),
                    message: Some(format!("desktop {} {:?}", info.id, info.state)),
                },
                Err(err) => WorkloadStatusOutcome {
                    state: WorkloadState::Failed,
                    endpoints: BTreeMap::new(),
                    message: Some(err.to_string()),
                },
            }
        }
        WorkloadAction::Stop => match mgr.stop_desktop(&desktop_id).await {
            Ok(_) => WorkloadStatusOutcome {
                state: WorkloadState::Stopped,
                endpoints: BTreeMap::new(),
                message: None,
            },
            Err(err) => WorkloadStatusOutcome {
                state: WorkloadState::Failed,
                endpoints: BTreeMap::new(),
                message: Some(err.to_string()),
            },
        },
    }
}

async fn handle_custom_app(
    mv: &Arc<MicroVm>,
    action: WorkloadAction,
    spec: &WorkloadSpec,
) -> WorkloadStatusOutcome {
    let adapter = MicroVmCustomAppAdapter(Arc::clone(mv));
    let app_id = spec
        .config
        .get("app_id")
        .and_then(|v| v.as_str())
        .and_then(|s| Uuid::parse_str(s).ok())
        .or_else(|| {
            spec.workload_id
                .strip_prefix("customapp:")
                .and_then(|s| Uuid::parse_str(s).ok())
        });
    let Some(app_id) = app_id else {
        return WorkloadStatusOutcome {
            state: WorkloadState::Failed,
            endpoints: BTreeMap::new(),
            message: Some("custom app workload missing app_id".to_owned()),
        };
    };
    let slug = spec
        .config
        .get("slug")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_owned();
    match action {
        WorkloadAction::Stop => match adapter.stop_app_vm(app_id).await {
            Ok(()) => WorkloadStatusOutcome {
                state: WorkloadState::Stopped,
                endpoints: BTreeMap::new(),
                message: None,
            },
            Err(err) => WorkloadStatusOutcome {
                state: WorkloadState::Failed,
                endpoints: BTreeMap::new(),
                message: Some(err),
            },
        },
        WorkloadAction::Start | WorkloadAction::Restart => {
            if action == WorkloadAction::Restart {
                let app_spec = VmAppSpec {
                    app_id,
                    slug,
                    ..VmAppSpec::default()
                };
                if let Err(err) = adapter.restart_app_vm(app_spec).await {
                    return WorkloadStatusOutcome {
                        state: WorkloadState::Failed,
                        endpoints: BTreeMap::new(),
                        message: Some(err),
                    };
                }
            }
            let status = adapter.app_vm_status(app_id);
            let mut endpoints = BTreeMap::new();
            for (idx, port) in spec.exposed_ports.iter().enumerate() {
                if *port > 0 {
                    let key = if idx == 0 {
                        "http".to_owned()
                    } else {
                        format!("port_{port}")
                    };
                    endpoints.insert(key, format!("http://127.0.0.1:{port}"));
                }
            }
            WorkloadStatusOutcome {
                state: if status.available {
                    WorkloadState::Running
                } else {
                    WorkloadState::Stopped
                },
                endpoints,
                message: None,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launches_nothing_claims_nothing() {
        for kind in [WorkloadKind::DevSession, WorkloadKind::TestEnvironment] {
            for action in [WorkloadAction::Start, WorkloadAction::Restart] {
                for has_runner in [false, true] {
                    let out = unsupported_launch(kind, action, has_runner).expect("unsupported");
                    assert_eq!(out.state, WorkloadState::Failed);
                    assert!(out.message.unwrap().contains("launch isn't supported"));
                }
            }
            assert!(unsupported_launch(kind, WorkloadAction::Stop, false).is_none());
        }
    }

    #[test]
    fn playground_needs_a_runner_to_start() {
        let out = unsupported_launch(WorkloadKind::Playground, WorkloadAction::Start, false)
            .expect("no runner");
        assert_eq!(out.state, WorkloadState::Failed);
        assert_eq!(
            out.message.as_deref(),
            Some("playground launch isn't supported on this node")
        );
        assert!(
            unsupported_launch(WorkloadKind::Playground, WorkloadAction::Restart, true).is_none()
        );
        assert!(
            unsupported_launch(WorkloadKind::Playground, WorkloadAction::Stop, false).is_none()
        );
    }
}
