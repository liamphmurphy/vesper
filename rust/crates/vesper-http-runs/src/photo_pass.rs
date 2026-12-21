//! The settlement photo pass. Once a reply is stored, the control plane
//! decides which photos it shows: the plan comes from the question and the
//! conversation, the candidates from what the reply cites, the rest from
//! Commons. The result lives on the message, so every client renders the
//! same pictures and a later turn knows what was already shown. Nothing
//! here depends on which harness wrote the reply.

use std::sync::Arc;
use std::time::Duration;

use sqlx::PgPool;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_knowledge::linkpreview::{previewable, valid};
use vesper_knowledge::photos::{Candidate, Request, Resolved, Service, gallery_candidates};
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
    question_seq: i64,
    body_md: String,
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
            // A queued message can already precede the reply in the log.
            // Only use the question belonging to this turn and its history.
            "SELECT m.session_id, m.seq, m.body_md, COALESCE((
                 SELECT max(q.seq) FROM chat_messages q WHERE q.session_id=m.session_id
                 AND q.role='user' AND q.run_turn_id=m.run_turn_id AND q.seq<m.seq
             ), m.seq-1) AS question_seq FROM chat_messages m
             JOIN chat_sessions s ON s.id = m.session_id
             JOIN runs r ON r.id = m.run_id AND r.workspace_id = s.workspace_id
             WHERE m.id = $1 AND s.workspace_id = $2 AND m.role = 'assistant' AND m.photos IS NULL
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
            "SELECT CASE WHEN context_refs='[]'::jsonb AND NOT EXISTS
             (SELECT 1 FROM chat_attachments a WHERE a.message_id=m.id) THEN body_md ELSE '' END
             FROM chat_messages m WHERE session_id = $1 AND seq <= $2 AND role = 'user'
             ORDER BY seq DESC LIMIT $3",
        )
        .bind(reply.session_id)
        .bind(reply.question_seq)
        .bind(QUESTION_HISTORY)
        .fetch_all(&self.pool)
        .await
        .map_err(db)?;
        let mut resolved = match questions.first() {
            Some(question) => {
                self.choose(workspace_id, &reply, question, &questions[1..])
                    .await?
            }
            None => Resolved::new(vec![]),
        };
        if resolved.unavailable {
            tracing::warn!(%message_id, "photo pass: Commons search unavailable");
        }
        // Two replies can finish their network work out of order. Serialize
        // only the final check and write, never the fetches. The first set
        // already visible in the chat wins, even if its turn started later.
        if resolved.items.is_empty() {
            let payload = serde_json::to_value(&resolved).map_err(AppError::internal)?;
            qc::set_chat_message_photos(&self.pool, message_id, &payload)
                .await
                .map_err(db)?;
        } else {
            let mut tx = self.pool.begin().await.map_err(db)?;
            qc::lock_chat_session(&mut *tx, reply.session_id, workspace_id)
                .await
                .map_err(db)?;
            let shown = Resolved::history(
                &qc::chat_photo_history(&mut *tx, reply.session_id, None)
                    .await
                    .map_err(db)?,
            );
            resolved
                .items
                .retain(|p| !shown.iter().any(|old| old.matches(&p.seen)));
            let payload = serde_json::to_value(&resolved).map_err(AppError::internal)?;
            qc::set_chat_message_photos(&mut *tx, message_id, &payload)
                .await
                .map_err(db)?;
            tx.commit().await.map_err(db)?;
        }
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
        if plan.limit == 0
            || matches!(fence, Some("ui" | "briefing" | "hero" | "recommend"))
            || vesper_knowledge::composition::has_images(&reply.body_md)
        {
            return Ok(Resolved::new(vec![]));
        }
        let mut candidates: Vec<Candidate> = Vec::new();
        let mut add = |item: Candidate| {
            if item.url.starts_with("https://")
                && valid(&item.url)
                && !candidates.iter().any(|c| c.url == item.url)
            {
                candidates.push(item);
            }
        };
        let gallery = gallery_candidates(&reply.body_md);
        let from_tool = !gallery.is_empty() && gallery.iter().all(|item| item.preview_id.is_some());
        for item in gallery {
            add(item);
        }
        if !contextual && !from_tool {
            for (url, caption) in markdown_photos(&reply.body_md) {
                add(Candidate {
                    preview_id: None,
                    url: url.to_owned(),
                    caption: Some(caption.to_owned()),
                });
            }
            for cited in previewable(&reply.body_md) {
                add(Candidate {
                    preview_id: None,
                    url: cited.url,
                    caption: None,
                });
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
                .map_err(AppError::internal)?,
        );
        let request = Request {
            workspace_id,
            search: if ambiguous || contextual || from_tool {
                None
            } else {
                plan.search_query()
            },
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
            .map_err(AppError::internal)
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
    use serde_json::Value;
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

    #[tokio::test]
    async fn bracketed_sources_recover_without_a_tool_on_every_harness() {
        let Some(e) = setup().await else { return };
        for (index, harness) in vesper_harness::agentdef::HARNESSES.into_iter().enumerate() {
            sqlx::query("UPDATE runs SET harness=$2, resolved_spec=$3 WHERE id=$1")
                .bind(e.run)
                .bind(harness)
                .bind(serde_json::json!({"harness_options":{"web_search":"true"}}))
                .execute(&e.db.pool)
                .await
                .unwrap();
            let url = format!("https://redirect.example/token-{index}");
            let final_url = format!("https://publisher.example/gala-gown-{index}");
            sqlx::query(
                "INSERT INTO link_previews
                (workspace_id,url,final_url,kind,title,blob_key,image_width,image_height)
                VALUES ($1,$2,$3,'site','A gala gown','fixture',800,1200)",
            )
            .bind(e.ws)
            .bind(&url)
            .bind(&final_url)
            .execute(&e.db.pool)
            .await
            .unwrap();
            let seq = 4 * index as i64 + 1;
            message(&e, seq, "user", "Show me photos of the gala outfits").await;
            let text = format!("A gown [1].\n\nSources:\n[1] [News]({url})");
            let reply = message(&e, seq + 1, "assistant", &text).await;
            let out = e.pass.run(e.ws, reply).await.unwrap().unwrap();
            assert_eq!(out.items.len(), 1, "{harness}");
            assert_eq!(out.items[0].page_url, final_url);
            message(&e, seq + 2, "user", "How old is she?").await;
            let fact = message(&e, seq + 3, "assistant", &text).await;
            assert!(
                e.pass
                    .run(e.ws, fact)
                    .await
                    .unwrap()
                    .unwrap()
                    .items
                    .is_empty(),
                "{harness}"
            );
        }
        e.db.close().await;
    }

    #[tokio::test]
    async fn queued_question_cannot_change_the_current_turns_intent() {
        let Some(e) = setup().await else { return };
        sqlx::query("UPDATE runs SET resolved_spec=$2 WHERE id=$1")
            .bind(e.run)
            .bind(serde_json::json!({"harness_options":{"web_search":"true"}}))
            .execute(&e.db.pool)
            .await
            .unwrap();
        let turn: Uuid = sqlx::query_scalar(
            "INSERT INTO run_turns (run_id, seq, trigger, status) VALUES ($1, 1, 'start', 'running') RETURNING id"
        ).bind(e.run).fetch_one(&e.db.pool).await.unwrap();
        sqlx::query("INSERT INTO link_previews (workspace_id,url,kind,title,blob_key,image_width,image_height)
            VALUES ($1,'https://news.example/gala','site','A gala gown','fixture',800,1200)")
            .bind(e.ws).execute(&e.db.pool).await.unwrap();
        let question = message(&e, 1, "user", "Show me the gala outfits").await;
        message(&e, 2, "user", "How old is she?").await;
        let reply = message(
            &e,
            3,
            "assistant",
            "A gown.\n\nSources:\n[1] [News](https://news.example/gala)",
        )
        .await;
        sqlx::query("UPDATE chat_messages SET run_turn_id=$1 WHERE id IN ($2,$3)")
            .bind(turn)
            .bind(question)
            .bind(reply)
            .execute(&e.db.pool)
            .await
            .unwrap();
        let out = e.pass.run(e.ws, reply).await.unwrap().unwrap();
        assert_eq!(out.items.len(), 1);
        e.db.close().await;
    }

    #[tokio::test]
    async fn gallery_ids_reuse_the_publisher_and_history_survives_reloading() {
        let Some(e) = setup().await else { return };
        sqlx::query("UPDATE runs SET resolved_spec=$2 WHERE id=$1")
            .bind(e.run)
            .bind(serde_json::json!({"harness_options":{"web_search":"true"}}))
            .execute(&e.db.pool)
            .await
            .unwrap();
        let page = "https://example.org/alex-rivera-gala";
        let preview:Uuid=sqlx::query_scalar("INSERT INTO link_previews
            (workspace_id,url,final_url,kind,title,blob_key,image_width,image_height)
            VALUES ($1,'https://redirect.example/token',$2,'site','Alex Rivera gala gown','test',800,1200) RETURNING id")
            .bind(e.ws).bind(page).fetch_one(&e.db.pool).await.unwrap();
        let gallery =
            serde_json::json!({"items":[{"preview_id":preview,"url":page,"caption":"Gala gown"}]});
        let body = format!("~~~gallery\n{gallery}\n~~~");
        message(&e, 1, "user", "Tell me about Alex Rivera").await;
        message(&e, 2, "assistant", "A singer.").await;
        message(&e, 3, "user", "Show me her outfits").await;
        let first = message(&e, 4, "assistant", &body).await;
        let photos = e.pass.run(e.ws, first).await.unwrap().unwrap();
        assert_eq!(photos.items[0].preview_id, preview);
        assert_eq!(photos.items[0].page_url, page);
        message(&e, 5, "user", "Show me more photos of her").await;
        let next = message(&e, 6, "assistant", &body).await;
        let reloaded = PhotoPass::new(e.db.pool.clone(), e.pass.photos.clone());
        assert!(
            reloaded
                .run(e.ws, next)
                .await
                .unwrap()
                .unwrap()
                .items
                .is_empty()
        );
        // Recreate the race between two settlement tasks. Neither has a
        // stored selection to consult until one completes its write.
        sqlx::query("UPDATE chat_messages SET photos=NULL WHERE session_id=$1")
            .bind(e.chat)
            .execute(&e.db.pool)
            .await
            .unwrap();
        let (a, b) = tokio::join!(e.pass.run(e.ws, first), reloaded.run(e.ws, next));
        assert_eq!(
            a.unwrap().unwrap().items.len() + b.unwrap().unwrap().items.len(),
            1
        );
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
