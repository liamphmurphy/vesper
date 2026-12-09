//! DB-backed workspace secrets tests against a migrated clone (TEST_DATABASE_URL).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;

use base64::Engine as _;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_core::secrets::SecretBox;
use vesper_db::secrets::{Service, SetInput};
use vesper_db::testdb::{self, TestDb};

async fn migrated() -> Option<TestDb> {
    match testdb::new().await {
        Ok(db) => Some(db),
        Err(e) if e.is_skip() => None,
        Err(e) => panic!("{e}"),
    }
}

#[tokio::test]
async fn secrets_roundtrip_replace_list_and_delete() {
    let Some(db) = migrated().await else { return };
    let ws: Uuid =
        sqlx::query_scalar("INSERT INTO workspaces (name, slug) VALUES ('W', $1) RETURNING id")
            .bind(format!("w-{}", Uuid::new_v4()))
            .fetch_one(&db.pool)
            .await
            .unwrap();
    let user: Uuid = sqlx::query_scalar(
        "INSERT INTO users (workspace_id, name, email, initials, password_hash)
         VALUES ($1, 'Owner', $2, 'O', 'hash') RETURNING id",
    )
    .bind(ws)
    .bind(format!("u-{}@example.com", Uuid::new_v4()))
    .fetch_one(&db.pool)
    .await
    .unwrap();

    let key = base64::engine::general_purpose::STANDARD.encode([7u8; 32]);
    let sbox = Arc::new(SecretBox::new(&key).unwrap().unwrap());
    let svc = Service::new(db.pool.clone(), Some(sbox));

    let row = svc
        .set(
            ws,
            user,
            SetInput {
                name: "GIT:PAT".into(),
                value: "token-value-1".into(),
                grants_scope: String::new(),
            },
        )
        .await
        .unwrap();
    assert_eq!(row.name, "git:pat");
    assert_eq!(row.grants_scope.as_deref(), Some("repo:write"));
    assert!(svc.exists(ws, "git:pat").await.unwrap());
    assert_eq!(svc.reveal(ws, "git:pat").await.unwrap(), "token-value-1");

    svc.replace(ws, "git:pat", |cur| {
        assert_eq!(cur, "token-value-1");
        Some("token-value-2".into())
    })
    .await
    .unwrap();
    assert_eq!(svc.reveal(ws, "git:pat").await.unwrap(), "token-value-2");

    let listed = svc.list(ws).await.unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].name, "git:pat");
    assert!(listed[0].last_used_at.is_some());

    assert!(svc.delete(ws, row.id).await.unwrap());
    assert!(!svc.exists(ws, "git:pat").await.unwrap());
    assert!(matches!(
        svc.reveal(ws, "git:pat").await,
        Err(AppError::NotFound)
    ));
}

#[tokio::test]
async fn secrets_refuses_when_no_key() {
    let Some(db) = migrated().await else { return };
    let svc = Service::new(db.pool.clone(), None);
    let err = svc.reveal(Uuid::new_v4(), "git:pat").await.unwrap_err();
    assert!(matches!(err, AppError::NoSecretsKey(_)));
}
