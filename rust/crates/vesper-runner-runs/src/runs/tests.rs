use sqlx::PgPool;
use uuid::Uuid;
use vesper_db::testdb;

use super::*;

#[test]
fn truncate_counts_characters_and_marks_the_cut() {
    assert_eq!(truncate("héllo", 5), "héllo");
    assert_eq!(truncate("héllo wörld", 6), "héllo…");
    assert_eq!(truncate("", 3), "");
}

#[test]
fn chat_purposes_are_chat_and_space_coordinator() {
    assert!(is_chat_purpose(PURPOSE_CHAT));
    assert!(is_chat_purpose(PURPOSE_SPACE_COORDINATOR));
    assert!(!is_chat_purpose("workflow"));
}

async fn agent_status(pool: &PgPool, agent: Uuid) -> String {
    sqlx::query_scalar("SELECT status FROM agents WHERE id = $1")
        .bind(agent)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn add_run(pool: &PgPool, ws: Uuid, agent: Uuid, state: &str, purpose: &str) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO runs (workspace_id, agent_id, mode, state, resolved_spec, harness, model, purpose) \
         VALUES ($1, $2, 'managed', $3, '{}', 'claude-code', 'm', $4) RETURNING id",
    )
    .bind(ws)
    .bind(agent)
    .bind(state)
    .bind(purpose)
    .fetch_one(pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn recompute_agent_status_ranks_live_runs() {
    let db = match testdb::new().await {
        Ok(db) => db,
        Err(e) if e.is_skip() => return,
        Err(e) => panic!("{e}"),
    };
    let pool = db.pool.clone();
    vesper_db::seed::run(&pool, &vesper_db::seed::Options::default(), |p| {
        Ok::<_, std::convert::Infallible>(p.to_string())
    })
    .await
    .unwrap();
    let ws = vesper_db::identity::get_local_user(&pool)
        .await
        .unwrap()
        .unwrap()
        .workspace_id;
    let mut conn = pool.acquire().await.unwrap();
    let agent = crate::agents::assistant::ensure_assistant(&mut conn, ws)
        .await
        .unwrap()
        .id;

    recompute_agent_status(&mut conn, agent).await.unwrap();
    assert_eq!(agent_status(&pool, agent).await, "idle");

    // Neither a waiting chat nor a queued run makes the agent busy.
    add_run(&pool, ws, agent, "waiting", PURPOSE_CHAT).await;
    add_run(&pool, ws, agent, "queued", "workflow").await;
    recompute_agent_status(&mut conn, agent).await.unwrap();
    assert_eq!(agent_status(&pool, agent).await, "idle");

    add_run(&pool, ws, agent, "paused", "workflow").await;
    recompute_agent_status(&mut conn, agent).await.unwrap();
    assert_eq!(agent_status(&pool, agent).await, "waiting");

    add_run(&pool, ws, agent, "blocked", "workflow").await;
    recompute_agent_status(&mut conn, agent).await.unwrap();
    assert_eq!(agent_status(&pool, agent).await, "blocked");

    let running = add_run(&pool, ws, agent, "running", "workflow").await;
    recompute_agent_status(&mut conn, agent).await.unwrap();
    assert_eq!(agent_status(&pool, agent).await, "running");

    // Finished runs don't count.
    sqlx::query("UPDATE runs SET state = 'completed' WHERE id = $1")
        .bind(running)
        .execute(&pool)
        .await
        .unwrap();
    recompute_agent_status(&mut conn, agent).await.unwrap();
    assert_eq!(agent_status(&pool, agent).await, "blocked");
}
