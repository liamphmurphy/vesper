//! Identity queries against a migrated clone (TEST_DATABASE_URL).

// Integration-test helpers outside #[test] fns may assert by panicking.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use chrono::{Duration, Utc};
use sqlx::PgPool;
use uuid::Uuid;
use vesper_db::identity;
use vesper_db::testdb::{self, TestDb};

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

async fn seed_user(pool: &PgPool, email: &str) -> Uuid {
    let ws: Uuid =
        sqlx::query_scalar("INSERT INTO workspaces (name, slug) VALUES ('W', $1) RETURNING id")
            .bind(format!("w-{}", Uuid::new_v4()))
            .fetch_one(pool)
            .await
            .unwrap();
    sqlx::query_scalar(
        "INSERT INTO users (workspace_id, name, email, initials, password_hash)
         VALUES ($1, 'Owner', $2, 'O', 'seeded-secret') RETURNING id",
    )
    .bind(ws)
    .bind(email)
    .fetch_one(pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn local_user_is_the_first_created() {
    let Some(db) = migrated().await else { return };
    assert_eq!(identity::get_local_user(&db.pool).await.unwrap(), None);
    assert_eq!(identity::count_workspaces(&db.pool).await.unwrap(), 0);
    let first = seed_user(&db.pool, "a@example.com").await;
    seed_user(&db.pool, "b@example.com").await;
    let u = identity::get_local_user(&db.pool).await.unwrap().unwrap();
    assert_eq!(u.id, first);
    assert_eq!(u.email, "a@example.com");
    assert_eq!(u.password_hash, "seeded-secret");
    assert!(u.extra_emails.is_empty());
    assert_eq!(
        (u.login, u.password_set_at, u.claimed_at),
        (None, None, None)
    );
    assert_eq!(identity::count_workspaces(&db.pool).await.unwrap(), 2);
    db.close().await;
}

#[tokio::test]
async fn sign_in_codes_are_single_use_and_expire() {
    let Some(db) = migrated().await else { return };
    let p = &db.pool;
    let live = [1u8; 32];
    let expired = [2u8; 32];
    identity::create_browser_sign_in_code(p, &live, Utc::now() + Duration::minutes(10))
        .await
        .unwrap();
    identity::create_browser_sign_in_code(p, &expired, Utc::now() - Duration::minutes(1))
        .await
        .unwrap();

    assert_eq!(
        identity::redeem_browser_sign_in_code(p, &expired)
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        identity::redeem_browser_sign_in_code(p, &live)
            .await
            .unwrap(),
        Some(live.to_vec())
    );
    assert_eq!(
        identity::redeem_browser_sign_in_code(p, &live)
            .await
            .unwrap(),
        None
    );

    identity::delete_expired_browser_sign_in_codes(p)
        .await
        .unwrap();
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM browser_sign_in_codes")
        .fetch_one(p)
        .await
        .unwrap();
    assert_eq!(left, 0);
    db.close().await;
}

#[tokio::test]
async fn sessions_validate_touch_count_and_revoke() {
    let Some(db) = migrated().await else { return };
    let p = &db.pool;
    let (a, b, old) = ([1u8; 32], [2u8; 32], [3u8; 32]);
    for t in [&a, &b] {
        identity::create_browser_session(p, t, Utc::now() + Duration::days(30))
            .await
            .unwrap();
    }
    identity::create_browser_session(p, &old, Utc::now() - Duration::seconds(1))
        .await
        .unwrap();

    assert_eq!(identity::count_browser_sessions(p).await.unwrap(), 2);
    assert!(
        identity::get_browser_session(p, &old)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        identity::get_browser_session(p, &[9u8; 32])
            .await
            .unwrap()
            .is_none()
    );

    sqlx::query("UPDATE browser_sessions SET last_used_at = now() - interval '1 hour'")
        .execute(p)
        .await
        .unwrap();
    let before = identity::get_browser_session(p, &a).await.unwrap().unwrap();
    assert_eq!(before.token_hash, a.to_vec());
    identity::touch_browser_session(p, &a).await.unwrap();
    let after = identity::get_browser_session(p, &a).await.unwrap().unwrap();
    assert!(after.last_used_at > before.last_used_at);

    identity::delete_browser_sessions_except(p, &a)
        .await
        .unwrap();
    assert!(
        identity::get_browser_session(p, &a)
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        identity::get_browser_session(p, &b)
            .await
            .unwrap()
            .is_none()
    );
    let total: i64 = sqlx::query_scalar("SELECT count(*) FROM browser_sessions")
        .fetch_one(p)
        .await
        .unwrap();
    assert_eq!(total, 1);
    db.close().await;
}

#[tokio::test]
async fn owner_password_setup_rules() {
    let Some(db) = migrated().await else { return };
    let p = &db.pool;
    let id = seed_user(p, "owner@example.com").await;

    // Change before any password is set matches nothing.
    assert!(
        identity::change_owner_password(p, id, Some("liam"), "h0")
            .await
            .unwrap()
            .is_none()
    );

    // Unclaimed: anyone may set it, which claims the instance.
    let u = identity::set_owner_password(p, id, Some("liam"), "h1", false)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(u.login.as_deref(), Some("liam"));
    assert_eq!(u.password_hash, "h1");
    assert!(u.password_set_at.is_some() && u.claimed_at.is_some());

    // Once set, setup matches nothing even when signed in.
    assert!(
        identity::set_owner_password(p, id, Some("x"), "h2", true)
            .await
            .unwrap()
            .is_none()
    );

    let changed = identity::change_owner_password(p, id, Some("liam2"), "h3")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(changed.login.as_deref(), Some("liam2"));
    assert_eq!(changed.password_hash, "h3");
    assert_eq!(changed.claimed_at, u.claimed_at);
    db.close().await;
}

#[tokio::test]
async fn claimed_passwordless_owner_needs_a_signed_in_browser() {
    let Some(db) = migrated().await else { return };
    let p = &db.pool;
    let id = seed_user(p, "owner@example.com").await;
    sqlx::query("UPDATE users SET claimed_at = now() - interval '1 day' WHERE id = $1")
        .bind(id)
        .execute(p)
        .await
        .unwrap();
    assert!(
        identity::set_owner_password(p, id, Some("liam"), "h", false)
            .await
            .unwrap()
            .is_none()
    );

    // Inside a transaction, as the password-change handler uses one.
    let mut tx = p.begin().await.unwrap();
    let u = identity::set_owner_password(&mut *tx, id, Some("liam"), "h", true)
        .await
        .unwrap()
        .unwrap();
    tx.commit().await.unwrap();
    assert!(u.claimed_at.unwrap() < u.password_set_at.unwrap());
    db.close().await;
}

#[tokio::test]
async fn get_user_is_scoped_to_its_workspace() {
    let Some(db) = migrated().await else { return };
    let p = &db.pool;
    let id = seed_user(p, "owner@example.com").await;
    let u = identity::get_local_user(p).await.unwrap().unwrap();
    assert_eq!(u.id, id);

    let found = identity::get_user(p, id, u.workspace_id).await.unwrap();
    assert_eq!(found.unwrap().email, "owner@example.com");
    // The same id under another workspace is not found.
    assert!(
        identity::get_user(p, id, Uuid::new_v4())
            .await
            .unwrap()
            .is_none()
    );
    db.close().await;
}
