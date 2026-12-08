//! Port of `chat_suggested_prompts_test.go`.

use uuid::Uuid;
use vesper_db::testdb;

use super::*;
use crate::personas::service::{self as personas, NewInput, Owner};
use crate::runs::Service;
use crate::runs::chat::ChatInput;
use crate::store::models::ChatSession;

#[test]
fn extract_three_part_pipe_lines_stripped_cleanly() {
    let body = [
        "Found the root cause in `schema_migrator.go`.",
        "",
        "```followups",
        "- Fix hash & add test | Trim SQL before sha256 + boot test | Patch schema_migrator.go to trim whitespace and add a cold-boot regression test.",
        "- Audit other hashes | Scan store/ for raw SQL hashes | Check every other resource hash in store/ for the same whitespace bug.",
        "- Add drift warning | Log stored vs computed digest | Log both digests on mismatch so future drift shows up in boot logs.",
        "- Fourth item ignored | Should be dropped | Fourth prompt beyond the max of 3.",
        "```",
    ]
    .join("\n");

    let (clean, items) = extract_suggested_prompts(&body);
    assert_eq!(clean, "Found the root cause in `schema_migrator.go`.");
    assert_eq!(items.len(), 3, "{items:?}");
    assert_eq!(items[0].label, "Fix hash & add test");
    assert_eq!(items[0].subtitle, "Trim SQL before sha256 + boot test");
    assert_eq!(
        items[0].prompt,
        "Patch schema_migrator.go to trim whitespace and add a cold-boot regression test."
    );
}

#[test]
fn extract_two_part_one_part_numbered_and_dedup() {
    let body = [
        "Here is the summary.",
        "",
        "~~~followups",
        "1. Show the diff | Show me the unified diff before committing.",
        "2. show the diff | Duplicate label should be dropped.",
        "* Run the migration tests",
        "~~~",
    ]
    .join("\n");

    let (clean, items) = extract_suggested_prompts(&body);
    assert_eq!(clean, "Here is the summary.");
    assert_eq!(items.len(), 2, "{items:?}");
    assert_eq!(items[0].label, "Show the diff");
    assert_eq!(items[0].subtitle, "");
    assert_eq!(
        items[0].prompt,
        "Show me the unified diff before committing."
    );
    assert_eq!(items[1].label, "Run the migration tests");
    assert_eq!(items[1].prompt, "Run the migration tests");
}

#[test]
fn extract_json_fallback() {
    let body = "Done.\n\n```followups\n[{\"title\":\"Check callers\",\"detail\":\"Trace store callers\",\"prompt\":\"Trace all callers of CheckHash.\"}]\n```";
    let (clean, items) = extract_suggested_prompts(body);
    assert_eq!(clean, "Done.");
    assert_eq!(items.len(), 1, "{items:?}");
    assert_eq!(items[0].label, "Check callers");
    assert_eq!(items[0].subtitle, "Trace store callers");
    assert_eq!(items[0].prompt, "Trace all callers of CheckHash.");
}

#[test]
fn extract_json_wrapper_plain_strings_and_case_insensitive_keys() {
    let (_, items) = extract_suggested_prompts(
        "x\n```followups\n{\"Suggestions\":[{\"LABEL\":\"A\",\"Prompt\":\"Do A\"}]}\n```",
    );
    assert_eq!(items.len(), 1, "{items:?}");
    assert_eq!(items[0].label, "A");
    assert_eq!(items[0].prompt, "Do A");

    let (_, items) = extract_suggested_prompts("x\n```followups\n[\"One\",\"Two\"]\n```");
    assert_eq!(items.len(), 2, "{items:?}");
    assert_eq!(items[1].prompt, "Two");
}

#[test]
fn extract_suppressed_when_choices_or_ask_card_is_present_but_still_stripped() {
    for interactive in ["choices", "ask"] {
        let body = format!(
            "Pick one:\n\n```{interactive}\nWhich way?\n- Option A\n- Option B\n```\n\n```followups\n- Go with A | Proceed with Option A\n```"
        );
        let (clean, items) = extract_suggested_prompts(&body);
        assert!(items.is_empty(), "{interactive}: {items:?}");
        assert!(
            !clean.contains("followups"),
            "{interactive}: followups fence was not stripped: {clean:?}"
        );
        assert!(
            clean.contains(&format!("```{interactive}")),
            "{interactive}: interactive fence should remain: {clean:?}"
        );
    }
}

#[test]
fn extract_does_not_strip_followups_inside_another_code_block() {
    let body = "Example:\n\n````markdown\n```followups\n- Inside example\n```\n````";
    let (clean, items) = extract_suggested_prompts(body);
    assert!(items.is_empty(), "{items:?}");
    assert_eq!(clean, body);
}

#[test]
fn extract_strips_unclosed_trailing_followups_fence() {
    let (clean, items) =
        extract_suggested_prompts("Answer here.\n\n```followups\n- Next step | Run tests");
    assert_eq!(clean, "Answer here.");
    assert_eq!(items.len(), 1, "{items:?}");
    assert_eq!(items[0].label, "Next step");
}

#[test]
fn parse_suggested_prompts_round_trips_stored_payload() {
    let got =
        parse_suggested_prompts(br#"[{"label":"One","subtitle":"Sub","prompt":"Full prompt"}]"#);
    assert_eq!(
        got,
        vec![SuggestedPrompt {
            label: "One".into(),
            subtitle: "Sub".into(),
            prompt: "Full prompt".into()
        }]
    );
    assert!(parse_suggested_prompts(b"[]").is_empty());
    assert!(parse_suggested_prompts(b"not json").is_empty());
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
    async fn start(&self, persona: Option<Uuid>, title: &str) -> ChatSession {
        self.svc
            .start_chat(
                self.ws,
                self.user,
                ChatInput {
                    title: title.to_owned(),
                    persona_id: persona,
                    ..ChatInput::default()
                },
            )
            .await
            .unwrap()
    }
}

#[tokio::test]
async fn gate_and_extract_respects_persona_toggle() {
    let Some(e) = env().await else { return };
    let reply =
        "All set.\n\n```followups\n- Run tests | Verify the fix | Run go test ./internal/runs\n```";

    // Default persona (suggest_followups = true) extracts and returns JSON.
    let enabled = e.start(None, "Enabled").await;
    let (clean, raw) = gate_and_extract_suggested_prompts(&e.svc.pool, &enabled, reply)
        .await
        .unwrap();
    assert_eq!(clean, "All set.");
    let decoded: Vec<SuggestedPrompt> = serde_json::from_value(raw.unwrap()).unwrap();
    assert_eq!(decoded.len(), 1);

    // Built-in Assistant (no speaker) also defaults to enabled.
    let mut assistant = enabled.clone();
    assistant.persona_id = None;
    assistant.speaker_persona_id = None;
    let (_, raw) = gate_and_extract_suggested_prompts(&e.svc.pool, &assistant, reply)
        .await
        .unwrap();
    assert!(raw.is_some(), "built-in assistant allows suggestions");

    // Persona with suggest_followups = false strips the fence and suppresses
    // suggestions.
    let rp = personas::Service {
        pool: e.svc.pool.clone(),
    }
    .create(
        Owner {
            workspace_id: e.ws,
            user_id: e.user,
        },
        &NewInput {
            name: "Roleplay".to_owned(),
            suggest_followups: Some(false),
            ..NewInput::default()
        },
    )
    .await
    .unwrap();
    let rp_chat = e.start(Some(rp.id), "RP chat").await;
    let (clean, raw) = gate_and_extract_suggested_prompts(&e.svc.pool, &rp_chat, reply)
        .await
        .unwrap();
    assert_eq!(clean, "All set.", "still stripped when disabled");
    assert!(raw.is_none(), "suppressed when persona toggle is off");

    // A deleted persona is disabled.
    let mut gone = rp_chat.clone();
    gone.speaker_persona_id = Some(Uuid::new_v4());
    assert!(
        !speaker_suggests_followups(&e.svc.pool, &gone)
            .await
            .unwrap()
    );
}
