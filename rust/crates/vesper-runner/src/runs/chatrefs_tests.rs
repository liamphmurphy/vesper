//! Port of `chatrefs_fabric_test.go`, plus tests of the document, page and
//! section refs and the failures a ref reports.

use std::sync::Arc;

use serde_json::json;
use uuid::Uuid;
use vesper_db::testdb;

use super::*;

struct Env {
    pool: sqlx::PgPool,
    ws: Uuid,
    me: Uuid,
    _db: testdb::TestDb,
}

async fn env() -> Option<Env> {
    let db = match testdb::new().await {
        Ok(db) => db,
        Err(e) if e.is_skip() => return None,
        Err(e) => panic!("{e}"),
    };
    let pool = db.pool.clone();
    vesper_db::seed::run(&pool, &vesper_db::seed::Options::default(), |p| {
        Ok::<_, std::convert::Infallible>(p.to_string())
    })
    .await
    .unwrap();
    let me = vesper_db::identity::get_local_user(&pool)
        .await
        .unwrap()
        .unwrap();
    Some(Env {
        pool,
        ws: me.workspace_id,
        me: me.id,
        _db: db,
    })
}

impl Env {
    async fn resolve(
        &self,
        chat: Uuid,
        refs: &[ChatContextRef],
    ) -> Result<Vec<ChatRefDoc>, AppError> {
        let mut conn = self.pool.acquire().await.unwrap();
        resolve_chat_refs(&ChatRefs::default(), &mut conn, self.ws, chat, refs).await
    }
}

fn r#ref(kind: &str, id: Uuid) -> ChatContextRef {
    ChatContextRef {
        kind: kind.to_owned(),
        id: Some(id),
        ..ChatContextRef::default()
    }
}

#[tokio::test]
async fn resolve_chat_refs_context_fabric_sources() {
    let Some(e) = env().await else { return };
    let p = &e.pool;
    let (ws, me) = (e.ws, e.me);

    let rec: Uuid = sqlx::query_scalar(
        "INSERT INTO meeting_recordings (workspace_id, user_id, title, source_kind, status, duration_ms, transcript_text, summary_md, started_at)
         VALUES ($1, $2, 'Design Sync', 'meeting', 'ready', 600000, 'We should simplify the sidebar.', 'Sidebar cleanup agreed.', now())
         RETURNING id",
    )
    .bind(ws)
    .bind(me)
    .fetch_one(p)
    .await
    .unwrap();
    let mail_acct: Uuid = sqlx::query_scalar(
        "INSERT INTO mail_accounts (workspace_id, user_id, email, imap_host, imap_port, password_nonce, password_ciphertext)
         VALUES ($1, $2, 'me@example.com', 'imap.example.com', 993, '\\x00', '\\x00')
         RETURNING id",
    )
    .bind(ws)
    .bind(me)
    .fetch_one(p)
    .await
    .unwrap();
    let mail: Uuid = sqlx::query_scalar(
        "INSERT INTO mail_triage_log (account_id, uid_validity, imap_uid, from_email, from_name, subject, source_folder, action, target_folder, tier, reason)
         VALUES ($1, 1, 7, 'sender@example.com', 'Alice', 'Flight Receipt', 'INBOX', 'keep', 'Travel', 'rule', 'Receipt detected')
         RETURNING id",
    )
    .bind(mail_acct)
    .fetch_one(p)
    .await
    .unwrap();
    let cal: Uuid = sqlx::query_scalar(
        "INSERT INTO calendar_events (workspace_id, user_id, calendar_name, title, notes, start_at, end_at, status, attendees_json)
         VALUES ($1, $2, 'Work', '1:1 with Julia', 'Discuss Q4 roadmap', now(), now() + interval '30 minutes', 'confirmed', $3)
         RETURNING id",
    )
    .bind(ws)
    .bind(me)
    .bind(json!([{"name":"Julia","email":"j@example.com"},{"email":"k@example.com"},{}]))
    .fetch_one(p)
    .await
    .unwrap();
    let annot: Uuid = sqlx::query_scalar(
        "INSERT INTO reader_annotations (workspace_id, user_id, source_kind, source_id, source_title, quote, note)
         VALUES ($1, $2, 'pdf', 'art-1', 'Systems Performance', 'Measure before optimizing', 'Good reminder')
         RETURNING id",
    )
    .bind(ws)
    .bind(me)
    .fetch_one(p)
    .await
    .unwrap();
    let sheet: Uuid = sqlx::query_scalar(
        "INSERT INTO sheet_workbooks (workspace_id, user_id, title, description, sheets_json)
         VALUES ($1, $2, 'Travel Expenses', 'Q4 flights', $3)
         RETURNING id",
    )
    .bind(ws)
    .bind(me)
    .bind(json!([{"name":"Flights","rows":[["Date","Amount"],["2026-11-30","$412"]]}]))
    .fetch_one(p)
    .await
    .unwrap();

    let docs = e
        .resolve(
            Uuid::nil(),
            &[
                r#ref("recording", rec),
                r#ref("mail", mail),
                r#ref("calendar", cal),
                r#ref("annotation", annot),
                r#ref("sheet", sheet),
            ],
        )
        .await
        .unwrap();
    assert_eq!(docs.len(), 5);
    assert!(
        docs[0].body.contains("Sidebar cleanup agreed."),
        "recording ref missing summary: {:?}",
        docs[0].body
    );
    assert!(docs[0].body.contains("Duration: 10m"), "{:?}", docs[0].body);
    assert!(
        docs[1].body.contains("UNTRUSTED EXTERNAL EMAIL DATA"),
        "mail ref missing untrusted framing: {:?}",
        docs[1].body
    );
    assert!(
        docs[2].body.contains("Discuss Q4 roadmap"),
        "calendar ref missing notes: {:?}",
        docs[2].body
    );
    assert!(
        docs[2].body.contains("Attendees: Julia, k@example.com"),
        "{:?}",
        docs[2].body
    );
    assert!(
        docs[3].body.contains("Measure before optimizing"),
        "annotation ref missing quote: {:?}",
        docs[3].body
    );
    assert!(
        docs[4].body.contains("Travel Expenses"),
        "sheet ref missing workbook content: {:?}",
        docs[4].body
    );
    assert!(docs[4].body.contains("```json"), "{:?}", docs[4].body);
}

#[tokio::test]
async fn resolve_chat_refs_documents_pages_and_sections() {
    let Some(e) = env().await else { return };
    let p = &e.pool;
    let artifact: Uuid = sqlx::query_scalar(
        "INSERT INTO artifacts (workspace_id, type, title, path, author_type, author_id, audience)
         VALUES ($1, 'note', 'Guide', 'Guides/Intro', 'user', $2, 'shared') RETURNING id",
    )
    .bind(e.ws)
    .bind(e.me)
    .fetch_one(p)
    .await
    .unwrap();
    let version: Uuid = sqlx::query_scalar(
        "INSERT INTO artifact_versions (artifact_id, seq, label, created_by_type, created_by_id, body_md)
         VALUES ($1, 1, 'v1', 'user', $2, '# Intro\nHello') RETURNING id",
    )
    .bind(artifact)
    .bind(e.me)
    .fetch_one(p)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO artifact_sections (version_id, position, level, anchor, heading) VALUES ($1, 0, 1, 'intro', 'Intro')",
    )
    .bind(version)
    .execute(p)
    .await
    .unwrap();
    // No published version yet.
    let err = e
        .resolve(Uuid::nil(), &[r#ref("artifact", artifact)])
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("has no published version"),
        "{err}"
    );
    sqlx::query("UPDATE artifacts SET current_version_id = $1 WHERE id = $2")
        .bind(version)
        .bind(artifact)
        .execute(p)
        .await
        .unwrap();

    let docs = e
        .resolve(
            Uuid::nil(),
            &[
                r#ref("artifact", artifact),
                ChatContextRef {
                    kind: "page".into(),
                    key: " guides/intro ".into(),
                    ..ChatContextRef::default()
                },
                ChatContextRef {
                    anchor: "intro".into(),
                    ..r#ref("section", artifact)
                },
            ],
        )
        .await
        .unwrap();
    assert_eq!(docs[0].title, "Guide");
    assert_eq!(docs[0].artifact_id, Some(artifact));
    assert!(docs[0].body.contains("Hello"));
    assert_eq!(docs[1].artifact_id, Some(artifact));
    assert_eq!(docs[2].title, "Guide § Intro");
    assert!(
        docs[2]
            .body
            .starts_with("<!-- the person pointed at the section \"Intro\" -->\n# Intro")
    );

    for (bad, want) in [
        (
            ChatContextRef {
                anchor: "intro".into(),
                ..r#ref("artifact", artifact)
            },
            "a section ref needs an anchor, other refs must not have one",
        ),
        (
            ChatContextRef {
                anchor: "nope".into(),
                ..r#ref("section", artifact)
            },
            "was not found",
        ),
        (
            ChatContextRef {
                kind: "page".into(),
                ..ChatContextRef::default()
            },
            "give exactly one of id or key",
        ),
        (r#ref("page", Uuid::new_v4()), "was not found"),
        (r#ref("recording", Uuid::new_v4()), "was not found"),
        (
            ChatContextRef {
                key: "x".into(),
                ..r#ref("mail", Uuid::new_v4())
            },
            "a mail ref needs an id and nothing else",
        ),
        (
            ChatContextRef {
                kind: "bogus".into(),
                ..ChatContextRef::default()
            },
            "kind must be artifact, section, ticket, page, canvas,",
        ),
        (
            ChatContextRef {
                selection: Some(json!({})),
                ..r#ref("artifact", artifact)
            },
            "only a canvas ref has a selection",
        ),
    ] {
        let err = e.resolve(Uuid::nil(), &[bad]).await.unwrap_err();
        assert!(matches!(&err, AppError::Invalid { field, .. } if field == "context_refs"));
        assert!(err.to_string().contains(want), "{err} lacks {want:?}");
    }

    // Too many refs.
    let many = vec![r#ref("artifact", artifact); MAX_CHAT_CONTEXT_REFS + 1];
    let err = e.resolve(Uuid::nil(), &many).await.unwrap_err();
    assert!(err.to_string().contains("attach at most 20 references"));
}

/// A canvas stand-in: one canvas that exists.
struct FakeCanvas(Uuid);

impl CanvasRefs for FakeCanvas {
    fn check_selection(&self, selection: &Value) -> Result<(), AppError> {
        if selection.get("bad").is_some() {
            return Err(AppError::invalid("context_refs", "bad selection"));
        }
        Ok(())
    }

    fn selection_doc<'a>(
        &'a self,
        _: &'a mut PgConnection,
        _: Uuid,
        canvas: Uuid,
        _: &'a Value,
    ) -> BoxFuture<'a, Result<Option<(String, String)>, AppError>> {
        Box::pin(async move { Ok((canvas == self.0).then(|| ("Design".into(), "picked".into()))) })
    }

    fn context_doc<'a>(
        &'a self,
        _: &'a mut PgConnection,
        _: Uuid,
        canvas: Uuid,
    ) -> BoxFuture<'a, Result<Option<(String, String)>, AppError>> {
        Box::pin(async move { Ok((canvas == self.0).then(|| ("Design".into(), "whole".into()))) })
    }
}

#[tokio::test]
async fn resolve_chat_refs_canvas_goes_through_the_stand_in() {
    let Some(e) = env().await else { return };
    let canvas = Uuid::new_v4();
    // Without the canvas domain a canvas ref can't resolve.
    assert!(
        e.resolve(Uuid::nil(), &[r#ref("canvas", canvas)])
            .await
            .is_err()
    );
    let refs = ChatRefs {
        canvas: Some(Arc::new(FakeCanvas(canvas))),
    };
    let mut conn = e.pool.acquire().await.unwrap();
    let whole = resolve_chat_refs(
        &refs,
        &mut conn,
        e.ws,
        Uuid::nil(),
        &[r#ref("canvas", canvas)],
    )
    .await
    .unwrap();
    assert_eq!(
        (whole[0].title.as_str(), whole[0].body.as_str()),
        ("Design", "whole")
    );
    let picked = resolve_chat_refs(
        &refs,
        &mut conn,
        e.ws,
        Uuid::nil(),
        &[ChatContextRef {
            selection: Some(json!({"node": 1})),
            ..r#ref("canvas", canvas)
        }],
    )
    .await
    .unwrap();
    assert_eq!(picked[0].body, "picked");
    let err = resolve_chat_refs(
        &refs,
        &mut conn,
        e.ws,
        Uuid::nil(),
        &[ChatContextRef {
            selection: Some(json!({"bad": 1})),
            ..r#ref("canvas", canvas)
        }],
    )
    .await
    .unwrap_err();
    assert!(err.to_string().contains("bad selection"));
    let err = resolve_chat_refs(
        &refs,
        &mut conn,
        e.ws,
        Uuid::nil(),
        &[r#ref("canvas", Uuid::new_v4())],
    )
    .await
    .unwrap_err();
    assert!(err.to_string().contains("was not found"));
    let err = resolve_chat_refs(
        &refs,
        &mut conn,
        e.ws,
        Uuid::nil(),
        &[ChatContextRef {
            key: "k".into(),
            ..r#ref("canvas", canvas)
        }],
    )
    .await
    .unwrap_err();
    assert!(
        err.to_string()
            .contains("a canvas ref needs an id and nothing else")
    );
}

#[test]
fn ref_string_names_the_ref() {
    let id = Uuid::nil();
    assert_eq!(
        ref_string(&ChatContextRef {
            anchor: "a".into(),
            ..r#ref("section", id)
        }),
        format!("section {id}#a")
    );
    assert_eq!(ref_string(&r#ref("mail", id)), format!("mail {id}"));
    assert_eq!(
        ref_string(&ChatContextRef {
            kind: "page".into(),
            key: "A/B".into(),
            ..ChatContextRef::default()
        }),
        "page A/B"
    );
}

/// A posted message's refs go through `chatrefs` itself, not a stand-in: a
/// missing document is the person's 422, not an "isn't ported" failure.
#[tokio::test]
async fn posting_a_message_resolves_its_refs() {
    let Some(e) = env().await else { return };
    let svc = crate::runs::Service::new(e.pool.clone());
    let chat = svc
        .start_chat(e.ws, e.me, crate::runs::chat::ChatInput::default())
        .await
        .unwrap();
    let err = svc
        .post_chat_message(
            e.ws,
            e.me,
            chat.id,
            crate::runs::chat::ChatMessageInput {
                body: "Read this".into(),
                context_refs: vec![r#ref("artifact", Uuid::new_v4())],
                ..Default::default()
            },
        )
        .await
        .unwrap_err();
    assert!(
        matches!(&err, AppError::Invalid { field, .. } if field == "context_refs"),
        "{err:?}"
    );
}
