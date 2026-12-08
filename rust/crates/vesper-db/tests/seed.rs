//! The first-workspace seed against a migrated clone (TEST_DATABASE_URL).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use vesper_db::testdb::{self, TestDb};
use vesper_db::{identity, seed};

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

fn fake_hash(password: &str) -> Result<String, std::convert::Infallible> {
    Ok(format!("hashed:{password}"))
}

#[tokio::test]
async fn seeds_one_workspace_user_and_persona_once() {
    let Some(db) = migrated().await else { return };
    let opts = seed::Options {
        user_name: "Liam Murphy".into(),
        ..Default::default()
    };
    assert!(seed::run(&db.pool, &opts, fake_hash).await.unwrap());

    let u = identity::get_local_user(&db.pool).await.unwrap().unwrap();
    assert_eq!(
        (u.name.as_str(), u.email.as_str(), u.initials.as_str()),
        ("Liam Murphy", "me@localhost", "LM")
    );
    assert_eq!(u.role_title, "");
    assert_eq!(u.avatar_color, None);
    // 24 random bytes, hex-encoded, then hashed.
    let secret = u.password_hash.strip_prefix("hashed:").unwrap();
    assert_eq!(secret.len(), 48);
    assert_eq!(
        (u.login, u.claimed_at, u.password_set_at),
        (None, None, None)
    );

    let (name, slug): (String, String) =
        sqlx::query_as("SELECT name, slug FROM workspaces WHERE id = $1")
            .bind(u.workspace_id)
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert_eq!((name.as_str(), slug.as_str()), ("My workspace", "default"));
    let personas: Vec<(String, bool)> =
        sqlx::query_as("SELECT name, is_default FROM personas WHERE user_id = $1")
            .bind(u.id)
            .fetch_all(&db.pool)
            .await
            .unwrap();
    assert_eq!(personas, vec![("Assistant".to_owned(), true)]);

    // A second start finds the workspace and leaves it alone, demo or not.
    let demo = seed::Options {
        demo: true,
        ..Default::default()
    };
    assert!(!seed::run(&db.pool, &demo, fake_hash).await.unwrap());
    assert!(!seed::run(&db.pool, &opts, fake_hash).await.unwrap());
    assert_eq!(identity::count_workspaces(&db.pool).await.unwrap(), 1);
    db.close().await;
}

#[tokio::test]
async fn defaults_and_demo_refusal() {
    let Some(db) = migrated().await else { return };
    let demo = seed::Options {
        demo: true,
        ..Default::default()
    };
    let err = seed::run(&db.pool, &demo, fake_hash).await.unwrap_err();
    assert!(err.to_string().contains("Phase 2"), "{err}");
    assert_eq!(identity::count_workspaces(&db.pool).await.unwrap(), 0);

    assert!(
        seed::run(&db.pool, &seed::Options::default(), fake_hash)
            .await
            .unwrap()
    );
    let u = identity::get_local_user(&db.pool).await.unwrap().unwrap();
    assert_eq!((u.name.as_str(), u.initials.as_str()), ("Local user", "LU"));
    db.close().await;
}
