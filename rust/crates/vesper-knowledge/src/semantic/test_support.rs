//! Fixtures shared by the semantic tests.
//!
//! The Go tests seed Knowledge pages with `wiki.Save` (the wiki package is
//! being ported concurrently), personas with `personas.Create`, and chats with
//! `runs.StartChat`. Here pages are created through the `crate::artifacts`
//! service (as the person who owns them) and personas, chats and library items
//! are inserted with SQL; the indexer only reads the resulting rows.

use std::sync::Arc;

use futures_util::future::BoxFuture;
use sqlx::PgPool;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_core::pageview;
use vesper_db::{identity, seed, testdb};

use super::embedder::Embedder;
use super::f16::normalize;
use crate::artifacts::{Actor, Content, NewArtifact, Service as Artifacts};
use crate::memory;

pub(crate) struct Fx {
    pub db: testdb::TestDb,
    pub ws: Uuid,
    pub me: Uuid,
    pub arts: Artifacts,
    agent: Uuid,
}

/// A migrated, seeded database, or `None` when no test database is available.
pub(crate) async fn setup() -> Option<Fx> {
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
    let me = identity::get_local_user(&db.pool)
        .await
        .expect("local user")
        .expect("seeded local user");
    let agent: Uuid = sqlx::query_scalar(
        "INSERT INTO agents (workspace_id, name, handle) VALUES ($1, 'Semantic Tester', 'semantic-tester') RETURNING id",
    )
    .bind(me.workspace_id)
    .fetch_one(&db.pool)
    .await
    .expect("agent");
    let arts = Artifacts {
        pool: db.pool.clone(),
        blobs: None,
        bucket: "artifacts".into(),
    };
    Some(Fx {
        ws: me.workspace_id,
        me: me.id,
        arts,
        agent,
        db,
    })
}

impl Fx {
    pub fn pool(&self) -> &PgPool {
        &self.db.pool
    }

    pub fn memories(&self) -> memory::Service {
        memory::Service::new(self.db.pool.clone())
    }

    pub async fn other_user(&self, email: &str) -> Uuid {
        sqlx::query_scalar(
            "INSERT INTO users (workspace_id, email, name, initials, role_title, password_hash)
             VALUES ($1, $2, 'Other Person', 'OP', 'Member', 'hash') RETURNING id",
        )
        .bind(self.ws)
        .bind(email)
        .fetch_one(self.pool())
        .await
        .expect("user")
    }

    /// Stand-in for `wiki.SaveAsUser(... Mode: ModeCreate)`: a note owned by
    /// `user` with an explicit display title and audience.
    pub async fn page(
        &self,
        user: Uuid,
        path: &str,
        title: &str,
        body: &str,
        audience: &str,
    ) -> Uuid {
        let actor = Actor {
            kind: "user".into(),
            id: user,
        };
        let input = NewArtifact {
            r#type: "note".into(),
            path: path.into(),
            audience: audience.into(),
            content: Content::markdown(body),
            ..NewArtifact::default()
        };
        let a = pageview::person(user, self.arts.create(self.ws, &actor, input))
            .await
            .expect("create page");
        sqlx::query("UPDATE artifacts SET title = $2 WHERE id = $1")
            .bind(a.id)
            .bind(title)
            .execute(self.pool())
            .await
            .expect("title");
        a.id
    }

    /// Stand-in for `personas.Create`.
    pub async fn persona(&self, name: &str) -> Uuid {
        sqlx::query_scalar(
            "INSERT INTO personas (workspace_id, user_id, name) VALUES ($1, $2, $3) RETURNING id",
        )
        .bind(self.ws)
        .bind(self.me)
        .bind(name)
        .fetch_one(self.pool())
        .await
        .expect("persona")
    }

    /// Stand-in for `runs.StartChat` plus `AppendChatMessage`: a chat of
    /// `user` with the given `(role, body)` transcript.
    pub async fn chat(
        &self,
        user: Uuid,
        title: &str,
        temporary: bool,
        messages: &[(&str, &str)],
    ) -> Uuid {
        let chat: Uuid = sqlx::query_scalar(
            "INSERT INTO chat_sessions (workspace_id, title, created_by, agent_id, harness, model, temporary)
             VALUES ($1, $2, $3, $4, 'claude', 'sonnet', $5) RETURNING id",
        )
        .bind(self.ws)
        .bind(title)
        .bind(user)
        .bind(self.agent)
        .bind(temporary)
        .fetch_one(self.pool())
        .await
        .expect("chat");
        for (i, (role, body)) in messages.iter().enumerate() {
            sqlx::query(
                "INSERT INTO chat_messages (session_id, seq, role, body_md) VALUES ($1, $2, $3, $4)",
            )
            .bind(chat)
            .bind(i as i64 + 1)
            .bind(role)
            .bind(body)
            .execute(self.pool())
            .await
            .expect("message");
        }
        chat
    }

    pub async fn library_item(
        &self,
        title: &str,
        filename: &str,
        content_type: &str,
        size: i64,
        blob_key: &str,
    ) -> Uuid {
        sqlx::query_scalar(
            "INSERT INTO library_items (workspace_id, user_id, kind, title, filename, content_type, size_bytes, blob_key)
             VALUES ($1, $2, 'document', $3, $4, $5, $6, $7) RETURNING id",
        )
        .bind(self.ws)
        .bind(self.me)
        .bind(title)
        .bind(filename)
        .bind(content_type)
        .bind(size)
        .bind(blob_key)
        .fetch_one(self.pool())
        .await
        .expect("library item")
    }
}

/// Scripted embedder mimicking a dense model's geometry in deterministic unit
/// tests: a text embeds to the vector of the first needle it contains, else to
/// the fourth axis. Port of Go's `scriptedAppleNLEmbedder` /
/// `scriptedBGEEmbedder`.
pub(crate) struct Scripted {
    pub model: String,
    pub doc_vectors: Vec<(&'static str, Vec<f32>)>,
    pub query_vectors: Option<Vec<(&'static str, Vec<f32>)>>,
    pub query_calls: std::sync::atomic::AtomicU32,
}

impl Scripted {
    pub fn arc(
        model: &str,
        doc_vectors: Vec<(&'static str, Vec<f32>)>,
        query_vectors: Option<Vec<(&'static str, Vec<f32>)>>,
    ) -> Arc<Self> {
        Arc::new(Self {
            model: model.to_owned(),
            doc_vectors,
            query_vectors,
            query_calls: std::sync::atomic::AtomicU32::new(0),
        })
    }
}

impl Embedder for Scripted {
    fn model(&self) -> String {
        self.model.clone()
    }

    fn dim(&self) -> usize {
        4
    }

    fn embed<'a>(&'a self, texts: &'a [String]) -> BoxFuture<'a, Result<Vec<Vec<f32>>, AppError>> {
        Box::pin(async move {
            Ok(texts
                .iter()
                .map(|t| {
                    self.doc_vectors
                        .iter()
                        .find(|(needle, _)| t.contains(needle))
                        .map_or_else(|| normalize(&[0.0, 0.0, 0.0, 1.0]), |(_, v)| normalize(v))
                })
                .collect())
        })
    }

    fn embed_query<'a>(
        &'a self,
        query: &'a str,
    ) -> Option<BoxFuture<'a, Result<Vec<f32>, AppError>>> {
        let qv = self.query_vectors.as_ref()?;
        self.query_calls
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Some(Box::pin(async move {
            Ok(qv
                .iter()
                .find(|(needle, _)| query.contains(needle))
                .map_or_else(|| normalize(&[0.0, 0.0, 0.0, 1.0]), |(_, v)| normalize(v)))
        }))
    }
}
