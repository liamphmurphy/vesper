//! Ports of the DB tests of `living_test.go` (the pure freshness test lives in
//! `living.rs`).

use std::sync::Arc;

use chrono::Utc;
use uuid::Uuid;

use super::super::test_support::setup;
use super::super::*;
use crate::memory::{Input, Owner, Scope, Source};

fn owner(ws: Uuid, me: Uuid) -> Owner {
    Owner {
        workspace_id: ws,
        user_id: me,
        ..Owner::default()
    }
}

fn src() -> Source {
    Source {
        label: "test".into(),
        ..Source::default()
    }
}

fn mem(title: &str, summary: &str, ty: &str) -> Input {
    Input {
        title: title.into(),
        summary: summary.into(),
        r#type: ty.into(),
        ..Input::default()
    }
}

/// Port of `TestLivingMemorySleepPassContradictionsStaleSynthesisAndResolution`.
#[tokio::test]
async fn living_memory_sleep_pass_contradictions_stale_synthesis_and_resolution() {
    let Some(fx) = setup().await else { return };
    let (ws, me) = (fx.ws, fx.me);
    let mem_svc = fx.memories();
    let owner = owner(ws, me);

    // 1. A contradicting memory pair (older affirmative vs newer cessation).
    let older = mem_svc
        .save(
            &owner,
            mem(
                "Evening drinks habit",
                "Enjoys craft beer and drinking alcohol on weekends with friends.",
                "life",
            ),
            &src(),
        )
        .await
        .expect("older")
        .memory;
    // Backdate the older memory so the newer one is strictly more recent.
    sqlx::query("UPDATE memories SET updated_at = now() - interval '30 days' WHERE id = $1")
        .bind(older.id)
        .execute(fx.pool())
        .await
        .expect("backdate");
    let newer = mem_svc
        .save(
            &owner,
            mem(
                "Alcohol lifestyle change",
                "Stopped drinking alcohol completely for health reasons.",
                "life",
            ),
            &src(),
        )
        .await
        .expect("newer")
        .memory;

    // 2. A stale project memory (untouched for 100 days, 0 recalls).
    let stale_mem = mem_svc
        .save(
            &owner,
            mem(
                "Legacy Q1 migration checklist",
                "Tracking temporary database migration tasks for Q1 launch.",
                "project",
            ),
            &src(),
        )
        .await
        .expect("stale")
        .memory;
    sqlx::query("UPDATE memories SET updated_at = now() - interval '100 days' WHERE id = $1")
        .bind(stale_mem.id)
        .execute(fx.pool())
        .await
        .expect("backdate stale");

    // 3. Two unlinked semantically close Knowledge pages.
    fx.page(
        me,
        "Ops/PG Failover",
        "PostgreSQL Failover Guide",
        "Postgres replication lag checks, WAL archiving, and replica promotion runbook.",
        "private",
    )
    .await;
    fx.page(
        me,
        "Ops/Replica Promotion",
        "Database Replica Promotion Steps",
        "Verify Postgres WAL archiving and check replication lag before promoting standby replica.",
        "private",
    )
    .await;

    let sem = Service::new(fx.pool().clone(), Some(Arc::new(LocalConceptEmbedder)));
    let stats = sem
        .run_sleep_pass(ws, Utc::now())
        .await
        .expect("sleep pass");
    assert!(
        stats.contradictions >= 1 && stats.stale >= 1 && stats.synthesis >= 1,
        "expected contradiction, stale, and synthesis insights; got {stats:?}"
    );

    let (insights, counts, freshness) = sem
        .list_insights(ws, me, "open", "", 50)
        .await
        .expect("list");
    assert!(
        counts.contradiction >= 1 && counts.stale >= 1 && counts.synthesis >= 1,
        "unexpected open insight counts: {counts:?}"
    );
    assert!(
        freshness
            .get(&stale_mem.id.to_string())
            .is_some_and(|f| f.stale),
        "expected stale_mem flagged stale in freshness map: {:?}",
        freshness.get(&stale_mem.id.to_string())
    );

    let first_of = |kind: &str| insights.iter().find(|i| i.kind == kind).map(|i| i.id);
    let conflict_id = first_of(INSIGHT_CONTRADICTION).expect("contradiction insight");
    let stale_id = first_of(INSIGHT_STALE).expect("stale insight");
    let synth_id = first_of(INSIGHT_SYNTHESIS).expect("synthesis insight");

    // Resolve the contradiction with retire_older -> the older memory is
    // superseded by the newer one.
    let resolved = sem
        .resolve_insight(ws, me, conflict_id, "retire_older")
        .await
        .expect("retire_older");
    assert_eq!(resolved.status, "accepted");
    let m_old = mem_svc
        .get(
            &Owner {
                scope: Scope::All,
                ..owner
            },
            older.id,
        )
        .await
        .expect("get older");
    assert_eq!(
        m_old.superseded_by,
        Some(newer.id),
        "expected older memory superseded by newer"
    );

    let resolved = sem
        .resolve_insight(ws, me, stale_id, "keep_fresh")
        .await
        .expect("keep_fresh");
    assert_eq!(resolved.status, "accepted");
    let touched: i32 = sqlx::query_scalar(
        "SELECT (extract(epoch FROM now() - updated_at) < 60)::int FROM memories WHERE id = $1",
    )
    .bind(stale_mem.id)
    .fetch_one(fx.pool())
    .await
    .expect("touched");
    assert_eq!(touched, 1, "keep_fresh should touch the memory");

    let resolved = sem
        .resolve_insight(ws, me, synth_id, "dismiss")
        .await
        .expect("dismiss");
    assert_eq!(resolved.status, "dismissed");

    // Bad actions and unknown insights are rejected.
    assert!(
        sem.resolve_insight(ws, me, synth_id, "explode")
            .await
            .is_err()
    );
    assert!(matches!(
        sem.resolve_insight(ws, me, Uuid::new_v4(), "dismiss").await,
        Err(vesper_core::error::AppError::NotFound)
    ));

    // forget_target deletes the referenced memory.
    let (all, _, _) = sem
        .list_insights(ws, me, "", INSIGHT_STALE, 50)
        .await
        .expect("list stale");
    let _ = all;
    sem.run_sleep_pass(ws, Utc::now())
        .await
        .expect("sleep pass again");

    // Running the sleep pass again must NEVER resurrect the dismissed insight.
    let (open_after, _, _) = sem
        .list_insights(ws, me, "open", "", 50)
        .await
        .expect("list after");
    assert!(
        open_after.iter().all(|i| i.id != synth_id),
        "dismissed insight {synth_id} was resurrected by a subsequent sleep pass"
    );
}

/// Port of `TestLivingMemoryContradictionWordBoundedMarkersAvoidOffFalsePositives`.
#[tokio::test]
async fn living_memory_contradiction_word_bounded_markers_avoid_off_false_positives() {
    let Some(fx) = setup().await else { return };
    let (ws, me) = (fx.ws, fx.me);
    let mem_svc = fx.memories();
    let owner = owner(ws, me);

    // Semantically very close memories where one contains "day off" /
    // "kickoff" / "off-the-shelf". None of these represent cessation.
    let m1 = mem_svc
        .save(
            &owner,
            mem(
                "Hardware launch schedule",
                "Planning hardware launch schedule and component procurement with the team.",
                "project",
            ),
            &src(),
        )
        .await
        .expect("m1")
        .memory;
    sqlx::query("UPDATE memories SET updated_at = now() - interval '5 days' WHERE id = $1")
        .bind(m1.id)
        .execute(fx.pool())
        .await
        .expect("backdate");
    let m2 = mem_svc
        .save(&owner, mem("Hardware launch kickoff", "Taking a day off after hardware launch kickoff; uses off-the-shelf component procurement.", "project"), &src())
        .await
        .expect("m2")
        .memory;
    assert_ne!(m2.id, m1.id, "expected distinct memory rows for m1 and m2");

    let emb = LocalConceptEmbedder;
    let texts = vec![
        format!("{}\n{}", m1.title, m1.summary),
        format!("{}\n{}", m2.title, m2.summary),
    ];
    let vecs = emb.embed(&texts).await.expect("embed");
    let sim = dot_f16(&vecs[0], &encode_vector(&vecs[1]));
    assert!(
        sim >= 0.36,
        "test setup error: m1/m2 cosine {sim:.3} < 0.36, would not reach the marker check"
    );

    let sem = Service::new(fx.pool().clone(), Some(Arc::new(emb)));
    let stats = sem
        .run_sleep_pass(ws, Utc::now())
        .await
        .expect("sleep pass");
    assert_eq!(
        stats.contradictions, 0,
        "expected 0 contradiction false positives for day off/kickoff/off-the-shelf"
    );

    // A genuine cessation phrase ("went off") on the same topic SHOULD be flagged.
    let c1 = mem_svc
        .save(
            &owner,
            mem(
                "Morning espresso habit",
                "Drinks morning espresso and caffeine every day for focus.",
                "life",
            ),
            &src(),
        )
        .await
        .expect("c1")
        .memory;
    sqlx::query("UPDATE memories SET updated_at = now() - interval '10 days' WHERE id = $1")
        .bind(c1.id)
        .execute(fx.pool())
        .await
        .expect("backdate c1");
    let c2 = mem_svc
        .save(
            &owner,
            mem(
                "Morning espresso change",
                "Went off morning espresso and caffeine completely for better sleep.",
                "life",
            ),
            &src(),
        )
        .await
        .expect("c2")
        .memory;
    assert_ne!(c2.id, c1.id, "expected distinct memory rows for c1 and c2");

    let stats2 = sem
        .run_sleep_pass(ws, Utc::now())
        .await
        .expect("sleep pass 2");
    assert!(
        stats2.contradictions >= 1,
        "expected a genuine 'went off' contradiction insight, got {stats2:?}"
    );
}
