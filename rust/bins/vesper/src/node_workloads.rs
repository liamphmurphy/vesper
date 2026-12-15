//! Node Link workloads. A handle owns exactly one run's guest resources.
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use tokio::net::TcpListener;
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use vesper_customapps::customapps::{VmAppSpec, VmBackend as _};
use vesper_node::{BoxNodeFuture, WorkloadHandler, WorkloadStatusOutcome};
use vesper_proto::runner_node::{WorkloadAction, WorkloadKind, WorkloadSpec, WorkloadState};
use vesper_runner::engine::desktop_vm::DesktopVmBackend as _;
use vesper_runner::engine::microvm_backend::{MicroVm, path_join};
use vesper_runner::engine::playgrounds::{
    LivePlayground, PlaygroundGateway, validate_playground_spec,
};
use vesper_runner::engine::sandbox_shared::{
    PLAYGROUND_HOST, PlaygroundBackend, PlaygroundRun, PlaygroundSpec, StopFn,
};
use vesper_runner::testenv::Recipe;

use crate::app_wiring::MicroVmCustomAppAdapter;

mod terminal;

#[derive(PartialEq, Eq)]
struct Scope {
    workspace: Uuid,
    run: Uuid,
    chat: Uuid,
    handle: Uuid,
    kind: WorkloadKind,
}

impl Scope {
    fn parse(s: &WorkloadSpec) -> anyhow::Result<Self> {
        let workspace = Uuid::parse_str(&s.workspace_id)?;
        let run = Uuid::parse_str(s.run_id.as_deref().unwrap_or_default())?;
        let chat: Uuid = serde_json::from_value(s.config["chat_id"].clone())?;
        let handle: Uuid = serde_json::from_value(s.config["handle"].clone())?;
        let prefix = match s.kind {
            WorkloadKind::DevSession => "dev",
            WorkloadKind::Playground => "playground",
            WorkloadKind::TestEnvironment => "test",
            _ => anyhow::bail!("invalid workload kind"),
        };
        anyhow::ensure!(
            s.workload_id == format!("{prefix}:{chat}")
                && ![workspace, run, chat, handle].iter().any(Uuid::is_nil),
            "invalid workload scope"
        );
        Ok(Self {
            workspace,
            run,
            chat,
            handle,
            kind: s.kind,
        })
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Plan {
    /// The same scope is already running: report it.
    Reuse,
    /// Tear down whatever is held (if anything), then act.
    Replace,
}

/// Decides what a request does to what the node holds for the workload id. The control plane
/// forgets a workload's scope and handle on Stopped/Failed, node disconnect and its own
/// restart, so a newer request legitimately carries a new handle or run: it replaces the old
/// entry rather than being refused, and Stop always tears down what is held. Only a request from
/// another workspace is refused.
fn plan_transition(
    held: Option<&Scope>,
    action: WorkloadAction,
    requested: &Scope,
) -> anyhow::Result<Plan> {
    let Some(held) = held else {
        return Ok(Plan::Replace);
    };
    anyhow::ensure!(
        held.workspace == requested.workspace && held.kind == requested.kind,
        "workload belongs to a different workspace"
    );
    Ok(if action == WorkloadAction::Start && held == requested {
        Plan::Reuse
    } else {
        Plan::Replace
    })
}

struct Live {
    scope: Scope,
    outcome: WorkloadStatusOutcome,
    cancel: CancellationToken,
    services: Option<StopFn>,
    playground: Option<Uuid>,
    env: HashMap<String, String>,
    networks: Vec<String>,
}

impl Live {
    async fn stop(&mut self, mv: &MicroVm) -> anyhow::Result<()> {
        self.cancel.cancel();
        if let Some(stop) = self.services.take() {
            stop().await;
        }
        if let Some(id) = self.playground {
            mv.stop_playground(&CancellationToken::new(), id).await?;
        }
        Ok(())
    }
}

#[derive(Clone)]
pub struct MicroVmWorkloadHandler {
    mv: Arc<MicroVm>,
    cancel: CancellationToken,
    live: Arc<Mutex<HashMap<String, Live>>>,
    // Same-workload transitions serialize. Other runs can boot concurrently.
    locks: Arc<std::sync::Mutex<HashMap<String, std::sync::Weak<Mutex<()>>>>>,
}

impl MicroVmWorkloadHandler {
    pub fn new(mv: Arc<MicroVm>, cancel: CancellationToken) -> Self {
        let handler = Self {
            mv,
            cancel,
            live: Default::default(),
            locks: Default::default(),
        };
        let shutdown = handler.clone();
        tokio::spawn(async move {
            shutdown.cancel.cancelled().await;
            shutdown.stop_all().await;
        });
        handler
    }

    async fn stop_all(&self) {
        let entries = std::mem::take(&mut *self.live.lock().await);
        for (_, mut live) in entries {
            if let Err(err) = live.stop(&self.mv).await {
                tracing::warn!(%err,"stop node workload");
            }
        }
    }

    pub async fn environment(
        &self,
        workspace: &str,
        run: &str,
    ) -> (HashMap<String, String>, Vec<String>) {
        let mut env = HashMap::new();
        let mut networks = vec![];
        for live in self.live.lock().await.values() {
            if live.scope.workspace.to_string() == workspace
                && live.scope.run.to_string() == run
                && !live.cancel.is_cancelled()
            {
                env.extend(live.env.clone());
                networks.extend(live.networks.clone());
            }
        }
        (env, networks)
    }

    async fn transition(
        &self,
        action: WorkloadAction,
        s: &WorkloadSpec,
    ) -> anyhow::Result<WorkloadStatusOutcome> {
        let scope = Scope::parse(s)?;
        let id = &s.workload_id;
        let lock = {
            let mut locks = self.locks.lock().unwrap_or_else(|e| e.into_inner());
            locks.retain(|_, v| v.strong_count() > 0);
            let lock = locks
                .get(id)
                .and_then(std::sync::Weak::upgrade)
                .unwrap_or_default();
            locks.insert(id.clone(), Arc::downgrade(&lock));
            lock
        };
        let _guard = lock.lock().await;
        let previous = {
            let mut entries = self.live.lock().await;
            if plan_transition(entries.get(id).map(|old| &old.scope), action, &scope)?
                == Plan::Reuse
                && let Some(old) = entries.get(id)
            {
                return Ok(old.outcome.clone());
            }
            entries.remove(id)
        };
        if let Some(mut old) = previous
            && let Err(e) = old.stop(&self.mv).await
        {
            self.live.lock().await.insert(id.clone(), old);
            return Err(e);
        }
        if action == WorkloadAction::Stop {
            return Ok(WorkloadStatusOutcome {
                state: WorkloadState::Stopped,
                endpoints: BTreeMap::new(),
                message: None,
            });
        }
        let run = scope.run.to_string();
        anyhow::ensure!(
            !self.cancel.is_cancelled() && self.mv.has_workspace(&run).await?,
            "run workspace unavailable on this node"
        );
        let mut live = Live {
            scope,
            cancel: self.cancel.child_token(),
            outcome: WorkloadStatusOutcome {
                state: WorkloadState::Running,
                endpoints: BTreeMap::new(),
                message: None,
            },
            services: None,
            playground: None,
            env: HashMap::new(),
            networks: vec![],
        };
        let result = self.launch(&mut live, &s.config["payload"]).await;
        let mut entries = self.live.lock().await;
        if result.is_err() || live.cancel.is_cancelled() {
            drop(entries);
            live.stop(&self.mv).await?;
            result?;
            anyhow::bail!("workload cancelled");
        }
        let status = live.outcome.clone();
        entries.insert(id.clone(), live);
        Ok(status)
    }

    async fn launch(&self, live: &mut Live, payload: &serde_json::Value) -> anyhow::Result<()> {
        let run = live.scope.run.to_string();
        let token = live.scope.handle.to_string();
        let cancel = &live.cancel;
        if live.scope.kind == WorkloadKind::TestEnvironment {
            let mut recipe: Recipe = serde_json::from_value(payload.clone())?;
            recipe.validate()?;
            anyhow::ensure!(!recipe.is_empty(), "empty test recipe");
            if !recipe.nix_packages.is_empty() {
                let installed = self.mv.list_run_nix_packages(cancel, &run).await?;
                let missing = vesper_runner::engine::vm_deps::missing_nix_packages(
                    &recipe.nix_packages,
                    &installed,
                );
                for chunk in missing.chunks(10) {
                    self.mv
                        .install_nix_packages(cancel, &run, "", chunk, false)
                        .await
                        .map_err(|e| e.error)?;
                }
            }
            if !recipe.services.is_empty() {
                let key = Uuid::new_v4().simple().to_string();
                let (network, stop) = self
                    .mv
                    .start_services(cancel, &run, &key, &recipe.services, None)
                    .await?;
                live.services = Some(stop);
                live.networks.push(network);
                for service in recipe.services {
                    live.env.extend(service.expose);
                }
            }
            return Ok(());
        }
        let ln = TcpListener::bind(("127.0.0.1", 0)).await?;
        let port = ln.local_addr()?.port();
        let (name, router) = if live.scope.kind == WorkloadKind::Playground {
            let id: Uuid = serde_json::from_value(payload["id"].clone())?;
            let mut spec: PlaygroundSpec = serde_json::from_value(payload["spec"].clone())?;
            validate_playground_spec(&mut spec).map_err(anyhow::Error::msg)?;
            let pg = PlaygroundRun {
                id,
                run_id: run,
                spec: spec.clone(),
            };
            let addrs = self
                .mv
                .start_playground(cancel, pg, &|step| tracing::debug!(%id,step,"playground"))
                .await?;
            live.playground = Some(id);
            if !spec.openapi.is_empty() {
                spec.openapi = path_join(&spec.directory, &spec.openapi);
            }
            let gateway = Arc::new(PlaygroundGateway::new(None, vec![], self.mv.clone()));
            let mut pg = LivePlayground::new(id, spec, addrs);
            pg.token = token.clone();
            gateway.serve(port, pg);
            let base = format!("http://{PLAYGROUND_HOST}:{port}");
            live.env.insert(
                "PLAYGROUND_ENTER_URL".into(),
                format!("{base}/__vesper/enter?token={token}"),
            );
            live.env.insert("PLAYGROUND_TOKEN".into(), token);
            live.env.insert("PLAYGROUND_URL".into(), base);
            live.networks.push(self.mv.playground_network(id));
            ("http", gateway.handler(port))
        } else {
            (
                "pty",
                terminal::router(
                    self.clone(),
                    live.scope.workspace,
                    run,
                    token,
                    cancel.clone(),
                ),
            )
        };
        let end = cancel.clone();
        tokio::spawn(async move {
            let _ = axum::serve(ln, router)
                .with_graceful_shutdown(end.cancelled_owned())
                .await;
        });
        live.outcome
            .endpoints
            .insert(name.into(), format!("127.0.0.1:{port}"));
        Ok(())
    }
}

impl WorkloadHandler for MicroVmWorkloadHandler {
    /// The control plane forgets this node's scopes and handles when the link drops, so nothing
    /// could reach (or reap) what is still running: stop it.
    fn disconnected(&self) -> BoxNodeFuture<()> {
        let handler = self.clone();
        Box::pin(async move { handler.stop_all().await })
    }

    fn manage(
        &self,
        action: WorkloadAction,
        spec: WorkloadSpec,
    ) -> BoxNodeFuture<WorkloadStatusOutcome> {
        let handler = self.clone();
        Box::pin(async move {
            match spec.kind {
                WorkloadKind::DesktopVm => handle_desktop_vm(&handler.mv, action, &spec).await,
                WorkloadKind::CustomApp => handle_custom_app(&handler.mv, action, &spec).await,
                _ => handler
                    .transition(action, &spec)
                    .await
                    .unwrap_or_else(|err| WorkloadStatusOutcome {
                        state: WorkloadState::Failed,
                        endpoints: BTreeMap::new(),
                        message: Some(err.to_string()),
                    }),
            }
        })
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

    fn scope(workspace: Uuid, run: Uuid, handle: Uuid) -> Scope {
        Scope {
            workspace,
            run,
            chat: Uuid::from_u128(3),
            handle,
            kind: WorkloadKind::DevSession,
        }
    }

    #[test]
    fn stop_and_restart_with_a_new_handle_replace_what_the_node_holds() {
        let ws = Uuid::from_u128(1);
        let held = scope(ws, Uuid::from_u128(2), Uuid::from_u128(10));
        let fresh = scope(ws, Uuid::from_u128(2), Uuid::from_u128(11));
        let new_run = scope(ws, Uuid::from_u128(5), Uuid::from_u128(12));
        assert_eq!(
            plan_transition(Some(&held), WorkloadAction::Stop, &fresh).unwrap(),
            Plan::Replace
        );
        assert_eq!(
            plan_transition(Some(&held), WorkloadAction::Stop, &new_run).unwrap(),
            Plan::Replace
        );
        assert_eq!(
            plan_transition(Some(&held), WorkloadAction::Start, &fresh).unwrap(),
            Plan::Replace
        );
        assert_eq!(
            plan_transition(Some(&held), WorkloadAction::Restart, &held).unwrap(),
            Plan::Replace
        );
        assert_eq!(
            plan_transition(None, WorkloadAction::Start, &fresh).unwrap(),
            Plan::Replace
        );
    }

    #[test]
    fn start_with_the_same_scope_is_idempotent() {
        let ws = Uuid::from_u128(1);
        let held = scope(ws, Uuid::from_u128(2), Uuid::from_u128(10));
        let same = scope(ws, Uuid::from_u128(2), Uuid::from_u128(10));
        assert_eq!(
            plan_transition(Some(&held), WorkloadAction::Start, &same).unwrap(),
            Plan::Reuse
        );
    }

    #[test]
    fn another_workspace_cannot_touch_the_entry() {
        let held = scope(Uuid::from_u128(1), Uuid::from_u128(2), Uuid::from_u128(10));
        let other = scope(Uuid::from_u128(9), Uuid::from_u128(2), Uuid::from_u128(10));
        assert!(plan_transition(Some(&held), WorkloadAction::Stop, &other).is_err());
        assert!(plan_transition(Some(&held), WorkloadAction::Start, &other).is_err());
    }
}
