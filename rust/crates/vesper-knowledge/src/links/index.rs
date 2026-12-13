//! The stored link index: replacing a source's links and reading backlinks.

use sqlx::PgConnection;
use uuid::Uuid;
use vesper_core::error::AppError;

use super::parse::{parse, slug};
use super::resolve::{KIND_UNRESOLVED, resolve};

/// Source kinds stored in `knowledge_links.source_kind`.
pub const SOURCE_ARTIFACT: &str = "artifact";

/// Where links were written.
#[derive(Debug, Clone)]
pub struct Source {
    pub kind: String,
    pub id: Uuid,
    /// Artifacts.
    pub version_id: Option<Uuid>,
}

fn db(e: sqlx::Error) -> AppError {
    AppError::internal(e)
}

/// Replaces a source's stored links with those in `md`. Call it in the same
/// transaction as the save, with the content that is now current.
pub async fn index(
    conn: &mut PgConnection,
    ws: Uuid,
    src: &Source,
    md: &str,
) -> Result<(), AppError> {
    sqlx::query("DELETE FROM knowledge_links WHERE source_kind = $1 AND source_id = $2")
        .bind(&src.kind)
        .bind(src.id)
        .execute(&mut *conn)
        .await
        .map_err(db)?;
    for (i, r) in parse(md).iter().enumerate() {
        if r.target.is_empty() {
            continue; // [[#Heading]]: a link within the same page
        }
        let t = resolve(conn, ws, &r.target, &r.anchor).await?;
        let mut anchor = t.anchor.clone();
        if t.kind == KIND_UNRESOLVED && !r.anchor.is_empty() {
            // Kept so the link becomes a section link once resolved.
            anchor = if r.anchor.starts_with('^') {
                r.anchor.clone()
            } else {
                slug(&r.anchor)
            };
        }
        sqlx::query(
            "INSERT INTO knowledge_links (workspace_id, source_kind, source_id, source_version_id, \
             target_kind, target_id, target_anchor, target_text, raw_text, snippet, position) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)",
        )
        .bind(ws)
        .bind(&src.kind)
        .bind(src.id)
        .bind(src.version_id)
        .bind(&t.kind)
        .bind(t.id)
        .bind(&anchor)
        .bind(&r.target)
        .bind(&r.raw)
        .bind(&r.snippet)
        .bind(i as i32)
        .execute(&mut *conn)
        .await
        .map_err(db)?;
    }
    Ok(())
}

/// Re-resolves every ghost link in the workspace. Call it after creating or
/// renaming anything a link can name (notes, artifacts, agents). Workspaces
/// are laptop-sized, so this is cheap.
pub async fn resolve_pending(conn: &mut PgConnection, ws: Uuid) -> Result<(), AppError> {
    let texts: Vec<String> = sqlx::query_scalar(
        "SELECT DISTINCT target_text FROM knowledge_links WHERE workspace_id = $1 AND target_kind = 'unresolved'",
    )
    .bind(ws)
    .fetch_all(&mut *conn)
    .await
    .map_err(db)?;
    for text in texts {
        let t = resolve(conn, ws, &text, "").await?;
        if t.kind == KIND_UNRESOLVED {
            continue;
        }
        // Points every unresolved link with this text at a target that now exists.
        sqlx::query(
            "UPDATE knowledge_links SET \
             target_kind = CASE WHEN target_anchor <> '' AND $2::text = 'artifact' THEN 'section' ELSE $2::text END, \
             target_id = $3 \
             WHERE knowledge_links.workspace_id = $1 AND knowledge_links.target_kind = 'unresolved' \
             AND lower(knowledge_links.target_text) = lower($4) \
             AND ($2::text NOT IN ('artifact', 'section') OR EXISTS ( \
               SELECT 1 FROM artifacts dst WHERE dst.id = $3 \
                 AND (dst.audience <> 'private' OR EXISTS ( \
                   SELECT 1 FROM artifacts src WHERE knowledge_links.source_kind = 'artifact' \
                     AND src.id = knowledge_links.source_id AND src.owner_user_id = dst.owner_user_id \
                 )) \
             ))",
        )
        .bind(ws)
        .bind(&t.kind)
        .bind(t.id)
        .bind(&text)
        .execute(&mut *conn)
        .await
        .map_err(db)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::links::{KIND_AGENT, KIND_ARTIFACT, KIND_SECTION};
    use vesper_core::pageview;
    use vesper_db::{identity, seed, testdb};

    struct Env {
        db: testdb::TestDb,
        ws: Uuid,
        user: Uuid,
    }

    async fn setup() -> Option<Env> {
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
        Some(Env {
            ws: me.workspace_id,
            user: me.id,
            db,
        })
    }

    /// Inserts an artifact (with a version unless `suggested`) and returns its id.
    async fn artifact(
        env: &Env,
        kind: &str,
        title: &str,
        path: Option<&str>,
        audience: &str,
        suggested: bool,
    ) -> Uuid {
        let owner = (audience == "private").then_some(env.user);
        let id: Uuid = sqlx::query_scalar(
            "INSERT INTO artifacts (workspace_id, type, title, path, audience, owner_user_id, author_type, author_id) \
             VALUES ($1, $2, $3, $4, $5, $6, 'user', $7) RETURNING id",
        )
        .bind(env.ws)
        .bind(kind)
        .bind(title)
        .bind(path)
        .bind(audience)
        .bind(owner)
        .bind(env.user)
        .fetch_one(&env.db.pool)
        .await
        .expect("insert artifact");
        if !suggested {
            let v: Uuid = sqlx::query_scalar(
                "INSERT INTO artifact_versions (artifact_id, seq, label, body_md, created_by_type, created_by_id) \
                 VALUES ($1, 1, 'v1', 'x', 'user', $2) RETURNING id",
            )
            .bind(id)
            .bind(env.user)
            .fetch_one(&env.db.pool)
            .await
            .expect("insert version");
            sqlx::query("UPDATE artifacts SET current_version_id = $2 WHERE id = $1")
                .bind(id)
                .bind(v)
                .execute(&env.db.pool)
                .await
                .expect("set version");
        }
        id
    }

    async fn stored(env: &Env, src: Uuid) -> Vec<vesper_db::models::KnowledgeLink> {
        sqlx::query_as(
            "SELECT id, workspace_id, source_kind, source_id, source_version_id, target_kind, target_id, \
             target_anchor, target_text, raw_text, snippet, position, created_at \
             FROM knowledge_links WHERE source_id = $1 ORDER BY position",
        )
        .bind(src)
        .fetch_all(&env.db.pool)
        .await
        .expect("links")
    }

    #[tokio::test]
    async fn resolve_order_and_index() {
        let Some(env) = setup().await else { return };
        let mut conn = env.db.pool.acquire().await.expect("conn");
        let note = artifact(
            &env,
            "note",
            "Rollback runbook",
            Some("Payments/Rollback runbook"),
            "shared",
            false,
        )
        .await;
        let adr = artifact(&env, "adr", "Use partitions", None, "shared", false).await;
        sqlx::query("UPDATE artifacts SET number = 12 WHERE id = $1")
            .bind(adr)
            .execute(&env.db.pool)
            .await
            .expect("number");
        let spec = artifact(&env, "spec", "Ledger spec", None, "shared", false).await;
        let pending = artifact(&env, "note", "Pending", Some("Pending"), "shared", true).await;
        let agent: Uuid = sqlx::query_scalar(
            "INSERT INTO agents (workspace_id, name, handle) VALUES ($1, 'Atlas', 'atlas') RETURNING id",
        )
        .bind(env.ws)
        .fetch_one(&env.db.pool)
        .await
        .expect("agent");
        sqlx::query("INSERT INTO artifact_aliases (workspace_id, artifact_id, path) VALUES ($1, $2, 'Old/Runbook')")
            .bind(env.ws)
            .bind(note)
            .execute(&env.db.pool)
            .await
            .expect("alias");

        let ws = env.ws;
        let t = resolve(&mut conn, ws, "@Atlas", "").await.expect("agent");
        assert_eq!(
            (t.kind.as_str(), t.id, t.href.as_str()),
            (
                KIND_AGENT,
                Some(agent),
                "/agents/Atlas".to_lowercase().as_str()
            )
        );
        assert_eq!(t.display_id, "@atlas");

        let t = resolve(&mut conn, ws, "adr-012", "Decision")
            .await
            .expect("adr");
        assert_eq!((t.kind.as_str(), t.id), (KIND_SECTION, Some(adr)));
        assert_eq!(t.display_id, "ADR-012");
        assert_eq!(t.anchor, "decision");

        let t = resolve(&mut conn, ws, "page:payments/rollback runbook.md", "")
            .await
            .expect("path");
        assert_eq!((t.kind.as_str(), t.id), (KIND_ARTIFACT, Some(note)));
        assert_eq!(t.href, "/wiki/Payments/Rollback%20runbook");

        assert_eq!(
            resolve(&mut conn, ws, "rollback runbook", "")
                .await
                .expect("title")
                .id,
            Some(note)
        );
        let t = resolve(&mut conn, ws, "ledger SPEC", "^blk")
            .await
            .expect("artifact title");
        assert_eq!(
            (t.kind.as_str(), t.id, t.anchor.as_str()),
            (KIND_SECTION, Some(spec), "^blk")
        );
        assert_eq!(t.href, format!("/artifacts/{spec}#^blk"));
        assert_eq!(
            resolve(&mut conn, ws, "Old/Runbook", "")
                .await
                .expect("alias")
                .id,
            Some(note)
        );
        // A suggested page with no version yet is still a ghost.
        let ghost = resolve(&mut conn, ws, "Pending", "")
            .await
            .expect("pending");
        assert_eq!((ghost.kind.as_str(), ghost.id), (KIND_UNRESOLVED, None));
        let _ = pending;

        // Private pages are visible only to their owner.
        let private = artifact(&env, "note", "Diary", Some("Diary"), "private", false).await;
        let seen = resolve(&mut conn, ws, "Diary", "")
            .await
            .expect("run viewer");
        assert_eq!(seen.kind, KIND_UNRESOLVED);
        let seen = pageview::person(env.user, async {
            resolve(&mut conn, ws, "Diary", "").await
        })
        .await
        .expect("person viewer");
        assert_eq!(seen.id, Some(private));

        // Index stores resolved and ghost links, then replaces them on re-index.
        let src = artifact(&env, "note", "Source", Some("Source"), "shared", false).await;
        let source = Source {
            kind: SOURCE_ARTIFACT.to_owned(),
            id: src,
            version_id: None,
        };
        let md = "- See [[Rollback runbook#Steps]] and [[Missing page#Why it matters]].\n[[#Self]]\n[[@atlas]] [[Ghost^]] [[Later#^abc]]";
        index(&mut conn, ws, &source, md).await.expect("index");
        let rows = stored(&env, src).await;
        let got: Vec<(&str, &str, &str, i32)> = rows
            .iter()
            .map(|r| {
                (
                    r.target_kind.as_str(),
                    r.target_anchor.as_str(),
                    r.target_text.as_str(),
                    r.position,
                )
            })
            .collect();
        assert_eq!(
            got,
            vec![
                ("section", "steps", "Rollback runbook", 0),
                ("unresolved", "why-it-matters", "Missing page", 1),
                ("agent", "", "@atlas", 3),
                ("unresolved", "", "Ghost^", 4),
                ("unresolved", "^abc", "Later", 5),
            ]
        );
        assert_eq!(
            rows[0].snippet,
            "See [[Rollback runbook#Steps]] and [[Missing page#Why it matters]]."
        );

        // Creating the missing page turns the ghost links into section links.
        let created = artifact(
            &env,
            "note",
            "Missing page",
            Some("Missing page"),
            "shared",
            false,
        )
        .await;
        resolve_pending(&mut conn, ws)
            .await
            .expect("resolve pending");
        let rows = stored(&env, src).await;
        assert_eq!(
            (rows[1].target_kind.as_str(), rows[1].target_id),
            ("section", Some(created))
        );
        assert_eq!(rows[3].target_kind, "unresolved");

        index(&mut conn, ws, &source, "[[Spec nothing]]")
            .await
            .expect("reindex");
        assert_eq!(stored(&env, src).await.len(), 1);
        drop(conn);
        env.db.close().await;
    }
}
