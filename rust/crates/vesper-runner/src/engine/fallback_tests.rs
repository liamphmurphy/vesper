//! Tests for `fallback.rs`: the chain helpers and, against a database, a run
//! moving between harnesses.

use super::*;
use crate::store::{runner as qr, runs as qs};

fn target(harness: &str, model: &str) -> Fallback {
    Fallback {
        harness: harness.into(),
        model: model.into(),
        ..Fallback::default()
    }
}

fn spec(harness: &str, model: &str, fallbacks: Vec<Fallback>) -> Resolved {
    Resolved {
        harness: harness.into(),
        model: model.into(),
        fallbacks,
        ..Resolved::default()
    }
}

#[test]
fn a_run_without_fallbacks_has_no_chain() {
    assert!(chain_of(&spec("codex", "m", vec![])).is_empty());
}

#[test]
fn the_chain_is_the_primary_then_its_fallbacks() {
    let s = spec("codex", "m1", vec![target("claude-code", "m2")]);
    assert_eq!(
        chain_of(&s),
        [target("codex", "m1"), target("claude-code", "m2")]
    );
}

#[test]
fn an_explicit_chain_wins() {
    let mut s = spec("codex", "m1", vec![target("claude-code", "m2")]);
    s.chain = vec![target("antigravity", "m3")];
    assert_eq!(chain_of(&s), [target("antigravity", "m3")]);
}

#[test]
fn with_target_keeps_the_chain_whole_and_the_others_in_order() {
    let s = spec(
        "codex",
        "m1",
        vec![target("claude-code", "m2"), target("antigravity", "m3")],
    );
    let chain = chain_of(&s);
    let moved = with_target(&s, &chain, 1);
    assert_eq!(
        (moved.harness.as_str(), moved.model.as_str()),
        ("claude-code", "m2")
    );
    assert_eq!(moved.chain, chain);
    // Later switches can go back up the chain.
    assert_eq!(
        moved.fallbacks,
        [target("codex", "m1"), target("antigravity", "m3")]
    );
    // The source spec is untouched.
    assert_eq!(s.harness, "codex");
}

#[test]
fn harness_context_cuts_on_a_character_boundary() {
    assert_eq!(harness_context("short", 10), "short");
    assert_eq!(harness_context("abcdef", 3), "abc\n[truncated]");
    // "é" is two bytes: cutting inside it backs up to before it.
    assert_eq!(harness_context("aé", 2), "a\n[truncated]");
    assert_eq!(harness_context("éé", 2), "é\n[truncated]");
}

mod db_tests {
    use super::*;
    use crate::engine::test_support::{Env, setup};
    use crate::runs::chat::{ChatInput, ChatMessageInput};

    /// A chat's run, set running with a chain from claude-code to codex.
    async fn chain_run(e: &Env) -> RunCtx {
        let input = ChatInput {
            title: "Fallback".into(),
            message: Some(ChatMessageInput {
                body: "hello".into(),
                ..Default::default()
            }),
            ..Default::default()
        };
        let chat = e.runs.start_chat(e.ws, e.me, input).await.unwrap();
        let run_id = chat.current_run_id.expect("chat run");
        let mut c = e.runner.load(run_id).await.unwrap();
        c.spec.harness = "claude-code".into();
        c.spec.model = "sonnet".into();
        c.spec.fallbacks = vec![target("codex", "gpt-5")];
        sqlx::query("UPDATE runs SET state = 'running', harness = 'claude-code' WHERE id = $1")
            .bind(run_id)
            .execute(&e.pool)
            .await
            .unwrap();
        // The turn that hit the limit is the one running, not a pending one.
        sqlx::query("UPDATE run_turns SET status = 'running' WHERE run_id = $1")
            .bind(run_id)
            .execute(&e.pool)
            .await
            .unwrap();
        c.run.state = "running".into();
        c
    }

    async fn limit(e: &Env, harness: &str, until: DateTime<Utc>) {
        qr::mark_provider_limited(&e.pool, e.ws, harness, until, "limit")
            .await
            .unwrap();
    }

    async fn run_harness(e: &Env, id: Uuid) -> String {
        sqlx::query_scalar("SELECT harness FROM runs WHERE id = $1")
            .bind(id)
            .fetch_one(&e.pool)
            .await
            .unwrap()
    }

    async fn events(e: &Env, id: Uuid) -> Vec<Value> {
        sqlx::query_scalar(
            "SELECT payload FROM run_events WHERE run_id = $1 AND payload->>'state' = 'harness_fallback'",
        )
        .bind(id)
        .fetch_all(&e.pool)
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn a_usage_limited_run_moves_to_the_next_target_with_a_handoff_turn() {
        let Some(e) = setup().await else { return };
        let c = chain_run(&e).await;
        let turns_before = qs::list_turns(&e.pool, c.run.id).await.unwrap().len();
        assert!(
            e.runner
                .fallback(&e.ctx, &c, &TurnResult::default())
                .await
                .unwrap()
        );
        assert_eq!(run_harness(&e, c.run.id).await, "codex");
        let turns = qs::list_turns(&e.pool, c.run.id).await.unwrap();
        assert_eq!(turns.len(), turns_before + 1);
        let last = turns.last().unwrap();
        assert_eq!(last.trigger, "resume");
        assert!(last.input_message.starts_with(HANDOFF_PREFIX));
        assert!(
            last.input_message
                .contains("claude-code (sonnet) exhausted")
        );
        let ev = events(&e, c.run.id).await;
        assert_eq!(ev.len(), 1);
        assert_eq!(ev[0]["reason"], "provider_usage_exhausted");
        assert_eq!(ev[0]["from_harness"], "claude-code");
        e.finish().await;
    }

    #[tokio::test]
    async fn fallback_holds_the_run_when_every_target_is_limited() {
        let Some(e) = setup().await else { return };
        let c = chain_run(&e).await;
        limit(&e, "codex", Utc::now() + Duration::hours(1)).await;
        assert!(
            !e.runner
                .fallback(&e.ctx, &c, &TurnResult::default())
                .await
                .unwrap()
        );
        assert_eq!(run_harness(&e, c.run.id).await, "claude-code");
        assert!(events(&e, c.run.id).await.is_empty());
        e.finish().await;
    }

    #[tokio::test]
    async fn a_run_with_a_pending_turn_is_left_alone() {
        let Some(e) = setup().await else { return };
        let c = chain_run(&e).await;
        qs::start_turn(&e.pool, c.run.id, "comment", "next", None)
            .await
            .unwrap()
            .unwrap();
        assert!(
            e.runner
                .fallback(&e.ctx, &c, &TurnResult::default())
                .await
                .unwrap()
        );
        assert_eq!(run_harness(&e, c.run.id).await, "claude-code");
        e.finish().await;
    }

    #[tokio::test]
    async fn a_run_that_is_no_longer_running_is_left_alone() {
        let Some(e) = setup().await else { return };
        let c = chain_run(&e).await;
        sqlx::query("UPDATE runs SET state = 'waiting' WHERE id = $1")
            .bind(c.run.id)
            .execute(&e.pool)
            .await
            .unwrap();
        assert!(
            e.runner
                .fallback(&e.ctx, &c, &TurnResult::default())
                .await
                .unwrap()
        );
        assert_eq!(run_harness(&e, c.run.id).await, "claude-code");
        e.finish().await;
    }

    #[tokio::test]
    async fn select_harness_moves_off_a_limited_primary_before_the_turn() {
        let Some(e) = setup().await else { return };
        let mut c = chain_run(&e).await;
        let turn = qs::list_turns(&e.pool, c.run.id).await.unwrap().remove(0);
        let until = Utc::now() + Duration::hours(1);
        limit(&e, "claude-code", until).await;
        // No session yet: nothing to hand off.
        let handoff = e
            .runner
            .select_harness(&e.ctx, &mut c, &turn)
            .await
            .unwrap();
        assert_eq!(handoff, "");
        assert_eq!(c.spec.harness, "codex");
        assert_eq!(c.run.harness, "codex");
        assert_eq!(run_harness(&e, c.run.id).await, "codex");
        let ev = events(&e, c.run.id).await;
        assert_eq!(ev[0]["reason"], "provider_limited");
        assert_eq!(
            ev[0]["until"],
            until.to_rfc3339_opts(SecondsFormat::Secs, true)
        );
        e.finish().await;
    }

    #[tokio::test]
    async fn select_harness_returns_to_the_primary_once_its_limit_lifts() {
        let Some(e) = setup().await else { return };
        let mut c = chain_run(&e).await;
        let turn = qs::list_turns(&e.pool, c.run.id).await.unwrap().remove(0);
        // The run is on the fallback, with a session, and the primary is free.
        let chain = chain_of(&c.spec);
        c.spec = with_target(&c.spec, &chain, 1);
        c.run.harness_session_id = Some("sess".into());
        let handoff = e
            .runner
            .select_harness(&e.ctx, &mut c, &turn)
            .await
            .unwrap();
        assert_eq!(c.spec.harness, "claude-code");
        assert!(handoff.contains("codex (gpt-5) was replaced by a more preferred harness"));
        assert_eq!(events(&e, c.run.id).await[0]["reason"], "primary_available");
        e.finish().await;
    }

    #[tokio::test]
    async fn select_harness_leaves_a_run_without_a_chain_alone() {
        let Some(e) = setup().await else { return };
        let mut c = chain_run(&e).await;
        c.spec.fallbacks.clear();
        let turn = qs::list_turns(&e.pool, c.run.id).await.unwrap().remove(0);
        limit(&e, "claude-code", Utc::now() + Duration::hours(1)).await;
        assert_eq!(
            e.runner
                .select_harness(&e.ctx, &mut c, &turn)
                .await
                .unwrap(),
            ""
        );
        assert_eq!(c.spec.harness, "claude-code");
        e.finish().await;
    }

    #[tokio::test]
    async fn a_limit_message_marks_the_harness_until_its_reset_or_an_hour() {
        let Some(e) = setup().await else { return };
        let c = chain_run(&e).await;
        let before = Utc::now();
        e.runner
            .mark_provider_limited(&e.ctx, &c, "  You've hit your usage limit.  ")
            .await;
        let (until, reason): (DateTime<Utc>, String) = sqlx::query_as(
            "SELECT until, reason FROM provider_limits WHERE workspace_id = $1 AND harness = 'claude-code'",
        )
        .bind(e.ws)
        .fetch_one(&e.pool)
        .await
        .unwrap();
        assert_eq!(reason, "You've hit your usage limit.");
        assert!(
            until >= before + Duration::minutes(59) && until <= Utc::now() + Duration::minutes(61)
        );
        e.finish().await;
    }
}
