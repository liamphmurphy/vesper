//! Tests of `research.go` (Go `research_style_test.go` and
//! `research_sources_db_test.go`), plus the research flow end to end, which
//! Go leaves to its API tests.

use std::sync::Arc;

use futures_util::future::BoxFuture;
use serde_json::json;
use vesper_db::testdb;

use super::*;
use crate::runs::chat::ChatInput;
use crate::runs::spaces::SpaceInput;
use crate::store::chat::AppendChatMessageParams;

fn base_input() -> ResearchInput {
    ResearchInput {
        title: "WWII".into(),
        questions: vec![ResearchQuestion {
            label: "Causes".into(),
            question: "Why did it start?".into(),
        }],
        max_sources: 40,
        max_minutes: 30,
        ..ResearchInput::default()
    }
}

#[test]
fn research_input_defaults_and_checks_report_style() {
    let mut input = base_input();
    input.validate().unwrap();
    assert_eq!(
        (input.length.as_str(), input.tone.as_str()),
        ("standard", "report")
    );
    for (length, tone) in [("epic", ""), ("", "limerick")] {
        let mut input = base_input();
        input.length = length.into();
        input.tone = tone.into();
        assert!(input.validate().is_err(), "accepted {length:?} {tone:?}");
    }
    for l in REPORT_LENGTHS {
        for tone in REPORT_TONES {
            let mut input = base_input();
            input.length = l.into();
            input.tone = tone.into();
            input
                .validate()
                .unwrap_or_else(|e| panic!("{l} {tone}: {e}"));
        }
    }
}

#[test]
fn research_input_limits() {
    type Edit = fn(&mut ResearchInput);
    let bad: Vec<(&str, Edit)> = vec![
        ("title", |i| i.title = " ".into()),
        ("questions", |i| i.questions = vec![]),
        ("max_sources", |i| i.max_sources = 4),
        ("max_minutes", |i| i.max_minutes = 121),
        ("max_cost_usd", |i| i.max_cost_usd = Some(0.0)),
        ("max_cost_usd", |i| i.max_cost_usd = Some(1000.5)),
    ];
    for (field, edit) in bad {
        let mut input = base_input();
        edit(&mut input);
        match input.validate() {
            Err(AppError::Invalid { field: f, .. }) => assert_eq!(f, field),
            other => panic!("{field}: {other:?}"),
        }
    }
    let mut input = base_input();
    input.max_cost_usd = Some(2.5);
    input.validate().unwrap();
}

#[test]
fn research_style_names_length_and_tone() {
    let s = research_style("in_depth", "news");
    assert!(
        s.contains("6,000 to 9,000 words") && s.contains("news feature"),
        "{s:?}"
    );
    // A job from before the setting existed reads as the defaults.
    let s = research_style("", "");
    assert!(
        s.contains("1,500 to 2,500 words") && s.contains("research report"),
        "{s:?}"
    );
}

#[test]
fn report_validation_and_source_text() {
    let mut r = ResearchReport {
        bottom_line: " Yes. ".into(),
        key_findings: vec![ResearchKeyFinding {
            text: "f".into(),
            sources: vec![1],
        }],
        sources: vec![ResearchNumberedSource {
            n: 1,
            title: "A [b] page".into(),
            url: "https://example.com".into(),
        }],
        body_md: "Body [1]\n\n## Where Sources Disagree\nNone.\n\n## Not covered\nNothing.".into(),
        ..ResearchReport::default()
    };
    r.validate().unwrap();
    let text = research_source_text(" T ", &r);
    assert!(text.starts_with("# T\n\nA deep research report."), "{text}");
    assert!(text.contains("**Bottom line:** Yes.\n\nBody [1]"), "{text}");
    assert!(
        text.ends_with("1. [A \\[b\\] page](https://example.com)\n"),
        "{text}"
    );

    let mut missing = r.clone();
    missing.body_md = "## Not covered".into();
    assert!(missing.validate().is_err(), "needs both sections");
    let mut ftp = r.clone();
    ftp.sources[0].url = "ftp://x".into();
    assert!(ftp.validate().is_err(), "http(s) sources only");
}

#[test]
fn findings_wire_shape() {
    let f =
        parse_findings(&json!([{"claim": "c", "sources": [{"title": "t", "url": "https://x"}]}]))
            .unwrap();
    assert_eq!(f[0].claim, "c");
    assert_eq!(
        serde_json::to_value(&f).unwrap(),
        json!([{"claim": "c", "sources": [{"title": "t", "url": "https://x"}]}])
    );
    assert!(parse_findings(&json!(null)).unwrap().is_empty());
}

struct Env {
    svc: Service,
    ws: Uuid,
    user: Uuid,
    _db: testdb::TestDb,
}

/// Saves a report artifact straight into the table, standing in for the
/// artifacts domain.
struct StubArtifacts(sqlx::PgPool);

impl ReportArtifacts for StubArtifacts {
    fn create_report<'a>(
        &'a self,
        ws: Uuid,
        agent_id: Uuid,
        title: &'a str,
        _summary: &'a str,
        _body_md: &'a str,
    ) -> BoxFuture<'a, Result<Uuid, AppError>> {
        Box::pin(async move {
            sqlx::query_scalar(
                "INSERT INTO artifacts (workspace_id, type, title, author_type, author_id, audience) \
                 VALUES ($1, 'report', $2, 'agent', $3, 'shared') RETURNING id",
            )
            .bind(ws)
            .bind(title)
            .bind(agent_id)
            .fetch_one(&self.0)
            .await
            .map_err(AppError::internal)
        })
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
    let mut svc = Service::new(pool.clone());
    svc.report_artifacts = Some(Arc::new(StubArtifacts(pool)));
    Some(Env {
        svc,
        ws: me.workspace_id,
        user: me.id,
        _db: db,
    })
}

const PLAN: &str =
    "```research-plan\nTTS\n- Claude | Which is fastest?\n- Codex | Which sounds best?\n```";

impl Env {
    async fn chat(&self, space: Option<Uuid>) -> ChatSession {
        self.svc
            .start_chat(
                self.ws,
                self.user,
                ChatInput {
                    space_id: space,
                    ..ChatInput::default()
                },
            )
            .await
            .unwrap()
    }

    async fn plan_message(&self, chat: Uuid, body: &str) -> Uuid {
        qc::append_chat_message(
            &self.svc.pool,
            &AppendChatMessageParams {
                session_id: chat,
                role: "assistant".into(),
                body_md: body.into(),
                harness: None,
                model: None,
                run_id: None,
                run_turn_id: None,
                context_refs: json!([]),
                citations: json!([]),
                usage: None,
                persona_id: None,
            },
        )
        .await
        .unwrap()
        .unwrap()
        .id
    }

    async fn start(&self, chat: Uuid, message: Uuid) -> ResearchJob {
        self.svc
            .start_research(
                self.ws,
                self.user,
                chat,
                ResearchInput {
                    message_id: message,
                    title: "TTS".into(),
                    questions: vec![
                        ResearchQuestion {
                            label: "Claude".into(),
                            question: "Which is fastest?".into(),
                        },
                        ResearchQuestion {
                            label: "Codex".into(),
                            question: "Which sounds best?".into(),
                        },
                    ],
                    max_sources: 40,
                    max_minutes: 30,
                    ..ResearchInput::default()
                },
            )
            .await
            .unwrap()
    }

    async fn tasks(&self, job: Uuid) -> Vec<ListResearchTasksRow> {
        qr::list_research_tasks(&self.svc.pool, job).await.unwrap()
    }

    async fn job(&self, chat: Uuid, job: Uuid) -> ResearchJob {
        qr::get_research_job(&self.svc.pool, job, chat)
            .await
            .unwrap()
            .unwrap()
    }

    async fn end_runs(&self, job: Uuid, state: &str) {
        for t in self.tasks(job).await {
            q::set_run_state(&self.svc.pool, t.run_id, state, None, None)
                .await
                .unwrap()
                .unwrap();
        }
    }
}

fn finding(claim: &str, url: &str) -> ResearchFinding {
    ResearchFinding {
        claim: claim.into(),
        detail: String::new(),
        sources: vec![ResearchSource {
            title: "T".into(),
            url: url.into(),
        }],
    }
}

// A researcher's sources read are its page fetches, whatever its harness.
// Codex reports no fetches (its web search opens pages itself), so its
// searches count, under the shared name WebSearch and under web_search from
// before the rename.
#[tokio::test]
async fn research_sources_read_across_harnesses() {
    let Some(e) = env().await else { return };
    let chat = e.chat(None).await;
    let msg = e.plan_message(chat.id, PLAN).await;
    let job = e.start(chat.id, msg).await;
    let tasks = e.tasks(job.id).await;
    assert_eq!(tasks.len(), 2);
    let calls = |run: Uuid, harness: &'static str, tools: &'static [&'static str]| {
        let pool = e.svc.pool.clone();
        async move {
            sqlx::query("UPDATE runs SET harness = $2 WHERE id = $1")
                .bind(run)
                .bind(harness)
                .execute(&pool)
                .await
                .unwrap();
            for tool in tools {
                let payload =
                    json!({"tool": tool, "input": {"query": "tts", "url": "https://example.com"}});
                q::add_run_event(&pool, run, "tool_call", &payload)
                    .await
                    .unwrap();
            }
        }
    };
    calls(
        tasks[0].run_id,
        "claude-code",
        &["WebSearch", "WebFetch", "WebFetch"],
    )
    .await;
    calls(
        tasks[1].run_id,
        "codex",
        &["WebSearch", "WebSearch", "web_search"],
    )
    .await;

    let got: std::collections::HashMap<String, i32> = e
        .tasks(job.id)
        .await
        .into_iter()
        .map(|t| (t.label, t.sources_read))
        .collect();
    assert_eq!(got["Claude"], 2, "fetches only: {got:?}");
    assert_eq!(got["Codex"], 3, "every search: {got:?}");

    // The source limit counts fetches: 2 of the 40 allowed so far.
    let mut conn = e.svc.pool.acquire().await.unwrap();
    assert!(
        !research_source_limit_reached(&mut conn, tasks[0].run_id)
            .await
            .unwrap()
    );
    sqlx::query("UPDATE research_jobs SET max_sources = 2 WHERE id = $1")
        .bind(job.id)
        .execute(&e.svc.pool)
        .await
        .unwrap();
    assert!(
        research_source_limit_reached(&mut conn, tasks[0].run_id)
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn start_research_checks_the_plan_message() {
    let Some(e) = env().await else { return };
    let chat = e.chat(None).await;
    let plain = e.plan_message(chat.id, "just an answer").await;
    let input = |m: Uuid| ResearchInput {
        message_id: m,
        ..base_input()
    };
    let err = e
        .svc
        .start_research(e.ws, e.user, chat.id, input(plain))
        .await;
    assert!(matches!(err, Err(AppError::Invalid { .. })), "{err:?}");
    let err = e
        .svc
        .start_research(e.ws, e.user, chat.id, input(Uuid::new_v4()))
        .await;
    assert!(
        matches!(err, Err(AppError::Invalid { .. })),
        "unknown message: {err:?}"
    );

    let plan = e.plan_message(chat.id, PLAN).await;
    let job = e.start(chat.id, plan).await;
    assert_eq!((job.kind.as_str(), job.state.as_str()), ("chat", "running"));
    assert_eq!(
        (job.report_length.as_str(), job.report_tone.as_str()),
        ("standard", "report")
    );
    let err = e
        .svc
        .start_research(e.ws, e.user, chat.id, input(plan))
        .await;
    assert!(
        matches!(err, Err(AppError::Conflict { .. })),
        "second start: {err:?}"
    );
    let tasks = e.tasks(job.id).await;
    assert_eq!(tasks.iter().map(|t| t.seq).collect::<Vec<_>>(), [0, 1]);
    let run = qr::research_job_for_run(&e.svc.pool, tasks[0].run_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(run.id, job.id);
    let spec: serde_json::Value =
        sqlx::query_scalar("SELECT resolved_spec FROM runs WHERE id = $1")
            .bind(tasks[0].run_id)
            .fetch_one(&e.svc.pool)
            .await
            .unwrap();
    assert_eq!(spec["budget"]["max_runtime"], "30m");
    assert_eq!(spec["memory"]["enabled"], false);
}

#[tokio::test]
async fn researchers_submit_findings_and_the_report_is_written() {
    let Some(e) = env().await else { return };
    let space = e
        .svc
        .create_space(
            e.ws,
            e.user,
            SpaceInput {
                name: Some("Lab".into()),
                ..SpaceInput::default()
            },
        )
        .await
        .unwrap();
    let chat = e.chat(Some(space.id)).await;
    let plan = e.plan_message(chat.id, PLAN).await;
    let job = e.start(chat.id, plan).await;
    let tasks = e.tasks(job.id).await;

    // Findings append, and each needs a claim and an http(s) source.
    let r0 = tasks[0].run_id;
    assert_eq!(
        e.svc
            .submit_research_findings(r0, vec![finding(" Fast ", "https://a.example")])
            .await
            .unwrap(),
        1
    );
    let mut dropped = finding("Slow", "ftp://nope");
    dropped.sources.push(ResearchSource {
        title: "ok".into(),
        url: "http://b.example".into(),
    });
    assert_eq!(
        e.svc
            .submit_research_findings(r0, vec![dropped])
            .await
            .unwrap(),
        2
    );
    for bad in [finding(" ", "https://a.example"), finding("c", "ftp://x")] {
        let err = e.svc.submit_research_findings(r0, vec![bad]).await;
        assert!(matches!(err, Err(AppError::Invalid { .. })), "{err:?}");
    }
    let err = e
        .svc
        .submit_research_findings(Uuid::new_v4(), vec![finding("c", "https://x")])
        .await;
    assert!(
        matches!(err, Err(AppError::Conflict { .. })),
        "not a research run: {err:?}"
    );
    let stored = parse_findings(&e.tasks(job.id).await[0].findings).unwrap();
    assert_eq!(stored.len(), 2);
    assert_eq!(stored[0].claim, "Fast");
    assert_eq!(stored[1].sources.len(), 1, "the ftp source is dropped");

    // Nothing moves while a researcher is still live.
    e.svc.advance_research().await.unwrap();
    assert_eq!(e.job(chat.id, job.id).await.state, "running");

    // When every run has ended the persona writes the report up.
    e.end_runs(job.id, "completed").await;
    e.svc.advance_research().await.unwrap();
    let writing = e.job(chat.id, job.id).await;
    assert_eq!(writing.state, "writing");
    let turns = q::list_turns(
        &e.svc.pool,
        qc::get_chat_session(&e.svc.pool, chat.id, e.ws)
            .await
            .unwrap()
            .unwrap()
            .current_run_id
            .unwrap(),
    )
    .await
    .unwrap();
    let prompt = &turns.last().unwrap().input_message;
    assert!(
        prompt.contains("Topic: TTS.")
            && prompt.contains("the space \"Lab\"")
            && prompt.contains("### Claude: Which is fastest?"),
        "{prompt}"
    );

    let mut conn = e.svc.pool.acquire().await.unwrap();
    let agent = crate::agents::ensure_assistant(&mut conn, e.ws)
        .await
        .unwrap();
    drop(conn);
    let caller = Caller {
        agent,
        token_id: Uuid::new_v4(),
        kind: "unmanaged".into(),
        run_id: None,
    };
    let report = ResearchReport {
        bottom_line: "Claude is fastest.".into(),
        key_findings: vec![ResearchKeyFinding {
            text: "Fast".into(),
            sources: vec![1],
        }],
        sources: vec![ResearchNumberedSource {
            n: 1,
            title: String::new(),
            url: "https://a.example".into(),
        }],
        body_md: "Body [1]\n\n## Where sources disagree\nNone.\n\n## Not covered\nNothing.".into(),
        ..ResearchReport::default()
    };
    let (done, rs) = e
        .svc
        .save_research_report(&caller, chat.id, report.clone())
        .await
        .unwrap();
    assert_eq!(done.state, "done");
    assert!(done.report_artifact_id.is_some() && done.report.is_some());
    assert_eq!(
        rs,
        ReportSpace {
            space: "Lab".into(),
            added: true,
            reason: String::new()
        }
    );
    let sources = qs::list_chat_space_sources(&e.svc.pool, space.id)
        .await
        .unwrap();
    assert_eq!(sources.len(), 1);
    assert_eq!(sources[0].research_job_id, Some(job.id));
    assert!(
        sources[0]
            .body
            .contains("1. [https://a.example](https://a.example)")
    );

    // It's saved once: nothing is waiting for a report now.
    let err = e.svc.save_research_report(&caller, chat.id, report).await;
    assert!(matches!(err, Err(AppError::Conflict { .. })), "{err:?}");
}

#[tokio::test]
async fn a_job_without_findings_fails_and_a_spend_limit_cuts_it_short() {
    let Some(e) = env().await else { return };
    let chat = e.chat(None).await;
    let plan = e.plan_message(chat.id, PLAN).await;
    let job = e.start(chat.id, plan).await;
    e.end_runs(job.id, "failed").await;
    e.svc.advance_research().await.unwrap();
    let failed = e.job(chat.id, job.id).await;
    assert_eq!(failed.state, "failed");
    assert_eq!(failed.error, "The researchers didn't submit any findings.");

    // A cost cap: 85% of it spent stops the researchers and moves on.
    let chat = e.chat(None).await;
    let plan = e.plan_message(chat.id, PLAN).await;
    let job = e
        .svc
        .start_research(
            e.ws,
            e.user,
            chat.id,
            ResearchInput {
                message_id: plan,
                max_cost_usd: Some(1.0),
                ..base_input()
            },
        )
        .await
        .unwrap();
    assert_eq!(job.max_cost_micros, Some(1_000_000));
    let tasks = e.tasks(job.id).await;
    sqlx::query("UPDATE runs SET cost_usd_micros = 900000 WHERE id = $1")
        .bind(tasks[0].run_id)
        .execute(&e.svc.pool)
        .await
        .unwrap();
    e.svc.advance_research().await.unwrap();
    let cut = e.job(chat.id, job.id).await;
    assert_eq!(
        (cut.state.as_str(), cut.stop_reason.as_str()),
        ("failed", "spend")
    );
    let runs = e.tasks(job.id).await;
    assert!(
        runs.iter().all(|t| t.run_state == "cancelled"),
        "researchers are stopped"
    );
}

#[tokio::test]
async fn stop_and_finish_research() {
    let Some(e) = env().await else { return };
    let chat = e.chat(None).await;
    let plan = e.plan_message(chat.id, PLAN).await;
    let job = e.start(chat.id, plan).await;
    let other = e.chat(None).await;
    let err = e.svc.stop_research(e.ws, e.user, other.id, job.id).await;
    assert!(
        matches!(err, Err(AppError::NotFound)),
        "wrong chat: {err:?}"
    );

    let stopped = e
        .svc
        .stop_research(e.ws, e.user, chat.id, job.id)
        .await
        .unwrap();
    assert_eq!(
        (stopped.state.as_str(), stopped.stop_reason.as_str()),
        ("stopped", "person")
    );
    assert!(
        e.tasks(job.id)
            .await
            .iter()
            .all(|t| t.run_state == "cancelled")
    );
    let err = e.svc.stop_research(e.ws, e.user, chat.id, job.id).await;
    assert!(
        matches!(err, Err(AppError::Conflict { .. })),
        "past stopping: {err:?}"
    );

    // Finishing keeps what's in and writes it up.
    let plan = e
        .plan_message(chat.id, "```research-plan\nT\n- A | b\n```")
        .await;
    let job = e.start(chat.id, plan).await;
    e.svc
        .submit_research_findings(
            e.tasks(job.id).await[0].run_id,
            vec![finding("c", "https://a.example")],
        )
        .await
        .unwrap();
    let finished = e
        .svc
        .finish_research(e.ws, e.user, chat.id, job.id)
        .await
        .unwrap();
    assert_eq!(finished.state, "finishing");
    let after = e.job(chat.id, job.id).await;
    assert_eq!(
        (after.state.as_str(), after.stop_reason.as_str()),
        ("writing", "person")
    );
    // The write-up prompt says it was cut short.
    let run = qc::get_chat_session(&e.svc.pool, chat.id, e.ws)
        .await
        .unwrap()
        .unwrap()
        .current_run_id
        .unwrap();
    let turns = q::list_turns(&e.svc.pool, run).await.unwrap();
    assert!(
        turns
            .last()
            .unwrap()
            .input_message
            .contains("It was cut short")
    );

    // Nothing was saved, so once the persona's turn ends the job fails.
    sqlx::query("UPDATE chat_sessions SET state = 'idle' WHERE id = $1")
        .bind(chat.id)
        .execute(&e.svc.pool)
        .await
        .unwrap();
    e.svc.advance_research().await.unwrap();
    let failed = e.job(chat.id, job.id).await;
    assert_eq!(failed.state, "failed");
    assert_eq!(
        failed.error,
        "The persona stopped without saving the report."
    );
}

#[tokio::test]
async fn deleting_a_chat_stops_its_research() {
    let Some(e) = env().await else { return };
    let chat = e.chat(None).await;
    let plan = e.plan_message(chat.id, PLAN).await;
    let job = e.start(chat.id, plan).await;
    let mut tx = e.svc.pool.begin().await.unwrap();
    e.svc
        .stop_research_for_chat(&mut tx, chat.id)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let tasks = e.tasks(job.id).await;
    assert!(
        tasks.iter().all(|t| t.run_state == "cancelled"),
        "{:?}",
        tasks.iter().map(|t| &t.run_state).collect::<Vec<_>>()
    );
    // The sweep also works without a Service.
    advance_research_jobs(&e.svc.pool).await.unwrap();
}
