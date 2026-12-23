//! The database tests run against a migrated clone (`TEST_DATABASE_URL`)
//! seeded with the first workspace; the Northwind demo isn't seeded, but none
//! of these tests depend on it.

use chrono::{Duration, Utc};
use sha2::{Digest as _, Sha256};
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_harness::agentdef::{BATCH_EXPLORATION_GUIDE, Mode, SCREENSHOT_GUIDE};

use super::assistant::{
    ASSISTANT_CANVAS_SECTION, ASSISTANT_INSTRUCTIONS, ASSISTANT_KNOWLEDGE_SECTION,
    ASSISTANT_RECOMMEND_SECTION, ASSISTANT_RICH_REPLIES_SECTION, ASSISTANT_VISUAL_BLOCKS_SECTION,
    ASSISTANT_WORKFLOW_BUILD_SECTION, ASSISTANT_WORKFLOW_SECTION,
};
use super::assistant_skills::RICH_BLOCKS_PLAYBOOK;
use super::tokens::{
    LEGACY_TOKEN_PREFIX, TOKEN_KIND_POLICY, TOKEN_PREFIX, TokenError, issue_token,
    resolve_policy_token, resolve_token, revoke_token,
};
use super::*;
use crate::personas::db_tests::{migrated, seeded_owner};

/// A bare work record, as a persona's first work makes.
async fn work_record(conn: &mut sqlx::PgConnection, ws: Uuid, by: Uuid, handle: &str) -> Agent {
    let a = store::create_agent(
        &mut *conn,
        &store::CreateAgentParams {
            workspace_id: ws,
            name: "Temp".into(),
            handle: handle.into(),
            status: "idle".into(),
            model: default_spec().model,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let id = Identity {
        name: "Temp".into(),
        ..Identity::default()
    };
    write_version(conn, &a, &id, &default_spec(), "Created", Some(by), None)
        .await
        .unwrap()
}

// The Personal Assistant is created once per workspace, sidesteps a taken
// handle, and stays out of the roster and ticket work.
#[tokio::test]
async fn agents_ensure_assistant() {
    let Some(db) = migrated().await else { return };
    let me = seeded_owner(&db).await;
    let ws = me.workspace_id;
    let mut conn = db.pool.acquire().await.unwrap();
    let svc = Service {
        pool: db.pool.clone(),
    };
    // Someone already uses @assistant for a ticket agent.
    store::create_agent(
        &mut *conn,
        &store::CreateAgentParams {
            workspace_id: ws,
            name: "Helper".into(),
            handle: "assistant".into(),
            status: "idle".into(),
            model: "fake".into(),
            ..Default::default()
        },
    )
    .await
    .unwrap();

    let a = ensure_assistant(&mut conn, ws).await.unwrap();
    assert!(
        a.kind == KIND_ASSISTANT
            && a.handle == "personal-assistant"
            && a.current_definition_version_id.is_some(),
        "{a:?}"
    );
    let again = ensure_assistant(&mut conn, ws).await.unwrap();
    assert_eq!(again.id, a.id);
    let (spec, _) = current_spec(&mut conn, &a).await.unwrap();
    assert_eq!(spec.instructions, ASSISTANT_INSTRUCTIONS);
    assert!(spec.scopes.is_empty());

    let roster = store::list_agents(&mut *conn, ws).await.unwrap();
    assert!(
        roster.iter().all(|r| r.id != a.id),
        "the assistant is in the roster"
    );
    let id = Identity {
        name: "PA".into(),
        ..Identity::default()
    };
    let err = svc
        .save_definition(ws, me.user_id, &a.handle, id, spec, "Edit it")
        .await
        .unwrap_err();
    assert!(err.to_string().contains("managed by Vesper"), "{err}");
    let err = svc.delete(ws, &a.handle).await.unwrap_err();
    assert!(err.to_string().contains("can't be deleted"), "{err}");
    drop(conn);
    db.close().await;
}

// Coding chats are told how to look at a UI they changed and show it to the
// person; chats that can't code have no shell to take a screenshot with.
#[test]
fn agents_assistant_coding_chat_says_how_to_screenshot() {
    let coding = assistant_instructions_for(true, false, false);
    assert!(coding.contains(SCREENSHOT_GUIDE) && coding.contains("compare-images"));
    assert!(!assistant_instructions_for(false, false, false).contains(SCREENSHOT_GUIDE));
}

// Coding chats batch independent lookups; chats that can't code aren't told to.
#[test]
fn agents_assistant_coding_chat_batches_exploration() {
    assert!(assistant_instructions_for(true, false, false).contains(BATCH_EXPLORATION_GUIDE));
    assert!(!assistant_instructions_for(false, false, false).contains(BATCH_EXPLORATION_GUIDE));
}

// Every persona is told how to write interactive apps, whatever its capabilities.
#[test]
fn agents_assistant_instructions_interactive_apps() {
    for ins in [
        ASSISTANT_INSTRUCTIONS.to_owned(),
        assistant_instructions_for(true, true, false),
    ] {
        assert!(
            ins.contains("## Interactive apps")
                && ins.contains("fenced code block tagged app")
                && ins.contains("aren't just for coding")
                && ins.contains("chat_block verbatim")
                && ins.contains("offline sandbox"),
            "instructions lack the interactive apps section:\n{ins}"
        );
    }
}

#[test]
fn existing_photos_are_a_chat_capability_even_without_image_generation() {
    for harness in vesper_harness::agentdef::HARNESSES {
        for with_skills in [false, true] {
            let mut spec = vesper_harness::agentdef::Resolved {
                harness: harness.into(),
                instructions: ASSISTANT_RICH_REPLIES_SECTION.into(),
                ..Default::default()
            };
            if with_skills {
                spec.skills = assistant_skills::assistant_skills(false, false, false);
                let visual = spec
                    .skills
                    .iter()
                    .find(|s| s.name == "vesper-visual-blocks")
                    .unwrap();
                assert!(visual.body.contains("publisher's caption"));
                assert!(visual.body.contains("someone else alone"));
                assert!(visual.body.contains("trailing `Sources:` numbered list"));
            }
            let md = vesper_harness::instructions::chat_agents_md(&spec, &[], "", "", None);
            for hint in [
                "web search",
                "<Image url=",
                "query=\"Sony WH-1000XM6\"",
                "search result link as given",
                "<Tracks",
                "Itinerary",
                "no-web",
                "memory, attachments, private notes or repos",
            ] {
                assert!(md.contains(hint), "{harness}: {hint}");
            }
            assert!(!md.contains("find_photos"), "{harness}");
            for term in ["forecast", "scoreboard", "gallery layouts"] {
                assert!(md.contains(term), "{harness} {term}");
            }
            assert!(
                md.contains("fenced `ui`")
                    && md.contains("<Weather")
                    && md.contains("<Image")
                    && md.contains("text-only")
                    && [
                        "Chart", "Timeline", "Diagram", "Map", "Stepper", "Choice", "Toggle"
                    ]
                    .iter()
                    .all(|tag| md.contains(tag)),
                "{harness}"
            );
            // Standing, category-based guidance is all the model gets.
            for hint in ["Unasked", "trip conditions", "by category", "products"] {
                assert!(md.contains(hint), "{harness}: {hint}");
            }
        }
    }
}

#[test]
fn agents_assistant_teaches_product_gallery_and_comparison_fields() {
    let (_, example) = ASSISTANT_VISUAL_BLOCKS_SECTION
        .split_once("in a product block: ")
        .unwrap();
    let block = serde_json::Deserializer::from_str(example)
        .into_iter::<serde_json::Value>()
        .next()
        .unwrap()
        .unwrap();
    let item = &block["items"][0];
    for key in [
        "brand",
        "name",
        "description",
        "price",
        "msrp",
        "url",
        "image",
        "svg",
    ] {
        assert!(item[key].is_string(), "{key}");
    }
    assert_eq!(item["specs"].as_array().unwrap().len(), 2);
    assert!(example.contains("omit MSRP unless verified"));
    assert!(example.contains("falls back to your SVG only when no real image is available"));
    assert!(ASSISTANT_RICH_REPLIES_SECTION.contains("vesper-visual-blocks"));
}

// The chat turns a cell opening with ✅/⚠️/❌ into a status pill and a
// too-wide table into row cards; every harness has to hear that.
#[test]
fn agents_assistant_instructions_teach_table_status_pills() {
    let ins = ASSISTANT_RICH_REPLIES_SECTION;
    assert!(
        ins.contains("Markdown tables: start a cell with ✅, ⚠️ or ❌")
            && ins.contains("one card per row")
    );
}

// The canvas section says when a mockup is a single svg canvas and when it
// is a design, so personas don't have to guess between the two tools.
#[test]
fn agents_assistant_canvas_section_routes_mockups_and_designs() {
    for want in [
        "Mockup or design?",
        "design_create",
        "canvas_create with kind svg",
        "start with a single svg canvas",
    ] {
        assert!(
            ASSISTANT_CANVAS_SECTION.contains(want),
            "canvas section lacks {want:?}"
        );
    }
}

// Memory guidance appears once (via chat_agents_md's ## Memory guide, not
// duplicated in ASSISTANT_INSTRUCTIONS) and keeps technical decisions and
// PR/branch logs out of personal memory.
#[test]
fn agents_assistant_instructions_memory_vs_knowledge() {
    for ins in [
        ASSISTANT_INSTRUCTIONS.to_owned(),
        assistant_instructions_for(true, true, false),
    ] {
        assert!(
            !ins.contains("## Memory\n"),
            "ASSISTANT_INSTRUCTIONS must not duplicate chat_agents_md's ## Memory section"
        );
        assert!(
            !ins.contains("## Showing your plan\n"),
            "ASSISTANT_INSTRUCTIONS must not duplicate set_plan guidance"
        );
        assert!(!ins.contains("write the shared wiki"));
    }
    let mut spec = vesper_harness::agentdef::Resolved {
        harness: vesper_harness::agentdef::HARNESS_ANTIGRAVITY.into(),
        instructions: format!(
            "{}{}{}{}{}",
            assistant_instructions_for(true, true, false),
            ASSISTANT_RECOMMEND_SECTION,
            ASSISTANT_RICH_REPLIES_SECTION,
            ASSISTANT_KNOWLEDGE_SECTION,
            ASSISTANT_WORKFLOW_SECTION
        ),
        ..Default::default()
    };
    spec.scopes.push(vesper_harness::agentdef::ResolvedScope {
        scope: "repo:write".into(),
        mode: vesper_harness::agentdef::Mode::Allowed,
        source: vesper_harness::agentdef::Source::Agent,
    });
    let rendered = vesper_harness::instructions::chat_agents_md(&spec, &[], "", "", None);
    assert_eq!(
        rendered.matches("## Memory\n").count(),
        1,
        "rendered chat instructions should contain ## Memory exactly once"
    );
    assert!(rendered.contains("Keep Memory for the person, not project logs"));
    // The full baseline coding chat prompt (before user memory/persona/space)
    // must stay comfortably under Antigravity's 22 KB per-rule-file budget so
    // vesper-02.md is never silently dropped.
    assert!(
        rendered.len() <= 19_000,
        "baseline coding chat prompt is too large: {} bytes (budget <= 19000)",
        rendered.len()
    );
}

// A coding chat's core says when to reach for the push playbook and the one
// ordering rule it can't get wrong; the playbook itself is a reference.
#[test]
fn agents_assistant_coding_chat_checks_conflicts_before_push() {
    let coding = assistant_instructions_for(true, false, false);
    for want in [
        "git merge origin/HEAD",
        "before `run_pr_gates`",
        "`vesper-pr-gates` skill",
    ] {
        assert!(
            coding.contains(want),
            "coding instructions missing {want:?}"
        );
    }
    let plain = assistant_instructions_for(false, false, false);
    assert!(!plain.contains("run_pr_gates") && !plain.contains("vesper-pr-gates"));
}

#[test]
fn agents_pr_gates_playbook_is_a_coding_reference() {
    let body = &assistant_skills::SKILL_PR_GATES.body;
    for want in [
        "check for conflicts against the target branch",
        "git merge origin/HEAD",
        "run only fast targeted tests",
        "let run_pr_gates execute the full gate suite",
        "staging reuses passing clean-worktree gate results",
        "skip_gates_reason",
        "propose_pr_gate_settings",
    ] {
        assert!(body.contains(want), "vesper-pr-gates missing {want:?}");
    }
    // Each fact in one place: the playbook isn't also inline.
    let coding = assistant_instructions_for(true, false, false);
    for moved in [
        "skip_gates_reason",
        "staging reuses",
        "propose_pr_gate_settings",
    ] {
        assert!(!coding.contains(moved), "{moved} is still inline");
    }
    let has = |coding| {
        assistant_skills::assistant_skills(coding, false, false)
            .iter()
            .any(|s| s.name == "vesper-pr-gates")
    };
    assert!(has(true) && !has(false));
}

#[test]
fn agents_assistant_instructions_spaces_and_no_work_references() {
    for want in ["list_spaces", "create_space"] {
        assert!(ASSISTANT_INSTRUCTIONS.contains(want), "missing {want:?}");
    }
    for (name, section) in [
        ("ASSISTANT_INSTRUCTIONS", ASSISTANT_INSTRUCTIONS),
        ("ASSISTANT_CANVAS_SECTION", ASSISTANT_CANVAS_SECTION),
        (
            "ASSISTANT_WORKFLOW_BUILD_SECTION",
            ASSISTANT_WORKFLOW_BUILD_SECTION,
        ),
    ] {
        for bad in ["ticket", "epic", "list_projects", "LAZYAGENTS"] {
            assert!(
                !section.to_lowercase().contains(&bad.to_lowercase()),
                "{name} still mentions {bad:?}"
            );
        }
    }
}

#[test]
fn agents_assistant_knowledge_section_teaches_rich_blocks() {
    for want in [
        "Rich blocks in Knowledge",
        "statblock",
        "vesper-rich-blocks",
        "create_page or patch_page",
    ] {
        assert!(
            ASSISTANT_KNOWLEDGE_SECTION.contains(want),
            "missing {want:?}"
        );
    }
    assert!(RICH_BLOCKS_PLAYBOOK.contains("Knowledge pages"));
}

#[test]
fn agents_assistant_instructions_for_images() {
    let base = assistant_instructions_for(false, false, false);
    assert_eq!(base, ASSISTANT_INSTRUCTIONS);
    let codex = assistant_instructions_for(false, true, true);
    let engine = assistant_instructions_for(false, true, false);
    assert!(codex.starts_with(ASSISTANT_INSTRUCTIONS) && codex.len() > base.len());
    assert!(engine.starts_with(ASSISTANT_INSTRUCTIONS) && engine != codex);
    // A coder's bullet replaces the standing limit exactly once.
    let coding = assistant_instructions_for(true, false, false);
    assert!(!coding.contains("- Never change code or hand work to other personas."));
    assert!(coding.contains("You may change code in this chat’s attached repositories"));
}

#[tokio::test]
async fn agents_definitions_and_versions() {
    let Some(db) = migrated().await else { return };
    let me = seeded_owner(&db).await;
    let ws = me.workspace_id;
    let mut conn = db.pool.acquire().await.unwrap();
    let svc = Service {
        pool: db.pool.clone(),
    };
    let atlas = work_record(&mut conn, ws, me.user_id, "atlas").await;

    let (mut spec, cur) = current_spec(&mut conn, &atlas).await.unwrap();
    assert_eq!(cur.unwrap().version, 1);
    assert_eq!(spec.scopes["db:migrate"], Mode::RequiresApproval);
    let resolved = resolve(&mut conn, &atlas).await.unwrap();
    assert_eq!(resolved.mode("db:migrate"), Mode::RequiresApproval);
    resolve_runnable(&mut conn, &atlas).await.unwrap();

    // Saving writes v2 and syncs the agent row.
    spec.model = "opus-5.5-long".into();
    let id = Identity {
        name: "Atlas".into(),
        role: "Backend".into(),
        ..Identity::default()
    };
    let a = svc
        .save_definition(ws, me.user_id, "atlas", id, spec.clone(), "Longer context")
        .await
        .unwrap();
    let (_, cur) = current_spec(&mut conn, &a).await.unwrap();
    assert_eq!(cur.unwrap().version, 2);
    assert_eq!(
        (a.model.as_str(), a.role.as_str()),
        ("opus-5.5-long", "Backend")
    );

    // Validation surfaces as AppError for the API.
    let mut bad = spec.clone();
    bad.harness = "aider".into();
    let id = Identity {
        name: "Atlas".into(),
        ..Identity::default()
    };
    match svc
        .save_definition(ws, me.user_id, "atlas", id, bad, "")
        .await
    {
        Err(AppError::Invalid { field, .. }) if field == "harness" => {}
        other => panic!("bad harness: {other:?}"),
    }
    let id = Identity {
        name: " ".into(),
        ..Identity::default()
    };
    match svc
        .save_definition(ws, me.user_id, "atlas", id, spec.clone(), "")
        .await
    {
        Err(AppError::Invalid { field, .. }) if field == "name" => {}
        other => panic!("blank name: {other:?}"),
    }
    let id = Identity {
        name: "Atlas".into(),
        ..Identity::default()
    };
    assert!(matches!(
        svc.save_definition(ws, me.user_id, "nobody", id, spec, "")
            .await,
        Err(AppError::NotFound)
    ));
    drop(conn);
    db.close().await;
}

// A work record owned by a persona takes the persona's name, and saving a
// new model mirrors it onto the persona's defaults.
#[tokio::test]
async fn agents_save_definition_syncs_owner_persona() {
    let Some(db) = migrated().await else { return };
    let me = seeded_owner(&db).await;
    let ws = me.workspace_id;
    let mut conn = db.pool.acquire().await.unwrap();
    let svc = Service {
        pool: db.pool.clone(),
    };
    let rec = work_record(&mut conn, ws, me.user_id, "temp").await;
    persona::give_persona(&mut conn, &rec, me.user_id)
        .await
        .unwrap();
    // The name is taken by the first persona, so the next gets "Temp 2".
    let rec2 = work_record(&mut conn, ws, me.user_id, "temp2").await;
    persona::give_persona(&mut conn, &rec2, me.user_id)
        .await
        .unwrap();
    let p2 = crate::personas::store::persona_owner_of(&mut *conn, rec2.id, ws)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(p2.name, "Temp 2");
    assert_eq!(p2.color, persona::hue_color(rec2.color_index));
    assert_eq!(p2.default_model, default_spec().model);

    let mut spec = default_spec();
    spec.model = "opus-5.5".into();
    let id = Identity {
        name: "Ignored".into(),
        ..Identity::default()
    };
    let a = svc
        .save_definition(ws, me.user_id, "temp2", id, spec, "")
        .await
        .unwrap();
    assert_eq!(a.name, "Temp 2");
    let p2 = crate::personas::store::persona_owner_of(&mut *conn, rec2.id, ws)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(p2.default_model, "opus-5.5");
    drop(conn);
    db.close().await;
}

#[tokio::test]
async fn agents_delete_archives_agent() {
    let Some(db) = migrated().await else { return };
    let me = seeded_owner(&db).await;
    let ws = me.workspace_id;
    let mut conn = db.pool.acquire().await.unwrap();
    let svc = Service {
        pool: db.pool.clone(),
    };
    work_record(&mut conn, ws, me.user_id, "temp").await;
    svc.delete(ws, "temp").await.unwrap();
    assert!(
        store::get_agent_by_handle(&mut *conn, ws, "temp")
            .await
            .unwrap()
            .is_none(),
        "archived agent still resolvable by handle"
    );
    let all = store::list_all_agents(&mut *conn, ws).await.unwrap();
    let live = store::list_agents(&mut *conn, ws).await.unwrap();
    assert_eq!(all.len(), live.len() + 1);
    assert!(matches!(
        svc.delete(ws, "temp").await,
        Err(AppError::NotFound)
    ));
    // The archived record's handle is free again.
    assert!(
        !store::agent_handle_taken(&mut *conn, ws, "temp")
            .await
            .unwrap()
    );
    drop(conn);
    db.close().await;
}

#[tokio::test]
async fn preparation_token_only_allows_discovery_until_send() {
    let Some(db) = migrated().await else { return };
    let me = seeded_owner(&db).await;
    let mut conn = db.pool.acquire().await.unwrap();
    let ag = ensure_assistant(&mut conn, me.workspace_id).await.unwrap();
    let (tok, row) = issue_token(&mut conn, ag.id, "policy", "discovery", None, None, None)
        .await
        .unwrap();
    sqlx::query("UPDATE agent_tokens SET preparation_only=true WHERE id=$1")
        .bind(row.id)
        .execute(&mut *conn)
        .await
        .unwrap();
    assert!(resolve_token(&mut conn, &tok).await.is_err());
    assert!(resolve_policy_token(&mut conn, &tok).await.is_err());
    assert_eq!(
        tokens::resolve_discovery_token(&mut conn, &tok)
            .await
            .unwrap()
            .kind,
        tokens::TOKEN_KIND_PREPARATION
    );
    sqlx::query("UPDATE agent_tokens SET created_at=now()-interval '3 minutes' WHERE id=$1")
        .bind(row.id)
        .execute(&mut *conn)
        .await
        .unwrap();
    assert!(
        tokens::resolve_discovery_token(&mut conn, &tok)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn agents_tokens() {
    let Some(db) = migrated().await else { return };
    let me = seeded_owner(&db).await;
    let mut conn = db.pool.acquire().await.unwrap();
    let ag = ensure_assistant(&mut conn, me.workspace_id).await.unwrap();

    let (tok, row) = issue_token(
        &mut conn,
        ag.id,
        "unmanaged",
        "Maya's laptop",
        None,
        Some(me.user_id),
        None,
    )
    .await
    .unwrap();
    assert!(tok.starts_with(TOKEN_PREFIX) && tok.len() >= 40 && tok.starts_with(&row.prefix));
    let c = resolve_token(&mut conn, &tok).await.unwrap();
    assert!(
        c.agent.handle == ag.handle && c.kind == "unmanaged",
        "{c:?}"
    );
    let bare = tok.strip_prefix(TOKEN_PREFIX).unwrap();
    for bad in [
        String::new(),
        "vsp_nope".into(),
        "la_nope".into(),
        format!("{tok}x"),
        bare.to_owned(),
        format!("la_{bare}"),
    ] {
        assert!(
            matches!(
                resolve_token(&mut conn, &bad).await,
                Err(TokenError::BadToken)
            ),
            "token {bad:?}"
        );
    }
    let past = Utc::now() - Duration::minutes(1);
    let (expired, _) = issue_token(&mut conn, ag.id, "run", "", None, None, Some(past))
        .await
        .unwrap();
    assert!(matches!(
        resolve_token(&mut conn, &expired).await,
        Err(TokenError::BadToken)
    ));
    revoke_token(&mut conn, ag.id, row.id).await.unwrap();
    assert!(matches!(
        resolve_token(&mut conn, &tok).await,
        Err(TokenError::BadToken)
    ));
    assert!(matches!(
        revoke_token(&mut conn, ag.id, row.id).await,
        Err(AppError::NotFound)
    ));
    drop(conn);
    db.close().await;
}

// Tokens minted before the rename (la_…) keep working; garbage with either
// prefix still fails.
#[tokio::test]
async fn agents_legacy_token_prefix() {
    let Some(db) = migrated().await else { return };
    let me = seeded_owner(&db).await;
    let mut conn = db.pool.acquire().await.unwrap();
    let ag = ensure_assistant(&mut conn, me.workspace_id).await.unwrap();

    let legacy = format!("{LEGACY_TOKEN_PREFIX}Zm9vYmFyYmF6cXV4Zm9vYmFyYmF6cXV4Zm9vYmFy");
    store::create_agent_token(
        &mut *conn,
        &store::CreateAgentTokenParams {
            agent_id: ag.id,
            token_hash: Sha256::digest(legacy.as_bytes()).to_vec(),
            prefix: legacy[..7].to_owned(),
            kind: "unmanaged".into(),
            label: "old laptop".into(),
            created_by_user_id: Some(me.user_id),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let c = resolve_token(&mut conn, &legacy).await.unwrap();
    assert_eq!(c.agent.handle, ag.handle);
    let reprefixed = format!("{TOKEN_PREFIX}{}", &legacy[LEGACY_TOKEN_PREFIX.len()..]);
    assert!(matches!(
        resolve_token(&mut conn, &reprefixed).await,
        Err(TokenError::BadToken)
    ));
    drop(conn);
    db.close().await;
}

#[tokio::test]
async fn agents_policy_token_scope() {
    let Some(db) = migrated().await else { return };
    let me = seeded_owner(&db).await;
    let mut conn = db.pool.acquire().await.unwrap();
    let ag = ensure_assistant(&mut conn, me.workspace_id).await.unwrap();

    let exp = Utc::now() + Duration::hours(1);
    let (policy_tok, row) = issue_token(
        &mut conn,
        ag.id,
        TOKEN_KIND_POLICY,
        "subagent policy",
        None,
        None,
        Some(exp),
    )
    .await
    .unwrap();
    assert!(matches!(
        resolve_token(&mut conn, &policy_tok).await,
        Err(TokenError::BadToken)
    ));
    let c = resolve_policy_token(&mut conn, &policy_tok).await.unwrap();
    assert!(
        c.kind == TOKEN_KIND_POLICY && c.agent.handle == ag.handle,
        "{c:?}"
    );
    revoke_token(&mut conn, ag.id, row.id).await.unwrap();
    assert!(matches!(
        resolve_policy_token(&mut conn, &policy_tok).await,
        Err(TokenError::BadToken)
    ));
    drop(conn);
    db.close().await;
}
