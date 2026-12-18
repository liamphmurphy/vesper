//! DB and pure tests for `service.rs`: every query and the pure helpers.

use std::sync::Arc;

use chrono::NaiveDate;
use futures_util::future::BoxFuture;
use sqlx::PgPool;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_db::{seed, testdb};

use super::fsrs::Rating;
use super::service::*;
use crate::linkpreview::Fetcher;

fn d(y: i32, m: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, day).unwrap()
}

#[test]
fn streak_counts_consecutive_days_ending_today_or_yesterday() {
    let today = d(2026, 5, 10);
    assert_eq!(compute_streak(&[], today), 0);
    assert_eq!(
        compute_streak(&[d(2026, 5, 10), d(2026, 5, 9), d(2026, 5, 8)], today),
        3
    );
    assert_eq!(compute_streak(&[d(2026, 5, 9), d(2026, 5, 8)], today), 2);
    assert_eq!(compute_streak(&[d(2026, 5, 8)], today), 0);
    assert_eq!(
        compute_streak(&[d(2026, 5, 10), d(2026, 5, 8)], today),
        1,
        "a gap ends the streak"
    );
}

#[test]
fn timestamps_format_like_go() {
    assert_eq!(timestamp(0.0), "0:00");
    assert_eq!(timestamp(75.9), "1:15");
    assert_eq!(timestamp(3725.0), "1:02:05");
}

struct Stub;

impl TranscriptSource for Stub {
    fn fetch<'a>(
        &'a self,
        video_id: &'a str,
        _lang: &'a str,
    ) -> BoxFuture<'a, Result<Transcript, AppError>> {
        Box::pin(async move {
            Ok(Transcript {
                video_id: video_id.to_string(),
                title: String::new(),
                language: "en".into(),
                lines: vec![CaptionLine {
                    start: 61.0,
                    dur: 2.0,
                    text: "hi".into(),
                }],
                ..Transcript::default()
            })
        })
    }
}

struct Env {
    db: testdb::TestDb,
    svc: Service,
    ws: Uuid,
    user: Uuid,
}

async fn setup(youtube: bool) -> Option<Env> {
    let db = match testdb::new().await {
        Ok(db) => db,
        Err(e) if e.is_skip() => return None,
        Err(e) => panic!("{e}"),
    };
    seed::run(&db.pool, &seed::Options::default(), |_| {
        Ok::<_, std::convert::Infallible>("test-hash".to_string())
    })
    .await
    .unwrap();
    let me = vesper_db::identity::get_local_user(&db.pool)
        .await
        .unwrap()
        .unwrap();
    let yt: Option<Arc<dyn TranscriptSource>> = youtube.then(|| Arc::new(Stub) as _);
    let svc = Service::new(db.pool.clone(), Arc::new(Fetcher::new().unwrap()), yt);
    Some(Env {
        ws: me.workspace_id,
        user: me.id,
        svc,
        db,
    })
}

fn ann_input(quote: &str) -> CreateAnnotationInput {
    CreateAnnotationInput {
        source_kind: "Web".into(),
        source_id: "https://a.example/x".into(),
        source_title: "Atlas".into(),
        quote: quote.into(),
        ..Default::default()
    }
}

#[tokio::test]
async fn annotations_crud_and_validation() {
    let Some(e) = setup(false).await else { return };
    let (ws, u) = (e.ws, e.user);
    let a = e
        .svc
        .create_annotation(ws, u, &ann_input(" quiet routes "))
        .await
        .unwrap();
    assert_eq!(
        (a.source_kind.as_str(), a.quote.as_str(), a.color.as_str()),
        ("web", "quiet routes", "yellow")
    );
    assert_eq!(a.locator, serde_json::json!({}));

    assert!(matches!(
        e.svc
            .create_annotation(
                ws,
                u,
                &CreateAnnotationInput {
                    source_kind: "zip".into(),
                    ..ann_input("q")
                }
            )
            .await,
        Err(AppError::Invalid { .. })
    ));
    assert!(matches!(
        e.svc
            .create_annotation(
                ws,
                u,
                &CreateAnnotationInput {
                    locator: Some(serde_json::json!([1])),
                    ..ann_input("q")
                }
            )
            .await,
        Err(AppError::Invalid { .. })
    ));
    assert!(matches!(
        e.svc.create_annotation(ws, u, &ann_input("  ")).await,
        Err(AppError::Invalid { .. })
    ));

    let list = e
        .svc
        .list_annotations(
            ws,
            u,
            &AnnotationFilter {
                query: "QUIET".into(),
                source_kind: "web".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(list.len(), 1);
    let none = e
        .svc
        .list_annotations(
            ws,
            u,
            &AnnotationFilter {
                source_id: "other".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(none.is_empty());

    let up = e
        .svc
        .update_annotation(
            ws,
            u,
            a.id,
            &UpdateAnnotationInput {
                note: Some("n".into()),
                color: Some("Pink".into()),
                locator: Some(serde_json::json!({"page": 3})),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!((up.note.as_str(), up.color.as_str()), ("n", "pink"));
    assert_eq!(up.locator["page"], 3);
    assert!(matches!(
        e.svc
            .update_annotation(ws, u, Uuid::new_v4(), &UpdateAnnotationInput::default())
            .await,
        Err(AppError::NotFound)
    ));

    let card = e
        .svc
        .create_card_from_annotation(ws, u, a.id, "", "", "")
        .await
        .unwrap();
    assert_eq!(card.deck, "Atlas");
    assert_eq!(card.front, "n");
    assert_eq!(card.back, "quiet routes");
    assert_eq!(card.tags, vec!["reader", "web"]);
    assert_eq!(card.annotation_id, Some(a.id));

    e.svc.delete_annotation(ws, u, a.id).await.unwrap();
    assert!(matches!(
        e.svc.delete_annotation(ws, u, a.id).await,
        Err(AppError::NotFound)
    ));
    e.db.close().await;
}

#[tokio::test]
async fn progress_upserts_and_clamps() {
    let Some(e) = setup(false).await else { return };
    let (ws, u) = (e.ws, e.user);
    let p = e.svc.get_progress(ws, u, "pdf", "doc").await.unwrap();
    assert!(p.updated_at.is_none() && p.percent == 0.0);
    let saved = e
        .svc
        .upsert_progress(
            ws,
            u,
            &UpsertProgressInput {
                source_kind: "pdf".into(),
                source_id: "doc".into(),
                position: Some(serde_json::json!({"page": 2})),
                percent: 140.0,
            },
        )
        .await
        .unwrap();
    assert_eq!(saved.percent, 100.0);
    let got = e.svc.get_progress(ws, u, "pdf", "doc").await.unwrap();
    assert_eq!(got.position["page"], 2);
    assert!(got.updated_at.is_some());
    assert!(e.svc.get_progress(ws, u, "pdf", " ").await.is_err());
    e.db.close().await;
}

fn card(front: &str, deck: &str) -> CreateCardInput {
    CreateCardInput {
        deck: deck.into(),
        front: front.into(),
        back: "b".into(),
        tags: vec!["x".into(), "x".into(), " ".into()],
        ..Default::default()
    }
}

#[tokio::test]
async fn cards_queue_review_and_batch() {
    let Some(e) = setup(false).await else { return };
    let (ws, u) = (e.ws, e.user);
    let c = e.svc.create_card(ws, u, card(" q1 ", "")).await.unwrap();
    assert_eq!(
        (c.deck.as_str(), c.front.as_str(), c.state.as_str()),
        ("General", "q1", "new")
    );
    assert_eq!(c.tags, vec!["x"]);

    let batch = e
        .svc
        .create_cards_batch(ws, u, vec![card("q2", "Deck B"), card("q3", "Deck B")])
        .await
        .unwrap();
    assert_eq!(batch.len(), 2);
    assert!(e.svc.create_cards_batch(ws, u, vec![]).await.is_err());
    // A bad card rolls the whole batch back.
    assert!(
        e.svc
            .create_cards_batch(ws, u, vec![card("ok", "Z"), card("", "Z")])
            .await
            .is_err()
    );
    assert!(
        e.svc
            .list_cards(
                ws,
                u,
                &CardFilter {
                    deck: "Z".into(),
                    ..Default::default()
                }
            )
            .await
            .unwrap()
            .is_empty()
    );

    assert!(
        e.svc
            .list_cards(
                ws,
                u,
                &CardFilter {
                    state: "bogus".into(),
                    ..Default::default()
                }
            )
            .await
            .is_err()
    );
    let due = e
        .svc
        .list_cards(
            ws,
            u,
            &CardFilter {
                due_only: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(due.len(), 3);
    let found = e
        .svc
        .list_cards(
            ws,
            u,
            &CardFilter {
                query: "Q2".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(found.len(), 1);

    let upd = e
        .svc
        .update_card(
            ws,
            u,
            batch[1].id,
            &UpdateCardInput {
                suspended: Some(true),
                hint: Some("h".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(upd.suspended && upd.hint == "h");
    assert!(
        e.svc
            .list_cards(ws, u, &CardFilter::default())
            .await
            .unwrap()
            .len()
            == 2
    );
    assert!(
        e.svc
            .list_cards(
                ws,
                u,
                &CardFilter {
                    include_suspended: true,
                    ..Default::default()
                }
            )
            .await
            .unwrap()
            .len()
            == 3
    );

    let q = e.svc.get_queue(ws, u, "", 0).await.unwrap();
    assert_eq!(q.stats.total_cards, 2);
    assert_eq!(q.stats.due_now, 2);
    assert_eq!(q.stats.new_count, 2);
    assert_eq!(q.due.len(), 2);
    assert_eq!(q.stats.streak_days, 0);
    assert_eq!(q.stats.decks.len(), 2);

    let res = e
        .svc
        .review_card(ws, u, c.id, Rating::Good, -5)
        .await
        .unwrap();
    assert_eq!(res.card.reps, 1);
    assert_ne!(res.card.state, "new");
    assert_eq!(res.log.rating, 3);
    assert_eq!(res.log.duration_ms, 0);
    assert!(!res.next_interval.is_empty());
    assert!(matches!(
        e.svc
            .review_card(ws, u, Uuid::new_v4(), Rating::Good, 0)
            .await,
        Err(AppError::NotFound)
    ));

    let q = e.svc.get_queue(ws, u, "General", 10).await.unwrap();
    assert_eq!(q.stats.total_cards, 1);
    assert_eq!(q.stats.reviewed_today, 1);
    assert_eq!(q.stats.streak_days, 1);
    assert!(q.stats.avg_retrievability > 0.0);

    e.svc.delete_card(ws, u, c.id).await.unwrap();
    assert!(matches!(
        e.svc.delete_card(ws, u, c.id).await,
        Err(AppError::NotFound)
    ));
    assert!(matches!(
        e.svc
            .update_card(ws, u, c.id, &UpdateCardInput::default())
            .await,
        Err(AppError::NotFound)
    ));
    e.db.close().await;
}

async fn make_course(pool: &PgPool, ws: Uuid, user: Uuid) -> Uuid {
    let agent: Uuid = sqlx::query_scalar("INSERT INTO agents (workspace_id, name, handle) VALUES ($1, 'Test Agent', 'test-agent') RETURNING id")
        .bind(ws).fetch_one(pool).await.unwrap();
    let chat: Uuid = sqlx::query_scalar("INSERT INTO chat_sessions (workspace_id, title, created_by, agent_id, harness, model) VALUES ($1, 'C', $2, $3, 'claude', 'sonnet') RETURNING id")
        .bind(ws).bind(user).bind(agent).fetch_one(pool).await.unwrap();
    let course: Uuid = sqlx::query_scalar("INSERT INTO learning_courses (workspace_id, user_id, chat_id, topic, level, minutes_budget) VALUES ($1, $2, $3, 'Rust', 'new', 30) RETURNING id")
        .bind(ws).bind(user).bind(chat).fetch_one(pool).await.unwrap();
    let lesson: Uuid = sqlx::query_scalar("INSERT INTO learning_lessons (course_id, seq, unit_seq, key, title, objectives, prereqs) VALUES ($1, 1, 1, 'l1', 'Ownership', '{}', '{}') RETURNING id")
        .bind(course).fetch_one(pool).await.unwrap();
    for (seq, prompt, answer, rubric) in [
        (1, "What is a move?", "Transfer", ""),
        (2, "Explain borrowing", "", "Mentions refs"),
        (3, "  ", "x", ""),
    ] {
        sqlx::query("INSERT INTO learning_checks (lesson_id, seq, objective, kind, prompt, answer, rubric, explanation) VALUES ($1, $2, 'obj', 'short', $3, $4, $5, 'because')")
            .bind(lesson).bind(seq).bind(prompt).bind(answer).bind(rubric).execute(pool).await.unwrap();
    }
    course
}

#[tokio::test]
async fn seed_cards_from_course_dedupes() {
    let Some(e) = setup(false).await else { return };
    let (ws, u) = (e.ws, e.user);
    let course = make_course(&e.db.pool, ws, u).await;
    let first = e.svc.seed_cards_from_course(ws, u, course).await.unwrap();
    assert_eq!(
        (first.created, first.skipped, first.deck.as_str()),
        (2, 0, "Rust")
    );
    assert_eq!(first.cards[0].back, "Transfer\n\nbecause");
    assert_eq!(first.cards[0].hint, "Ownership");
    assert_eq!(first.cards[1].back, "because\n\nRubric: Mentions refs");
    assert_eq!(first.cards[0].course_id, Some(course));
    let again = e.svc.seed_cards_from_course(ws, u, course).await.unwrap();
    assert_eq!((again.created, again.skipped), (0, 2));
    assert!(matches!(
        e.svc.seed_cards_from_course(ws, u, Uuid::new_v4()).await,
        Err(AppError::NotFound)
    ));
    e.db.close().await;
}

async fn make_link(
    pool: &PgPool,
    ws: Uuid,
    user: Uuid,
    url: &str,
    summary: &str,
    video_id: &str,
) -> Uuid {
    sqlx::query_scalar("INSERT INTO library_items (workspace_id, user_id, kind, title, filename, content_type, size_bytes, blob_key, url, summary, video_id) VALUES ($1, $2, 'link', 'Atlas page', 'x', 'text/html', 0, '', $3, $4, $5) RETURNING id")
        .bind(ws).bind(user).bind(url).bind(summary).bind(video_id).fetch_one(pool).await.unwrap()
}

#[tokio::test]
async fn read_article_falls_back_to_the_saved_summary() {
    let Some(e) = setup(false).await else { return };
    let (ws, u) = (e.ws, e.user);
    // Port 9 is refused by the fetcher's guard before any connection.
    let item = make_link(
        &e.db.pool,
        ws,
        u,
        "http://127.0.0.1:9/a",
        "One line.\r\n\r\nTwo   words here",
        "",
    )
    .await;
    let v = e.svc.read_article(ws, u, Some(item), "").await.unwrap();
    assert!(v.offline_fallback && !v.cached);
    assert_eq!(v.title, "Atlas page");
    assert_eq!(v.markdown, "One line.\n\nTwo   words here");
    assert_eq!((v.word_count, v.reading_minutes), (5, 1));

    let bare = e
        .svc
        .read_article(ws, u, None, "http://127.0.0.1:9/b")
        .await;
    assert!(matches!(bare, Err(AppError::Conflict { .. })));
    assert!(matches!(
        e.svc.read_article(ws, u, None, "").await,
        Err(AppError::Invalid { .. })
    ));
    assert!(matches!(
        e.svc.read_article(ws, u, None, "ftp://x").await,
        Err(AppError::Invalid { .. })
    ));
    assert!(matches!(
        e.svc.read_article(ws, u, Some(Uuid::new_v4()), "").await,
        Err(AppError::NotFound)
    ));
    e.db.close().await;
}

#[tokio::test]
async fn read_transcript_uses_the_source_and_is_off_without_one() {
    let Some(e) = setup(true).await else { return };
    let (ws, u) = (e.ws, e.user);
    let item = make_link(&e.db.pool, ws, u, "", "", "dQw4w9WgXcQ").await;
    let v = e
        .svc
        .read_transcript(ws, u, Some(item), "", "en")
        .await
        .unwrap();
    assert_eq!(v.video_id, "dQw4w9WgXcQ");
    assert_eq!(v.title, "Atlas page");
    assert_eq!(v.url, "https://www.youtube.com/watch?v=dQw4w9WgXcQ");
    assert_eq!(v.lines[0].timestamp, "1:01");
    assert!(
        e.svc
            .read_transcript(ws, u, None, "https://example.com", "")
            .await
            .is_err()
    );
    assert!(e.svc.read_transcript(ws, u, None, "", "").await.is_err());

    let Some(off) = setup(false).await else {
        return;
    };
    assert!(matches!(
        off.svc
            .read_transcript(off.ws, off.user, None, "dQw4w9WgXcQ", "")
            .await,
        Err(AppError::Conflict { .. })
    ));
    off.db.close().await;
    e.db.close().await;
}

#[tokio::test]
async fn annotation_cursor_reaches_older_notes_without_duplicates() {
    let Some(e) = setup(false).await else { return };
    let mut expected = std::collections::HashSet::new();
    for i in 0..201 {
        let mut input = ann_input(&format!("note {i}"));
        input.color = if i % 2 == 0 { "green" } else { "purple" }.into();
        expected.insert(
            e.svc
                .create_annotation(e.ws, e.user, &input)
                .await
                .unwrap()
                .id,
        );
    }
    let filter = AnnotationFilter {
        limit: 200,
        ..Default::default()
    };
    let first = e.svc.list_annotations(e.ws, e.user, &filter).await.unwrap();
    assert_eq!(first.len(), 200);
    let last = e
        .svc
        .annotation_page(e.ws, e.user, &filter, Some(first[199].id), None)
        .await
        .unwrap();
    assert_eq!(last.len(), 1);
    assert_eq!(
        first
            .iter()
            .chain(&last)
            .map(|a| a.id)
            .collect::<std::collections::HashSet<_>>(),
        expected
    );
    let found = e
        .svc
        .annotation_page(e.ws, e.user, &filter, None, Some(last[0].id))
        .await
        .unwrap();
    assert_eq!(found[0].id, last[0].id);
}
