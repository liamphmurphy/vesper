//! Shared fixture for the sheets tests: the Go `setupService` helper of
//! `service_test.go`, with a wiki service attached for Base bindings.

use std::sync::Arc;

use uuid::Uuid;
use vesper_core::blob;
use vesper_db::{identity, seed, testdb};

use super::Service;
use crate::{artifacts, wiki};

pub(crate) struct Env {
    pub db: testdb::TestDb,
    pub svc: Service,
    pub wiki: wiki::Service,
    pub ws: Uuid,
    pub me: Uuid,
    pub _dir: tempfile::TempDir,
}

impl Env {
    pub fn pool(&self) -> &sqlx::PgPool {
        &self.db.pool
    }
}

/// `None` when no test database is configured (the test is skipped).
pub(crate) async fn setup() -> Option<Env> {
    let db = match testdb::new().await {
        Ok(db) => db,
        Err(e) if e.is_skip() => return None,
        Err(e) => panic!("{e}"),
    };
    seed::run(&db.pool, &seed::Options::default(), |_| {
        Ok::<_, std::convert::Infallible>("test-hash".to_string())
    })
    .await
    .expect("seed");
    let u = identity::get_local_user(&db.pool)
        .await
        .expect("local user")
        .expect("seeded local user");
    let dir = tempfile::tempdir().expect("tempdir");
    let blobs = Arc::new(blob::Store::with_dir(
        dir.path(),
        vec!["artifacts".to_owned()],
    ));
    let arts = artifacts::Service {
        pool: db.pool.clone(),
        blobs: Some(blobs),
        bucket: "artifacts".to_owned(),
    };
    let wiki = wiki::Service::new(db.pool.clone(), arts);
    let mut svc = Service::new(db.pool.clone());
    svc.wiki = Some(wiki.clone());
    Some(Env {
        ws: u.workspace_id,
        me: u.id,
        wiki,
        svc,
        db,
        _dir: dir,
    })
}
