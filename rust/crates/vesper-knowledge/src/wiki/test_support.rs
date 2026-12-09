//! Shared fixture for the wiki tests: the Go `setup` helper of `wiki_test.go`
//! (the demo seed isn't ported, so ADR-012 is created here instead).

use std::sync::Arc;

use uuid::Uuid;
use vesper_core::blob;
use vesper_db::models::Artifact;
use vesper_db::{identity, seed, testdb};

use super::Service;
use crate::artifacts::{self, Actor, Content, NewArtifact};

pub(crate) struct Env {
    pub db: testdb::TestDb,
    pub svc: Service,
    pub ws: Uuid,
    pub me: Uuid,
    pub atlas: Uuid,
    #[allow(dead_code)]
    pub echo: Uuid,
    /// ADR-012, with a `Decision` section.
    pub adr: Artifact,
    pub _dir: tempfile::TempDir,
}

impl Env {
    pub fn pool(&self) -> &sqlx::PgPool {
        &self.db.pool
    }

    /// Go `env.save`: a shared note written by the local user.
    pub async fn save(&self, path: &str, body: &str) -> super::SaveResult {
        self.svc
            .save_as_user(
                self.ws,
                self.me,
                super::Save {
                    path: path.to_owned(),
                    body: body.to_owned(),
                    audience: "shared".to_owned(),
                    ..super::Save::default()
                },
            )
            .await
            .unwrap_or_else(|e| panic!("save {path}: {e:?}"))
    }

    /// Go `env.linksFrom`.
    pub async fn links_from(&self, id: Uuid) -> Vec<vesper_db::models::KnowledgeLink> {
        sqlx::query_as(
            "SELECT id, workspace_id, source_kind, source_id, source_version_id, target_kind, target_id, target_anchor, target_text, raw_text, snippet, position, created_at FROM knowledge_links WHERE source_kind = 'artifact' AND source_id = $1 ORDER BY position",
        )
        .bind(id)
        .fetch_all(self.pool())
        .await
        .expect("links")
    }

    /// The seeded agent with `handle` (Go `GetAgentByHandle`).
    pub async fn agent(&self, handle: &str) -> vesper_db::models::Agent {
        sqlx::query_as("SELECT * FROM agents WHERE workspace_id = $1 AND handle = $2")
            .bind(self.ws)
            .bind(handle)
            .fetch_one(self.pool())
            .await
            .expect("agent")
    }
}

/// `None` when no test database is configured (the test is skipped).
pub(crate) async fn setup() -> Option<Env> {
    let db = match testdb::new().await {
        Ok(db) => db,
        Err(e) if e.is_skip() => return None,
        Err(e) => panic!("{e}"),
    };
    seed::run(&db.pool, &seed::Options::default(), |_| {
        Ok::<_, std::convert::Infallible>("test-hash".to_string())
    })
    .await
    .expect("seed");
    let u = identity::get_local_user(&db.pool)
        .await
        .expect("local user")
        .expect("seeded local user");
    let ws = u.workspace_id;
    let dir = tempfile::tempdir().expect("tempdir");
    let blobs = Arc::new(blob::Store::with_dir(
        dir.path(),
        vec!["artifacts".to_owned()],
    ));
    let arts = artifacts::Service {
        pool: db.pool.clone(),
        blobs: Some(blobs),
        bucket: "artifacts".to_owned(),
    };
    for (name, handle) in [("Atlas", "atlas"), ("Echo", "echo")] {
        sqlx::query(
            "INSERT INTO agents(workspace_id, name, handle) VALUES($1, $2, $3) ON CONFLICT DO NOTHING",
        )
        .bind(ws)
        .bind(name)
        .bind(handle)
        .execute(&db.pool)
        .await
        .expect("agent");
    }
    let agent = |handle: &'static str| {
        let pool = db.pool.clone();
        async move {
            sqlx::query_scalar::<_, Uuid>(
                "SELECT id FROM agents WHERE workspace_id = $1 AND handle = $2",
            )
            .bind(ws)
            .bind(handle)
            .fetch_one(&pool)
            .await
            .expect("agent id")
        }
    };
    let (atlas, echo) = (agent("atlas").await, agent("echo").await);
    let adr = arts
        .create(
            ws,
            &Actor {
                kind: "user".to_owned(),
                id: u.id,
            },
            NewArtifact {
                r#type: "adr".to_owned(),
                title: "Use partitioned ledger tables".to_owned(),
                number: Some(12),
                content: Content::markdown(
                    "# Use partitioned ledger tables\n\n## Context\n\nThe ledger grows.\n\n## Decision\n\nPartition by month.\n",
                ),
                ..NewArtifact::default()
            },
        )
        .await
        .expect("adr");
    Some(Env {
        svc: Service::new(db.pool.clone(), arts),
        db,
        ws,
        me: u.id,
        atlas,
        echo,
        adr,
        _dir: dir,
    })
}
