//! Production adapters for the runs service's seams that the ported domains
//! now fill: the playground rules, the PR quality gates engine, and the
//! artifact store behind research reports and chat mockups.
//! The runner crate can't depend on the `playground`, `testenv`, `prgates` and
//! `artifacts` packages, so it declares traits and this crate implements them.

use std::sync::Arc;

use futures_util::future::BoxFuture;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;
use vesper_comms::calendar::Service as CalendarService;
use vesper_comms::mail::service::Service as MailService;
use vesper_core::blob;
use vesper_core::error::AppError;
use vesper_customapps::customapps::service::Service as CustomAppsService;
use vesper_dev::playground::Spec as DevSpec;
use vesper_knowledge::artifacts::review_snapshot::ReviewSnapshot as KnowledgeSnapshot;
use vesper_knowledge::artifacts::service::{
    self as artifacts, Actor as KnowledgeActor, Content, NewArtifact, NewVersion,
};
use vesper_knowledge::sheets::Service as SheetsService;
use vesper_knowledge::wiki;
use vesper_runner::prgates::config::{
    STORAGE_INTERNAL, STORAGE_REPO, STORAGE_UNSET, parse_repo_config_json,
};
use vesper_runner::prgates::eval::{Report, STATUS_FAILED};
use vesper_runner::prgates::remediation::{self, format_remediation_prompt};
use vesper_runner::runs::Service as RunsService;
use vesper_runner::runs::mockups::{Actor, MockupArtifacts, ReviewSnapshot};
use vesper_runner::runs::playgrounds::{PlaygroundRules, Recipe, Spec, SpecError};
use vesper_runner::runs::pr_gates::{PrGatesEngine, RemediationTarget};
use vesper_runner::runs::research::ReportArtifacts;
use vesper_runner::runs::workflow::{
    WikiMode, WikiSave, WorkflowBlobs, WorkflowSeams, WorkflowWiki,
};
use vesper_runner::runs::workflow_actions::EffectCausation;
use vesper_runner::store::models::{Artifact, ArtifactVersion};
use vesper_runner::testenv::Recipe as TestenvRecipe;

use crate::workflow_effects::{
    CalendarEffects, CustomAppEffects, MailEffects, SheetsEffects, Webhooks,
};

const ARTIFACT_BUCKET: &str = "artifacts";

/// Installs the adapters on a runs service .
pub fn install_runs_seams(runs: &mut RunsService, pool: PgPool, blobs: Arc<blob::Store>) {
    let artifact_svc = artifacts::Service {
        pool: pool.clone(),
        blobs: Some(Arc::clone(&blobs)),
        bucket: ARTIFACT_BUCKET.to_owned(),
    };
    let store = ArtifactStore(artifact_svc.clone());
    let wiki_svc = wiki::Service::new(pool.clone(), artifact_svc);
    let mut workflow_seams = runs.workflow_seams.clone().unwrap_or_default();
    workflow_seams.blobs = Some(Arc::new(WorkflowBlobsAdapter(blobs)));
    workflow_seams.blob_bucket = ARTIFACT_BUCKET.to_owned();
    workflow_seams.wiki = Some(Arc::new(WorkflowWikiAdapter(wiki_svc)));
    install_workflow_effects(&mut workflow_seams, &pool);

    runs.playground_rules = Some(Arc::new(Playgrounds));
    runs.pr_gates_engine = Some(Arc::new(PrGates));
    runs.report_artifacts = Some(Arc::new(store.clone()));
    runs.mockup_artifacts = Some(Arc::new(store));
    runs.workflow_seams = Some(workflow_seams);
}

/// Fills the action nodes' effect seams. The webhook client is the only
/// fallible part; without it the node keeps failing "isn't available".
fn install_workflow_effects(seams: &mut WorkflowSeams, pool: &PgPool) {
    // Proposing and creating need no sealed secrets, so no key is passed.
    let secrets = vesper_db::secrets::Service::new(pool.clone(), None);
    seams.calendar = Some(Arc::new(CalendarEffects(CalendarService::new(
        pool.clone(),
        secrets,
    ))));
    seams.mail = Some(Arc::new(MailEffects(MailService::new(pool.clone(), None))));
    seams.sheets = Some(Arc::new(SheetsEffects(SheetsService::new(pool.clone()))));
    seams.custom_apps = Some(Arc::new(CustomAppEffects(CustomAppsService::new(
        pool.clone(),
    ))));
    match Webhooks::new() {
        Ok(hooks) => seams.webhook = Some(Arc::new(hooks)),
        Err(err) => tracing::error!(%err, "http_webhook is unavailable"),
    }
}

struct WorkflowBlobsAdapter(Arc<blob::Store>);

impl WorkflowBlobs for WorkflowBlobsAdapter {
    fn put<'a>(
        &'a self,
        bucket: &'a str,
        key: &'a str,
        content: Vec<u8>,
        content_type: &'a str,
    ) -> BoxFuture<'a, Result<(), AppError>> {
        Box::pin(async move {
            let size = u64::try_from(content.len()).map_err(AppError::internal)?;
            self.0
                .put(
                    bucket,
                    key,
                    std::io::Cursor::new(content),
                    size,
                    content_type,
                )
                .await
                .map_err(AppError::internal)
        })
    }
}

struct WorkflowWikiAdapter(wiki::Service);

impl WorkflowWiki for WorkflowWikiAdapter {
    fn save_as_user<'a>(
        &'a self,
        ws: Uuid,
        user: Uuid,
        _causation: &'a EffectCausation,
        save: WikiSave,
    ) -> BoxFuture<'a, Result<String, AppError>> {
        Box::pin(async move {
            let mode = match save.mode {
                WikiMode::Append => wiki::notes::MODE_APPEND,
                WikiMode::Replace => wiki::notes::MODE_REPLACE,
            };
            let fallback_path = save.path.clone();
            let res = self
                .0
                .save_as_user(
                    ws,
                    user,
                    wiki::notes::Save {
                        path: save.path,
                        body: save.body,
                        mode: mode.to_owned(),
                        note: save.note,
                        ..Default::default()
                    },
                )
                .await?;
            Ok(res.note.path.unwrap_or(fallback_path))
        })
    }
}

/// Converts between two types with the same JSON shape.
fn via_json<A: Serialize, B: DeserializeOwned>(a: &A) -> Result<B, AppError> {
    let v = serde_json::to_value(a).map_err(AppError::internal)?;
    serde_json::from_value(v).map_err(AppError::internal)
}

/// Playground spec validation and test-environment recipes.
struct Playgrounds;

impl PlaygroundRules for Playgrounds {
    fn validate_spec(&self, spec: &mut Spec) -> Result<(), SpecError> {
        let mut dev: DevSpec = via_json(spec).map_err(SpecError::Other)?;
        if let Err(e) = dev.validate() {
            return Err(SpecError::Invalid(e.msg));
        }
        *spec = via_json(&dev).map_err(SpecError::Other)?;
        Ok(())
    }

    fn recipe(&self, raw: &Value) -> Option<Recipe> {
        let mut rec: TestenvRecipe = serde_json::from_value(raw.clone()).ok()?;
        rec.validate().ok()?;
        // Empty slices (nothing stored) mean "use the project's".
        Some(Recipe {
            services: (!rec.services.is_empty()).then_some(rec.services),
            nix_packages: (!rec.nix_packages.is_empty()).then_some(rec.nix_packages),
        })
    }
}

/// `ParseGateStorage`, `RepoConfig.NormalizeAndValidate` and
/// `FormatRemediationPrompt`.
struct PrGates;

impl PrGatesEngine for PrGates {
    fn parse_gate_storage(&self, raw: &str) -> Result<String, AppError> {
        match raw.trim().to_lowercase().as_str() {
            "" | STORAGE_UNSET => Ok(STORAGE_UNSET.to_owned()),
            STORAGE_REPO => Ok(STORAGE_REPO.to_owned()),
            STORAGE_INTERNAL => Ok(STORAGE_INTERNAL.to_owned()),
            _ => Err(AppError::invalid(
                "gate_storage",
                "must be unset, repo, or internal",
            )),
        }
    }

    fn normalize_repo_config(&self, cfg: &Value) -> Result<Value, AppError> {
        let mut rc = parse_repo_config_json(cfg);
        rc.normalize_and_validate()?;
        serde_json::to_value(&rc).map_err(AppError::internal)
    }

    fn failed_gates_prompt(&self, target: &RemediationTarget) -> Result<Option<String>, AppError> {
        let Ok(report) = serde_json::from_value::<Report>(target.report.clone()) else {
            return Ok(None);
        };
        if report.status != STATUS_FAILED || report.failed_count == 0 {
            return Ok(None);
        }
        let t = remediation::RemediationTarget {
            repository: target.repository.clone(),
            branch: target.branch.clone(),
            title: target.title.clone(),
            draft: target.draft,
            report,
        };
        format_remediation_prompt(&[t], 0, 0, false).map(Some)
    }
}

/// The artifact service for the runs service.
#[derive(Clone)]
struct ArtifactStore(artifacts::Service);

fn knowledge_actor(by: &Actor) -> KnowledgeActor {
    KnowledgeActor {
        kind: by.typ.clone(),
        id: by.id,
    }
}

/// The same row, as the runner's and the artifacts crate's models.
fn runner_artifact(a: vesper_db::models::Artifact) -> Artifact {
    Artifact {
        id: a.id,
        workspace_id: a.workspace_id,
        r#type: a.r#type,
        title: a.title,
        number: a.number,
        summary: a.summary,
        author_type: a.author_type,
        author_id: a.author_id,
        current_version_id: a.current_version_id,
        search_text: a.search_text,
        search: a.search.map(|_| vesper_runner::store::TsVector),
        created_at: a.created_at,
        updated_at: a.updated_at,
        path: a.path,
        audience: a.audience,
        owner_user_id: a.owner_user_id,
        persona_direct: a.persona_direct,
        persona_paused: a.persona_paused,
        chat_session_id: a.chat_session_id,
        canvas_id: a.canvas_id,
        sheet_workbook_id: a.sheet_workbook_id,
    }
}

fn knowledge_artifact(a: &Artifact) -> vesper_db::models::Artifact {
    vesper_db::models::Artifact {
        id: a.id,
        workspace_id: a.workspace_id,
        r#type: a.r#type.clone(),
        title: a.title.clone(),
        number: a.number,
        summary: a.summary.clone(),
        author_type: a.author_type.clone(),
        author_id: a.author_id,
        current_version_id: a.current_version_id,
        search_text: a.search_text.clone(),
        search: a.search.as_ref().map(|_| vesper_db::TsVector),
        created_at: a.created_at,
        updated_at: a.updated_at,
        path: a.path.clone(),
        audience: a.audience.clone(),
        owner_user_id: a.owner_user_id,
        persona_direct: a.persona_direct,
        persona_paused: a.persona_paused,
        chat_session_id: a.chat_session_id,
        canvas_id: a.canvas_id,
        sheet_workbook_id: a.sheet_workbook_id,
    }
}

fn runner_version(v: vesper_db::models::ArtifactVersion) -> ArtifactVersion {
    ArtifactVersion {
        id: v.id,
        artifact_id: v.artifact_id,
        seq: v.seq,
        label: v.label,
        body_md: v.body_md,
        blob_key: v.blob_key,
        filename: v.filename,
        content_type: v.content_type,
        size_bytes: v.size_bytes,
        note: v.note,
        created_by_type: v.created_by_type,
        created_by_id: v.created_by_id,
        created_at: v.created_at,
        state: v.state,
        based_on_version_id: v.based_on_version_id,
        decided_by_id: v.decided_by_id,
        decided_at: v.decided_at,
        review_state: v.review_state,
        reviewed_by_user_id: v.reviewed_by_user_id,
        reviewed_at: v.reviewed_at,
        review_note: v.review_note,
        review_pins: v.review_pins,
        properties: v.properties,
        changes: v.changes,
        source_canvas_version_id: v.source_canvas_version_id,
        review_snapshot_key: v.review_snapshot_key,
        review_snapshot_renderer: v.review_snapshot_renderer,
        review_snapshot_sha256: v.review_snapshot_sha256,
        word_count: v.word_count,
    }
}

impl ReportArtifacts for ArtifactStore {
    /// Creates a report artifact with an agent actor.
    fn create_report<'a>(
        &'a self,
        ws: Uuid,
        agent_id: Uuid,
        title: &'a str,
        summary: &'a str,
        body_md: &'a str,
    ) -> BoxFuture<'a, Result<Uuid, AppError>> {
        Box::pin(async move {
            let by = KnowledgeActor {
                kind: "agent".to_owned(),
                id: agent_id,
            };
            let input = NewArtifact {
                r#type: "report".to_owned(),
                title: title.to_owned(),
                summary: summary.to_owned(),
                content: Content::markdown(body_md),
                ..NewArtifact::default()
            };
            Ok(self.0.create(ws, &by, input).await?.id)
        })
    }
}

impl MockupArtifacts for ArtifactStore {
    fn create_mockup_tx<'a>(
        &'a self,
        conn: &'a mut PgConnection,
        ws: Uuid,
        by: &'a Actor,
        title: &'a str,
        svg: &'a str,
    ) -> BoxFuture<'a, Result<Artifact, AppError>> {
        Box::pin(async move {
            let a = self
                .0
                .create_mockup_tx(conn, ws, &knowledge_actor(by), title, svg)
                .await?;
            Ok(runner_artifact(a))
        })
    }

    /// Adds a mockup version with its note.
    fn add_mockup_version_tx<'a>(
        &'a self,
        conn: &'a mut PgConnection,
        artifact: &'a Artifact,
        svg: &'a str,
        by: &'a Actor,
        note: &'a str,
    ) -> BoxFuture<'a, Result<ArtifactVersion, AppError>> {
        Box::pin(async move {
            let r = artifacts::mockup(svg).await?;
            let input = NewVersion {
                note: note.to_owned(),
                ..NewVersion::default()
            };
            let v = artifacts::add_version_tx(
                conn,
                &knowledge_artifact(artifact),
                r,
                &knowledge_actor(by),
                &input,
            )
            .await?;
            Ok(runner_version(v))
        })
    }

    /// Stores a review snapshot; the runs service deletes the key itself if
    /// the review fails.
    fn put_review_snapshot<'a>(
        &'a self,
        ws: Uuid,
        version_id: Uuid,
        snap: &'a ReviewSnapshot,
    ) -> BoxFuture<'a, Result<String, AppError>> {
        Box::pin(async move {
            let snap = KnowledgeSnapshot {
                png: snap.png.clone(),
                renderer: snap.renderer.clone(),
                source_sha256: snap.source_sha256.clone(),
            };
            Ok(self.0.put_review_snapshot(ws, version_id, &snap).await?.key)
        })
    }

    fn delete_review_snapshot<'a>(&'a self, key: &'a str) -> BoxFuture<'a, ()> {
        Box::pin(async move { self.0.delete_review_snapshot(key).await })
    }
}

/// Records skill reads through `vesper-dev`'s skill proposals service (the
/// runner's `flush_skill_usage` and Node Link settlement both use it).
pub struct SkillUsageAdapter(pub vesper_dev::skillproposals::Service);

impl SkillUsageAdapter {
    pub fn new(pool: PgPool) -> Self {
        Self(vesper_dev::skillproposals::Service::new(Some(pool)))
    }
}

impl vesper_runner::engine::skill_telemetry::SkillUsageRecorder for SkillUsageAdapter {
    fn record_usage<'a>(
        &'a self,
        workspace_id: Uuid,
        scope_type: &'a str,
        scope_id: &'a str,
        names: &'a [String],
    ) -> BoxFuture<'a, Result<(), AppError>> {
        Box::pin(async move {
            let names: Vec<&str> = names.iter().map(String::as_str).collect();
            self.0
                .record_usage(workspace_id, scope_type, scope_id, &names)
                .await
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use vesper_db::testdb;

    fn valid_spec() -> Spec {
        serde_json::from_value(json!({
            "processes": [{"name": " web ", "command": "make run", "port": 8000}],
        }))
        .expect("spec")
    }

    #[test]
    fn spec_validation_defaults_and_rejects() {
        let mut spec = valid_spec();
        Playgrounds.validate_spec(&mut spec).expect("valid");
        let out = serde_json::to_value(&spec).expect("json");
        assert_eq!(out["processes"][0]["name"], "web", "trimmed: {out}");
        assert_eq!(
            out["routes"],
            json!([{"path": "/", "process": "web"}]),
            "catch-all route: {out}"
        );

        let mut none = Spec::default();
        match Playgrounds.validate_spec(&mut none) {
            Err(SpecError::Invalid(msg)) => assert!(msg.contains("processes"), "{msg}"),
            other => panic!("want Invalid, got {other:?}"),
        }
    }

    #[test]
    fn recipe_decodes_only_valid_documents() {
        assert!(Playgrounds.recipe(&json!("nope")).is_none());
        assert!(
            Playgrounds
                .recipe(&json!({"nix_packages": ["not an installable"]}))
                .is_none()
        );
        let rec = Playgrounds
            .recipe(&json!({"nix_packages": ["nixpkgs#protobuf"]}))
            .expect("recipe");
        assert_eq!(rec.nix_packages, Some(vec!["nixpkgs#protobuf".to_owned()]));
        assert!(rec.services.is_none());
    }

    #[test]
    fn gate_storage_is_parsed_strictly() {
        for (raw, want) in [
            ("", "unset"),
            ("  UNSET ", "unset"),
            ("Repo", "repo"),
            (" internal\n", "internal"),
        ] {
            assert_eq!(PrGates.parse_gate_storage(raw).expect(raw), want);
        }
        let err = PrGates
            .parse_gate_storage("elsewhere")
            .expect_err("invalid");
        assert!(err.to_string().contains("must be unset, repo, or internal"));
    }

    #[test]
    fn repo_config_is_normalized_for_storage() {
        let cfg = json!({"commands": {"lint": [{"name": " lint ", "run": " make lint "}]}});
        let out = PrGates.normalize_repo_config(&cfg).expect("normalized");
        assert_eq!(out["version"], 1);
        assert_eq!(out["commands"]["lint"][0]["run"], "make lint");
        assert_eq!(PrGates.normalize_repo_config(&out).expect("again"), out);

        let v2 = json!({
            "version": 2,
            "checks": [{"id": "lint-check", "gate": "lint", "run": " make lint "}]
        });
        let out_v2 = PrGates.normalize_repo_config(&v2).expect("normalized v2");
        assert_eq!(out_v2["version"], 2);
        assert_eq!(out_v2["commands"]["lint"][0]["run"], "make lint");

        let bad = json!({"version": 99});
        assert!(PrGates.normalize_repo_config(&bad).is_err());
    }

    fn target(report: Value) -> RemediationTarget {
        RemediationTarget {
            repository: "github.com/acme/app".into(),
            branch: "fix".into(),
            title: "Fix it".into(),
            draft: false,
            report,
        }
    }

    #[test]
    fn failed_gates_prompt_needs_a_failed_report() {
        let engine = PrGates;
        for report in [
            json!("garbage"),
            json!({"status": "passed", "failed_count": 0, "checks": []}),
            json!({"status": "failed", "failed_count": 0, "checks": []}),
        ] {
            assert_eq!(engine.failed_gates_prompt(&target(report)).unwrap(), None);
        }
        let report = json!({"status": "failed", "failed_count": 1, "checks": [
            {"id": "lint", "name": "Lint", "status": "failed", "summary": "2 errors"},
        ]});
        let prompt = engine
            .failed_gates_prompt(&target(report))
            .expect("formatted")
            .expect("a prompt");
        assert!(prompt.contains("Fix the failed PR quality gates for branch `fix`"));
        assert!(prompt.contains("**Lint** (`lint`)"), "{prompt}");
    }

    #[tokio::test]
    async fn install_sets_every_seam_and_reports_are_saved() {
        let db = testdb::new().await.expect("test database");
        let pool = db.pool.clone();
        vesper_db::seed::run(
            &pool,
            &vesper_db::seed::Options {
                demo: false,
                user_name: String::new(),
                user_email: String::new(),
            },
            vesper_core::auth::hash_password,
        )
        .await
        .expect("seed");
        let (ws,): (Uuid,) = sqlx::query_as("SELECT id FROM workspaces LIMIT 1")
            .fetch_one(&pool)
            .await
            .expect("workspace");
        let dir = tempfile::tempdir().expect("tempdir");
        let blobs = Arc::new(blob::Store::with_dir(
            dir.path(),
            vec![ARTIFACT_BUCKET.into()],
        ));

        let runs = crate::runs_service(pool.clone(), blobs, |_| {});
        assert!(runs.playground_rules.is_some());
        assert!(runs.pr_gates_engine.is_some());
        assert!(runs.mockup_artifacts.is_some());
        let seams = runs.workflow_seams.as_ref().expect("workflow seams");
        assert!(
            seams.calendar.is_some()
                && seams.mail.is_some()
                && seams.sheets.is_some()
                && seams.custom_apps.is_some()
                && seams.webhook.is_some()
        );
        let reports = runs.report_artifacts.as_ref().expect("report artifacts");

        let agent = Uuid::new_v4();
        let id = reports
            .create_report(ws, agent, "Findings", "Short.", "# Findings\n\nBody.")
            .await
            .expect("create report");
        let (typ, title, summary, author): (String, String, String, Uuid) =
            sqlx::query_as("SELECT type, title, summary, author_id FROM artifacts WHERE id = $1")
                .bind(id)
                .fetch_one(&pool)
                .await
                .expect("artifact row");
        assert_eq!(
            (typ.as_str(), title.as_str(), summary.as_str(), author),
            ("report", "Findings", "Short.", agent)
        );
        db.close().await;
    }

    #[tokio::test]
    async fn workflow_seams_save_library_and_wiki_outputs() {
        use vesper_runner::runs::chat::ChatInput;
        use vesper_runner::runs::workflow::{WorkflowDecision, WorkflowEdit, WorkflowStart};
        use vesper_runner::runs::workflow_graph::{
            NODE_GATE, NODE_LIBRARY, NODE_TRIGGER, NODE_WIKI, WorkflowConfig, WorkflowEdge,
            WorkflowGraph, WorkflowNode,
        };

        let db = testdb::new().await.expect("test database");
        let pool = db.pool.clone();
        vesper_db::seed::run(
            &pool,
            &vesper_db::seed::Options::default(),
            vesper_core::auth::hash_password,
        )
        .await
        .expect("seed");
        let me = vesper_db::identity::get_local_user(&pool)
            .await
            .expect("local user")
            .expect("seeded local user");
        let (ws, user) = (me.workspace_id, me.id);

        let dir = tempfile::tempdir().expect("tempdir");
        let blobs = Arc::new(blob::Store::with_dir(
            dir.path(),
            vec![ARTIFACT_BUCKET.into()],
        ));
        let runs = crate::runs_service(pool.clone(), Arc::clone(&blobs), |_| {});
        let chat = runs
            .start_chat(ws, user, ChatInput::default())
            .await
            .expect("chat");
        let chat_id = chat.id;

        let graph = WorkflowGraph {
            nodes: vec![
                WorkflowNode {
                    id: "in".into(),
                    typ: NODE_TRIGGER.into(),
                    title: "Input".into(),
                    x: 0.0,
                    y: 0.0,
                    config: WorkflowConfig::default(),
                },
                WorkflowNode {
                    id: "gate".into(),
                    typ: NODE_GATE.into(),
                    title: "Approve".into(),
                    x: 50.0,
                    y: 0.0,
                    config: WorkflowConfig::default(),
                },
                WorkflowNode {
                    id: "lib".into(),
                    typ: NODE_LIBRARY.into(),
                    title: "Save to Library".into(),
                    x: 100.0,
                    y: 0.0,
                    config: WorkflowConfig {
                        title: "Tavern Cellar Notes".into(),
                        ..Default::default()
                    },
                },
                WorkflowNode {
                    id: "wiki".into(),
                    typ: NODE_WIKI.into(),
                    title: "Save to Wiki".into(),
                    x: 100.0,
                    y: 100.0,
                    config: WorkflowConfig {
                        path: "Workflows/Tavern Cellar".into(),
                        ..Default::default()
                    },
                },
            ],
            edges: vec![
                WorkflowEdge {
                    from: "in".into(),
                    to: "gate".into(),
                    condition: String::new(),
                    label: String::new(),
                },
                WorkflowEdge {
                    from: "gate".into(),
                    to: "lib".into(),
                    condition: String::new(),
                    label: String::new(),
                },
                WorkflowEdge {
                    from: "gate".into(),
                    to: "wiki".into(),
                    condition: String::new(),
                    label: String::new(),
                },
            ],
        };

        let wf = runs
            .create_workflow(ws, user, "Save Test", "")
            .await
            .expect("create workflow");
        runs.save_workflow(
            ws,
            user,
            wf.id,
            WorkflowEdit {
                graph: Some(graph),
                ..Default::default()
            },
        )
        .await
        .expect("update workflow");
        runs.publish_workflow(ws, user, wf.id)
            .await
            .expect("publish workflow");

        let started = runs
            .start_workflow(
                ws,
                user,
                chat_id,
                WorkflowStart {
                    workflow_id: wf.id,
                    input: "Cellar layout notes".into(),
                    message_id: None,
                },
            )
            .await
            .expect("start workflow");

        let engine = runs.workflows();
        engine.advance_all().await.expect("advance to gate");
        runs.decide_workflow_gate(
            ws,
            user,
            started.id,
            WorkflowDecision {
                node_id: "gate".into(),
                decision: "approve".into(),
                note: String::new(),
            },
        )
        .await
        .expect("approve gate");

        let mut last_state = started.state.clone();
        let mut last_error = started.error.clone();
        for _ in 0..8 {
            engine.advance_all().await.expect("advance");
            let row: (String, String) =
                sqlx::query_as("SELECT state, error FROM workflow_runs WHERE id = $1")
                    .bind(started.id)
                    .fetch_one(&pool)
                    .await
                    .expect("run state");
            last_state = row.0;
            last_error = row.1;
            if last_state != "running" {
                break;
            }
        }

        assert_eq!(last_state, "done", "workflow error: {last_error}");
        let (lib_title, blob_key): (String, String) = sqlx::query_as(
            "SELECT title, blob_key FROM library_items WHERE workspace_id = $1 AND chat_id = $2",
        )
        .bind(ws)
        .bind(chat_id)
        .fetch_one(&pool)
        .await
        .expect("library item");
        assert_eq!(lib_title, "Tavern Cellar Notes");
        let saved_blob = blobs
            .get(ARTIFACT_BUCKET, &blob_key)
            .await
            .expect("saved library blob");
        assert!(saved_blob.content_length > 0);

        let (wiki_path,): (String,) = sqlx::query_as(
            "SELECT path FROM artifacts WHERE workspace_id = $1 AND type = 'note' AND path = $2",
        )
        .bind(ws)
        .bind("Workflows/Tavern Cellar")
        .fetch_one(&pool)
        .await
        .expect("wiki page");
        assert_eq!(wiki_path, "Workflows/Tavern Cellar");

        db.close().await;
    }
}
