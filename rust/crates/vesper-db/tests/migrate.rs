//! Migrator behaviour against a real Postgres (TEST_DATABASE_URL).

// Integration-test helpers outside #[test] fns may assert by panicking.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use vesper_db::migrate::{MIGRATIONS, VERSION_TABLE};
use vesper_db::testdb::{self, TestDb};

/// An empty database, or `None` when the test should skip.
async fn unmigrated() -> Option<TestDb> {
    match testdb::new_unmigrated().await {
        Ok(db) => Some(db),
        Err(e) if e.is_skip() => {
            eprintln!("skipping: {e}");
            None
        }
        Err(e) => panic!("{e}"),
    }
}

/// A migrated clone, or `None` when the test should skip.
async fn migrated() -> Option<TestDb> {
    match testdb::new().await {
        Ok(db) => Some(db),
        Err(e) if e.is_skip() => {
            eprintln!("skipping: {e}");
            None
        }
        Err(e) => panic!("{e}"),
    }
}

async fn goose_rows(db: &TestDb) -> Vec<(i64, bool)> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT version_id, is_applied FROM {VERSION_TABLE} ORDER BY id"
    )))
    .fetch_all(&db.pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn migrates_empty_database_to_latest_and_is_idempotent() {
    let Some(db) = unmigrated().await else { return };
    vesper_db::migrate(&db.pool, &db.url).await.unwrap();
    assert_eq!(
        vesper_db::version(&db.pool).await.unwrap(),
        vesper_db::latest_version()
    );

    // goose's bookkeeping: the initial (0, true) row, then one per file.
    let rows = goose_rows(&db).await;
    let mut want = vec![(0, true)];
    want.extend(MIGRATIONS.iter().map(|m| (m.version, true)));
    assert_eq!(rows, want);

    // River is dropped: the runner never creates its tables.
    let river: i64 =
        sqlx::query_scalar("SELECT count(*) FROM pg_tables WHERE tablename LIKE 'river%'")
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert_eq!(river, 0);

    // Re-running applies nothing and adds no rows.
    vesper_db::migrate(&db.pool, &db.url).await.unwrap();
    assert_eq!(goose_rows(&db).await, want);
    db.close().await;
}

#[tokio::test]
async fn version_creates_goose_table_on_a_fresh_database() {
    let Some(db) = unmigrated().await else { return };
    assert_eq!(vesper_db::version(&db.pool).await.unwrap(), 0);
    assert_eq!(goose_rows(&db).await, vec![(0, true)]);
    db.close().await;
}

#[tokio::test]
async fn migrate_to_stops_at_the_version_then_migrate_finishes() {
    let Some(db) = unmigrated().await else { return };
    let mid = MIGRATIONS[MIGRATIONS.len() / 2].version;
    vesper_db::migrate_to(&db.pool, mid).await.unwrap();
    assert_eq!(vesper_db::version(&db.pool).await.unwrap(), mid);
    let rows = goose_rows(&db).await;
    assert_eq!(rows.last(), Some(&(mid, true)));
    assert!(rows.iter().all(|(v, _)| *v <= mid));

    // Again is a no-op.
    vesper_db::migrate_to(&db.pool, mid).await.unwrap();
    assert_eq!(goose_rows(&db).await, rows);

    vesper_db::migrate(&db.pool, &db.url).await.unwrap();
    assert_eq!(
        vesper_db::version(&db.pool).await.unwrap(),
        vesper_db::latest_version()
    );
    db.close().await;
}

#[tokio::test]
async fn missing_older_migration_is_an_error_like_goose() {
    let Some(db) = unmigrated().await else { return };
    let mid = MIGRATIONS[MIGRATIONS.len() / 2].version;
    let older = MIGRATIONS[MIGRATIONS.len() / 4].version;
    vesper_db::migrate_to(&db.pool, mid).await.unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "DELETE FROM {VERSION_TABLE} WHERE version_id = $1"
    )))
    .bind(older)
    .execute(&db.pool)
    .await
    .unwrap();
    let err = vesper_db::migrate_to(&db.pool, i64::MAX)
        .await
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("found 1 missing migrations before current version"),
        "{err}"
    );
    assert!(err.contains(&format!("version {older}:")), "{err}");
    db.close().await;
}

#[tokio::test]
async fn version_skips_rolled_back_rows() {
    let Some(db) = migrated().await else { return };
    let latest = vesper_db::latest_version();
    let prev = MIGRATIONS[MIGRATIONS.len() - 2].version;
    // goose down records the rollback by deleting the row; an is_applied =
    // false row (older goose) must also hide the version.
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "INSERT INTO {VERSION_TABLE} (version_id, is_applied) VALUES ($1, false)"
    )))
    .bind(latest)
    .execute(&db.pool)
    .await
    .unwrap();
    assert_eq!(vesper_db::version(&db.pool).await.unwrap(), prev);
    db.close().await;
}

#[tokio::test]
async fn concurrent_migrations_serialize_on_the_goose_lock() {
    let Some(db) = unmigrated().await else { return };
    let (a, b) = tokio::join!(
        vesper_db::migrate(&db.pool, &db.url),
        vesper_db::migrate(&db.pool, &db.url)
    );
    a.unwrap();
    b.unwrap();
    assert_eq!(goose_rows(&db).await.len(), MIGRATIONS.len() + 1);
    db.close().await;
}

#[tokio::test]
async fn read_only_role_can_read_allowlisted_columns_only() {
    let Some(db) = migrated().await else { return };
    let granted = |table: &'static str, column: &'static str| {
        let pool = db.pool.clone();
        async move {
            sqlx::query_scalar::<_, bool>("SELECT has_column_privilege($1, $2, $3, 'SELECT')")
                .bind(vesper_db::READ_ONLY_ROLE)
                .bind(format!("public.{table}"))
                .bind(column)
                .fetch_one(&pool)
                .await
                .unwrap()
        }
    };
    assert!(granted("users", "email").await);
    assert!(!granted("users", "password_hash").await);
    assert!(!granted("browser_sessions", "token_hash").await);
    db.close().await;
}

// 00302 turns optional features off by default, but an existing workspace
// keeps on whatever it already has data for, so upgrading hides nothing
// anyone uses; a workspace with none of it gets nothing on.
#[tokio::test]
async fn optional_features_stay_on_where_a_workspace_uses_them() {
    let Some(db) = unmigrated().await else { return };
    vesper_db::migrate_to(&db.pool, 301).await.unwrap();
    let workspace = |slug: &'static str| {
        let pool = db.pool.clone();
        async move {
            let ws: uuid::Uuid = sqlx::query_scalar(
                "INSERT INTO workspaces (name, slug) VALUES ($1, $1) RETURNING id",
            )
            .bind(slug)
            .fetch_one(&pool)
            .await
            .unwrap();
            let user: uuid::Uuid = sqlx::query_scalar(
                "INSERT INTO users (workspace_id, name, email, initials, role_title, password_hash)
                 VALUES ($1, $2, $2 || '@example.test', 'T', '', '') RETURNING id",
            )
            .bind(ws)
            .bind(slug)
            .fetch_one(&pool)
            .await
            .unwrap();
            (ws, user)
        }
    };
    let (recording, user) = workspace("recording").await;
    sqlx::query(
        "INSERT INTO meeting_recordings (workspace_id, user_id, title) VALUES ($1, $2, 'Sync')",
    )
    .bind(recording)
    .bind(user)
    .execute(&db.pool)
    .await
    .unwrap();
    let (http, user) = workspace("http").await;
    sqlx::query("INSERT INTO http_workspaces (workspace_id, user_id, name) VALUES ($1, $2, 'API')")
        .bind(http)
        .bind(user)
        .execute(&db.pool)
        .await
        .unwrap();
    let (fresh, _) = workspace("fresh").await;

    vesper_db::migrate_to(&db.pool, i64::MAX).await.unwrap();
    let enabled = |ws: uuid::Uuid| {
        let pool = db.pool.clone();
        async move {
            sqlx::query_scalar::<_, Vec<String>>(
                "SELECT enabled_features FROM workspaces WHERE id = $1",
            )
            .bind(ws)
            .fetch_one(&pool)
            .await
            .unwrap()
        }
    };
    assert_eq!(enabled(recording).await, ["recorder"]);
    assert_eq!(enabled(http).await, ["http"]);
    assert!(enabled(fresh).await.is_empty());
    db.close().await;
}

#[tokio::test]
async fn backfill_rule_summaries_rewrites_rule_previews_and_is_idempotent() {
    let Some(db) = migrated().await else { return };
    vesper_db::seed::run(&db.pool, &vesper_db::seed::Options::default(), |_| {
        Ok::<_, std::convert::Infallible>("test-hash".to_owned())
    })
    .await
    .unwrap();
    let me = vesper_db::identity::get_local_user(&db.pool)
        .await
        .unwrap()
        .unwrap();

    let old_ts = chrono::DateTime::from_timestamp(1_700_000_000, 0).unwrap();
    let art_id: uuid::Uuid = sqlx::query_scalar(
        "INSERT INTO artifacts (workspace_id, type, title, path, summary, audience, author_type, author_id, created_at)
         VALUES ($1, 'note', 'Rule Page', 'Rule Page', '---', 'shared', 'user', $2, $3)
         RETURNING id",
    )
    .bind(me.workspace_id)
    .bind(me.id)
    .bind(old_ts)
    .fetch_one(&db.pool)
    .await
    .unwrap();

    let ver_id: uuid::Uuid = sqlx::query_scalar(
        "INSERT INTO artifact_versions (artifact_id, seq, label, body_md, created_by_type, created_by_id)
         VALUES ($1, 1, 'v1', $2, 'user', $3)
         RETURNING id",
    )
    .bind(art_id)
    .bind("---\ntags: [ops]\n---\n\n# Heading\n\n---\n\nReal summary sentence.")
    .bind(me.id)
    .fetch_one(&db.pool)
    .await
    .unwrap();

    sqlx::query("UPDATE artifacts SET current_version_id = $2, summary = '---', updated_at = $3 WHERE id = $1")
        .bind(art_id)
        .bind(ver_id)
        .bind(old_ts)
        .execute(&db.pool)
        .await
        .unwrap();

    vesper_db::migrate::run(&db.pool, &db.url).await.unwrap();

    let (summary, updated_at): (String, chrono::DateTime<chrono::Utc>) =
        sqlx::query_as("SELECT summary, updated_at FROM artifacts WHERE id = $1")
            .bind(art_id)
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert_eq!(summary, "Real summary sentence.");
    assert_eq!(updated_at, old_ts + chrono::Duration::microseconds(1));

    // Re-running is a no-op (updated_at does not advance again).
    vesper_db::migrate::run(&db.pool, &db.url).await.unwrap();
    let updated_after: chrono::DateTime<chrono::Utc> =
        sqlx::query_scalar("SELECT updated_at FROM artifacts WHERE id = $1")
            .bind(art_id)
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert_eq!(updated_after, updated_at);
    db.close().await;
}

#[tokio::test]
async fn backfill_knowledge_indexes_unindexed_doc_pages_and_is_idempotent() {
    let Some(db) = migrated().await else { return };
    vesper_db::seed::run(&db.pool, &vesper_db::seed::Options::default(), |_| {
        Ok::<_, std::convert::Infallible>("test-hash".to_owned())
    })
    .await
    .unwrap();
    let me = vesper_db::identity::get_local_user(&db.pool)
        .await
        .unwrap()
        .unwrap();

    let agent_id: uuid::Uuid = sqlx::query_scalar(
        "INSERT INTO agents (workspace_id, name, handle)
         VALUES ($1, 'Atlas', 'atlas') RETURNING id",
    )
    .bind(me.workspace_id)
    .fetch_one(&db.pool)
    .await
    .unwrap();

    let chat_id: uuid::Uuid = sqlx::query_scalar(
        "INSERT INTO chat_sessions (workspace_id, title, created_by, agent_id, harness, model)
         VALUES ($1, 'Canvas Chat', $2, $3, 'codex', 'test') RETURNING id",
    )
    .bind(me.workspace_id)
    .bind(me.id)
    .bind(agent_id)
    .fetch_one(&db.pool)
    .await
    .unwrap();

    let orig_ts = chrono::DateTime::from_timestamp(1_710_000_000, 0).unwrap();
    let canvas_id: uuid::Uuid = sqlx::query_scalar(
        "INSERT INTO chat_canvases (session_id, title, kind, created_at, updated_at)
         VALUES ($1, 'Migrated Note', 'text', $2, $2) RETURNING id",
    )
    .bind(chat_id)
    .bind(orig_ts)
    .fetch_one(&db.pool)
    .await
    .unwrap();

    let canvas_ver_id: uuid::Uuid = sqlx::query_scalar(
        "INSERT INTO chat_canvas_versions (canvas_id, seq, body, author_type, author_id)
         VALUES ($1, 1, '# Intro\n\nSee [[@atlas]] #ops', 'user', $2) RETURNING id",
    )
    .bind(canvas_id)
    .bind(me.id)
    .fetch_one(&db.pool)
    .await
    .unwrap();

    let art_id: uuid::Uuid = sqlx::query_scalar(
        "INSERT INTO artifacts (workspace_id, type, title, path, summary, audience, owner_user_id, author_type, author_id, chat_session_id)
         VALUES ($1, 'note', 'Migrated Note', 'Migrated Note', '', 'private', $2, 'user', $2, $3)
         RETURNING id",
    )
    .bind(me.workspace_id)
    .bind(me.id)
    .bind(chat_id)
    .fetch_one(&db.pool)
    .await
    .unwrap();

    let v1_id: uuid::Uuid = sqlx::query_scalar(
        "INSERT INTO artifact_versions (artifact_id, seq, label, body_md, created_by_type, created_by_id, state, source_canvas_version_id)
         VALUES ($1, 1, 'v1', '# Intro\n\nSee [[@atlas]] #ops', 'user', $2, 'published', $3)
         RETURNING id",
    )
    .bind(art_id)
    .bind(me.id)
    .bind(canvas_ver_id)
    .fetch_one(&db.pool)
    .await
    .unwrap();

    let v2_id: uuid::Uuid = sqlx::query_scalar(
        "INSERT INTO artifact_versions (artifact_id, seq, label, body_md, note, created_by_type, created_by_id, state, changes)
         VALUES ($1, 2, 'suggestion', '# Intro\n\nSee [[@atlas]] #ops\nExtra line', 'add detail', 'agent', $2, 'suggested', '[]'::jsonb)
         RETURNING id",
    )
    .bind(art_id)
    .bind(agent_id)
    .fetch_one(&db.pool)
    .await
    .unwrap();

    sqlx::query("UPDATE artifacts SET current_version_id = $2 WHERE id = $1")
        .bind(art_id)
        .bind(v1_id)
        .execute(&db.pool)
        .await
        .unwrap();

    sqlx::query(
        "INSERT INTO doc_page_redirects (canvas_id, artifact_id, indexed, merged, migration_seq)
         VALUES ($1, $2, false, false, 1)",
    )
    .bind(canvas_id)
    .bind(art_id)
    .execute(&db.pool)
    .await
    .unwrap();

    vesper_db::migrate::run(&db.pool, &db.url).await.unwrap();

    let indexed: bool =
        sqlx::query_scalar("SELECT indexed FROM doc_page_redirects WHERE artifact_id = $1")
            .bind(art_id)
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert!(indexed);

    let sections: Vec<(String, String)> = sqlx::query_as(
        "SELECT anchor, heading FROM artifact_sections WHERE version_id = $1 ORDER BY position",
    )
    .bind(v1_id)
    .fetch_all(&db.pool)
    .await
    .unwrap();
    assert_eq!(sections, vec![("intro".to_owned(), "Intro".to_owned())]);

    let tags: Vec<String> =
        sqlx::query_scalar("SELECT tag FROM page_tags WHERE artifact_id = $1 ORDER BY tag")
            .bind(art_id)
            .fetch_all(&db.pool)
            .await
            .unwrap();
    assert_eq!(tags, vec!["ops".to_owned()]);

    let links: Vec<(String, Option<uuid::Uuid>)> =
        sqlx::query_as("SELECT target_kind, target_id FROM knowledge_links WHERE source_id = $1")
            .bind(art_id)
            .fetch_all(&db.pool)
            .await
            .unwrap();
    assert_eq!(links, vec![("agent".to_owned(), Some(agent_id))]);

    let (changes, review_state): (serde_json::Value, Option<String>) =
        sqlx::query_as("SELECT changes, review_state FROM artifact_versions WHERE id = $1")
            .bind(v2_id)
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert_eq!(review_state.as_deref(), Some("pending"));
    assert!(!changes.as_array().unwrap().is_empty());

    let (created_at, updated_at): (chrono::DateTime<chrono::Utc>, chrono::DateTime<chrono::Utc>) =
        sqlx::query_as("SELECT created_at, updated_at FROM artifacts WHERE id = $1")
            .bind(art_id)
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert_eq!(created_at, orig_ts);
    assert_eq!(updated_at, orig_ts);

    // Re-running is idempotent (no duplicate sections or errors).
    vesper_db::migrate::run(&db.pool, &db.url).await.unwrap();
    let sec_count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM artifact_sections WHERE version_id = $1")
            .bind(v1_id)
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert_eq!(sec_count, 1);
    db.close().await;
}
