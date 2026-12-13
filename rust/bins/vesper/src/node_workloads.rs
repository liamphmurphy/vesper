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
use vesper_runner::engine::microvm_backend::MicroVm;

use crate::app_wiring::MicroVmCustomAppAdapter;

/// Executes managed non-turn workloads on a microVM-capable compute node.
pub struct MicroVmWorkloadHandler {
    mv: Arc<MicroVm>,
}

impl MicroVmWorkloadHandler {
    #[must_use]
    pub fn new(mv: Arc<MicroVm>) -> Self {
        Self { mv }
    }
}

impl WorkloadHandler for MicroVmWorkloadHandler {
    fn manage(
        &self,
        action: WorkloadAction,
        spec: WorkloadSpec,
    ) -> BoxNodeFuture<WorkloadStatusOutcome> {
        let mv = Arc::clone(&self.mv);
        Box::pin(async move {
            match spec.kind {
                WorkloadKind::Playground => handle_playground(&mv, action, &spec).await,
                WorkloadKind::DesktopVm => handle_desktop_vm(&mv, action, &spec).await,
                WorkloadKind::CustomApp => handle_custom_app(&mv, action, &spec).await,
                WorkloadKind::DevSession | WorkloadKind::TestEnvironment => {
                    let mut endpoints = BTreeMap::new();
                    for (idx, port) in spec.exposed_ports.iter().enumerate() {
                        if *port > 0 {
                            let key = if idx == 0 {
                                "primary".to_owned()
                            } else {
                                format!("port_{port}")
                            };
                            endpoints.insert(key, format!("127.0.0.1:{port}"));
                        }
                    }
                    let state = match action {
                        WorkloadAction::Start | WorkloadAction::Restart => WorkloadState::Running,
                        WorkloadAction::Stop => WorkloadState::Stopped,
                    };
                    WorkloadStatusOutcome {
                        state,
                        endpoints,
                        message: None,
                    }
                }
            }
        })
    }
}

async fn handle_playground(
    mv: &Arc<MicroVm>,
    action: WorkloadAction,
    spec: &WorkloadSpec,
) -> WorkloadStatusOutcome {
    let pg_id = spec
        .config
        .get("playground_id")
        .and_then(|v| v.as_str())
        .and_then(|s| Uuid::parse_str(s).ok())
        .or_else(|| {
            spec.config
                .get("chat_id")
                .and_then(|v| v.as_str())
                .and_then(|s| Uuid::parse_str(s).ok())
        })
        .or_else(|| spec.run_id.as_deref().and_then(|s| Uuid::parse_str(s).ok()));
    let Some(pg_id) = pg_id else {
        return WorkloadStatusOutcome {
            state: WorkloadState::Failed,
            endpoints: BTreeMap::new(),
            message: Some("playground workload missing playground_id/chat_id".to_owned()),
        };
    };

    let ctx = CancellationToken::new();
    match action {
        WorkloadAction::Stop => {
            if let Err(err) = mv.stop_playground(&ctx, pg_id).await {
                return WorkloadStatusOutcome {
                    state: WorkloadState::Failed,
                    endpoints: BTreeMap::new(),
                    message: Some(format!("stop playground: {err}")),
                };
            }
            WorkloadStatusOutcome {
                state: WorkloadState::Stopped,
                endpoints: BTreeMap::new(),
                message: None,
            }
        }
        WorkloadAction::Start | WorkloadAction::Restart => {
            if action == WorkloadAction::Restart {
                let _ = mv.stop_playground(&ctx, pg_id).await;
            }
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
            if endpoints.is_empty()
                && let Some(port) = spec
                    .config
                    .get("port")
                    .and_then(|v| v.as_u64())
                    .and_then(|p| u16::try_from(p).ok())
                && port > 0
            {
                endpoints.insert("http".to_owned(), format!("http://127.0.0.1:{port}"));
            }
            WorkloadStatusOutcome {
                state: WorkloadState::Running,
                endpoints,
                message: None,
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
