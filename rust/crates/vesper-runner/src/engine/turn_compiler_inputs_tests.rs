//! A compiled turn gets what the legacy runner gave it, through the shared
//! [`TurnInputBuilder`](super::super::turn_inputs::TurnInputBuilder).

use std::sync::Arc;

use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_harness::agentdef::{Resolved, Skill};

use super::*;
use crate::engine::autorag::{MemoryOwner, Recall, RecallQuery, TurnRecall};
use crate::engine::prepare::ChatContextSources;
use crate::engine::rollover::ROLLOVER_INTRO;
use crate::engine::test_support::{Env, setup};
use crate::runs::chat::{ChatContextRef, ChatInput, ChatMessageInput};

/// Fixed memory index and one learned skill.
struct FakeSources;

impl ChatContextSources for FakeSources {
    fn memory_index<'a>(
        &'a self,
        _ws: Uuid,
        _user: Uuid,
        _space: Option<Uuid>,
    ) -> BoxFuture<'a, Result<String, AppError>> {
        Box::pin(async { Ok("### Memory index\n\n- IDX-MARK\n".to_string()) })
    }
    fn persona_memory<'a>(
        &'a self,
        _ws: Uuid,
        _user: Uuid,
        _persona: Uuid,
    ) -> BoxFuture<'a, Result<String, AppError>> {
        Box::pin(async { Ok(String::new()) })
    }
    fn learned_skills<'a>(
        &'a self,
        _ws: Uuid,
        _space: Option<Uuid>,
        _targets: &'a [String],
    ) -> BoxFuture<'a, Result<Vec<Skill>, AppError>> {
        Box::pin(async {
            Ok(vec![Skill {
                name: "learned-one".into(),
                description: "A learned skill".into(),
                body: "Do it the learned way.".into(),
            }])
        })
    }
    fn pr_gates_prompt<'a>(
        &'a self,
        _persona_name: &'a str,
        _pr_gates: &'a Value,
        _repo_url: Option<&'a str>,
        _user: Uuid,
    ) -> BoxFuture<'a, Result<String, AppError>> {
        Box::pin(async { Ok(String::new()) })
    }
}

/// Recalls one item for every turn.
struct FakeRecall;

impl TurnRecall for FakeRecall {
    fn indexed_memory_ids<'a>(
        &'a self,
        _owner: MemoryOwner,
    ) -> BoxFuture<'a, Result<Vec<Uuid>, AppError>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    fn recall_for_turn<'a>(&'a self, _q: RecallQuery) -> BoxFuture<'a, Result<Recall, AppError>> {
        Box::pin(async {
            Ok(Recall {
                items: vec![json!({"kind": "memory", "title": "WAL"})],
                elapsed_ms: 2,
                model: "local-concepts".into(),
                prompt: "\n<relevant_context>RAG-MARK</relevant_context>".into(),
            })
        })
    }
}

async fn page(e: &Env, title: &str, body: &str) -> Uuid {
    let artifact: Uuid = sqlx::query_scalar(
        "INSERT INTO artifacts (workspace_id, type, title, path, author_type, author_id, audience)
         VALUES ($1, 'note', $2, $3, 'user', $4, 'shared') RETURNING id",
    )
    .bind(e.ws)
    .bind(title)
    .bind(format!("Docs/{title}"))
    .bind(e.me)
    .fetch_one(&e.pool)
    .await
    .unwrap();
    let version: Uuid = sqlx::query_scalar(
        "INSERT INTO artifact_versions (artifact_id, seq, label, created_by_type, created_by_id, body_md)
         VALUES ($1, 1, 'v1', 'user', $2, $3) RETURNING id",
    )
    .bind(artifact)
    .bind(e.me)
    .bind(body)
    .fetch_one(&e.pool)
    .await
    .unwrap();
    sqlx::query("UPDATE artifacts SET current_version_id = $1 WHERE id = $2")
        .bind(version)
        .bind(artifact)
        .execute(&e.pool)
        .await
        .unwrap();
    artifact
}

/// A chat whose first message points at a page; its run and queued turn.
async fn chat_with_ref(e: &Env) -> (Run, RunTurn) {
    let doc = page(e, "Guide", "# Guide\nGUIDE-BODY").await;
    let mut msg = ChatMessageInput::with_body("look".into());
    msg.context_refs = vec![ChatContextRef {
        kind: "page".into(),
        id: Some(doc),
        ..Default::default()
    }];
    let chat = e
        .runs
        .start_chat(
            e.ws,
            e.me,
            ChatInput {
                title: "Compiled".into(),
                message: Some(msg),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let run_id = chat.current_run_id.expect("chat run");
    let run: Run = sqlx::query_as("SELECT * FROM runs WHERE id = $1")
        .bind(run_id)
        .fetch_one(&e.pool)
        .await
        .unwrap();
    let turn: RunTurn = sqlx::query_as("SELECT * FROM run_turns WHERE run_id = $1")
        .bind(run_id)
        .fetch_one(&e.pool)
        .await
        .unwrap();
    (run, turn)
}

#[tokio::test]
async fn a_compiled_chat_turn_gets_refs_memory_skills_and_auto_rag() {
    let Some(e) = setup().await else { return };
    let (run, turn) = chat_with_ref(&e).await;
    let compiler = TurnCompiler::new(e.pool.clone(), None, "https://api.vesper.test")
        .with_chat_sources(Arc::new(FakeSources))
        .with_recall(Arc::new(FakeRecall));
    let spec = compiler
        .compile(CompileTurnInput::from_run_and_turn(&run, &turn, None))
        .await
        .unwrap();

    // The prompt: the refs note and Auto-RAG's suffix.
    let ref_path = ".vesper-run/context/chat-turn-1-ref-1.md";
    assert!(spec.prompt.contains(ref_path), "prompt: {}", spec.prompt);
    assert!(spec.prompt.contains("RAG-MARK"), "prompt: {}", spec.prompt);
    // The referenced page travels inline.
    let doc = spec
        .workspace_files
        .iter()
        .find(|f| f.path == ref_path)
        .expect("the ref document is delivered");
    assert!(doc.content.contains("GUIDE-BODY") && doc.sha256.is_empty());
    // The rules: memory index and the ref in ## Context.
    let rules = &spec
        .rules_files
        .iter()
        .find(|r| r.path == PRIMARY_RULES_FILE_PATH)
        .expect("primary rules")
        .content;
    assert!(rules.contains("IDX-MARK"), "rules: {rules}");
    assert!(rules.contains(ref_path), "rules: {rules}");
    // The harness spec carries the run's spec with the chat's skills.
    let harness: Resolved =
        serde_json::from_value(spec.harness_spec.clone().expect("harness_spec")).unwrap();
    assert!(
        harness.skills.iter().any(|s| s.name == "learned-one"),
        "skills: {:?}",
        harness.skills
    );
    // Auto-RAG's provenance event is recorded, as the runner's was.
    let recalled: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM run_events WHERE run_id = $1 AND type = 'lifecycle' \
         AND payload->>'state' = 'context_recalled'",
    )
    .bind(run.id)
    .fetch_one(&e.pool)
    .await
    .unwrap();
    assert_eq!(recalled, 1);
    // The first turn's referenced page counts as one read by the run.
    let reads: i64 = sqlx::query_scalar("SELECT count(*) FROM artifact_reads WHERE run_id = $1")
        .bind(run.id)
        .fetch_one(&e.pool)
        .await
        .unwrap();
    assert_eq!(reads, 1);
    e.finish().await;
}

#[tokio::test]
async fn a_plan_step_rollover_starts_a_fresh_session_with_the_brief() {
    let Some(e) = setup().await else { return };
    let (run, turn) = chat_with_ref(&e).await;
    sqlx::query(
        "UPDATE runs SET rollover_requested = true, harness_session_id = 'old-sess', \
         context_tokens = 900 WHERE id = $1",
    )
    .bind(run.id)
    .execute(&e.pool)
    .await
    .unwrap();
    let run: Run = sqlx::query_as("SELECT * FROM runs WHERE id = $1")
        .bind(run.id)
        .fetch_one(&e.pool)
        .await
        .unwrap();
    let compiler = TurnCompiler::new(e.pool.clone(), None, "https://api.vesper.test");
    let spec = compiler
        .compile(CompileTurnInput::from_run_and_turn(&run, &turn, None))
        .await
        .unwrap();
    assert!(
        spec.resume_session_id.is_none(),
        "the old session is dropped"
    );
    assert!(
        spec.prompt.starts_with(ROLLOVER_INTRO),
        "prompt: {}",
        spec.prompt
    );
    assert!(
        spec.prompt.contains("## Next\n\nlook"),
        "prompt: {}",
        spec.prompt
    );
    let (flag, session, tokens): (bool, Option<String>, i64) = sqlx::query_as(
        "SELECT rollover_requested, harness_session_id, context_tokens FROM runs WHERE id = $1",
    )
    .bind(run.id)
    .fetch_one(&e.pool)
    .await
    .unwrap();
    assert!(!flag && session.is_none() && tokens == 0);
    e.finish().await;
}

#[tokio::test]
async fn binary_turn_files_go_through_cas_and_text_stays_inline() {
    let Some(e) = setup().await else { return };
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(blob::Store::with_dir(dir.path(), vec!["artifacts".into()]));
    store.ensure_buckets().await.unwrap();
    let compiler = TurnCompiler::new(e.pool.clone(), None, "https://x.test/")
        .with_blobs(Arc::clone(&store), "artifacts");
    let text = compiler
        .turn_file(".vesper-run/context/a.md".into(), b"# A".to_vec())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(text.content, "# A");
    assert!(text.sha256.is_empty() && text.download_url.is_none());
    let png = vec![0x89, b'P', b'N', b'G', 0, 1, 2];
    let bin = compiler
        .turn_file(".vesper-run/context/space-1-x.png".into(), png.clone())
        .await
        .unwrap()
        .unwrap();
    assert!(bin.content.is_empty());
    assert_eq!(bin.size_bytes, png.len() as u64);
    assert_eq!(
        bin.download_url.as_deref(),
        Some(format!("https://x.test/api/v1/runner-nodes/blobs/{}", bin.sha256).as_str())
    );
    let mut got = Vec::new();
    use tokio::io::AsyncReadExt as _;
    store
        .get_cas(&bin.sha256)
        .await
        .unwrap()
        .body
        .read_to_end(&mut got)
        .await
        .unwrap();
    assert_eq!(got, png);
    // Without a store a binary file can't be delivered.
    let none = TurnCompiler::new(e.pool.clone(), None, "https://x.test/")
        .turn_file("x.bin".into(), png)
        .await
        .unwrap();
    assert!(none.is_none());
    e.finish().await;
}
