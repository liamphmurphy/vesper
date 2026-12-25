//! Tests for the War Room runner, plus unit checks of
//! model-spec parsing, prompt building, and response parsing.

use std::sync::{Arc, Mutex};

use axum::extract::State;
use axum::http::header::CONTENT_TYPE;
use axum::response::IntoResponse;
use axum::routing::post;
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use uuid::Uuid;

use super::*;
use crate::engine::test_support::setup;
use crate::localmodel::{KIND_OPENAI_COMPAT, Service as LocalModelService, UpsertProviderInput};

#[derive(Deserialize)]
struct MockCompletionReq {
    model: String,
    messages: Vec<MockMessage>,
}

#[derive(Deserialize)]
struct MockMessage {
    role: String,
    content: String,
}

async fn mock_chat_completions(
    State(requests): State<Arc<Mutex<Vec<String>>>>,
    Json(req): Json<MockCompletionReq>,
) -> impl IntoResponse {
    let mut sys = String::new();
    let mut user = String::new();
    for m in &req.messages {
        if m.role == "system" {
            sys.clone_from(&m.content);
        } else if m.role == "user" {
            user.clone_from(&m.content);
        }
    }
    requests
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(user.clone());

    let payload: Value = if user.contains("Phase: blind") {
        let persona = if sys.contains("Beta") {
            "Beta"
        } else {
            "Alpha"
        };
        json!({
            "stance": format!("{persona} recommends keeping Postgres LISTEN/NOTIFY + SKIP LOCKED"),
            "confidence_pct": 78,
            "summary": format!("{persona} evaluated Postgres vs NATS JetStream for this workload."),
            "body_markdown": format!("### {persona} Analysis\nKeep Postgres for now."),
            "assumptions": ["Queue volume stays under 2k jobs/sec"],
            "risks": ["Table bloat if vacuum lags"],
        })
    } else if user.contains("Phase: red_team") {
        let target = if sys.contains("Beta") {
            "Alpha"
        } else {
            "Beta"
        };
        json!({
            "target_persona": target,
            "stance": format!("Challenges {target} on vacuum lag under bursty retries"),
            "confidence_pct": 72,
            "summary": "Bursty dead-letter retries could spike Postgres autovacuum.",
            "body_markdown": "### Red-Team\nCheck vacuum freeze age.",
            "assumptions": ["Retry storms remain bounded"],
            "risks": ["Autovacuum starvation during traffic spike"],
        })
    } else {
        json!({
            "stance": "Stay on Postgres with SKIP LOCKED and revisit NATS JetStream only above 2k jobs/sec",
            "confidence_pct": 75,
            "summary": "Both panelists converged on avoiding NATS operational overhead at current scale.",
            "body_markdown": "Stay on Postgres until throughput thresholds are breached.",
            "consensus_points": [
                "Postgres SKIP LOCKED handles current throughput without a second stateful cluster",
            ],
            "tradeoff_matrix": [
                {
                    "option": "Stay on Postgres SKIP LOCKED",
                    "upside": "Zero extra infra and transactional enqueue",
                    "downside": "Vacuum tuning needed under heavy retry bursts",
                    "reversible": true,
                    "time_to_signal": "2 weeks",
                },
            ],
            "suggested_kill_criteria": [
                "Migrate to NATS JetStream if sustained queue throughput exceeds 2,000 jobs/sec or p99 claim latency exceeds 250ms",
            ],
        })
    };

    let reply_str = serde_json::to_string(&payload).unwrap();
    let chunk1 = serde_json::to_string(&json!({
        "id": "chatcmpl-wr",
        "object": "chat.completion.chunk",
        "model": req.model,
        "choices": [{
            "index": 0,
            "delta": {"role": "assistant", "content": reply_str},
        }],
    }))
    .unwrap();
    let chunk2 = serde_json::to_string(&json!({
        "id": "chatcmpl-wr",
        "object": "chat.completion.chunk",
        "model": req.model,
        "choices": [{
            "index": 0,
            "delta": {},
            "finish_reason": "stop",
        }],
    }))
    .unwrap();
    let body = format!("data: {chunk1}\n\ndata: {chunk2}\n\ndata: [DONE]\n\n");
    ([(CONTENT_TYPE, "text/event-stream; charset=utf-8")], body)
}

#[test]
fn model_spec_parse_and_format() {
    assert_eq!(parse_model_spec(""), ("".into(), "".into()));
    assert_eq!(parse_model_spec("default"), ("".into(), "".into()));
    assert_eq!(parse_model_spec("AUTO"), ("".into(), "".into()));
    assert_eq!(
        parse_model_spec("local:qwen-test"),
        ("local".into(), "qwen-test".into())
    );
    assert_eq!(
        parse_model_spec("claude_code:claude-sonnet-4-6"),
        ("claude-code".into(), "claude-sonnet-4-6".into())
    );
    assert_eq!(
        parse_model_spec("bare-model"),
        ("".into(), "bare-model".into())
    );
    assert_eq!(format_model_spec("local", "qwen-test"), "local:qwen-test");
    assert_eq!(
        format_model_spec("local", "local:qwen-test"),
        "local:qwen-test"
    );
    assert_eq!(format_model_spec("local", "auto"), "");
}

#[test]
fn parse_war_room_response_clamps_and_links_red_team_target() {
    let sib_a = WarRoomEntry {
        id: Uuid::new_v4(),
        persona_name: "Alpha".into(),
        confidence_pct: 60,
        ..WarRoomEntry::default()
    };
    let sib_b = WarRoomEntry {
        id: Uuid::new_v4(),
        persona_name: "Beta".into(),
        confidence_pct: 85,
        ..WarRoomEntry::default()
    };
    let req = PersonaPromptRequest {
        phase: PHASE_RED_TEAM.into(),
        sibling_entries: vec![sib_a.clone(), sib_b.clone()],
        ..PersonaPromptRequest::default()
    };
    let raw = r#"Here is the JSON:
{"target_persona":"alpha","stance":"Fragile assumption","confidence_pct":150,"summary":"","body_markdown":""}"#;
    let parsed = parse_war_room_response(raw, &req).expect("parse response");
    assert_eq!(parsed.confidence_pct, 99);
    assert_eq!(parsed.summary, "Fragile assumption");
    assert_eq!(parsed.body_markdown, "Fragile assumption");
    assert_eq!(parsed.target_entry_id, Some(sib_a.id));
    assert_eq!(parsed.target_persona, "Alpha");
}

/// Queues a session for the runner as the API does when a person asks for a deliberation.
async fn queue_deliberation(pool: &PgPool, session_id: Uuid) {
    sqlx::query(
        "UPDATE war_room_sessions SET status = $2, requested_phase = $3, updated_at = now() WHERE id = $1",
    )
    .bind(session_id)
    .bind(STATUS_QUEUED)
    .bind(PHASE_ALL)
    .execute(pool)
    .await
    .expect("queue deliberation");
}

#[tokio::test]
async fn runner_war_room_executes_real_model_and_never_falls_back() {
    let Some(mut e) = setup().await else { return };
    Arc::get_mut(&mut e.runner)
        .expect("exclusive runner")
        .cfg
        .require_harness_key = true;

    let requests: Arc<Mutex<Vec<String>>> = Arc::default();
    let app = Router::new()
        .route("/v1/chat/completions", post(mock_chat_completions))
        .with_state(Arc::clone(&requests));
    let ln = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = ln.local_addr().expect("local addr");
    let server = tokio::spawn(async move {
        let _ = axum::serve(ln, app).await;
    });

    let lm_svc = LocalModelService::new(e.pool.clone());
    lm_svc
        .upsert_provider(
            e.ws,
            UpsertProviderInput {
                name: "Mock Local".into(),
                kind: KIND_OPENAI_COMPAT.into(),
                base_url: format!("http://{addr}/v1"),
                default_model: "qwen-test".into(),
                enabled: Some(true),
                ..UpsertProviderInput::default()
            },
        )
        .await
        .expect("upsert local provider");

    let sess = create_war_room_session(
        &e.pool,
        e.ws,
        e.me,
        CreateSessionInput {
            title: "Migrate job queue from Postgres to NATS JetStream?".into(),
            prompt: "Should we migrate our job queue from Postgres to NATS JetStream?".into(),
            default_model: "local:qwen-test".into(),
            ephemeral_personas: vec![
                EphemeralPersonaInput {
                    name: "Alpha".into(),
                    role: "Staff Architect".into(),
                    instructions: "Focus on simplicity.".into(),
                    ..EphemeralPersonaInput::default()
                },
                EphemeralPersonaInput {
                    name: "Beta".into(),
                    role: "SRE".into(),
                    instructions: "Focus on tail latency and failure modes.".into(),
                    ..EphemeralPersonaInput::default()
                },
            ],
            ..CreateSessionInput::default()
        },
    )
    .await
    .expect("create war room session");

    queue_deliberation(&e.pool, sess.id).await;

    e.runner.tick_war_rooms(&e.ctx).await;
    e.runner.wait().await;

    let detail = get_war_room_session(&e.pool, e.ws, e.me, sess.id)
        .await
        .expect("get session");
    assert_eq!(
        detail.session.status, STATUS_READY,
        "status = {:?} (error={:?}), want ready",
        detail.session.status, detail.session.error_message
    );
    assert_eq!(detail.blind_entries.len(), 2);
    assert_eq!(detail.red_team_entries.len(), 2);
    for entry in detail
        .blind_entries
        .iter()
        .chain(detail.red_team_entries.iter())
    {
        assert_eq!(entry.model_used, "local:qwen-test");
    }
    let synth = detail.session.synthesis.expect("expected synthesis");
    assert!(
        synth.recommended_bet.contains("SKIP LOCKED"),
        "recommended_bet = {:?}",
        synth.recommended_bet
    );
    assert_eq!(synth.consensus_points.len(), 1);
    assert!(synth.consensus_points[0].contains("SKIP LOCKED"));

    // 2 blind + 2 red_team + 1 synthesize = 5 real LLM calls.
    let got_reqs = requests.lock().unwrap_or_else(|e| e.into_inner()).len();
    assert_eq!(got_reqs, 5);

    server.abort();
    e.finish().await;
}

#[tokio::test]
async fn runner_war_room_fails_visibly_when_no_harness_configured() {
    let Some(mut e) = setup().await else { return };
    Arc::get_mut(&mut e.runner)
        .expect("exclusive runner")
        .cfg
        .require_harness_key = true;

    let sess = create_war_room_session(
        &e.pool,
        e.ws,
        e.me,
        CreateSessionInput {
            title: "Unconfigured harness test".into(),
            prompt: "Should fail visibly instead of returning stub output.".into(),
            ephemeral_personas: vec![
                EphemeralPersonaInput {
                    id: Some(Uuid::new_v4()),
                    name: "Alpha".into(),
                    role: "Architect".into(),
                    ..EphemeralPersonaInput::default()
                },
                EphemeralPersonaInput {
                    id: Some(Uuid::new_v4()),
                    name: "Beta".into(),
                    role: "Security".into(),
                    ..EphemeralPersonaInput::default()
                },
            ],
            ..CreateSessionInput::default()
        },
    )
    .await
    .expect("create war room session");

    queue_deliberation(&e.pool, sess.id).await;

    e.runner.tick_war_rooms(&e.ctx).await;
    e.runner.wait().await;

    let detail = get_war_room_session(&e.pool, e.ws, e.me, sess.id)
        .await
        .expect("get session");
    assert_eq!(detail.session.status, STATUS_FAILED);
    assert!(
        detail
            .session
            .error_message
            .contains("no harness configured"),
        "error_message = {:?}",
        detail.session.error_message
    );
    assert!(detail.blind_entries.is_empty());
    assert!(detail.red_team_entries.is_empty());

    e.finish().await;
}
