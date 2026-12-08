//! Tests of `mockups.go` (the Go suite has none of its own; the artifacts
//! package's tests cover the helpers reproduced here): the pin helpers, and
//! creating and reviewing a chat's mockups against a database with a fake
//! artifact store.

use std::sync::{Arc, Mutex};

use vesper_db::testdb;

use super::*;
use crate::agents::tokens::Caller;
use crate::personas::service::{self as personas, NewInput, Owner};
use crate::runs::chat::{ChatInput, ChatMessageInput};
use crate::store::models::ChatSession;
use crate::store::runs as q;

const SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"/>"#;

fn pin(x: f64, y: f64, text: &str) -> ReviewPin {
    ReviewPin {
        x,
        y,
        text: text.to_owned(),
    }
}

#[test]
fn pins_are_cleaned_and_bounded() {
    let ok = clean_review_pins(vec![pin(0.0, 1.0, "  Move this  "), pin(0.5, 0.25, "x")]).unwrap();
    assert_eq!(ok[0].text, "Move this");
    assert_eq!(clean_review_pins(vec![]).unwrap(), vec![]);
    for (name, pins) in [
        ("empty", vec![pin(0.1, 0.1, "   ")]),
        (
            "long",
            vec![pin(0.1, 0.1, &"é".repeat(MAX_REVIEW_PIN_TEXT + 1))],
        ),
        ("left", vec![pin(-0.1, 0.5, "a")]),
        ("right", vec![pin(1.01, 0.5, "a")]),
        ("nan", vec![pin(f64::NAN, 0.5, "a")]),
        ("inf", vec![pin(0.5, f64::INFINITY, "a")]),
        ("many", vec![pin(0.5, 0.5, "a"); MAX_REVIEW_PINS + 1]),
    ] {
        assert!(
            matches!(clean_review_pins(pins), Err(AppError::Invalid { .. })),
            "{name}"
        );
    }
    assert_eq!(
        clean_review_pins(vec![
            pin(0.5, 0.5, "é".repeat(MAX_REVIEW_PIN_TEXT).as_str());
            MAX_REVIEW_PINS
        ])
        .unwrap()
        .len(),
        MAX_REVIEW_PINS
    );
}

#[test]
fn pins_are_appended_to_the_note() {
    assert_eq!(gather_review_note("fine", &[]), "fine");
    let pins = [pin(0.125, 0.5, "too  big\n here"), pin(1.0, 0.0, "edge")];
    assert_eq!(
        gather_review_note("Looks off", &pins),
        "Looks off\n\nPinned comments (% across, % down the drawing):\n1. (13%, 50%) too big here\n2. (100%, 0%) edge"
    );
    assert_eq!(
        gather_review_note("", &pins[1..]),
        "Pinned comments (% across, % down the drawing):\n1. (100%, 0%) edge"
    );
}

#[test]
fn source_hash_is_hex_sha256() {
    assert_eq!(
        source_sha256("abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
}

/// An artifact store over the test database that records what the review
/// asks of its blob store.
#[derive(Default)]
struct FakeStore {
    puts: Mutex<Vec<String>>,
    deletes: Mutex<Vec<String>>,
}

impl FakeStore {
    async fn add_version(
        conn: &mut PgConnection,
        a: Uuid,
        svg: &str,
        by: &Actor,
        note: &str,
    ) -> Result<ArtifactVersion, AppError> {
        let seq: i32 = sqlx::query_scalar(
            "SELECT coalesce(max(seq), 0) + 1 FROM artifact_versions WHERE artifact_id = $1",
        )
        .bind(a)
        .fetch_one(&mut *conn)
        .await
        .map_err(db)?;
        let v: ArtifactVersion = sqlx::query_as(
            "INSERT INTO artifact_versions (artifact_id, seq, label, body_md, content_type, note, created_by_type, created_by_id)
             VALUES ($1, $2, $3, $4, 'image/svg+xml', $5, $6, $7) RETURNING *",
        )
        .bind(a)
        .bind(seq)
        .bind(format!("v{seq}"))
        .bind(svg)
        .bind(note)
        .bind(&by.typ)
        .bind(by.id)
        .fetch_one(&mut *conn)
        .await
        .map_err(db)?;
        sqlx::query("UPDATE artifacts SET current_version_id = $2 WHERE id = $1")
            .bind(a)
            .bind(v.id)
            .execute(&mut *conn)
            .await
            .map_err(db)?;
        Ok(v)
    }
}

impl MockupArtifacts for FakeStore {
    fn create_mockup_tx<'a>(
        &'a self,
        conn: &'a mut PgConnection,
        ws: Uuid,
        by: &'a Actor,
        title: &'a str,
        svg: &'a str,
    ) -> BoxFuture<'a, Result<Artifact, AppError>> {
        Box::pin(async move {
            let a: Artifact = sqlx::query_as(
                "INSERT INTO artifacts (workspace_id, type, title, author_type, author_id)
                 VALUES ($1, 'mockup', $2, $3, $4) RETURNING *",
            )
            .bind(ws)
            .bind(title)
            .bind(&by.typ)
            .bind(by.id)
            .fetch_one(&mut *conn)
            .await
            .map_err(db)?;
            Self::add_version(conn, a.id, svg, by, "").await?;
            Ok(a)
        })
    }

    fn add_mockup_version_tx<'a>(
        &'a self,
        conn: &'a mut PgConnection,
        artifact: &'a Artifact,
        svg: &'a str,
        by: &'a Actor,
        note: &'a str,
    ) -> BoxFuture<'a, Result<ArtifactVersion, AppError>> {
        Box::pin(async move {
            if !svg.starts_with("<svg") {
                return Err(AppError::invalid("content", "mockups take SVG text"));
            }
            Self::add_version(conn, artifact.id, svg, by, note).await
        })
    }

    fn put_review_snapshot<'a>(
        &'a self,
        _ws: Uuid,
        version_id: Uuid,
        _snap: &'a ReviewSnapshot,
    ) -> BoxFuture<'a, Result<String, AppError>> {
        Box::pin(async move {
            let key = format!("snap/{version_id}/{}", Uuid::new_v4());
            if let Ok(mut p) = self.puts.lock() {
                p.push(key.clone());
            }
            Ok(key)
        })
    }

    fn delete_review_snapshot<'a>(&'a self, key: &'a str) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if let Ok(mut d) = self.deletes.lock() {
                d.push(key.to_owned());
            }
        })
    }
}

struct Env {
    svc: Service,
    ws: Uuid,
    user: Uuid,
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
        svc: Service::new(pool),
        ws: me.workspace_id,
        user: me.id,
        _db: db,
    })
}

impl Env {
    /// A chat whose persona may run code, with its first turn running.
    async fn coding_chat(&self, code: bool) -> (ChatSession, Uuid) {
        let p = personas::Service {
            pool: self.svc.pool.clone(),
        }
        .create(
            Owner {
                workspace_id: self.ws,
                user_id: self.user,
            },
            &NewInput {
                name: format!("coder {code} {}", Uuid::new_v4()),
                code: Some(code),
                images: Some(true),
                ..NewInput::default()
            },
        )
        .await
        .unwrap();
        let chat = self
            .svc
            .start_chat(
                self.ws,
                self.user,
                ChatInput {
                    persona_id: Some(p.id),
                    message: Some(ChatMessageInput {
                        body: "make me a thing".to_owned(),
                        ..ChatMessageInput::default()
                    }),
                    ..ChatInput::default()
                },
            )
            .await
            .unwrap();
        let run = chat.current_run_id.unwrap();
        q::set_run_state(&self.svc.pool, run, "running", None, None)
            .await
            .unwrap()
            .unwrap();
        // The runner starts the turn the chat's first message queued.
        sqlx::query("UPDATE run_turns SET status = 'running', process_started_at = now() WHERE run_id = $1 AND status = 'pending'")
            .bind(run)
            .execute(&self.svc.pool)
            .await
            .unwrap();
        (chat, run)
    }
}

impl Env {
    fn with_store(&mut self) -> Arc<FakeStore> {
        let store = Arc::new(FakeStore::default());
        self.svc.mockup_artifacts = Some(store.clone());
        store
    }

    async fn caller(&self) -> Caller {
        let mut conn = self.svc.pool.acquire().await.unwrap();
        let agent = crate::agents::ensure_assistant(&mut conn, self.ws)
            .await
            .unwrap();
        Caller {
            agent,
            token_id: Uuid::new_v4(),
            kind: "unmanaged".into(),
            run_id: None,
        }
    }

    async fn mockup(&self, c: &Caller, chat: &ChatSession, title: &str) -> MockupOutcome {
        self.svc
            .create_chat_mockup(
                c,
                ChatMockup {
                    chat_id: chat.id,
                    title: title.into(),
                    svg: SVG.into(),
                    ..ChatMockup::default()
                },
            )
            .await
            .unwrap()
    }

    async fn system_messages(&self, chat: Uuid) -> Vec<crate::store::models::ChatMessage> {
        crate::store::chat::list_chat_messages(&self.svc.pool, chat, 0, 100)
            .await
            .unwrap()
            .into_iter()
            .filter(|m| m.role == "system")
            .collect()
    }
}

#[tokio::test]
async fn creates_and_revises_a_chat_mockup() {
    let Some(mut e) = env().await else { return };
    let _store = e.with_store();
    let c = e.caller().await;
    let (chat, _) = e.coding_chat(false).await;
    let first = e.mockup(&c, &chat, "Settings page").await;
    assert_eq!(first.artifact.title, "Settings page");
    assert_eq!(first.artifact.chat_session_id, Some(chat.id));
    assert_eq!(first.artifact.current_version_id, Some(first.version.id));
    assert_eq!(first.version.label, "v1");

    let revised = e
        .svc
        .create_chat_mockup(
            &c,
            ChatMockup {
                chat_id: chat.id,
                svg: SVG.replace("10 10", "20 20"),
                note: "wider".into(),
                mockup_id: Some(first.artifact.id),
                ..ChatMockup::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(revised.artifact.id, first.artifact.id);
    assert_eq!(
        (
            revised.version.label.as_str(),
            revised.version.note.as_str()
        ),
        ("v2", "wider")
    );
    assert_eq!(
        revised.artifact.current_version_id,
        Some(revised.version.id)
    );

    // Not a mockup of this chat: another chat's, or none at all.
    let (other, _) = e.coding_chat(false).await;
    for (chat_id, id) in [(other.id, first.artifact.id), (chat.id, Uuid::new_v4())] {
        let err = e
            .svc
            .create_chat_mockup(
                &c,
                ChatMockup {
                    chat_id,
                    svg: SVG.into(),
                    mockup_id: Some(id),
                    ..ChatMockup::default()
                },
            )
            .await;
        assert!(matches!(err, Err(AppError::Invalid { .. })), "{err:?}");
    }
    // The store refuses bad SVG; nothing is half-saved.
    let err = e
        .svc
        .create_chat_mockup(
            &c,
            ChatMockup {
                chat_id: chat.id,
                svg: "no".into(),
                mockup_id: Some(first.artifact.id),
                ..ChatMockup::default()
            },
        )
        .await;
    assert!(matches!(err, Err(AppError::Invalid { .. })), "{err:?}");
    let n: i64 =
        sqlx::query_scalar("SELECT count(*) FROM artifact_versions WHERE artifact_id = $1")
            .bind(first.artifact.id)
            .fetch_one(&e.svc.pool)
            .await
            .unwrap();
    assert_eq!(n, 2);
}

#[tokio::test]
async fn without_an_artifact_store_nothing_is_created() {
    let Some(e) = env().await else { return };
    let c = e.caller().await;
    let (chat, _) = e.coding_chat(false).await;
    let err = e
        .svc
        .create_chat_mockup(
            &c,
            ChatMockup {
                chat_id: chat.id,
                title: "t".into(),
                svg: SVG.into(),
                ..ChatMockup::default()
            },
        )
        .await;
    assert!(matches!(err, Err(AppError::Internal(_))), "{err:?}");
}

#[tokio::test]
async fn a_review_tells_the_chat() {
    let Some(mut e) = env().await else { return };
    let _store = e.with_store();
    let c = e.caller().await;
    let (chat, _) = e.coding_chat(false).await;
    let m = e.mockup(&c, &chat, "Landing").await;

    let a = e
        .svc
        .review_mockup(
            e.ws,
            e.user,
            m.artifact.id,
            m.version.id,
            "approved",
            " Nice ",
            vec![],
            None,
        )
        .await
        .unwrap();
    assert_eq!(a.id, m.artifact.id);
    let v =
        crate::store::artifacts::get_artifact_version(&e.svc.pool, m.version.id, a.id, e.ws, None)
            .await
            .unwrap()
            .unwrap();
    assert_eq!(v.review_state.as_deref(), Some("approved"));
    assert_eq!(v.reviewed_by_user_id, Some(e.user));
    assert_eq!(v.review_note, "Nice");
    assert_eq!(v.review_pins, serde_json::json!([]));
    assert!(v.review_snapshot_key.is_none());
    let msgs = e.system_messages(chat.id).await;
    assert_eq!(msgs.len(), 1);
    assert_eq!(
        msgs[0].body_md,
        "Mockup \"Landing\" v1 approved.\nNote: Nice"
    );
    assert_eq!(
        msgs[0].context_refs,
        serde_json::json!([{"kind": "artifact", "id": a.id}])
    );

    // Changes requested, with pinned comments gathered into the note.
    e.svc
        .review_mockup(
            e.ws,
            e.user,
            m.artifact.id,
            m.version.id,
            "changes_requested",
            "Redo it",
            vec![pin(0.5, 0.25, " the logo ")],
            None,
        )
        .await
        .unwrap();
    let v =
        crate::store::artifacts::get_artifact_version(&e.svc.pool, m.version.id, a.id, e.ws, None)
            .await
            .unwrap()
            .unwrap();
    assert_eq!(v.review_state.as_deref(), Some("changes_requested"));
    assert_eq!(
        v.review_note,
        "Redo it\n\nPinned comments (% across, % down the drawing):\n1. (50%, 25%) the logo"
    );
    assert_eq!(
        v.review_pins,
        serde_json::json!([{"x": 0.5, "y": 0.25, "text": "the logo"}])
    );
    let msgs = e.system_messages(chat.id).await;
    assert_eq!(msgs.len(), 2);
    assert!(
        msgs[1]
            .body_md
            .starts_with("Changes requested on mockup \"Landing\" v1:\nRedo it\n\nPinned comments"),
        "{}",
        msgs[1].body_md
    );
}

#[tokio::test]
async fn a_review_is_checked() {
    let Some(mut e) = env().await else { return };
    let _store = e.with_store();
    let c = e.caller().await;
    let (chat, _) = e.coding_chat(false).await;
    let m = e.mockup(&c, &chat, "Landing").await;
    let (ws, user, a, v) = (e.ws, e.user, m.artifact.id, m.version.id);
    let review = |decision: &'static str, note: &'static str, id: Uuid, version: Uuid| {
        let svc = e.svc.clone();
        async move {
            svc.review_mockup(ws, user, id, version, decision, note, vec![], None)
                .await
        }
    };
    assert!(matches!(
        review("approved", "", Uuid::new_v4(), v).await,
        Err(AppError::NotFound)
    ));
    assert!(matches!(
        review("maybe", "", a, v).await,
        Err(AppError::Invalid { .. })
    ));
    assert!(matches!(
        review("changes_requested", "  ", a, v).await,
        Err(AppError::Invalid { .. })
    ));
    // Only the current version can be reviewed.
    assert!(matches!(
        review("approved", "", a, Uuid::new_v4()).await,
        Err(AppError::Conflict { .. })
    ));
    // A pin with no comment.
    let err = e
        .svc
        .review_mockup(
            ws,
            user,
            a,
            v,
            "approved",
            "",
            vec![pin(0.1, 0.1, " ")],
            None,
        )
        .await;
    assert!(matches!(err, Err(AppError::Invalid { .. })), "{err:?}");
    assert!(e.system_messages(chat.id).await.is_empty());
}

#[tokio::test]
async fn a_snapshot_belongs_to_the_latest_decision() {
    let Some(mut e) = env().await else { return };
    let store = e.with_store();
    let c = e.caller().await;
    let (chat, _) = e.coding_chat(false).await;
    let m = e.mockup(&c, &chat, "Landing").await;
    let (ws, user, a, v) = (e.ws, e.user, m.artifact.id, m.version.id);
    let snap = ReviewSnapshot {
        png: vec![1, 2, 3],
        renderer: "webkit".into(),
        source_sha256: source_sha256(SVG),
    };

    // A snapshot of some other source is refused, and its blob removed again.
    let wrong = ReviewSnapshot {
        source_sha256: source_sha256("other"),
        ..snap.clone()
    };
    let err = e
        .svc
        .review_mockup(ws, user, a, v, "approved", "", vec![], Some(&wrong))
        .await;
    assert!(matches!(err, Err(AppError::Invalid { .. })), "{err:?}");
    let (puts, deletes) = (
        store.puts.lock().unwrap().clone(),
        store.deletes.lock().unwrap().clone(),
    );
    assert_eq!((puts.len(), deletes.clone()), (1, puts.clone()));

    e.svc
        .review_mockup(ws, user, a, v, "approved", "", vec![], Some(&snap))
        .await
        .unwrap();
    let key = store.puts.lock().unwrap()[1].clone();
    let ver = crate::store::artifacts::get_artifact_version(&e.svc.pool, v, a, ws, None)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(ver.review_snapshot_key.as_deref(), Some(key.as_str()));
    assert_eq!(ver.review_snapshot_renderer.as_deref(), Some("webkit"));
    assert_eq!(
        ver.review_snapshot_sha256.as_deref(),
        Some(snap.source_sha256.as_str())
    );
    assert_eq!(
        store.deletes.lock().unwrap().len(),
        1,
        "nothing was replaced yet"
    );

    // A review without a snapshot clears it and removes the replaced blob.
    e.svc
        .review_mockup(ws, user, a, v, "approved", "again", vec![], None)
        .await
        .unwrap();
    let ver = crate::store::artifacts::get_artifact_version(&e.svc.pool, v, a, ws, None)
        .await
        .unwrap()
        .unwrap();
    assert!(ver.review_snapshot_key.is_none() && ver.review_snapshot_renderer.is_none());
    assert_eq!(store.deletes.lock().unwrap().last(), Some(&key));

    // With no store a snapshot can't be kept.
    e.svc.mockup_artifacts = None;
    let err = e
        .svc
        .review_mockup(ws, user, a, v, "approved", "", vec![], Some(&snap))
        .await;
    assert!(matches!(err, Err(AppError::Internal(_))), "{err:?}");
    // But a plain review needs no store.
    e.svc
        .review_mockup(ws, user, a, v, "approved", "no store", vec![], None)
        .await
        .unwrap();
}
