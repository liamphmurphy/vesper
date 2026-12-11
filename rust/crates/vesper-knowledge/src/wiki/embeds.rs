//! Port of `server/internal/wiki/embeds.go`: resolving `![[embed]]` links in a
//! page body to the content they show.

use serde::Serialize;
use serde_json::{Map, Value};
use sqlx::PgConnection;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_core::pageview;
use vesper_db::models::LibraryItem;

use super::assets::{
    attachment_filename_target, find_knowledge_asset_by_filename, get_knowledge_asset,
    get_library_item,
};
use super::pages::{open_page, page_url};
use super::queries::db;
use crate::artifacts::section_text;
use crate::design;
use crate::links;

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Embed {
    #[serde(rename = "ref")]
    pub reference: String,
    pub kind: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub title: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub markdown: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub url: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub content_type: String,
    pub available: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<Map<String, Value>>,
}

/// Returns a single level. It never recursively expands cycles or lets the
/// visibility of the containing page grant access to its targets.
pub async fn resolve_embeds(
    conn: &mut PgConnection,
    ws: Uuid,
    body: &str,
) -> Result<Vec<Embed>, AppError> {
    resolve_page_embeds(conn, ws, Uuid::nil(), body).await
}

fn first_segment(raw: &str) -> &str {
    raw.split('/').next().unwrap_or("")
}

const LIBRARY_COLUMNS: &str = "id, workspace_id, user_id, kind, title, filename, content_type, size_bytes, blob_key, chat_id, message_id, persona_id, created_at, reference, reference_persona_id, source, url, note, site, video_id, link_status, summary, duration_ms, width, height, poster_key, peaks, method, detail, source_id, source_stamp";

/// `FindEmbeddableLibraryItemByName`.
async fn find_embeddable_library_item_by_name(
    conn: &mut PgConnection,
    ws: Uuid,
    user: Uuid,
    name: &str,
) -> Result<Option<LibraryItem>, AppError> {
    sqlx::query_as::<_, LibraryItem>(sqlx::AssertSqlSafe(format!(
        "SELECT {LIBRARY_COLUMNS} FROM library_items
WHERE workspace_id = $1 AND user_id = $2
  AND (
    kind IN ('image', 'video')
    OR (kind IN ('file', 'export', 'document') AND content_type = 'application/pdf')
  )
  AND (
    lower(btrim(title)) = lower($3::text)
    OR lower(btrim(filename)) = lower($3::text)
  )
ORDER BY
  CASE WHEN lower(btrim(title)) = lower($3::text) THEN 0 ELSE 1 END,
  created_at DESC,
  id DESC
LIMIT 1"
    )))
    .bind(ws)
    .bind(user)
    .bind(name)
    .fetch_optional(conn)
    .await
    .map_err(db)
}

/// `GetUserCanvas`: `(kind, title, body)` of a chat canvas the user owns.
async fn get_user_canvas(
    conn: &mut PgConnection,
    ws: Uuid,
    user: Uuid,
    id: Uuid,
) -> Result<Option<(String, String, String)>, AppError> {
    sqlx::query_as(
        "SELECT cv.kind, cv.title, v.body
FROM chat_canvases cv JOIN chat_sessions c ON c.id = cv.session_id
JOIN LATERAL (SELECT body FROM chat_canvas_versions WHERE canvas_id = cv.id ORDER BY seq DESC LIMIT 1) v ON true
WHERE cv.id = $1 AND c.workspace_id = $2 AND c.created_by = $3",
    )
    .bind(id)
    .bind(ws)
    .bind(user)
    .fetch_optional(conn)
    .await
    .map_err(db)
}

pub async fn resolve_page_embeds(
    conn: &mut PgConnection,
    ws: Uuid,
    page_id: Uuid,
    body: &str,
) -> Result<Vec<Embed>, AppError> {
    let viewer = pageview::from().user_id;
    let mut out = Vec::new();
    for r in links::parse(body) {
        if !r.embed {
            continue;
        }
        let mut e = Embed {
            reference: r.raw.clone(),
            kind: "unresolved".to_owned(),
            ..Embed::default()
        };
        if let Some(raw) = r.target.strip_prefix("attachment:") {
            let Ok(id) = Uuid::parse_str(first_segment(raw)) else {
                out.push(e);
                continue;
            };
            if let Some(asset) = get_knowledge_asset(conn, ws, id, viewer).await? {
                e = Embed {
                    reference: r.raw.clone(),
                    kind: "file".into(),
                    title: asset.filename,
                    available: true,
                    url: format!("/api/v1/knowledge/assets/{id}"),
                    content_type: asset.content_type,
                    ..Embed::default()
                };
            }
            out.push(e);
            continue;
        }
        if let Some(raw) = r.target.strip_prefix("library:") {
            let raw = raw.trim();
            if !raw.is_empty()
                && let Some(user) = viewer
            {
                let item = match Uuid::parse_str(first_segment(raw)) {
                    Ok(id) => get_library_item(conn, ws, user, id).await?,
                    Err(_) => find_embeddable_library_item_by_name(conn, ws, user, raw).await?,
                };
                if let Some(item) = item {
                    let url = format!("/api/v1/library/{}/content", item.id);
                    if item.kind == "image" || item.kind == "video" {
                        e = Embed {
                            reference: r.raw.clone(),
                            kind: item.kind.clone(),
                            title: item.title.clone(),
                            url,
                            content_type: item.content_type.clone(),
                            available: true,
                            ..Embed::default()
                        };
                    } else if matches!(item.kind.as_str(), "file" | "export" | "document")
                        && item.content_type == "application/pdf"
                    {
                        e = Embed {
                            reference: r.raw.clone(),
                            kind: "file".into(),
                            title: item.title.clone(),
                            url,
                            content_type: item.content_type.clone(),
                            available: true,
                            ..Embed::default()
                        };
                    }
                }
            }
            out.push(e);
            continue;
        }
        if let Some(raw) = r.target.strip_prefix("design:") {
            if let Some(user) = viewer
                && let Ok(id) = Uuid::parse_str(raw)
                && let Some((kind, title, cbody)) = get_user_canvas(conn, ws, user, id).await?
                && kind == "design"
                && let Some(node) = design::node_of(&cbody, &r.anchor)
                && node.get("type") == Some(&Value::String("frame".into()))
            {
                e = Embed {
                    reference: r.raw.clone(),
                    kind: "design".into(),
                    title,
                    url: format!("/apps/designs/{id}#{}", r.anchor),
                    data: Some(node),
                    available: true,
                    ..Embed::default()
                };
            }
            out.push(e);
            continue;
        }
        let mut target = r.target.clone();
        if target.is_empty() && !page_id.is_nil() {
            target = page_id.to_string();
        }
        let (a, v) = match open_page(conn, ws, &target).await {
            Ok(p) => p,
            Err(AppError::NotFound) => {
                if r.anchor.is_empty() {
                    let filename = attachment_filename_target(&target);
                    if !filename.is_empty()
                        && let Some(asset) =
                            find_knowledge_asset_by_filename(conn, ws, &filename, viewer).await?
                    {
                        e = Embed {
                            reference: r.raw.clone(),
                            kind: "file".into(),
                            title: asset.filename,
                            available: true,
                            url: format!("/api/v1/knowledge/assets/{}", asset.id),
                            content_type: asset.content_type,
                            ..Embed::default()
                        };
                    }
                }
                out.push(e);
                continue;
            }
            Err(e) => return Err(e),
        };
        let mut text = v.body_md.unwrap_or_default();
        if !r.anchor.is_empty() {
            let anchor = if r.anchor.starts_with('^') {
                r.anchor.clone()
            } else {
                links::slug(&r.anchor)
            };
            match section_text(&text, &anchor) {
                Some(t) => text = t,
                None => {
                    out.push(e);
                    continue;
                }
            }
        }
        out.push(Embed {
            reference: r.raw.clone(),
            kind: "page".into(),
            title: a.title.clone(),
            markdown: text,
            available: true,
            url: page_url(a.id, &a.title),
            ..Embed::default()
        });
    }
    Ok(out)
}

/// `attachment:<id>/<filename>` with link-breaking characters in the name
/// replaced by spaces.
pub fn attachment_ref(id: Uuid, filename: &str) -> String {
    let clean: String = filename
        .chars()
        .map(|c| {
            if matches!(c, '[' | ']' | '#' | '|' | '^' | '`' | '\r' | '\n') {
                ' '
            } else {
                c
            }
        })
        .collect();
    format!("attachment:{id}/{clean}")
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;
    use crate::wiki::Save;
    use crate::wiki::test_support::{Env, setup};

    fn by_ref(embeds: Vec<Embed>) -> HashMap<String, Embed> {
        embeds
            .into_iter()
            .map(|e| (e.reference.clone(), e))
            .collect()
    }

    async fn save(e: &Env, path: &str, body: &str, audience: &str) -> crate::wiki::SaveResult {
        e.svc
            .save_as_user(
                e.ws,
                e.me,
                Save {
                    path: path.into(),
                    body: body.into(),
                    audience: audience.into(),
                    ..Save::default()
                },
            )
            .await
            .expect("save")
    }

    /// Block, heading and whole-page embeds resolve to the target's text for
    /// the person, and a run reading the same body never gets a private
    /// target's text.
    #[tokio::test]
    async fn embeds_resolve_blocks_and_hide_private_targets_from_runs() {
        let Some(e) = setup().await else { return };
        save(
            &e,
            "Embeds/Secret plan",
            "# Secret plan\n\nIntro.\n\n## Route\n\nGo by the north gate.\n\nMeet at the ferry at dawn. ^arrival\n\n- Bring the map ^map-item\n",
            "private",
        )
        .await;
        let body = "![[Secret plan#^arrival]]\n\n![[Secret plan#^map-item]]\n\n![[Secret plan#Route]]\n\n![[Secret plan]]\n";
        let host = save(&e, "Embeds/Host", body, "shared").await;
        let mut conn = e.pool().acquire().await.expect("conn");

        let got = pageview::person(
            e.me,
            resolve_page_embeds(&mut conn, e.ws, host.note.id, body),
        )
        .await
        .expect("resolve");
        let m = by_ref(got);
        for (r, want) in [
            ("![[Secret plan#^arrival]]", "Meet at the ferry at dawn."),
            ("![[Secret plan#^map-item]]", "Bring the map"),
            ("![[Secret plan#Route]]", "Go by the north gate."),
            ("![[Secret plan]]", "Intro."),
        ] {
            let emb = &m[r];
            assert!(
                emb.available && emb.kind == "page" && emb.markdown.contains(want),
                "{r} resolved to {emb:?}, want page containing {want:?}"
            );
        }
        assert!(
            !m["![[Secret plan#^arrival]]"]
                .markdown
                .contains("north gate")
        );

        let run = pageview::run(resolve_page_embeds(&mut conn, e.ws, host.note.id, body))
            .await
            .expect("run");
        for emb in run {
            assert!(!emb.available && emb.markdown.is_empty(), "run got {emb:?}");
        }
    }

    /// A Designs frame and a Library image embed in a page for their owner,
    /// and resolve to nothing for a run, which has no person to own them.
    #[tokio::test]
    async fn embeds_resolve_design_frames_and_library_items() {
        let Some(e) = setup().await else { return };
        let chat: Uuid = sqlx::query_scalar(
            "INSERT INTO chat_sessions (workspace_id, title, created_by, agent_id, harness, model, effort) VALUES ($1, 'Designs', $2, $3, 'codex', 'test', 'high') RETURNING id",
        )
        .bind(e.ws)
        .bind(e.me)
        .bind(e.atlas)
        .fetch_one(e.pool())
        .await
        .expect("chat");
        let canvas: Uuid = sqlx::query_scalar(
            "INSERT INTO chat_canvases (session_id, kind, title) VALUES ($1, 'design', 'Harbour flow') RETURNING id",
        )
        .bind(chat)
        .fetch_one(e.pool())
        .await
        .expect("canvas");
        let design = r#"{"schema":1,"mode":"light","assets":{},"links":[],"token_sets":{},"pages":[{"id":"p_main","name":"Main","children":[{"id":"n_dock","type":"frame","name":"Dock","x":0,"y":0,"w":100,"h":80,"children":[]}]}]}"#;
        sqlx::query("INSERT INTO chat_canvas_versions (canvas_id, seq, body, note, author_type, author_id) VALUES ($1, 1, $2, '', 'user', $3)")
            .bind(canvas)
            .bind(design)
            .bind(e.me)
            .execute(e.pool())
            .await
            .expect("version");
        let item: Uuid = sqlx::query_scalar(
            "INSERT INTO library_items (workspace_id, user_id, kind, title, filename, content_type, size_bytes, blob_key) VALUES ($1, $2, 'image', 'Harbour map', 'map.png', 'image/png', 68, 'library/map.png') RETURNING id",
        )
        .bind(e.ws)
        .bind(e.me)
        .fetch_one(e.pool())
        .await
        .expect("item");
        let frame = format!("![[design:{canvas}#n_dock]]");
        let image = format!("![[library:{item}]]");
        let body = format!("{frame}\n\n{image}\n");
        let mut conn = e.pool().acquire().await.expect("conn");

        let got = pageview::person(e.me, resolve_embeds(&mut conn, e.ws, &body))
            .await
            .expect("resolve");
        let m = by_ref(got);
        let d = &m[&frame];
        assert!(d.available && d.kind == "design", "{d:?}");
        assert_eq!(
            d.data.as_ref().and_then(|n| n.get("name")),
            Some(&Value::String("Dock".into()))
        );
        let l = &m[&image];
        assert!(
            l.available
                && l.kind == "image"
                && l.content_type == "image/png"
                && l.url.contains(&item.to_string()),
            "{l:?}"
        );

        let run = pageview::run(resolve_embeds(&mut conn, e.ws, &body))
            .await
            .expect("run");
        assert!(run.iter().all(|e| !e.available), "{run:?}");
    }

    #[tokio::test]
    async fn embeds_resolve_obsidian_filename_with_width_and_visibility() {
        let Some(e) = setup().await else { return };
        let asset = e
            .svc
            .store_asset_bytes(e.ws, e.me, "map.png", b"\x89PNG\r\n\x1a\nxxxx")
            .await
            .expect("asset");
        let body = "![[map.png|400]]\n\n![[attachments/map.png|320x200]]\n\n![[missing.png|400]]\n";
        let mut conn = e.pool().acquire().await.expect("conn");
        let got = pageview::person(e.me, resolve_embeds(&mut conn, e.ws, body))
            .await
            .expect("resolve");
        let m = by_ref(got);
        for r in ["![[map.png|400]]", "![[attachments/map.png|320x200]]"] {
            let emb = &m[r];
            assert!(
                emb.available
                    && emb.kind == "file"
                    && emb.title == "map.png"
                    && emb.url.contains(&asset.id.to_string()),
                "{r} resolved to {emb:?}"
            );
        }
        assert!(!m["![[missing.png|400]]"].available);

        // A run with no person viewer cannot resolve private unreferenced
        // attachments by filename.
        let run = pageview::run(resolve_embeds(&mut conn, e.ws, body))
            .await
            .expect("run");
        assert!(run.iter().all(|e| !e.available), "{run:?}");
    }

    #[tokio::test]
    async fn embeds_resolve_library_by_display_name_and_uuid_with_label() {
        let Some(e) = setup().await else { return };
        let mk = |kind: &'static str,
                  title: &'static str,
                  filename: &'static str,
                  ct: &'static str,
                  key: &'static str| {
            let pool = e.pool().clone();
            let (ws, me) = (e.ws, e.me);
            async move {
                sqlx::query_scalar::<_, Uuid>(
                    "INSERT INTO library_items (workspace_id, user_id, kind, title, filename, content_type, size_bytes, blob_key) VALUES ($1, $2, $3, $4, $5, $6, 64, $7) RETURNING id",
                )
                .bind(ws)
                .bind(me)
                .bind(kind)
                .bind(title)
                .bind(filename)
                .bind(ct)
                .bind(key)
                .fetch_one(&pool)
                .await
                .expect("item")
            }
        };
        // An older image whose filename matches "Harbour map" (loses to a title match).
        let filename_match = mk(
            "image",
            "Older sketch",
            "Harbour map",
            "image/png",
            "library/old.png",
        )
        .await;
        let primary = mk(
            "image",
            "Harbour map",
            "harbour.png",
            "image/png",
            "library/harbour.png",
        )
        .await;
        mk(
            "audio",
            "Voice memo",
            "memo.m4a",
            "audio/mp4",
            "library/memo.m4a",
        )
        .await;

        let uuid_with_label = format!("![[library:{primary}/Harbour map]]");
        let by_title = "![[library:Harbour map]]".to_owned();
        let by_title_case = "![[library:harbour map|400]]".to_owned();
        let by_filename = "![[library:harbour.png]]".to_owned();
        let by_old_title = "![[library:Older sketch]]".to_owned();
        let non_embeddable = "![[library:Voice memo]]".to_owned();
        let missing = "![[library:Does not exist]]".to_owned();
        let body = [
            &uuid_with_label,
            &by_title,
            &by_title_case,
            &by_filename,
            &by_old_title,
            &non_embeddable,
            &missing,
        ]
        .iter()
        .map(|s| s.as_str())
        .collect::<Vec<_>>()
        .join("\n\n")
            + "\n";
        let mut conn = e.pool().acquire().await.expect("conn");
        let got = pageview::person(e.me, resolve_embeds(&mut conn, e.ws, &body))
            .await
            .expect("resolve");
        let m = by_ref(got);
        for r in [&uuid_with_label, &by_title, &by_title_case, &by_filename] {
            let emb = &m[r];
            assert!(
                emb.available
                    && emb.kind == "image"
                    && emb.title == "Harbour map"
                    && emb.url.contains(&primary.to_string()),
                "{r} resolved to {emb:?}"
            );
        }
        let old = &m[&by_old_title];
        assert!(
            old.available && old.url.contains(&filename_match.to_string()),
            "{old:?}"
        );
        assert!(!m[&non_embeddable].available);
        assert!(!m[&missing].available);

        let run = pageview::run(resolve_embeds(&mut conn, e.ws, &body))
            .await
            .expect("run");
        assert!(run.iter().all(|e| !e.available), "{run:?}");
    }
}
