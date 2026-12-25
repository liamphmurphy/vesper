//! Guided Learning end to end against the database (the pure logic is tested
//! in `learning_tests.rs`): every
//! query the learning ports run is executed here.

use std::sync::Arc;

use vesper_db::testdb;

use super::*;
use crate::runs::Service;
use crate::runs::chat::ChatInput;
use crate::runs::learning::{
    CourseInput, CourseLesson, CourseOutline, CoursePart, CourseTerm, CourseUnit, OutlineEdit,
    OutlineEditUnit, PURPOSE_LEARNING,
};
use crate::runs::learning_content::{
    LessonBlock, LessonCheckInput, LessonReview, LessonSubmission, LessonVisualChecker,
};
use crate::runs::learning_parts::has_next_part;
use crate::runs::learning_prompts::learning_tutor_note;
use crate::runs::research::{ResearchFinding, ResearchSource};
use crate::store::models::{ChatSession, LearningCourse};
use crate::store::runs as q;
use crate::store::{chat as qc, learning as ql};

struct Env {
    svc: Service,
    ws: Uuid,
    user: Uuid,
    _db: testdb::TestDb,
}

struct OkVisuals;

impl LessonVisualChecker for OkVisuals {
    fn check_diagram(&self, _: &str, _: usize) -> Result<(), String> {
        Ok(())
    }
    fn check_chart(&self, _: &str) -> Result<(), String> {
        Ok(())
    }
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
    let mut svc = Service::new(pool);
    svc.learning_visuals = Some(Arc::new(OkVisuals));
    Some(Env {
        svc,
        ws: me.workspace_id,
        user: me.id,
        _db: db,
    })
}

fn lesson(key: &str, prereqs: &[&str]) -> CourseLesson {
    CourseLesson {
        key: key.to_owned(),
        title: key.to_uppercase(),
        objectives: vec![format!("Explain {key}")],
        prereqs: prereqs.iter().map(|p| (*p).to_owned()).collect(),
        minutes: 5,
        known: false,
    }
}

fn outline() -> CourseOutline {
    CourseOutline {
        summary: "s".into(),
        glossary: vec![CourseTerm {
            term: "Tuple".into(),
            definition: "d".into(),
        }],
        units: vec![
            CourseUnit {
                title: "Unit A".into(),
                question: "qa".into(),
                lessons: vec![lesson("a", &[]), lesson("b", &["a"])],
                ..CourseUnit::default()
            },
            CourseUnit {
                title: "Unit B".into(),
                question: "qb".into(),
                lessons: vec![lesson("c", &["a"])],
                ..CourseUnit::default()
            },
        ],
        ..CourseOutline::default()
    }
}

fn input(minutes: i64) -> CourseInput {
    CourseInput {
        topic: " Postgres MVCC ".into(),
        goal: "Debug bloat".into(),
        level: "some".into(),
        minutes_budget: minutes,
        ..CourseInput::default()
    }
}

impl Env {
    async fn course(&self, id: Uuid) -> LearningCourse {
        ql::get_learning_course(&self.svc.pool, id, self.ws, self.user)
            .await
            .unwrap()
            .unwrap()
    }

    async fn runs(&self, id: Uuid) -> Vec<ql::ListLearningRunsRow> {
        ql::list_learning_runs(&self.svc.pool, id).await.unwrap()
    }

    /// Ends every run of the course, as the runner does.
    async fn end_runs(&self, id: Uuid, state: &str) {
        for r in self.runs(id).await {
            q::set_run_state(&self.svc.pool, r.run_id, state, None, None)
                .await
                .unwrap();
        }
    }

    async fn advance(&self) {
        advance_learning_courses(&self.svc.pool).await.unwrap();
    }

    /// The (only) live run of `role` for a unit.
    async fn run_of(&self, id: Uuid, role: &str, unit: i32) -> Uuid {
        self.runs(id)
            .await
            .into_iter()
            .filter(|r| r.role == role && r.unit_seq == unit && r.run_state == "queued")
            .map(|r| r.run_id)
            .next()
            .unwrap_or_else(|| panic!("no queued {role} run for unit {unit}"))
    }

    /// Gets a course to an approved outline awaiting research.
    async fn approved(&self, minutes: i64) -> LearningCourse {
        let c = self
            .svc
            .start_course(self.ws, self.user, input(minutes))
            .await
            .unwrap();
        let scope = self.run_of(c.id, "scope", 0).await;
        let mut o = outline();
        if minutes > 480 {
            o.parts = vec![
                CoursePart {
                    title: "One".into(),
                    summary: "s".into(),
                    minutes: 300,
                },
                CoursePart {
                    title: "Two".into(),
                    summary: "s".into(),
                    minutes: 300,
                },
            ];
            o.units.truncate(1);
        }
        self.svc.submit_course_outline(scope, o).await.unwrap();
        self.end_runs(c.id, "completed").await;
        self.advance().await;
        assert_eq!(self.course(c.id).await.state, "outline_ready");
        self.svc
            .approve_course(self.ws, self.user, c.id, 40, 30, Some(2.0))
            .await
            .unwrap()
    }
}

fn finding(claim: &str, urls: &[&str]) -> ResearchFinding {
    ResearchFinding {
        claim: claim.into(),
        detail: "d".into(),
        sources: urls
            .iter()
            .map(|u| ResearchSource {
                title: String::new(),
                url: (*u).into(),
            })
            .collect(),
    }
}

fn submission(key: &str, objective: &str, source: i64) -> LessonSubmission {
    LessonSubmission {
        key: key.into(),
        minutes: 7,
        blocks: vec![
            LessonBlock {
                kind: "text".into(),
                text: "Body".into(),
                provenance: "sourced".into(),
                sources: vec![source],
                ..LessonBlock::default()
            },
            LessonBlock {
                kind: "diagram".into(),
                text: "<svg/>".into(),
                alt: "box".into(),
                provenance: "model_knowledge".into(),
                ..LessonBlock::default()
            },
        ],
        checks: vec![
            LessonCheckInput {
                objective: objective.into(),
                kind: "mcq".into(),
                prompt: "Pick".into(),
                options: vec!["x".into(), "y".into(), "z".into()],
                answer: "y".into(),
                explanation: "Because".into(),
                ..LessonCheckInput::default()
            },
            LessonCheckInput {
                objective: objective.into(),
                kind: "short".into(),
                prompt: "Explain".into(),
                answer: "model".into(),
                rubric: "mentions x".into(),
                explanation: "Because".into(),
                ..LessonCheckInput::default()
            },
        ],
    }
}

#[tokio::test]
async fn a_course_is_built_from_outline_to_ready() {
    let Some(e) = env().await else { return };
    let (ws, user) = (e.ws, e.user);

    // Invalid input is refused before anything is created.
    let err = e
        .svc
        .start_course(
            ws,
            user,
            CourseInput {
                topic: " ".into(),
                ..input(60)
            },
        )
        .await;
    assert!(matches!(err, Err(AppError::Invalid { .. })), "{err:?}");
    let err = e
        .svc
        .start_course(
            ws,
            user,
            CourseInput {
                minutes_budget: 5,
                ..input(60)
            },
        )
        .await;
    assert!(matches!(err, Err(AppError::Invalid { .. })), "{err:?}");

    // Scoping: a hidden tutor chat and one scoping run.
    let c = e.svc.start_course(ws, user, input(90)).await.unwrap();
    assert_eq!(
        (c.topic.as_str(), c.state.as_str()),
        ("Postgres MVCC", "scoping")
    );
    let chat = qc::get_chat_session(&e.svc.pool, c.chat_id, ws)
        .await
        .unwrap()
        .unwrap();
    assert!(chat.hidden && chat.title == "Tutor: Postgres MVCC");
    let runs = e.runs(c.id).await;
    assert_eq!(runs.len(), 1);
    let scope = runs[0].run_id;
    let spec: serde_json::Value =
        sqlx::query_scalar("SELECT resolved_spec FROM runs WHERE id = $1")
            .bind(scope)
            .fetch_one(&e.svc.pool)
            .await
            .unwrap();
    assert_eq!(spec["memory"]["enabled"], false);
    let purpose: String = sqlx::query_scalar("SELECT purpose FROM runs WHERE id = $1")
        .bind(scope)
        .fetch_one(&e.svc.pool)
        .await
        .unwrap();
    assert_eq!(purpose, PURPOSE_LEARNING);

    // The scoping run can only submit while scoping, and only from its own run.
    let err = e.svc.submit_course_outline(Uuid::new_v4(), outline()).await;
    assert!(
        matches!(err, Err(AppError::Conflict { .. })),
        "not a course run: {err:?}"
    );
    let mut bad = outline();
    bad.units[0].lessons[0].prereqs = vec!["nope".into()];
    let err = e.svc.submit_course_outline(scope, bad).await;
    assert!(matches!(err, Err(AppError::Invalid { .. })), "{err:?}");
    assert_eq!(
        e.svc.submit_course_outline(scope, outline()).await.unwrap(),
        3
    );

    // A scoping run that ends without an outline fails the module.
    let empty = e.svc.start_course(ws, user, input(60)).await.unwrap();
    e.end_runs(empty.id, "completed").await;
    e.advance().await;
    let failed = e.course(empty.id).await;
    assert_eq!(failed.state, "failed");
    assert!(failed.error.contains("outline couldn't be drafted"));

    // Nothing moves while the run is live; then the outline awaits approval.
    e.advance().await;
    assert_eq!(e.course(c.id).await.state, "scoping");
    e.end_runs(c.id, "completed").await;
    e.advance().await;
    assert_eq!(e.course(c.id).await.state, "outline_ready");

    // The person rearranges it (b is known), then approves.
    let edited = e
        .svc
        .edit_course_outline(
            ws,
            user,
            c.id,
            &OutlineEdit {
                units: vec![
                    OutlineEditUnit {
                        title: "Unit A".into(),
                        lessons: vec!["a".into(), "b".into()],
                    },
                    OutlineEditUnit {
                        title: "Unit B".into(),
                        lessons: vec!["c".into()],
                    },
                ],
                known: vec!["b".into()],
            },
        )
        .await
        .unwrap();
    assert!(parse_outline(&edited).unwrap().find("b").unwrap().known);
    let err = e.svc.approve_course(ws, user, c.id, 2, 30, None).await;
    assert!(
        matches!(err, Err(AppError::Invalid { .. })),
        "max sources: {err:?}"
    );
    let c = e
        .svc
        .approve_course(ws, user, c.id, 40, 30, Some(2.0))
        .await
        .unwrap();
    assert_eq!(
        (c.state.as_str(), c.max_cost_micros),
        ("researching", Some(2_000_000))
    );
    let job_id = c.research_job_id.unwrap();
    let err = e.svc.approve_course(ws, user, c.id, 40, 30, None).await;
    assert!(
        matches!(err, Err(AppError::Conflict { .. })),
        "already approved: {err:?}"
    );
    let lessons = ql::list_learning_lessons(&e.svc.pool, c.id).await.unwrap();
    assert_eq!(
        lessons
            .iter()
            .map(|l| (l.key.as_str(), l.status.as_str()))
            .collect::<Vec<_>>(),
        [("a", "pending"), ("b", "known"), ("c", "pending")]
    );

    // Research: each unit has a researcher; their pages are numbered once.
    let tasks = qr::list_research_tasks(&e.svc.pool, job_id).await.unwrap();
    assert_eq!(tasks.len(), 2);
    e.svc
        .submit_research_findings(
            tasks[0].run_id,
            vec![finding("A", &["https://a.example", "https://b.example"])],
        )
        .await
        .unwrap();
    e.svc
        .submit_research_findings(tasks[1].run_id, vec![finding("B", &["https://b.example"])])
        .await
        .unwrap();
    for t in &tasks {
        q::set_run_state(&e.svc.pool, t.run_id, "completed", None, None)
            .await
            .unwrap();
    }
    e.svc.advance_research().await.unwrap();
    assert_eq!(
        qr::lock_research_job(&e.svc.pool, job_id)
            .await
            .unwrap()
            .unwrap()
            .state,
        "ready"
    );
    e.advance().await;
    let c = e.course(c.id).await;
    assert_eq!(c.state, "authoring");
    let sources = ql::list_learning_sources(&e.svc.pool, c.id).await.unwrap();
    assert_eq!(
        sources
            .iter()
            .map(|s| (s.n, s.url.as_str()))
            .collect::<Vec<_>>(),
        [(1, "https://a.example"), (2, "https://b.example")]
    );

    // Authoring: one author per unit with something pending.
    let author_a = e.run_of(c.id, "author", 0).await;
    let author_c = e.run_of(c.id, "author", 1).await;
    let turn = q::list_turns(&e.svc.pool, author_a).await.unwrap();
    let prompt = &turn[0].input_message;
    assert!(
        prompt.contains("- a: A (about 5 min)") && !prompt.contains("- b: B (about"),
        "{prompt}"
    );
    assert!(prompt.contains("- A (d) [1][2]"), "{prompt}");

    let err = e
        .svc
        .submit_course_lesson(author_a, submission("c", "Explain c", 1))
        .await;
    assert!(
        matches!(err, Err(AppError::Invalid { .. })),
        "another unit's lesson: {err:?}"
    );
    let err = e
        .svc
        .submit_course_lesson(author_a, submission("a", "Explain a", 9))
        .await;
    assert!(
        matches!(err, Err(AppError::Invalid { .. })),
        "invented source: {err:?}"
    );
    let err = e
        .svc
        .submit_course_lesson(author_a, submission("a", "Explain a", 1))
        .await;
    assert!(err.is_ok(), "{err:?}");
    // Resubmitting replaces the lesson's checks.
    e.svc
        .submit_course_lesson(author_a, submission("a", "Explain a", 2))
        .await
        .unwrap();
    e.svc
        .submit_course_lesson(author_c, submission("c", "Explain c", 1))
        .await
        .unwrap();
    let checks = ql::list_learning_checks(&e.svc.pool, c.id).await.unwrap();
    assert_eq!(checks.len(), 4, "two per lesson, no duplicates");
    let a = ql::get_learning_lesson_by_key(&e.svc.pool, c.id, "a")
        .await
        .unwrap()
        .unwrap();
    assert_eq!((a.status.as_str(), a.minutes), ("written", 7));

    // The unit isn't studyable yet, so attempts are refused.
    let (mcq, short) = (checks[0].clone(), checks[1].clone());
    assert_eq!(mcq.lesson_id, a.id);
    let err = e
        .svc
        .attempt_check(ws, user, c.id, mcq.id, &["y".to_owned()], 1)
        .await;
    assert!(
        matches!(err, Err(AppError::Conflict { .. })),
        "not ready: {err:?}"
    );

    // Authors end; reviewers start for what was written.
    e.end_runs(c.id, "completed").await;
    e.advance().await;
    assert_eq!(e.course(c.id).await.state, "verifying");
    let review_a = e.run_of(c.id, "review", 0).await;
    let review_c = e.run_of(c.id, "review", 1).await;
    let prompt = &q::list_turns(&e.svc.pool, review_a).await.unwrap()[0].input_message;
    assert!(
        prompt.contains("## a: A") && prompt.contains("[1] https://a.example"),
        "{prompt}"
    );

    let pass = |k: &str| LessonReview {
        key: k.into(),
        verdict: "pass".into(),
        issues: vec![],
    };
    let err = e.svc.submit_course_reviews(review_a, &[pass("c")]).await;
    assert!(
        matches!(err, Err(AppError::Invalid { .. })),
        "other unit: {err:?}"
    );
    let err = e
        .svc
        .submit_course_reviews(
            review_c,
            &[LessonReview {
                key: "c".into(),
                verdict: "fail".into(),
                issues: vec![" ".into()],
            }],
        )
        .await;
    assert!(
        matches!(err, Err(AppError::Invalid { .. })),
        "a fail needs issues: {err:?}"
    );
    e.svc
        .submit_course_reviews(review_a, &[pass("a")])
        .await
        .unwrap();
    e.svc
        .submit_course_reviews(
            review_c,
            &[LessonReview {
                key: "c".into(),
                verdict: "fail".into(),
                issues: vec!["wrong".into()],
            }],
        )
        .await
        .unwrap();
    e.end_runs(c.id, "completed").await;
    e.advance().await;

    // The failed lesson goes back for its one rewrite.
    let c = e.course(c.id).await;
    assert_eq!((c.state.as_str(), c.round), ("authoring", 1));
    let rewrite = e.run_of(c.id, "author", 1).await;
    let prompt = &q::list_turns(&e.svc.pool, rewrite).await.unwrap()[0].input_message;
    assert!(
        prompt.contains("A reviewer failed the last version: wrong"),
        "{prompt}"
    );
    e.svc
        .submit_course_lesson(rewrite, submission("c", "Explain c", 1))
        .await
        .unwrap();
    e.end_runs(c.id, "completed").await;
    e.advance().await;
    let review_c = e.run_of(c.id, "review", 1).await;
    e.svc
        .submit_course_reviews(
            review_c,
            &[LessonReview {
                key: "c".into(),
                verdict: "fail".into(),
                issues: vec!["still wrong".into()],
            }],
        )
        .await
        .unwrap();
    e.end_runs(c.id, "completed").await;
    e.advance().await;

    // The second failure is flagged, not hidden, and the module is ready.
    let done = e.course(c.id).await;
    assert_eq!(done.state, "ready");
    assert!(done.ready_at.is_some());
    let lessons = ql::list_learning_lessons(&e.svc.pool, c.id).await.unwrap();
    assert_eq!(
        lessons
            .iter()
            .map(|l| l.status.as_str())
            .collect::<Vec<_>>(),
        ["verified", "known", "flagged"]
    );
    assert_eq!(lessons[2].issues, ["still wrong"]);

    // Studying: attempts are graded on the server, and reveal what's earned.
    let wrong = e
        .svc
        .attempt_check(ws, user, c.id, mcq.id, &["x".to_owned()], 2)
        .await
        .unwrap();
    assert_eq!(wrong.attempt.correct, Some(false));
    assert!(wrong.reveal.is_none());
    let again = e
        .svc
        .attempt_check(ws, user, c.id, mcq.id, &["x".to_owned()], 2)
        .await
        .unwrap();
    assert_eq!(again.reveal.unwrap().answer, ["y"]);
    let right = e
        .svc
        .attempt_check(ws, user, c.id, mcq.id, &["y".to_owned()], 3)
        .await
        .unwrap();
    assert_eq!(right.attempt.correct, Some(true));
    for (resp, conf) in [(vec![], 1), (vec!["y".to_owned()], 9)] {
        let err = e
            .svc
            .attempt_check(ws, user, c.id, mcq.id, &resp, conf)
            .await;
        assert!(matches!(err, Err(AppError::Invalid { .. })), "{err:?}");
    }
    let err = e
        .svc
        .attempt_check(ws, user, c.id, Uuid::new_v4(), &["y".to_owned()], 1)
        .await;
    assert!(matches!(err, Err(AppError::NotFound)), "{err:?}");
    let essay = e
        .svc
        .attempt_check(ws, user, c.id, short.id, &["my answer".to_owned()], 1)
        .await
        .unwrap();
    assert_eq!(essay.attempt.correct, None);
    assert!(essay.reveal.is_some(), "a short answer reveals its rubric");
    e.svc
        .grade_short_answer(ws, user, c.id, essay.attempt.id, true)
        .await
        .unwrap();
    let err = e
        .svc
        .grade_short_answer(ws, user, c.id, essay.attempt.id, false)
        .await;
    assert!(
        matches!(err, Err(AppError::Conflict { .. })),
        "already marked: {err:?}"
    );
    let err = e
        .svc
        .grade_short_answer(ws, user, c.id, Uuid::new_v4(), false)
        .await;
    assert!(matches!(err, Err(AppError::NotFound)), "{err:?}");
    let attempts = ql::list_learning_attempts(&e.svc.pool, c.id, user)
        .await
        .unwrap();
    assert_eq!(attempts.len(), 4);
    assert_eq!(attempts.last().unwrap().correct, Some(true));

    // The tutor notes the lesson and knows what the learner missed.
    let msg = e
        .svc
        .post_tutor_message(ws, user, c.id, "a", "Why x?")
        .await
        .unwrap();
    assert_eq!(msg.body_md, "Why x?");
    let err = e.svc.post_tutor_message(ws, user, c.id, "zzz", "?").await;
    assert!(matches!(err, Err(AppError::Invalid { .. })), "{err:?}");
    assert_eq!(e.course(c.id).await.current_lesson, "a");
    let chat = qc::get_chat_session(&e.svc.pool, c.chat_id, ws)
        .await
        .unwrap()
        .unwrap();
    let mut conn = e.svc.pool.acquire().await.unwrap();
    let note = learning_tutor_note(&mut conn, &chat).await.unwrap();
    assert!(
        note.contains("\"Postgres MVCC\"") && note.contains("on the lesson \"A\""),
        "{note}"
    );
    assert!(
        note.contains("They got this check wrong at least once: Pick"),
        "{note}"
    );
    assert!(!note.contains("<svg"), "{note}");
    let other: ChatSession = e
        .svc
        .start_chat(ws, user, ChatInput::default())
        .await
        .unwrap();
    assert_eq!(learning_tutor_note(&mut conn, &other).await.unwrap(), "");
    drop(conn);

    // Deleting removes the module with its tutor chat.
    e.svc.delete_course(ws, user, c.id).await.unwrap();
    assert!(
        ql::get_learning_course(&e.svc.pool, c.id, ws, user)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        qc::get_chat_session(&e.svc.pool, c.chat_id, ws)
            .await
            .unwrap()
            .is_none()
    );
    let err = e.svc.delete_course(ws, user, c.id).await;
    assert!(matches!(err, Err(AppError::NotFound)), "{err:?}");
}

#[tokio::test]
async fn a_module_started_from_a_chat_is_listed_for_that_chat() {
    let Some(e) = env().await else { return };
    let (ws, user) = (e.ws, e.user);
    let origin: ChatSession = e
        .svc
        .start_chat(ws, user, ChatInput::default())
        .await
        .unwrap();
    let c = e
        .svc
        .start_course(
            ws,
            user,
            CourseInput {
                origin_chat_id: Some(origin.id),
                ..input(60)
            },
        )
        .await
        .unwrap();
    assert_eq!(c.origin_chat_id, Some(origin.id));
    assert_ne!(c.chat_id, origin.id, "the tutor chat is its own chat");
    // One started elsewhere isn't listed.
    e.svc.start_course(ws, user, input(60)).await.unwrap();

    let listed = ql::list_learning_courses_for_origin_chat(&e.svc.pool, origin.id, ws, user)
        .await
        .unwrap();
    assert_eq!(
        listed.iter().map(|r| r.course.id).collect::<Vec<_>>(),
        vec![c.id]
    );
    assert_eq!(
        listed[0].message_id, None,
        "no turn started it, so there's no reply to sit under"
    );
    let strangers =
        ql::list_learning_courses_for_origin_chat(&e.svc.pool, origin.id, ws, Uuid::now_v7())
            .await
            .unwrap();
    assert!(strangers.is_empty());
}

#[tokio::test]
async fn stopping_a_build_cancels_its_runs() {
    let Some(e) = env().await else { return };
    let (ws, user) = (e.ws, e.user);
    let c = e.approved(90).await;
    assert_eq!(c.state, "researching");
    let tasks = qr::list_research_tasks(&e.svc.pool, c.research_job_id.unwrap())
        .await
        .unwrap();
    let stopped = e.svc.stop_course(ws, user, c.id).await.unwrap();
    assert_eq!(stopped.state, "stopped");
    let tasks_after = qr::list_research_tasks(&e.svc.pool, c.research_job_id.unwrap())
        .await
        .unwrap();
    assert!(tasks.iter().all(|t| t.run_state == "queued"));
    assert!(tasks_after.iter().all(|t| t.run_state == "cancelled"));
    let job = qr::lock_research_job(&e.svc.pool, c.research_job_id.unwrap())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (job.state.as_str(), job.stop_reason.as_str()),
        ("stopped", "person")
    );
    let err = e.svc.stop_course(ws, user, c.id).await;
    assert!(matches!(err, Err(AppError::Conflict { .. })), "{err:?}");

    // Deleting a build in progress stops it first.
    let building = e.approved(90).await;
    let researcher = qr::list_research_tasks(&e.svc.pool, building.research_job_id.unwrap())
        .await
        .unwrap()[0]
        .run_id;
    e.svc.delete_course(ws, user, building.id).await.unwrap();
    let state: String = sqlx::query_scalar("SELECT state FROM runs WHERE id = $1")
        .bind(researcher)
        .fetch_one(&e.svc.pool)
        .await
        .unwrap();
    assert_eq!(state, "cancelled");
}

#[tokio::test]
async fn a_long_module_is_built_in_parts() {
    let Some(e) = env().await else { return };
    let (ws, user) = (e.ws, e.user);
    // Over 480 minutes: the scoping prompt asks for parts.
    let c = e.svc.start_course(ws, user, input(1200)).await.unwrap();
    let scope = e.run_of(c.id, "scope", 0).await;
    let prompt = &q::list_turns(&e.svc.pool, scope).await.unwrap()[0].input_message;
    assert!(prompt.contains("built in parts"), "{prompt}");
    e.svc.delete_course(ws, user, c.id).await.unwrap();

    let c = e.approved(1200).await;
    assert_eq!(parse_outline(&c).unwrap().parts.len(), 2);
    // Build the first part: research, one author, one reviewer.
    let job = c.research_job_id.unwrap();
    let tasks = qr::list_research_tasks(&e.svc.pool, job).await.unwrap();
    assert_eq!(tasks.len(), 1);
    e.svc
        .submit_research_findings(tasks[0].run_id, vec![finding("A", &["https://a.example"])])
        .await
        .unwrap();
    q::set_run_state(&e.svc.pool, tasks[0].run_id, "completed", None, None)
        .await
        .unwrap();
    e.svc.advance_research().await.unwrap();
    e.advance().await;
    let author = e.run_of(c.id, "author", 0).await;
    e.svc
        .submit_course_lesson(author, submission("a", "Explain a", 1))
        .await
        .unwrap();
    e.svc
        .submit_course_lesson(author, submission("b", "Explain b", 1))
        .await
        .unwrap();
    e.end_runs(c.id, "completed").await;
    e.advance().await;
    let review = e.run_of(c.id, "review", 0).await;
    let pass = |k: &str| LessonReview {
        key: k.into(),
        verdict: "pass".into(),
        issues: vec![],
    };
    e.svc
        .submit_course_reviews(review, &[pass("a"), pass("b")])
        .await
        .unwrap();
    e.end_runs(c.id, "completed").await;
    e.advance().await;
    let ready = e.course(c.id).await;
    assert_eq!((ready.state.as_str(), ready.part), ("ready", 0));
    assert!(has_next_part(&ready, &parse_outline(&ready).unwrap()));

    // Working in the last unit built starts the next part's outline.
    let checks = ql::list_learning_checks(&e.svc.pool, c.id).await.unwrap();
    e.svc
        .attempt_check(ws, user, c.id, checks[0].id, &["x".to_owned()], 1)
        .await
        .unwrap();
    let next = e.course(c.id).await;
    assert_eq!((next.state.as_str(), next.part), ("scoping", 1));
    let scope = e.run_of(c.id, "scope", 0).await;
    let prompt = &q::list_turns(&e.svc.pool, scope).await.unwrap()[0].input_message;
    assert!(
        prompt.contains("Design the next part")
            && prompt.contains("2. Two (about 300 min): s <- outline this one")
            && prompt.contains("- a: A (not done yet)")
            && prompt.contains("They got checks wrong in: A"),
        "{prompt}"
    );
    // Part one stays studyable meanwhile.
    e.svc
        .attempt_check(ws, user, c.id, checks[0].id, &["y".to_owned()], 1)
        .await
        .unwrap();

    // The next part's outline must not reuse keys; a good one awaits approval.
    let mut part2 = CourseOutline {
        summary: "ignored".into(),
        units: vec![CourseUnit {
            title: "Unit Z".into(),
            question: "qz".into(),
            lessons: vec![lesson("z", &["a"])],
            ..CourseUnit::default()
        }],
        ..CourseOutline::default()
    };
    part2.units[0].lessons[0].objectives = vec!["Explain z".into()];
    e.svc.submit_course_outline(scope, part2).await.unwrap();
    e.end_runs(c.id, "completed").await;
    e.advance().await;
    assert_eq!(e.course(c.id).await.state, "outline_ready");

    // Stopping a later part drops it and leaves the module ready.
    let stopped = e.svc.stop_course(ws, user, c.id).await.unwrap();
    assert_eq!((stopped.state.as_str(), stopped.part), ("ready", 0));
    assert_eq!(parse_outline(&stopped).unwrap().units.len(), 1);
    let again = e.svc.start_next_part(ws, user, c.id).await.unwrap();
    assert_eq!((again.state.as_str(), again.part), ("scoping", 1));
    // A scoping run that submits nothing fails the part, not the module.
    e.end_runs(c.id, "completed").await;
    e.advance().await;
    let back = e.course(c.id).await;
    assert_eq!((back.state.as_str(), back.part), ("ready", 0));
    assert!(
        back.error.starts_with("Part 2 couldn't be built."),
        "{}",
        back.error
    );
    // With every part built there's no next one.
    sqlx::query("UPDATE learning_courses SET part = 1, state = 'ready' WHERE id = $1")
        .bind(c.id)
        .execute(&e.svc.pool)
        .await
        .unwrap();
    let err = e.svc.start_next_part(ws, user, c.id).await;
    assert!(matches!(err, Err(AppError::Conflict { .. })), "{err:?}");
}
