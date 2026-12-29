//! Tests for the War Room runner, plus unit checks of
//! model-spec parsing, prompt building, and response parsing.

use std::sync::Arc;

use uuid::Uuid;

use super::*;
use crate::engine::test_support::setup;

#[test]
fn model_spec_parse_and_format() {
    assert_eq!(parse_model_spec(""), ("".into(), "".into()));
    assert_eq!(parse_model_spec("default"), ("".into(), "".into()));
    assert_eq!(parse_model_spec("AUTO"), ("".into(), "".into()));
    assert_eq!(
        parse_model_spec("claude_code:claude-sonnet-4-6"),
        ("claude-code".into(), "claude-sonnet-4-6".into())
    );
    assert_eq!(
        parse_model_spec("bare-model"),
        ("".into(), "bare-model".into())
    );
    assert_eq!(
        format_model_spec("codex", "gpt-5"),
        "codex:gpt-5"
    );
    assert_eq!(
        format_model_spec("codex", "codex:gpt-5"),
        "codex:gpt-5"
    );
    assert_eq!(format_model_spec("codex", "auto"), "");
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
