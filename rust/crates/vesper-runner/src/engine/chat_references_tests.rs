//! Tests for `chat_references.rs`.

use std::sync::Arc;

use vesper_harness::agentdef::{HARNESS_CODEX, OPTION_IMAGE_GENERATION};

use super::*;
use crate::engine::chat_images::tests::{MemStore, running_chat, with_store};
use crate::engine::test_support::{Env, setup};
use crate::personas::service::{self as personas, NewInput};
use crate::runs::attachments::chat_attachment_key;
use crate::store::library::{CreateLibraryItemParams, create_library_item};

/// Makes the default persona an image maker, so new chats speak as it.
async fn artist(e: &Env) -> Uuid {
    let ps = personas::Service {
        pool: e.pool.clone(),
    };
    let owner = personas::Owner {
        workspace_id: e.ws,
        user_id: e.me,
    };
    let input = NewInput {
        name: "Artist".into(),
        is_default: true,
        images: Some(true),
        ..NewInput::default()
    };
    ps.create(owner, &input).await.unwrap().id
}

/// Adds an image to the person's Library as the reference for `role`
/// ('self', or 'persona' for `persona`).
async fn reference(
    e: &Env,
    store: &MemStore,
    role: &str,
    persona: Option<Uuid>,
    ct: &str,
    body: &str,
) {
    let key = chat_attachment_key(e.ws, e.me);
    store.insert(&key, body.as_bytes());
    let p = CreateLibraryItemParams {
        workspace_id: e.ws,
        user_id: e.me,
        kind: "image".into(),
        title: "ref".into(),
        filename: "ref".into(),
        content_type: ct.into(),
        size_bytes: body.len() as i64,
        blob_key: key,
        ..CreateLibraryItemParams::default()
    };
    let it = create_library_item(&e.pool, &p).await.unwrap().unwrap();
    sqlx::query("UPDATE library_items SET reference = $2, reference_persona_id = $3 WHERE id = $1")
        .bind(it.id)
        .bind(role)
        .bind(persona)
        .execute(&e.pool)
        .await
        .unwrap();
}

use uuid::Uuid;

#[test]
fn prompts_name_each_delivered_file() {
    let refs = ChatReferences {
        files: HashMap::new(),
        paths: HashMap::from([
            (
                "person".to_string(),
                ".vesper-run/references/person.jpg".to_string(),
            ),
            (
                "persona".to_string(),
                ".vesper-run/references/persona.png".to_string(),
            ),
        ]),
    };
    assert_eq!(
        refs.images(),
        vec![
            ".vesper-run/references/persona.png",
            ".vesper-run/references/person.jpg"
        ]
    );
    assert!(image_step_reference_prompt(&refs).contains(
        ".vesper-run/references/persona.png shows the chat's persona; .vesper-run/references/person.jpg shows the person the chat is with"
    ));
    assert!(codex_chat_reference_prompt(&refs).contains(
        ".vesper-run/references/persona.png shows you; .vesper-run/references/person.jpg shows the person"
    ));
    assert_eq!(codex_chat_reference_prompt(&ChatReferences::default()), "");
    assert_eq!(image_step_reference_prompt(&ChatReferences::default()), "");
    assert_eq!(via_engine_reference_prompt(&HashMap::new()), "");
}

// The step gets only the references its request asked for; the others are blanked, not just left
// unattached.
#[tokio::test]
async fn a_job_gets_only_the_references_it_asked_for() {
    let Some(e) = setup().await else { return };
    let persona = artist(&e).await;
    let store = Arc::new(MemStore::default());
    reference(
        &e,
        &store,
        "persona",
        Some(persona),
        "image/png",
        "persona-likeness",
    )
    .await;
    reference(&e, &store, "self", None, "image/jpeg", "person-likeness").await;
    let r = with_store(&e, Arc::clone(&store));
    let (c, _, _) = running_chat(&e, "claude-code").await;

    let all = r.load_chat_references(&c.run, None).await;
    assert_eq!(
        all.images(),
        vec![
            ".vesper-run/references/persona.png",
            ".vesper-run/references/person.jpg"
        ]
    );
    assert_eq!(
        all.files[".vesper-run/references/person.jpg"],
        b"person-likeness"
    );

    let only = r
        .load_chat_references(&c.run, Some(&["persona".to_string()]))
        .await;
    assert_eq!(only.images(), vec![".vesper-run/references/persona.png"]);
    assert_eq!(
        only.files[".vesper-run/references/persona.png"],
        b"persona-likeness"
    );
    assert!(
        only.files[".vesper-run/references/person.jpg"].is_empty(),
        "blanked"
    );
    assert_eq!(only.files.len(), 8, "every name a role's file could have");

    // Without attachment storage nothing is delivered, but the names are
    // still blanked.
    let none = e.runner.load_chat_references(&c.run, None).await;
    assert!(none.paths.is_empty() && none.files.values().all(Vec::is_empty));
    e.finish().await;
}

// The asking chat is told which references exist; a Codex chat that makes its own images gets them
// delivered with a note; a cleared reference is blanked.
#[tokio::test]
async fn a_chat_turn_is_told_about_its_references() {
    let Some(e) = setup().await else { return };
    let persona = artist(&e).await;
    let store = Arc::new(MemStore::default());
    reference(
        &e,
        &store,
        "persona",
        Some(persona),
        "image/webp",
        "persona-likeness",
    )
    .await;
    reference(&e, &store, "self", None, "image/png", "person-likeness").await;
    let r = with_store(&e, Arc::clone(&store));
    let (mut c, _, _) = running_chat(&e, "claude-code").await;

    let (files, prompt) = r.chat_turn_references(&e.ctx, &c).await.unwrap();
    assert!(files.is_empty());
    assert!(
        prompt.contains(r#"references "persona" and "person""#),
        "{prompt}"
    );

    c.spec.harness = HARNESS_CODEX.into();
    assert!(
        r.chat_turn_references(&e.ctx, &c).await.is_none(),
        "image generation is off"
    );
    c.spec
        .harness_options
        .insert(OPTION_IMAGE_GENERATION.into(), "true".into());
    let (files, prompt) = r.chat_turn_references(&e.ctx, &c).await.unwrap();
    assert_eq!(
        files[".vesper-run/references/persona.webp"],
        b"persona-likeness"
    );
    assert!(
        prompt.contains(".vesper-run/references/persona.webp shows you; .vesper-run/references/person.png shows the person"),
        "{prompt}"
    );

    sqlx::query("UPDATE library_items SET reference = NULL WHERE reference = 'self'")
        .execute(&e.pool)
        .await
        .unwrap();
    let (files, prompt) = r.chat_turn_references(&e.ctx, &c).await.unwrap();
    assert!(files[".vesper-run/references/person.png"].is_empty());
    assert!(!prompt.contains("person.png") && prompt.contains("persona.webp shows you"));
    e.finish().await;
}

#[tokio::test]
async fn node_link_only_advertises_engine_roles_on_user_turns() {
    use crate::engine::turn_compiler::{CompileTurnInput, TurnCompiler};
    use crate::runs::chat_images::TRIGGER_IMAGE_FOLLOWUP;
    use crate::runs::pr_gates::TRIGGER_PR_GATE_REMEDIATION;

    let Some(e) = setup().await else { return };
    let persona = artist(&e).await;
    reference(
        &e,
        &MemStore::default(),
        "persona",
        Some(persona),
        "image/png",
        "private",
    )
    .await;
    let (c, mut turn, chat) = running_chat(&e, "claude-code").await;
    let compiler = TurnCompiler::new(e.pool.clone(), None, "https://x.test");
    let input = CompileTurnInput::from_run_and_turn(&c.run, &turn, Some(chat));
    for trigger in ["user", TRIGGER_IMAGE_FOLLOWUP, TRIGGER_PR_GATE_REMEDIATION] {
        turn.trigger = trigger.into();
        let (spec, _) = compiler
            .compile_for_dispatch(input.clone(), &c.run, &turn)
            .await
            .unwrap();
        assert_eq!(
            spec.prompt
                .contains(r#"generate_image references "persona""#),
            trigger == "user"
        );
        assert!(!spec.prompt.contains("persona.png"));
        assert!(spec.attachment_digests.is_empty());
        assert!(
            !spec
                .rules_files
                .iter()
                .any(|f| f.path == ".vesper-run/outbox/.keep")
        );
    }
    e.finish().await;
}
