//! Production adapters for the runs service's seams that the ported domains
//! now fill: the playground rules, the PR quality gates engine, and the
//! artifact store behind research reports and chat mockups. Go's
//! `runs.Service` calls the `playground`, `testenv`, `prgates` and `artifacts`
//! packages directly; the runner crate can't depend on them, so it declares
//! traits and this crate implements them.

use std::sync::Arc;

use futures_util::future::BoxFuture;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;
use vesper_core::blob;
use vesper_core::error::AppError;
use vesper_dev::playground::Spec as DevSpec;
use vesper_knowledge::artifacts::review_snapshot::ReviewSnapshot as KnowledgeSnapshot;
use vesper_knowledge::artifacts::service::{
    self as artifacts, Actor as KnowledgeActor, Content, NewArtifact, NewVersion,
};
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
use vesper_runner::store::models::{Artifact, ArtifactVersion};
use vesper_runner::testenv::Recipe as TestenvRecipe;

const ARTIFACT_BUCKET: &str = "artifacts";

/// Installs the adapters on a runs service (Go sets `Artifacts` and calls
/// the `playground`, `testenv` and `prgates` packages directly).
pub fn install_runs_seams(runs: &mut RunsService, pool: PgPool, blobs: Arc<blob::Store>) {
    let store = ArtifactStore(artifacts::Service {
        pool,
        blobs: Some(blobs),
        bucket: ARTIFACT_BUCKET.to_owned(),
    });
    runs.playground_rules = Some(Arc::new(Playgrounds));
    runs.pr_gates_engine = Some(Arc::new(PrGates));
    runs.report_artifacts = Some(Arc::new(store.clone()));
    runs.mockup_artifacts = Some(Arc::new(store));
}

/// Converts between two types with the same JSON shape.
fn via_json<A: Serialize, B: DeserializeOwned>(a: &A) -> Result<B, AppError> {
    let v = serde_json::to_value(a).map_err(AppError::internal)?;
    serde_json::from_value(v).map_err(AppError::internal)
}

/// Go `playground.Spec.Validate` and `testenv.Recipe`.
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
        // Go's nil slices (nothing stored) mean "use the project's".
        Some(Recipe {
            services: (!rec.services.is_empty()).then_some(rec.services),
            nix_packages: (!rec.nix_packages.is_empty()).then_some(rec.nix_packages),
        })
    }
}

/// Go `prgates`: `ParseGateStorage`, `RepoConfig.NormalizeAndValidate` and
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

/// Go `artifacts.Service` for the runs service.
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
    /// Go `Artifacts.Create` with an agent actor and `Type: "report"`.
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
    /// Go `CreateMockupTx`.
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

    /// Go `artifacts.Mockup` then `AddVersionTx` with `NewVersion{Note}`.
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

    /// Go `PutReviewSnapshot`; the runs service deletes the key itself if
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

    /// Go `DeleteReviewSnapshot`.
    fn delete_review_snapshot<'a>(&'a self, key: &'a str) -> BoxFuture<'a, ()> {
        Box::pin(async move { self.0.delete_review_snapshot(key).await })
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
}
