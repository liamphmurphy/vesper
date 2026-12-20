//! The settlement photo pass. Once a reply is stored, the control plane
//! decides which photos it shows: the plan comes from the question and the
//! conversation, the candidates from what the reply cites, the rest from
//! Commons. The result lives on the message, so every client renders the
//! same pictures and a later turn knows what was already shown. Nothing
//! here depends on which harness wrote the reply.

use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_knowledge::linkpreview::{previewable, valid};
use vesper_knowledge::photos::{Candidate, Request, Resolved, Service};
use vesper_proto::photos::{Plan, visual_fence};
use vesper_proto::subject::{Subject, markdown_photos};
use vesper_runner::engine::chat::ReplyPhotos;
use vesper_runner::store::chat as qc;

/// How long one reply's pass may spend on the web.
const BUDGET: Duration = Duration::from_secs(10);
/// Earlier questions consulted for the subject the conversation is about.
const QUESTION_HISTORY: i64 = 12;

#[derive(Clone)]
pub struct PhotoPass {
    pool: PgPool,
    photos: Arc<Service>,
}

#[derive(sqlx::FromRow)]
struct Reply {
    session_id: Uuid,
    seq: i64,
    body_md: String,
}

/// The items of the reply's own `gallery` fences, with their captions.
fn gallery_candidates(markdown: &str) -> Vec<Candidate> {
    let mut out = Vec::new();
    let mut body: Option<(u8, usize, String)> = None;
    for raw in markdown.split('\n') {
        let line = raw.trim_end_matches('\r');
        let trimmed = line.trim_start();
        if let Some((marker, len, text)) = &mut body {
            let close = trimmed.bytes().take_while(|&b| b == *marker).count();
            if close >= *len && trimmed[close..].trim().is_empty() {
                if let Ok(spec) = serde_json::from_str::<Value>(text) {
                    for item in spec["items"].as_array().into_iter().flatten() {
                        let caption = item["caption"]
                            .as_str()
                            .or_else(|| item["title"].as_str())
                            .map(|c| c.split_whitespace().collect::<Vec<_>>().join(" "))
                            .filter(|c| !c.is_empty());
                        for key in ["image", "url"] {
                            if let Some(url) = item[key].as_str() {
                                out.push(Candidate {
                                    url: url.trim().to_owned(),
                                    caption: caption.clone(),
                                });
                            }
                        }
                    }
                }
                body = None;
            } else {
                text.push_str(line);
                text.push('\n');
            }
            continue;
        }
        let Some(first @ (b'`' | b'~')) = trimmed.as_bytes().first().copied() else {
            continue;
        };
        let len = trimmed.bytes().take_while(|&b| b == first).count();
        if len < 3 {
            continue;
        }
        let info = trimmed[len..].split_whitespace().next().unwrap_or_default();
        if info.eq_ignore_ascii_case("gallery") {
            body = Some((first, len, String::new()));
        }
    }
    out
}

impl PhotoPass {
    pub fn new(pool: PgPool, photos: Arc<Service>) -> Self {
        Self { pool, photos }
    }

    /// Chooses and stores the photos of the reply `message_id`. `None` when
    /// the reply is not one the pass applies to (a Space, a coding chat, a
    /// chat without web access), in which case the message keeps no payload
    /// and clients keep their own behaviour.
    pub async fn run(
        &self,
        workspace_id: Uuid,
        message_id: Uuid,
    ) -> Result<Option<Resolved>, AppError> {
        let db = |e: sqlx::Error| AppError::internal(e);
        let reply: Option<Reply> = sqlx::query_as(
            "SELECT m.session_id, m.seq, m.body_md FROM chat_messages m
             JOIN chat_sessions s ON s.id = m.session_id
             JOIN runs r ON r.id = m.run_id AND r.workspace_id = s.workspace_id
             WHERE m.id = $1 AND s.workspace_id = $2 AND m.role = 'assistant'
               AND s.space_id IS NULL AND NOT s.local_only AND NOT s.temporary
               AND NOT s.hidden AND s.repo_url IS NULL
               AND r.resolved_spec->'harness_options'->>'web_search' = 'true'",
        )
        .bind(message_id)
        .bind(workspace_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(db)?;
        let Some(reply) = reply else {
            return Ok(None);
        };
        let questions: Vec<String> = sqlx::query_scalar(
            "SELECT body_md FROM chat_messages WHERE session_id = $1 AND seq < $2 AND role = 'user'
             ORDER BY seq DESC LIMIT $3",
        )
        .bind(reply.session_id)
        .bind(reply.seq)
        .bind(QUESTION_HISTORY)
        .fetch_all(&self.pool)
        .await
        .map_err(db)?;
        let resolved = match questions.first() {
            Some(question) => {
                self.choose(workspace_id, &reply, question, &questions[1..])
                    .await?
            }
            None => Resolved::new(vec![]),
        };
        let payload = serde_json::to_value(&resolved).map_err(|e| AppError::internal(e))?;
        qc::set_chat_message_photos(&self.pool, message_id, &payload)
            .await
            .map_err(db)?;
        Ok(Some(resolved))
    }

    async fn choose(
        &self,
        workspace_id: Uuid,
        reply: &Reply,
        question: &str,
        earlier: &[String],
    ) -> Result<Resolved, AppError> {
        let subject = Subject::from_question(question);
        let mut history = earlier.iter().filter_map(|q| Subject::from_question(q));
        let previous = history.next();
        let repeated = subject
            .as_ref()
            .is_some_and(|s| previous.as_ref() == Some(s) || history.any(|old| old == *s));
        let mut plan = Plan::new(
            question,
            subject.as_ref().map(|s| s.title.as_str()),
            previous.as_ref().map(|s| s.title.as_str()),
            repeated,
        );
        let fence = visual_fence(&reply.body_md);
        let contextual = fence == Some("gallery") && plan.limit == 0;
        if contextual {
            plan.limit = plan.gallery_limit();
        }
        // A briefing, hero or recommend fence is the reply's own visual.
        if plan.limit == 0 || matches!(fence, Some("briefing" | "hero" | "recommend")) {
            return Ok(Resolved::new(vec![]));
        }
        let mut candidates: Vec<Candidate> = Vec::new();
        let mut add = |url: &str, caption: Option<String>| {
            if url.starts_with("https://") && valid(url) && !candidates.iter().any(|c| c.url == url)
            {
                candidates.push(Candidate {
                    url: url.to_owned(),
                    caption,
                });
            }
        };
        // Authored captions can place a photo; a citation's label cannot.
        for (url, caption) in markdown_photos(&reply.body_md) {
            add(url, Some(caption.to_owned()));
        }
        for item in gallery_candidates(&reply.body_md) {
            add(&item.url, item.caption);
        }
        if !contextual {
        for cited in previewable(&reply.body_md) {
            add(&cited.url, None);
        }
        }
        let ambiguous = subject.as_ref().is_some_and(|s| s.affiliation.is_some());
        if ambiguous {
            // A qualified name ("Courtney Miller from Smosh") needs the
            // identity-checked portrait; publisher headlines can't tell.
            candidates.clear();
        }
        let portrait = subject.filter(|s| plan.is_profile() && s.introduces(&reply.body_md));
        let shown = Resolved::history(
            &qc::chat_photo_history(&self.pool, reply.session_id, Some(reply.seq))
                .await
                .map_err(|e| AppError::internal(e))?,
        );
        let request = Request {
            workspace_id,
            search: if ambiguous || contextual { None } else { plan.search_query() },
            plan,
            subject: portrait,
            candidates,
            history: shown,
            keep_order: fence == Some("gallery"),
            budget: BUDGET,
        };
        self.photos
            .resolve(request)
            .await
            .map_err(|e| AppError::internal(e))
    }
}

impl ReplyPhotos for PhotoPass {
    fn reply_settled(&self, workspace_id: Uuid, message_id: Uuid) {
        let pass = self.clone();
        tokio::spawn(async move {
            if let Err(err) = pass.run(workspace_id, message_id).await {
                tracing::warn!(%message_id, %err, "photo pass");
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vesper_db::testdb;
    use vesper_knowledge::linkpreview::Fetcher;

    struct Env {
        db: testdb::TestDb,
        pass: PhotoPass,
        ws: Uuid,
        chat: Uuid,
        run: Uuid,
    }

    async fn setup() -> Option<Env> {
        let db = match testdb::new().await {
            Ok(db) => db,
            Err(e) if e.is_skip() => return None,
            Err(e) => panic!("{e}"),
        };
        let pool = db.pool.clone();
        let ws: Uuid = sqlx::query_scalar(
            "INSERT INTO workspaces (name, slug) VALUES ('Photos', 'photos-' || gen_random_uuid()::text) RETURNING id",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        let user: Uuid = sqlx::query_scalar(
            "INSERT INTO users (workspace_id, name, email, initials, password_hash) VALUES ($1, 'Alice', 'alice@example.com', 'AL', 'x') RETURNING id",
        )
        .bind(ws)
        .fetch_one(&pool)
        .await
        .unwrap();
        let agent: Uuid = sqlx::query_scalar(
            "INSERT INTO agents (workspace_id, name, handle, kind) VALUES ($1, 'Assistant', 'assistant', 'assistant') RETURNING id",
        )
        .bind(ws)
        .fetch_one(&pool)
        .await
        .unwrap();
        let run: Uuid = sqlx::query_scalar(
            "INSERT INTO runs (workspace_id, agent_id, mode, state, purpose, harness, model, resolved_spec) \
             VALUES ($1, $2, 'managed', 'running', 'chat', 'claude', 'sonnet', '{}'::jsonb) RETURNING id",
        )
        .bind(ws)
        .bind(agent)
        .fetch_one(&pool)
        .await
        .unwrap();
        let chat: Uuid = sqlx::query_scalar(
            "INSERT INTO chat_sessions (workspace_id, title, created_by, agent_id, harness, model, current_run_id, state) \
             VALUES ($1, '', $2, $3, 'claude', 'sonnet', $4, 'idle') RETURNING id",
        )
        .bind(ws)
        .bind(user)
        .bind(agent)
        .bind(run)
        .fetch_one(&pool)
        .await
        .unwrap();
        let photos = Arc::new(Service::new(
            pool.clone(),
            None,
            "artifacts".into(),
            Arc::new(Fetcher::new().unwrap()),
        ));
        Some(Env {
            pass: PhotoPass::new(pool, photos),
            db,
            ws,
            chat,
            run,
        })
    }

    async fn message(e: &Env, seq: i64, role: &str, body: &str) -> Uuid {
        sqlx::query_scalar(
            "INSERT INTO chat_messages (session_id, seq, role, body_md, run_id) VALUES ($1, $2, $3, $4, $5) RETURNING id",
        )
        .bind(e.chat)
        .bind(seq)
        .bind(role)
        .bind(body)
        .bind(e.run)
        .fetch_one(&e.db.pool)
        .await
        .unwrap()
    }

    async fn stored(e: &Env, id: Uuid) -> Option<Value> {
        sqlx::query_scalar("SELECT photos FROM chat_messages WHERE id = $1")
            .bind(id)
            .fetch_one(&e.db.pool)
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn only_web_enabled_personal_chats_get_a_payload_and_it_marks_the_pass_as_run() {
        let Some(e) = setup().await else { return };
        message(&e, 1, "user", "Tell me about Alex Rivera").await;
        let intro = message(&e, 2, "assistant", "**Alex Rivera** is a singer.").await;
        // No web access: the pass leaves the reply alone.
        assert!(e.pass.run(e.ws, intro).await.unwrap().is_none());
        assert_eq!(stored(&e, intro).await, None);

        sqlx::query("UPDATE runs SET resolved_spec = '{\"harness_options\":{\"web_search\":\"true\"}}'::jsonb WHERE id = $1")
            .bind(e.run)
            .execute(&e.db.pool)
            .await
            .unwrap();
        message(&e, 3, "user", "How old is she?").await;
        let fact = message(&e, 4, "assistant", "She is 29.").await;
        let out = e.pass.run(e.ws, fact).await.unwrap().unwrap();
        assert!(out.items.is_empty());
        assert_eq!(stored(&e, fact).await.unwrap()["v"], 1);
        assert_eq!(
            stored(&e, fact).await.unwrap()["items"],
            serde_json::json!([])
        );

        // A visual question with a page the fetcher refuses (a loopback
        // address) runs the pass to completion and records an empty set.
        message(&e, 5, "user", "What did she wear to the Grammys in 2024?").await;
        let outfit = message(
            &e,
            6,
            "assistant",
            "A silver gown [1].\n\nSources:\n[1] [Vogue](https://127.0.0.1:9/alex-rivera-grammys-2024)",
        )
        .await;
        let out = e.pass.run(e.ws, outfit).await.unwrap().unwrap();
        assert!(out.items.is_empty());
        assert!(stored(&e, outfit).await.is_some());

        // Someone else's user message is not this chat's reply.
        assert!(e.pass.run(e.ws, Uuid::now_v7()).await.unwrap().is_none());
        e.db.close().await;
    }

    #[test]
    fn gallery_items_keep_their_captions_and_both_urls() {
        let md = "Intro\n\n```gallery\n{\"items\":[{\"image\":\"https://i.example/a.jpg\",\"url\":\"https://p.example/a\",\"caption\":\"At the  gala\"},{\"url\":\"https://p.example/b\"}]}\n```\n\n```json\n{\"items\":[{\"url\":\"https://not.example/\"}]}\n```";
        let got = gallery_candidates(md);
        assert_eq!(got.len(), 3);
        assert_eq!(got[0].url, "https://i.example/a.jpg");
        assert_eq!(got[0].caption.as_deref(), Some("At the gala"));
        assert_eq!(got[1].url, "https://p.example/a");
        assert_eq!(got[2].caption, None);
    }
}
