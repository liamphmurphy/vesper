//! The host may be browsing a different cluster. Only add activity from
//! this server after matching its downward-API identity to the selected pod.
use super::*;
use sha2::{Digest, Sha256};

#[derive(Serialize)]
pub(super) struct Activity {
    importing: bool,
    #[serde(flatten)]
    counts: Option<Counts>,
}

#[derive(Serialize)]
struct Counts {
    schema_version: i64,
    turns: i64,
    background_runs: i64,
    workflows: i64,
    scheduled_tasks: i64,
}

pub(super) fn same_pod(local: Option<&str>, selected: Option<&str>) -> bool {
    local.is_some_and(|id| {
        !id.is_empty() && selected == Some(hex::encode(Sha256::digest(id)).as_str())
    })
}

pub(super) async fn activity(pool: &sqlx::PgPool, ws: Uuid, importing: bool) -> Option<Activity> {
    read_activity(pool, Some(ws), importing).await
}

// Instance-wide counts never leave this process. Require positive evidence
// that every workspace is idle at both preparation and acceptance.
pub(super) async fn idle_schema(state: &AppState) -> Option<u32> {
    let c = read_activity(&state.pool, None, state.is_migration_commit_in_flight())
        .await?
        .counts?;
    if state.is_migration_commit_in_flight()
        || [c.turns, c.background_runs, c.workflows, c.scheduled_tasks]
            .iter()
            .any(|v| *v != 0)
    {
        return None;
    }
    u32::try_from(c.schema_version).ok().filter(|v| *v > 0)
}

async fn read_activity(pool: &sqlx::PgPool, ws: Option<Uuid>, importing: bool) -> Option<Activity> {
    // An import may hold exclusive locks. Don't queue behind it or delay a
    // Helm preview when the instance database is unavailable.
    if importing {
        return Some(Activity {
            importing,
            counts: None,
        });
    }
    let query = sqlx::query_as::<_, (i64, i64, i64, i64, i64)>(
        "SELECT
          (SELECT coalesce(max(version_id),0) FROM
            (SELECT DISTINCT ON (version_id) version_id, is_applied
             FROM goose_db_version ORDER BY version_id, id DESC) latest WHERE is_applied),
          (SELECT count(*) FROM run_turns t JOIN runs r ON t.run_id = r.id
           WHERE ($1::uuid IS NULL OR r.workspace_id=$1) AND t.status IN ('pending','running')),
          (SELECT count(*) FROM runs WHERE ($1::uuid IS NULL OR workspace_id=$1) AND state IN ('starting','running')
           AND purpose NOT IN ('chat','space_coordinator')),
          (SELECT count(*) FROM workflow_runs WHERE ($1::uuid IS NULL OR workspace_id=$1) AND state='running'),
          (SELECT count(*) FROM scheduled_task_runs r JOIN scheduled_tasks t ON t.id=r.task_id
           WHERE ($1::uuid IS NULL OR t.workspace_id=$1) AND r.state='running')",
    )
    .bind(ws)
    .fetch_one(pool);
    let (schema_version, turns, background_runs, workflows, scheduled_tasks) =
        tokio::time::timeout(Duration::from_secs(2), query)
            .await
            .ok()?
            .ok()?;
    Some(Activity {
        importing,
        counts: Some(Counts {
            schema_version,
            turns,
            background_runs,
            workflows,
            scheduled_tasks,
        }),
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn activities_require_a_matching_pod() {
        let digest = hex::encode(Sha256::digest("pod"));
        assert!(same_pod(Some("pod"), Some(&digest)));
        assert!(!same_pod(None, None));
        assert!(!same_pod(Some("other"), Some(&digest)));
    }

    #[tokio::test]
    async fn reads_current_schema_and_workspace_activity() {
        let db = match vesper_db::testdb::new().await {
            Ok(db) => db,
            Err(e) if e.is_skip() => return,
            Err(e) => panic!("testdb: {e}"),
        };
        let ws = Uuid::now_v7();
        let snapshot = activity(&db.pool, ws, false).await.unwrap().counts.unwrap();
        assert_eq!(snapshot.schema_version, vesper_db::latest_version());
        assert_eq!(
            snapshot.turns
                + snapshot.workflows
                + snapshot.scheduled_tasks
                + snapshot.background_runs,
            0
        );
        assert!(activity(&db.pool, ws, true).await.unwrap().importing);
        let global = read_activity(&db.pool, None, false)
            .await
            .unwrap()
            .counts
            .unwrap();
        assert_eq!(global.schema_version, snapshot.schema_version);
        db.close().await;
    }
}
