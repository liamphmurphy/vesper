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
    sqlx::query_as(&format!(
        "SELECT version_id, is_applied FROM {VERSION_TABLE} ORDER BY id"
    ))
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
    sqlx::query(&format!(
        "DELETE FROM {VERSION_TABLE} WHERE version_id = $1"
    ))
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
    sqlx::query(&format!(
        "INSERT INTO {VERSION_TABLE} (version_id, is_applied) VALUES ($1, false)"
    ))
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
