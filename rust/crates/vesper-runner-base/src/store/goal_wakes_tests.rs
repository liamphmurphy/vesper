#![allow(clippy::unwrap_used, clippy::expect_used)]

use chrono::Duration;
use serde_json::json;
use vesper_db::testdb;

use super::super::goals::{
    CreateGoalRunParams, GoalRunShape, create_goal_run, transition_goal_run_status,
};
use super::*;

/// A workspace, its owner and a chat; returns (workspace, user, chat).
async fn seed_chat(pool: &sqlx::PgPool) -> (Uuid, Uuid, Uuid) {
    let ws: Uuid = sqlx::query_scalar(
        "INSERT INTO workspaces (name, slug) VALUES ('Wakes', 'wakes-' || substr(md5(random()::text), 1, 8)) RETURNING id",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    let user: Uuid = sqlx::query_scalar(
        "INSERT INTO users (workspace_id, name, email, initials, password_hash)
         VALUES ($1, 'Liam', 'liam@test.local', 'LM', 'x') RETURNING id",
    )
    .bind(ws)
    .fetch_one(pool)
    .await
    .unwrap();
    let agent: Uuid = sqlx::query_scalar(
        "INSERT INTO agents (workspace_id, name, handle) VALUES ($1, 'Judy', 'judy-wakes') RETURNING id",
    )
    .bind(ws)
    .fetch_one(pool)
    .await
    .unwrap();
    let chat: Uuid = sqlx::query_scalar(
        "INSERT INTO chat_sessions (workspace_id, title, created_by, agent_id, harness, model, hidden)
         VALUES ($1, 'Wisp', $2, $3, 'claude-code', 'opus', true) RETURNING id",
    )
    .bind(ws)
    .bind(user)
    .bind(agent)
    .fetch_one(pool)
    .await
    .unwrap();
    assert!(!wisps_enabled(pool, ws, user).await.unwrap());
    change_wisp_settings(pool, ws, user, true, 0)
        .await
        .unwrap()
        .unwrap();
    (ws, user, chat)
}

async fn standing_goal(pool: &sqlx::PgPool, ws: Uuid, chat: Uuid, status: &str) -> GoalRun {
    create_goal_run(
        pool,
        &CreateGoalRunParams {
            workspace_id: ws,
            chat_id: chat,
            status,
            title: "Watch my PRs",
            original_prompt: "Ping me when CI fails on my PRs",
            worker_persona_id: None,
            verifier_persona_id: None,
            verifier_harness: "codex",
            verifier_model: "",
            verifier_effort: "low",
            criteria_json: &json!([]),
            protected_paths: &[],
            max_iterations: 1,
            max_tokens: 10_000,
            max_spend_usd: 2.0,
            max_wall_clock_sec: 60,
            stall_threshold: 2,
            auto_continue_sec: 0,
            start_commit_sha: "",
            shape: GoalRunShape {
                surface: GOAL_SURFACE_WISP,
                lifetime: GOAL_LIFETIME_STANDING,
                budget_period: "week",
                worker_speed: "fast",
                source: "flyout",
                ..GoalRunShape::default()
            },
        },
    )
    .await
    .unwrap()
}

fn event<'a>(
    goal: Uuid,
    key: &'a str,
    outcome: &'a str,
    payload: &'a Value,
) -> InsertWakeEventParams<'a> {
    InsertWakeEventParams {
        goal_run_id: goal,
        wake_source_id: None,
        source_kind: WAKE_SOURCE_TRIGGER,
        dedup_key: key,
        outcome,
        detail: "",
        summary: "CI failed",
        payload_json: payload,
        untrusted: true,
    }
}

#[tokio::test]
async fn standing_goals_park_only_when_standing() {
    let db = match testdb::new().await {
        Ok(db) => db,
        Err(e) if e.is_skip() => return,
        Err(e) => panic!("{e}"),
    };
    let (ws, _, chat) = seed_chat(&db.pool).await;
    let goal = standing_goal(&db.pool, ws, chat, GOAL_STATUS_WAITING_WAKE).await;
    assert_eq!(
        (
            goal.lifetime.as_str(),
            goal.surface.as_str(),
            goal.worker_speed.as_str()
        ),
        ("standing", "wisp", "fast")
    );

    // A bounded goal can never wait for a wake.
    let bounded = create_goal_run(
        &db.pool,
        &CreateGoalRunParams {
            workspace_id: ws,
            chat_id: chat,
            status: "draft",
            title: "x",
            original_prompt: "x",
            worker_persona_id: None,
            verifier_persona_id: None,
            verifier_harness: "codex",
            verifier_model: "",
            verifier_effort: "high",
            criteria_json: &json!([]),
            protected_paths: &[],
            max_iterations: 1,
            max_tokens: 10_000,
            max_spend_usd: 1.0,
            max_wall_clock_sec: 60,
            stall_threshold: 1,
            auto_continue_sec: 0,
            start_commit_sha: "",
            shape: GoalRunShape::default(),
        },
    )
    .await
    .unwrap();
    let err = transition_goal_run_status(
        &db.pool,
        bounded.id,
        GOAL_STATUS_WAITING_WAKE,
        "",
        "",
        &json!([]),
    )
    .await
    .unwrap_err();
    assert!(
        err.to_string()
            .contains("goal_runs_waiting_wake_standing_check")
    );
}

#[tokio::test]
async fn due_sources_are_claimed_once_and_trigger_sources_carry_the_owner() {
    let db = match testdb::new().await {
        Ok(db) => db,
        Err(e) if e.is_skip() => return,
        Err(e) => panic!("{e}"),
    };
    let (ws, user, chat) = seed_chat(&db.pool).await;
    let goal = standing_goal(&db.pool, ws, chat, GOAL_STATUS_WAITING_WAKE).await;
    let past = Utc::now() - Duration::minutes(5);
    let base = InsertWakeSourceParams {
        workspace_id: ws,
        goal_run_id: goal.id,
        kind: WAKE_SOURCE_INTERVAL,
        label: "Every hour",
        frequency: "",
        weekdays: &[],
        month_day: 1,
        at_time: "09:00",
        timezone: "UTC",
        cron: "",
        interval_sec: 3600,
        trigger_kind: "",
        filter_json: &json!({}),
        next_wake_at: Some(past),
    };
    let interval = insert_goal_wake_source(&db.pool, &base).await.unwrap();
    insert_goal_wake_source(
        &db.pool,
        &InsertWakeSourceParams {
            kind: WAKE_SOURCE_TRIGGER,
            label: "CI fails",
            interval_sec: 0,
            trigger_kind: "pr_event",
            filter_json: &json!({"event_type": "ci_failed"}),
            next_wake_at: None,
            ..base.clone()
        },
    )
    .await
    .unwrap();
    // Intervals under five minutes are refused by the schema.
    assert!(
        insert_goal_wake_source(
            &db.pool,
            &InsertWakeSourceParams {
                interval_sec: 60,
                ..base.clone()
            },
        )
        .await
        .is_err()
    );
    assert_eq!(
        list_goal_wake_sources(&db.pool, goal.id)
            .await
            .unwrap()
            .len(),
        2
    );

    let mut tx = db.pool.begin().await.unwrap();
    let due = claim_due_goal_wake_sources(&mut *tx, 10).await.unwrap();
    assert_eq!(due.iter().map(|s| s.id).collect::<Vec<_>>(), [interval.id]);
    advance_goal_wake_source(
        &mut *tx,
        interval.id,
        Some(Utc::now() + Duration::hours(1)),
        true,
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    assert!(
        claim_due_goal_wake_sources(&db.pool, 10)
            .await
            .unwrap()
            .is_empty()
    );

    let triggers = list_trigger_wake_sources(&db.pool, ws, "pr_event")
        .await
        .unwrap();
    assert_eq!(triggers.len(), 1);
    assert_eq!(
        (triggers[0].goal_run_id, triggers[0].owner_id),
        (goal.id, user)
    );

    // A finished goal's sources go quiet.
    transition_goal_run_status(&db.pool, goal.id, "stopped", "", "", &json!([]))
        .await
        .unwrap();
    assert!(
        list_trigger_wake_sources(&db.pool, ws, "pr_event")
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn wake_events_dedup_queue_and_drain() {
    let db = match testdb::new().await {
        Ok(db) => db,
        Err(e) if e.is_skip() => return,
        Err(e) => panic!("{e}"),
    };
    let (ws, user, chat) = seed_chat(&db.pool).await;
    let goal = standing_goal(&db.pool, ws, chat, GOAL_STATUS_WAITING_WAKE).await;
    let payload = json!({"pr_number": 7});

    let first = insert_goal_wake_event(
        &db.pool,
        &event(goal.id, "ci:1", WAKE_OUTCOME_QUEUED, &payload),
    )
    .await
    .unwrap();
    assert!(first.is_some());
    // The same delivery again is a duplicate, whatever its outcome would be.
    assert!(
        insert_goal_wake_event(
            &db.pool,
            &event(goal.id, "ci:1", WAKE_OUTCOME_STARTED, &payload)
        )
        .await
        .unwrap()
        .is_none()
    );
    assert!(
        goal_wake_event_exists(&db.pool, goal.id, "ci:1")
            .await
            .unwrap()
    );
    // Empty keys never collide.
    for _ in 0..2 {
        insert_goal_wake_event(&db.pool, &event(goal.id, "", WAKE_OUTCOME_QUEUED, &payload))
            .await
            .unwrap()
            .unwrap();
    }

    assert_eq!(
        list_waiting_goals_with_queued_wakes(&db.pool, 10)
            .await
            .unwrap(),
        [(goal.id, ws)]
    );
    let drained = take_queued_goal_wake_events(&db.pool, goal.id)
        .await
        .unwrap();
    assert_eq!(drained.len(), 3);
    assert!(drained.iter().all(|e| e.outcome == WAKE_OUTCOME_STARTED));
    assert!(
        take_queued_goal_wake_events(&db.pool, goal.id)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        list_goal_wake_events(&db.pool, goal.id, 10)
            .await
            .unwrap()
            .len(),
        3
    );

    assert_eq!(
        list_standing_goal_runs(&db.pool, ws, user, false, 10)
            .await
            .unwrap()
            .iter()
            .map(|g| g.id)
            .collect::<Vec<_>>(),
        [goal.id]
    );

    let rolled = roll_goal_budget_period(&db.pool, goal.id, Utc::now())
        .await
        .unwrap();
    assert_eq!(rolled.period_spend_usd, 0.0);
}
