//! Port of `server/internal/wiki/canvas_move.go`: "Save to Knowledge" for a
//! text canvas in an ordinary chat.
//!
//! The chat session read is cut down to the two columns used (`id`,
//! `created_by`), and the canvas queries are written inline.

use sqlx::PgConnection;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_core::pageview;
use vesper_db::models::Artifact;

use super::notes::{MODE_CREATE, MODE_REPLACE, Save, SaveResult};
use super::queries::db;
use super::service::Service;
use crate::artifacts::{Actor, PUBLISHED};
use crate::links::resolve::ARTIFACT_COLUMNS;

impl Service {
    /// The canvas becomes a private page with every version, its author and
    /// its comments, the chat stays attached to the page, and the canvas is
    /// deleted so the two can't drift apart the way "Promote" copies did. A
    /// Doc the migration already moved returns its existing page instead of a
    /// second one.
    pub async fn move_canvas_to_page(
        &self,
        ws: Uuid,
        user: Uuid,
        chat_id: Uuid,
        canvas_id: Uuid,
        folder: &str,
    ) -> Result<SaveResult, AppError> {
        pageview::person(user, async {
            let mut tx = self.begin(ws).await?;
            let chat: Option<(Uuid, Uuid)> = sqlx::query_as(
                "SELECT id, created_by FROM chat_sessions WHERE id = $1 AND workspace_id = $2",
            )
            .bind(chat_id)
            .bind(ws)
            .fetch_optional(&mut *tx)
            .await
            .map_err(db)?;
            let Some((chat_id, created_by)) = chat.filter(|(_, by)| *by == user) else {
                return Err(AppError::NotFound);
            };
            let _ = created_by;
            if let Some(moved) = doc_page_redirect(&mut tx, ws, canvas_id, user).await? {
                return Ok(SaveResult {
                    note: moved,
                    version: None,
                    created: false,
                    state: PUBLISHED.to_owned(),
                });
            }
            let cv: Option<(Uuid, String, String)> = sqlx::query_as(
                "SELECT id, kind, title FROM chat_canvases WHERE id = $1 AND session_id = $2 FOR UPDATE",
            )
            .bind(canvas_id)
            .bind(chat_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(db)?;
            let (cv_id, kind, cv_title) = cv.ok_or(AppError::NotFound)?;
            if kind != "text" {
                return Err(AppError::invalid(
                    "canvas",
                    "only text canvases can be saved to Knowledge",
                ));
            }
            // Newest first, without bodies.
            let seqs: Vec<i32> = sqlx::query_scalar(
                "SELECT seq FROM chat_canvas_versions WHERE canvas_id = $1 ORDER BY seq DESC",
            )
            .bind(cv_id)
            .fetch_all(&mut *tx)
            .await
            .map_err(db)?;
            if seqs.is_empty() {
                return Err(AppError::invalid("canvas", "has no content to save"));
            }
            let mut res: Option<SaveResult> = None;
            // Oldest first, so the page's history reads in the canvas's order.
            for seq in seqs.into_iter().rev() {
                let (body, note, author_type, author_id): (String, String, String, Uuid) =
                    sqlx::query_as(
                        "SELECT body, note, author_type, author_id FROM chat_canvas_versions WHERE canvas_id = $1 AND seq = $2",
                    )
                    .bind(cv_id)
                    .bind(seq)
                    .fetch_one(&mut *tx)
                    .await
                    .map_err(db)?;
                let mut save = Save {
                    body,
                    note,
                    audience: "private".to_owned(),
                    ..Save::default()
                };
                match &res {
                    None => {
                        save.title = Some(cv_title.clone());
                        save.auto_path = true;
                        save.folder = folder.to_owned();
                        save.mode = MODE_CREATE.to_owned();
                    }
                    Some(prev) => {
                        save.page_id = Some(prev.note.id);
                        save.path = prev.note.path.clone().unwrap_or_default();
                        save.mode = MODE_REPLACE.to_owned();
                    }
                }
                res = Some(
                    self.write(
                        &mut tx,
                        ws,
                        &Actor {
                            kind: author_type,
                            id: author_id,
                        },
                        save,
                        PUBLISHED,
                    )
                    .await?,
                );
            }
            let res = res.ok_or(AppError::NotFound)?;
            sqlx::query(
                "WITH page AS (
  UPDATE artifacts a SET chat_session_id = $1
  WHERE a.id = $2::uuid AND a.workspace_id = $3::uuid
  AND artifact_visible(a.audience, a.owner_user_id, $4::uuid)
  RETURNING a.id, a.workspace_id
)
INSERT INTO dock_chats (workspace_id, user_id, scope, chat_id)
SELECT page.workspace_id, c.created_by, 'page:' || page.id, c.id
FROM page JOIN chat_sessions c ON c.id = $1::uuid AND c.workspace_id = page.workspace_id
ON CONFLICT (user_id, scope, chat_id) DO UPDATE SET attached_at = now()",
            )
            .bind(chat_id)
            .bind(res.note.id)
            .bind(ws)
            .bind(user)
            .execute(&mut *tx)
            .await
            .map_err(db)?;
            sqlx::query(
                "INSERT INTO page_comments(id,artifact_id,parent_id,seq,author_type,author_id,body,anchor,target_lost,status,suggestion,sent_in_message_id,created_at,updated_at)
SELECT c.id,a.id,c.parent_id,c.seq,c.author_type,c.author_id,c.body,c.anchor,c.target_lost,c.status,c.suggestion,c.sent_in_message_id,c.created_at,c.updated_at
FROM chat_canvas_comments c JOIN artifacts a ON a.id=$1 AND a.workspace_id=$2
WHERE c.canvas_id=$3 AND artifact_visible(a.audience,a.owner_user_id,$4::uuid)",
            )
            .bind(res.note.id)
            .bind(ws)
            .bind(cv_id)
            .bind(user)
            .execute(&mut *tx)
            .await
            .map_err(db)?;
            sqlx::query("DELETE FROM chat_canvases WHERE id = $1 AND session_id = $2")
                .bind(cv_id)
                .bind(chat_id)
                .execute(&mut *tx)
                .await
                .map_err(db)?;
            tx.commit().await.map_err(db)?;
            Ok(res)
        })
        .await
    }
}

/// `GetDocPageRedirect`: the page a Doc was already moved to.
async fn doc_page_redirect(
    conn: &mut PgConnection,
    ws: Uuid,
    canvas_id: Uuid,
    viewer: Uuid,
) -> Result<Option<Artifact>, AppError> {
    let cols = ARTIFACT_COLUMNS
        .split(", ")
        .map(|c| format!("a.{c}"))
        .collect::<Vec<_>>()
        .join(", ");
    sqlx::query_as::<_, Artifact>(sqlx::AssertSqlSafe(format!(
        "SELECT {cols} FROM doc_page_redirects d JOIN artifacts a ON a.id=d.artifact_id
WHERE d.canvas_id=$1 AND a.workspace_id=$2
AND artifact_visible(a.audience,a.owner_user_id,$3::uuid)"
    )))
    .bind(canvas_id)
    .bind(ws)
    .bind(viewer)
    .fetch_optional(conn)
    .await
    .map_err(db)
}

#[cfg(test)]
mod tests {
    use uuid::Uuid;
    use vesper_core::error::AppError;
    use vesper_core::pageview;

    use crate::wiki::pages::{PageQuery, query_pages};
    use crate::wiki::queries::list_notes;
    use crate::wiki::test_support::{Env, setup};

    // LAZYAGENTS-212: every deck and design is a Knowledge page. The page links
    // to the canvas, which stays the body (and keeps its versions, reviews and
    // the persona's tools); these tests hold the database to that, since the
    // link is kept by triggers rather than by each place a canvas is made.

    async fn chat(e: &Env) -> Uuid {
        sqlx::query_scalar(
            "INSERT INTO chat_sessions (workspace_id, title, created_by, agent_id, harness, model) VALUES ($1, 'Work', $2, $3, 'claude-code', 'opus') RETURNING id",
        )
        .bind(e.ws)
        .bind(e.me)
        .bind(e.atlas)
        .fetch_one(e.pool())
        .await
        .expect("chat")
    }

    async fn canvas(e: &Env, chat: Uuid, kind: &str, title: &str) -> Uuid {
        sqlx::query_scalar(
            "INSERT INTO chat_canvases (session_id, kind, title) VALUES ($1, $2, $3) RETURNING id",
        )
        .bind(chat)
        .bind(kind)
        .bind(title)
        .fetch_one(e.pool())
        .await
        .expect("canvas")
    }

    async fn canvas_page(
        e: &Env,
        canvas: Uuid,
        viewer: Uuid,
    ) -> Option<(Uuid, Option<String>, String)> {
        sqlx::query_as(
            "SELECT ar.id, ar.path, ar.title FROM artifacts ar
WHERE ar.canvas_id = $1 AND ar.workspace_id = $2 AND artifact_visible(ar.audience, ar.owner_user_id, $3::uuid)",
        )
        .bind(canvas)
        .bind(e.ws)
        .bind(viewer)
        .fetch_optional(e.pool())
        .await
        .expect("canvas page")
    }

    #[tokio::test]
    async fn decks_and_designs_are_private_pages_in_their_folders() {
        let Some(e) = setup().await else { return };
        let chat = chat(&e).await;
        let deck = canvas(&e, chat, "deck", "Q4/Q1 review").await;
        let design = canvas(&e, chat, "design", "Checkout flow").await;
        let again = canvas(&e, chat, "deck", "Q4/Q1 review").await;
        let text = canvas(&e, chat, "text", "Notes").await;

        for (cv, path) in [
            // A slash in the title can't make folders.
            (deck, "Slides/Q4-Q1 review"),
            (design, "Designs/Checkout flow"),
            // The same title again gets the next free path.
            (again, "Slides/Q4-Q1 review (2)"),
        ] {
            let (id, p, _) = canvas_page(&e, cv, e.me).await.expect(path);
            assert_eq!(p.as_deref(), Some(path));
            let a = sqlx::query_as::<_, vesper_db::models::Artifact>(sqlx::AssertSqlSafe(format!(
                "SELECT {} FROM artifacts WHERE id = $1",
                crate::links::resolve::ARTIFACT_COLUMNS
            )))
            .bind(id)
            .fetch_one(e.pool())
            .await
            .expect("artifact");
            // A page that opens: private to the chat's owner, published, and
            // attached to the canvas's chat.
            assert_eq!(a.audience, "private", "{path}");
            assert_eq!(a.owner_user_id, Some(e.me), "{path}");
            assert!(a.current_version_id.is_some(), "{path}");
            assert_eq!(a.chat_session_id, Some(chat), "{path}");
        }
        assert!(canvas_page(&e, text, e.me).await.is_none());
        // Private: nobody else finds it, and the tree lists it with its kind
        // for its owner.
        assert!(canvas_page(&e, deck, Uuid::new_v4()).await.is_none());
        let mut conn = e.pool().acquire().await.expect("conn");
        let rows = list_notes(&mut conn, e.ws, Some(e.me), false, None)
            .await
            .expect("list");
        let kinds: std::collections::HashMap<String, String> = rows
            .into_iter()
            .map(|r| (r.path.unwrap_or_default(), r.canvas_kind))
            .collect();
        assert_eq!(kinds["Slides/Q4-Q1 review"], "deck");
        assert_eq!(kinds["Designs/Checkout flow"], "design");
    }

    #[tokio::test]
    async fn renaming_a_deck_renames_its_page_and_deleting_the_page_deletes_the_deck() {
        let Some(e) = setup().await else { return };
        let chat = chat(&e).await;
        let deck = canvas(&e, chat, "deck", "Draft").await;
        let (page_id, path, _) = canvas_page(&e, deck, e.me).await.expect("page");
        sqlx::query("UPDATE chat_canvases SET title = 'Board update' WHERE id = $1")
            .bind(deck)
            .execute(e.pool())
            .await
            .expect("retitle");
        let (_, renamed_path, renamed_title) = canvas_page(&e, deck, e.me).await.expect("page");
        // The title follows the deck; the path stays where the person put it.
        assert_eq!(renamed_title, "Board update");
        assert_eq!(renamed_path, path);

        // Retitling the page in Knowledge retitles the deck, so neither undoes
        // the other later.
        sqlx::query("UPDATE artifacts SET title = 'Q4 board update' WHERE id = $1")
            .bind(page_id)
            .execute(e.pool())
            .await
            .expect("retitle page");
        let deck_title: String =
            sqlx::query_scalar("SELECT title FROM chat_canvases WHERE id = $1")
                .bind(deck)
                .fetch_one(e.pool())
                .await
                .expect("title");
        assert_eq!(deck_title, "Q4 board update");

        // Ensuring a page twice (the backfill, then a later insert) still
        // leaves one.
        sqlx::query("SELECT ensure_canvas_page($1)")
            .bind(deck)
            .execute(e.pool())
            .await
            .expect("ensure");
        let pages: i64 = sqlx::query_scalar("SELECT count(*) FROM artifacts WHERE canvas_id = $1")
            .bind(deck)
            .fetch_one(e.pool())
            .await
            .expect("count");
        assert_eq!(pages, 1);

        e.svc
            .delete_page_as_user(e.ws, e.me, page_id)
            .await
            .expect("delete");
        let canvases: i64 = sqlx::query_scalar("SELECT count(*) FROM chat_canvases WHERE id = $1")
            .bind(deck)
            .fetch_one(e.pool())
            .await
            .expect("count");
        assert_eq!(canvases, 0, "the deck outlived its page");
    }

    #[tokio::test]
    async fn knowledge_queries_say_what_a_page_holds() {
        let Some(e) = setup().await else { return };
        let chat = chat(&e).await;
        canvas(&e, chat, "design", "Checkout flow").await;
        let note = e
            .save("Product/Onboarding brief", "Calm first five minutes.")
            .await;
        let mut conn = e.pool().acquire().await.expect("conn");
        let table = pageview::person(
            e.me,
            query_pages(
                &mut conn,
                e.ws,
                PageQuery {
                    limit: 50,
                    ..PageQuery::default()
                },
            ),
        )
        .await
        .expect("query");
        let mut kinds = std::collections::HashMap::new();
        for r in &table.rows {
            kinds.insert(r.path.clone(), r.kind.clone());
            assert!(
                r.kind != "design" || r.canvas_id.is_some(),
                "{}: a design row without its canvas",
                r.path
            );
        }
        assert_eq!(kinds["Designs/Checkout flow"], "design");
        assert_eq!(kinds[note.note.path.as_deref().unwrap_or("")], "document");
    }

    #[tokio::test]
    async fn knowledge_queries_narrow_to_one_kind() {
        let Some(e) = setup().await else { return };
        let chat = chat(&e).await;
        canvas(&e, chat, "deck", "Q4 review").await;
        canvas(&e, chat, "design", "Checkout flow").await;
        let note = e
            .save("Product/Onboarding brief", "Calm first five minutes.")
            .await;
        let note_path = note.note.path.clone().unwrap_or_default();
        let mut conn = e.pool().acquire().await.expect("conn");
        for (kind, want) in [
            ("deck", "Slides/Q4 review"),
            ("design", "Designs/Checkout flow"),
            ("document", note_path.as_str()),
        ] {
            let table = pageview::person(
                e.me,
                query_pages(
                    &mut conn,
                    e.ws,
                    PageQuery {
                        kind: kind.into(),
                        limit: 50,
                        ..PageQuery::default()
                    },
                ),
            )
            .await
            .expect("query");
            assert!(
                table.rows.iter().any(|r| r.path == want),
                "kind={kind} left out {want}"
            );
            assert!(table.rows.iter().all(|r| r.kind == kind), "kind={kind}");
        }
        let err = pageview::person(
            e.me,
            query_pages(
                &mut conn,
                e.ws,
                PageQuery {
                    kind: "slides".into(),
                    ..PageQuery::default()
                },
            ),
        )
        .await;
        assert!(
            matches!(&err, Err(AppError::Invalid { field, .. }) if field == "kind"),
            "{err:?}"
        );
    }

    #[tokio::test]
    async fn move_canvas_to_page_keeps_versions_and_deletes_the_canvas() {
        let Some(e) = setup().await else { return };
        let chat = chat(&e).await;
        let cv = canvas(&e, chat, "text", "Meeting notes").await;
        for (seq, body) in [(1, "first"), (2, "second")] {
            sqlx::query("INSERT INTO chat_canvas_versions (canvas_id, seq, body, note, author_type, author_id) VALUES ($1, $2, $3, '', 'user', $4)")
                .bind(cv)
                .bind(seq)
                .bind(body)
                .bind(e.me)
                .execute(e.pool())
                .await
                .expect("version");
        }
        let res = e
            .svc
            .move_canvas_to_page(e.ws, e.me, chat, cv, "Meetings")
            .await
            .expect("move");
        assert_eq!(res.note.audience, "private");
        assert_eq!(res.note.title, "Meeting notes");
        let n: i64 = sqlx::query_scalar("SELECT count(*) FROM chat_canvases WHERE id = $1")
            .bind(cv)
            .fetch_one(e.pool())
            .await
            .expect("count");
        assert_eq!(n, 0);
        let versions: i64 =
            sqlx::query_scalar("SELECT count(*) FROM artifact_versions WHERE artifact_id = $1")
                .bind(res.note.id)
                .fetch_one(e.pool())
                .await
                .expect("count");
        assert_eq!(versions, 2);
        // Not the chat's owner: not found.
        assert!(matches!(
            pageview::person(Uuid::new_v4(), async {
                e.svc
                    .move_canvas_to_page(e.ws, Uuid::new_v4(), chat, cv, "")
                    .await
            })
            .await,
            Err(AppError::NotFound)
        ));
    }
}
