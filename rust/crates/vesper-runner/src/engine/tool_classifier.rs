//! Control-plane dual-path tool classifier for `host_approval_mode = "auto"`.
//!
//! - **Path A (Control Plane HTTP):** Calls the workspace's local model (`fast`,
//!   then `default`) directly in-process via [`localmodel::Client`] with zero
//!   runner slots. Mandatory when `local_only` is set or the chat uses the
//!   `local` harness.
//! - **Path B (Node Link sidecar lane):** Dispatches [`ServerFrame::ClassifyTool`]
//!   over [`NodeLeaseCoordinator::classify_tool`] to the turn's active node (or
//!   a capable connected node) using the chat harness's fast tier.
//!
//! Default routing is [`ClassifierPreference::HarnessFastFirst`]: tries Path B
//! first (falling back to Path A only if no capable node is connected) and fails
//! closed to a human approval card on any escalation, timeout, parse error, or
//! unavailable backend.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use sqlx::PgPool;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_core::secrets::SecretBox;
use vesper_harness::agentdef::{EXPLORER_AGENT, HARNESSES, SUBAGENT_TIER_FAST, caps_of};
use vesper_node_proto::{ClassifyToolRequest, PreparedCredentialBundle};
use vesper_realtime::node_lease::NodeLeaseCoordinator;
use vesper_runner_base::chatmodels::{
    SecretReader, decode_subagent_tier_rules, resolve_subagent_from_models,
};
use vesper_runner_base::localmodel::{self, ChatCompletionRequest, ChatMessage};
use vesper_runner_base::policy::tool_classifier::{
    CLASSIFIER_SYSTEM_PROMPT, CLASSIFIER_TIMEOUT, ClassifierPreference, ClassifierRequest,
    ClassifierVerdict, ToolClassifierBackend, build_classifier_prompt, parse_classifier_response,
};
use vesper_runner_base::store::runner as qr;

use crate::engine::prepare::populate_harness_credentials_into;

struct PoolSecretReader {
    pool: PgPool,
    secret_box: Option<Arc<SecretBox>>,
}

impl SecretReader for PoolSecretReader {
    fn reveal<'a>(
        &'a self,
        workspace_id: Uuid,
        name: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<String, AppError>> + Send + 'a>> {
        Box::pin(async move {
            let svc = vesper_db::secrets::Service::new(self.pool.clone(), self.secret_box.clone());
            svc.reveal(workspace_id, name).await
        })
    }
}

/// Dual-path control-plane classifier wired onto [`crate::runs::Service`].
#[derive(Clone)]
pub struct ControlPlaneToolClassifier {
    pool: PgPool,
    node_leases: Arc<NodeLeaseCoordinator>,
    secret_box: Arc<RwLock<Option<Arc<SecretBox>>>>,
    preference: ClassifierPreference,
    timeout: Duration,
}

impl ControlPlaneToolClassifier {
    #[must_use]
    pub fn new(
        pool: PgPool,
        node_leases: Arc<NodeLeaseCoordinator>,
        secret_box: Arc<RwLock<Option<Arc<SecretBox>>>>,
    ) -> Self {
        Self {
            pool,
            node_leases,
            secret_box,
            preference: ClassifierPreference::default(),
            timeout: CLASSIFIER_TIMEOUT,
        }
    }

    #[must_use]
    pub fn with_preference(mut self, preference: ClassifierPreference) -> Self {
        self.preference = preference;
        self
    }

    #[must_use]
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    fn current_secret_box(&self) -> Option<Arc<SecretBox>> {
        self.secret_box
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Path A: in-process HTTP call to the workspace's `fast` (then `default`)
    /// local model. Returns `None` when no local model is configured.
    async fn classify_local(&self, req: &ClassifierRequest) -> Option<ClassifierVerdict> {
        let svc = localmodel::Service {
            pool: self.pool.clone(),
            secret_box: self.current_secret_box(),
            http: None,
            apple_foundation_token: None,
        };
        let resolved = match svc.resolve_local_model(req.workspace_id, "fast").await {
            Ok(v) => Ok(v),
            Err(_) => svc.resolve_local_model(req.workspace_id, "default").await,
        };
        let Ok((prov, model, api_key)) = resolved else {
            return None;
        };
        let prompt = build_classifier_prompt(req);
        let completion_req = ChatCompletionRequest {
            base_url: prov.base_url,
            api_key,
            model: model.clone(),
            messages: vec![
                ChatMessage {
                    role: "system".into(),
                    content: CLASSIFIER_SYSTEM_PROMPT.into(),
                    ..ChatMessage::default()
                },
                ChatMessage {
                    role: "user".into(),
                    content: prompt,
                    ..ChatMessage::default()
                },
            ],
            ..ChatCompletionRequest::default()
        };
        let cancel = CancellationToken::new();
        let client = localmodel::Client::new(None);
        let res = tokio::time::timeout(
            self.timeout,
            client.chat_completion_stream(&completion_req, &mut |_| {}, &cancel),
        )
        .await;
        Some(match res {
            Ok(Ok(out)) => verdict_from_raw(&out.content, &model),
            Ok(Err(err)) => {
                tracing::debug!(err = %err, model = %model, "local tool classifier failed");
                ClassifierVerdict::escalate("error", "Local tool classifier failed", model)
            }
            Err(_) => {
                cancel.cancel();
                ClassifierVerdict::escalate("timeout", "Local tool classifier timed out", model)
            }
        })
    }

    /// Path B: Node Link sidecar lane on the active turn's node (or any capable
    /// connected node) using the chat harness's fast tier. Returns `None` when
    /// no connected node advertises `tool_classifier` for the harness.
    async fn classify_via_node(&self, req: &ClassifierRequest) -> Option<ClassifierVerdict> {
        let harness = if req.harness.trim().is_empty() {
            HARNESSES[0]
        } else {
            req.harness.trim()
        };
        let node_id = self.node_leases.pick_tool_classifier_node(
            req.workspace_id,
            &req.run_id.to_string(),
            harness,
        )?;

        let rules = match qr::workspace_runner_settings(&self.pool, req.workspace_id).await {
            Ok(Some(cfg)) => decode_subagent_tier_rules(
                &serde_json::to_vec(&cfg.subagent_tier_models).unwrap_or_default(),
            ),
            _ => Default::default(),
        };
        let fast = resolve_subagent_from_models(
            harness,
            &req.run_model,
            "",
            EXPLORER_AGENT,
            SUBAGENT_TIER_FAST,
            "",
            &[],
            &rules.for_harness(harness),
        );
        let model = if fast.model.trim().is_empty() {
            req.run_model.trim().to_owned()
        } else {
            fast.model
        };
        let effort = if fast.effort.is_empty() {
            "low".to_owned()
        } else {
            fast.effort
        };

        let mut credentials = PreparedCredentialBundle::default();
        let reader: Arc<dyn SecretReader> = Arc::new(PoolSecretReader {
            pool: self.pool.clone(),
            secret_box: self.current_secret_box(),
        });
        if let Err(err) = populate_harness_credentials_into(
            Some(&reader),
            req.workspace_id,
            harness,
            &mut credentials,
        )
        .await
        {
            tracing::debug!(err = %err, harness, "classifier credential lookup failed");
        }

        let rpc_req = ClassifyToolRequest {
            request_id: Uuid::new_v4().to_string(),
            run_id: req.run_id.to_string(),
            harness: harness.to_owned(),
            model: model.clone(),
            effort,
            system_prompt: CLASSIFIER_SYSTEM_PROMPT.to_owned(),
            user_prompt: build_classifier_prompt(req),
            timeout_ms: u64::try_from(self.timeout.as_millis()).unwrap_or(7_000),
            credentials,
        };

        Some(
            match self
                .node_leases
                .classify_tool(&node_id, rpc_req, self.timeout)
                .await
            {
                Ok(res) if res.ok => {
                    let used = if res.model_used.trim().is_empty() {
                        model
                    } else {
                        res.model_used
                    };
                    verdict_from_raw(&res.response_text, &used)
                }
                Ok(res) => {
                    let err = res
                        .error
                        .unwrap_or_else(|| "Tool classifier returned an error".to_owned());
                    let verdict_kind = if err.to_ascii_lowercase().contains("timed out") {
                        "timeout"
                    } else {
                        "error"
                    };
                    let used = if res.model_used.trim().is_empty() {
                        model
                    } else {
                        res.model_used
                    };
                    ClassifierVerdict::escalate(verdict_kind, err, used)
                }
                Err(err) => {
                    tracing::debug!(err = %err, node_id = %node_id, "node tool classifier RPC failed");
                    ClassifierVerdict::escalate(
                        "unavailable",
                        "Runner node tool classifier unavailable",
                        model,
                    )
                }
            },
        )
    }
}

fn verdict_from_raw(raw: &str, model: &str) -> ClassifierVerdict {
    match parse_classifier_response(raw) {
        Ok(parsed) if parsed.allow => ClassifierVerdict::Allow {
            reason: parsed.reason,
            model: model.to_owned(),
        },
        Ok(parsed) => ClassifierVerdict::escalate("escalate", parsed.reason, model),
        Err(err) => ClassifierVerdict::escalate(
            "error",
            format!("Invalid classifier response ({err})"),
            model,
        ),
    }
}

impl ToolClassifierBackend for ControlPlaneToolClassifier {
    fn classify<'a>(
        &'a self,
        req: &'a ClassifierRequest,
    ) -> Pin<Box<dyn Future<Output = ClassifierVerdict> + Send + 'a>> {
        Box::pin(async move {
            // `local_only` chats and local-model harnesses strictly use Path A
            // (never route tool inputs to external CLI harnesses).
            if req.local_only || caps_of(req.harness.trim()).local_model_transport {
                return self.classify_local(req).await.unwrap_or_else(|| {
                    ClassifierVerdict::escalate(
                        "unavailable",
                        "No local model is configured for automatic review",
                        "",
                    )
                });
            }

            match self.preference {
                ClassifierPreference::HarnessFastFirst => {
                    if let Some(v) = self.classify_via_node(req).await {
                        return v;
                    }
                    if let Some(v) = self.classify_local(req).await {
                        return v;
                    }
                }
                ClassifierPreference::LocalFirst => {
                    if let Some(v) = self.classify_local(req).await {
                        return v;
                    }
                    if let Some(v) = self.classify_via_node(req).await {
                        return v;
                    }
                }
            }

            ClassifierVerdict::escalate(
                "unavailable",
                "No automatic tool classifier is available for this turn",
                "",
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vesper_db::testdb;
    use vesper_node_proto::{
        ClassifyToolResult, NODE_FEATURE_TOOL_CLASSIFIER, NodeAdminState, NodeDiskStats,
        NodePowerState, NodeResourceStats, NodeSandboxKind, ServerFrame,
        harness_caps::harness_capability,
    };
    use vesper_realtime::node_lease::NodeRegistration;

    fn sample_req(ws: Uuid, run_id: Uuid, harness: &str, local_only: bool) -> ClassifierRequest {
        ClassifierRequest {
            workspace_id: ws,
            run_id,
            chat_id: None,
            turn_id: None,
            harness: harness.to_owned(),
            run_model: "sonnet-4.6".to_owned(),
            local_only,
            backend: "host".to_owned(),
            user_intent: "Run cargo test".to_owned(),
            tool: "Bash".to_owned(),
            redacted_input: "cargo test -p vesper".to_owned(),
            risk_flags: vec![],
            project_dir: Some("/Users/me/code/vesper".to_owned()),
        }
    }

    fn reg(ws: Uuid, node_id: &str, harness: &str) -> NodeRegistration {
        NodeRegistration {
            node_id: node_id.to_owned(),
            workspace_id: ws,
            name: node_id.to_owned(),
            hostname: "host".to_owned(),
            os: "macos".to_owned(),
            arch: "aarch64".to_owned(),
            backends: vec!["host".to_owned()],
            capabilities: vec![
                NODE_FEATURE_TOOL_CLASSIFIER.to_owned(),
                harness_capability(harness),
            ],
            slot_limit: 2,
            active_slots: 0,
            power_state: NodePowerState::Ac,
            ac_only: false,
            admin_state: NodeAdminState::Active,
            tailscale_addrs: vec![],
            disk_stats: NodeDiskStats::default(),
            sandbox_kind: NodeSandboxKind::None,
            resources: NodeResourceStats::default(),
            version: "test".to_owned(),
            running_turn_ids: vec![],
            pinned_chat_id: None,
        }
    }

    #[tokio::test]
    async fn routes_harness_fast_over_node_link_and_respects_local_only() {
        let db = match testdb::new().await {
            Ok(db) => db,
            Err(err) if err.is_skip() => return,
            Err(err) => panic!("create test database: {err}"),
        };
        let ws = Uuid::new_v4();
        let run_id = Uuid::new_v4();
        let leases = Arc::new(NodeLeaseCoordinator::default());
        let mut handle = leases
            .register_node(reg(ws, "mac-1", "claude-code"))
            .expect("register node");
        let classifier = ControlPlaneToolClassifier::new(
            db.pool.clone(),
            Arc::clone(&leases),
            Arc::new(RwLock::new(None)),
        )
        .with_timeout(Duration::from_secs(3));

        // 1. local_only must never dispatch to Path B even when a node is connected.
        let lo_verdict = classifier
            .classify(&sample_req(ws, run_id, "claude-code", true))
            .await;
        assert!(matches!(
            lo_verdict,
            ClassifierVerdict::Escalate { ref verdict, .. } if verdict == "unavailable"
        ));
        assert!(
            handle.rx.try_recv().is_err(),
            "local_only must not use Path B"
        );

        // 2. Path B happy-path allow.
        let leases_bg = Arc::clone(&leases);
        let responder = tokio::spawn(async move {
            let Some(ServerFrame::ClassifyTool(req)) = handle.rx.recv().await else {
                panic!("expected ClassifyTool frame");
            };
            assert_eq!(req.harness, "claude-code");
            assert!(req.user_prompt.contains("cargo test -p vesper"));
            leases_bg.complete_classify_tool(
                "mac-1",
                ClassifyToolResult {
                    request_id: req.request_id,
                    ok: true,
                    response_text: r#"{"decision":"allow","reason":"Runs project tests"}"#.into(),
                    model_used: "claude-haiku".into(),
                    error: None,
                },
            );
            handle
        });
        let verdict = classifier
            .classify(&sample_req(ws, run_id, "claude-code", false))
            .await;
        assert_eq!(
            verdict,
            ClassifierVerdict::Allow {
                reason: "Runs project tests".into(),
                model: "claude-haiku".into(),
            }
        );
        let mut handle = responder.await.unwrap();

        // 3. Malformed JSON from Path B fails closed as `error`.
        let leases_bg = Arc::clone(&leases);
        let responder = tokio::spawn(async move {
            let Some(ServerFrame::ClassifyTool(req)) = handle.rx.recv().await else {
                panic!("expected ClassifyTool frame");
            };
            leases_bg.complete_classify_tool(
                "mac-1",
                ClassifyToolResult {
                    request_id: req.request_id,
                    ok: true,
                    response_text: "not json at all".into(),
                    model_used: "claude-haiku".into(),
                    error: None,
                },
            );
        });
        let verdict = classifier
            .classify(&sample_req(ws, run_id, "claude-code", false))
            .await;
        responder.await.unwrap();
        assert!(matches!(
            verdict,
            ClassifierVerdict::Escalate { ref verdict, .. } if verdict == "error"
        ));

        db.close().await;
    }
}
