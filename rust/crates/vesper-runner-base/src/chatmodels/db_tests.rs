//! Database tests for plan listings.
//!
//! The secrets service isn't ported, so [`TestSecrets`] stores secrets with
//! [`SecretBox`] and the `secrets` table
//! (seal bound to the secret's name, `UpsertSecret`, `FindSecret` +
//! `TouchSecret` on reveal).

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::future::BoxFuture;
use rand::Rng as _;
use sqlx::PgPool;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_core::secrets::SecretBox;
use vesper_db::testdb;
use vesper_harness::agentdef::HARNESS_CLAUDE_CODE;

use super::store::{self, HarnessModelListing};
use super::tests::{discover_fn, model};
use super::*;

// Split so the repository secret scanner doesn't flag this fake token.
const TEST_OAUTH: &str = concat!("sk-", "ant-oat01-abcdefghijklmnopqrstuvwxyz");
const TEST_RUNNER: &str = "test-runner";
const CC: &str = HARNESS_CLAUDE_CODE;

struct TestSecrets {
    pool: PgPool,
    secret_box: SecretBox,
}

impl SecretReader for TestSecrets {
    fn reveal<'a>(&'a self, ws: Uuid, name: &'a str) -> BoxFuture<'a, Result<String, AppError>> {
        Box::pin(async move {
            let row: Option<(Uuid, Vec<u8>, Vec<u8>)> = sqlx::query_as(
                "SELECT id, nonce, ciphertext FROM secrets WHERE workspace_id = $1 AND name = $2 LIMIT 1",
            )
            .bind(ws)
            .bind(name)
            .fetch_optional(&self.pool)
            .await
            .map_err(AppError::internal)?;
            let (id, nonce, ct) = row.ok_or(AppError::NotFound)?;
            let pt = self.secret_box.open(ws, name, &nonce, &ct)?;
            sqlx::query("UPDATE secrets SET last_used_at = now() WHERE id = $1")
                .bind(id)
                .execute(&self.pool)
                .await
                .map_err(AppError::internal)?;
            Ok(String::from_utf8_lossy(&pt).into_owned())
        })
    }
}

struct Env {
    _db: testdb::TestDb,
    pool: PgPool,
    secrets: Arc<TestSecrets>,
    ws: Uuid,
    me: Uuid,
}

async fn env() -> Option<Env> {
    let db = match testdb::new().await {
        Ok(db) => db,
        Err(e) if e.is_skip() => return None,
        Err(e) => panic!("{e}"),
    };
    let pool = db.pool.clone();
    vesper_db::seed::run(&pool, &vesper_db::seed::Options::default(), |p| {
        Ok::<_, std::convert::Infallible>(p.to_string())
    })
    .await
    .unwrap();
    let me = vesper_db::identity::get_local_user(&pool)
        .await
        .unwrap()
        .unwrap();
    let mut key = [0u8; 32];
    rand::rng().fill_bytes(&mut key);
    use base64::Engine as _;
    let b64 = base64::engine::general_purpose::STANDARD.encode(key);
    let secret_box = SecretBox::new(&b64).unwrap().unwrap();
    Some(Env {
        _db: db,
        secrets: Arc::new(TestSecrets {
            pool: pool.clone(),
            secret_box,
        }),
        pool,
        ws: me.workspace_id,
        me: me.id,
    })
}

impl Env {
    async fn set_secret(&self, name: &str, value: &str) {
        let sealed = self
            .secrets
            .secret_box
            .seal(self.ws, name, value.as_bytes())
            .unwrap();
        sqlx::query(
            "INSERT INTO secrets (id, workspace_id, name, grants_scope, nonce, ciphertext, created_by_user_id)
             VALUES ($1, $2, $3, NULL, $4, $5, $6)
             ON CONFLICT (workspace_id, name) DO UPDATE
             SET grants_scope = EXCLUDED.grants_scope, nonce = EXCLUDED.nonce, ciphertext = EXCLUDED.ciphertext,
                 created_by_user_id = EXCLUDED.created_by_user_id",
        )
        .bind(Uuid::now_v7())
        .bind(self.ws)
        .bind(name)
        .bind(&sealed.nonce)
        .bind(&sealed.ciphertext)
        .bind(self.me)
        .execute(&self.pool)
        .await
        .unwrap();
    }

    async fn version(&self) -> String {
        store::secret_version(&self.pool, self.ws, key_secret(CC))
            .await
            .unwrap()
            .unwrap()
    }

    async fn row(&self) -> HarnessModelListing {
        store::get_model_listing(&self.pool, self.ws, CC)
            .await
            .unwrap()
            .unwrap()
    }

    async fn request(&self) {
        let v = self.version().await;
        store::request_model_listing(&self.pool, self.ws, CC, &v)
            .await
            .unwrap();
    }

    /// Plays the runner: claims the queued request and finishes it.
    async fn runner(&self, models: &[Model], failure: &str) -> HarnessModelListing {
        let l = store::claim_model_listing(&self.pool, Some(TEST_RUNNER))
            .await
            .unwrap()
            .unwrap();
        if !failure.is_empty() {
            store::fail_model_listing(&self.pool, l.claim_id, failure)
                .await
                .unwrap();
            return l;
        }
        let b = serde_json::to_value(models).unwrap();
        let n = store::finish_model_listing(&self.pool, l.claim_id, &b)
            .await
            .unwrap();
        assert_eq!(n, 1, "finish");
        l
    }

    fn quick(&self) -> QueuedListings {
        QueuedListings {
            wait: Duration::from_millis(300),
            poll: Duration::from_millis(10),
            ..QueuedListings::new(self.pool.clone())
        }
    }

    fn query(&self, wait: bool) -> PlanQuery {
        PlanQuery {
            ws: self.ws,
            harness: CC.into(),
            wait,
            current_login_only: false,
            force_refresh: false,
        }
    }

    fn force(&self) -> PlanQuery {
        PlanQuery {
            force_refresh: true,
            ..self.query(true)
        }
    }

    fn strict(&self, wait: bool) -> PlanQuery {
        PlanQuery {
            current_login_only: true,
            ..self.query(wait)
        }
    }

    fn catalog(&self, l: QueuedListings) -> Catalog {
        Catalog {
            require_key: true,
            secrets: Some(self.secrets.clone()),
            plan_models: Some(Arc::new(l).plan_models_fn()),
            ..Catalog::default()
        }
    }

    async fn list(&self, cat: &Catalog) -> Vec<Harness> {
        let mut conn = self.pool.acquire().await.unwrap();
        cat.list(Some(&mut conn), self.ws).await.unwrap()
    }
}

fn opus() -> Vec<Model> {
    vec![model("opus", true, &[])]
}

#[tokio::test]
async fn queued_listings_fresh_hit_does_not_request() {
    let Some(e) = env().await else { return };
    e.set_secret(key_secret(CC), TEST_OAUTH).await;
    e.request().await;
    e.runner(&opus(), "").await;
    let before = e.row().await;
    let got = e.quick().models(&e.query(true)).await.unwrap();
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].id, "opus");
    let after = e.row().await;
    assert_eq!(after.status, "done");
    assert_eq!(after.requested_at, before.requested_at, "requested again");
}

#[tokio::test]
async fn queued_listings_requests_and_waits_for_runner() {
    let Some(e) = env().await else { return };
    e.set_secret(key_secret(CC), TEST_OAUTH).await;
    let pool = e.pool.clone();
    let runner = tokio::spawn(async move {
        for _ in 0..200 {
            tokio::time::sleep(Duration::from_millis(10)).await;
            if let Ok(Some(l)) = store::claim_model_listing(&pool, Some(TEST_RUNNER)).await {
                let b = serde_json::to_value(vec![model("sonnet", true, &[])]).unwrap();
                let _ = store::finish_model_listing(&pool, l.claim_id, &b).await;
                return;
            }
        }
    });
    let l = QueuedListings {
        wait: Duration::from_secs(5),
        poll: Duration::from_millis(10),
        ..QueuedListings::new(e.pool.clone())
    };
    let got = l.models(&e.query(true)).await.unwrap();
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].id, "sonnet");
    runner.await.unwrap();
    assert_eq!(e.row().await.models_version, Some(e.version().await));
}

#[tokio::test]
async fn queued_listings_failure_backs_off() {
    let Some(e) = env().await else { return };
    e.set_secret(key_secret(CC), TEST_OAUTH).await;
    e.request().await;
    e.runner(&[], "Couldn't list models.").await;
    let before = e.row().await;
    let err = e.quick().models(&e.query(true)).await.unwrap_err();
    assert_eq!(err.to_string(), "Couldn't list models.");
    let after = e.row().await;
    assert_eq!(after.status, "failed");
    assert_eq!(after.requested_at, before.requested_at);
    // Past the backoff it asks again; with nobody answering, that times out.
    let l = QueuedListings {
        fail_backoff: Duration::from_nanos(1),
        ..e.quick()
    };
    tokio::time::sleep(Duration::from_millis(1)).await;
    assert_eq!(
        l.models(&e.query(true)).await.unwrap_err(),
        DiscoverError::StillChecking
    );
    assert_eq!(e.row().await.status, "pending");
}

#[tokio::test]
async fn queued_listings_new_login_invalidates_cache() {
    let Some(e) = env().await else { return };
    e.set_secret(key_secret(CC), TEST_OAUTH).await;
    let old = e.version().await;
    e.request().await;
    e.runner(&opus(), "").await;
    e.set_secret(key_secret(CC), &format!("{TEST_OAUTH}2"))
        .await;
    assert_ne!(e.version().await, old, "secret version did not move");
    // Nobody answers: the old models beat none, but a new request is queued.
    let got = e.quick().models(&e.query(true)).await.unwrap();
    assert_eq!(got[0].id, "opus");
    let r = e.row().await;
    assert_eq!(r.status, "pending");
    assert_eq!(r.login_version, e.version().await);
    // When the runner answers, the new models replace the old.
    e.runner(&[model("opus-2", true, &[])], "").await;
    let got = e.quick().models(&e.query(true)).await.unwrap();
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].id, "opus-2");
}

#[tokio::test]
async fn queued_listings_refresh_failure_keeps_models_during_backoff() {
    for new_login in [false, true] {
        let Some(e) = env().await else { return };
        e.set_secret(key_secret(CC), TEST_OAUTH).await;
        e.request().await;
        e.runner(&opus(), "").await;
        let mut l = e.quick();
        if new_login {
            e.set_secret(key_secret(CC), &format!("{TEST_OAUTH}2"))
                .await;
        } else {
            l.ttl = Duration::from_nanos(1);
        }
        l.models(&e.query(false)).await.unwrap();
        e.runner(&[], "Temporary discovery failure.").await;
        let before = e.row().await;
        // Repeated reads keep models selectable without queuing another
        // request during the failure backoff.
        let cat = e.catalog(l.clone());
        for _ in 0..2 {
            let list = e.list(&cat).await;
            let h = &list[0];
            assert!(
                h.available && !h.checking && h.models.len() == 1 && h.models[0].id == "opus",
                "new_login={new_login}: {h:?}"
            );
        }
        let after = e.row().await;
        assert_eq!(after.status, "failed");
        assert_eq!(
            after.requested_at, before.requested_at,
            "retried during backoff"
        );
        // Once backoff expires, keep the old models until the retry lands.
        l.fail_backoff = Duration::from_nanos(1);
        l.models(&e.query(false)).await.unwrap();
        e.runner(&[model("opus-new", true, &[])], "").await;
        let got = l.models(&e.query(false)).await.unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].id, "opus-new", "new_login={new_login}");
    }
}

#[tokio::test]
async fn catalog_pending_discovery_is_checking_until_runner_finishes() {
    let Some(e) = env().await else { return };
    e.set_secret(key_secret(CC), TEST_OAUTH).await;
    let cat = e.catalog(e.quick());
    let list = e.list(&cat).await;
    assert!(
        !list[0].available && list[0].checking && list[0].models.is_empty() && !list[1].checking,
        "{list:?}"
    );
    assert_eq!(list[0].unavailable_reason, STILL_CHECKING_MESSAGE);
    e.runner(&opus(), "").await;
    let list = e.list(&cat).await;
    assert!(
        list[0].available && !list[0].checking && list[0].models.len() == 1,
        "{list:?}"
    );
}

#[tokio::test]
async fn queued_listings_timeout_without_models() {
    let Some(e) = env().await else { return };
    e.set_secret(key_secret(CC), TEST_OAUTH).await;
    assert_eq!(
        e.quick().models(&e.query(true)).await.unwrap_err(),
        DiscoverError::StillChecking
    );
}

#[tokio::test]
async fn queued_listings_without_login_is_unavailable() {
    let Some(e) = env().await else { return };
    assert_eq!(
        e.quick()
            .models(&e.query(true))
            .await
            .unwrap_err()
            .to_string(),
        "Vesper couldn't check which models your plan offers."
    );
}

#[tokio::test]
async fn queued_listings_stale_ttl_returns_models_on_timeout() {
    let Some(e) = env().await else { return };
    e.set_secret(key_secret(CC), TEST_OAUTH).await;
    e.request().await;
    e.runner(&opus(), "").await;
    let l = QueuedListings {
        ttl: Duration::from_nanos(1),
        ..e.quick()
    };
    tokio::time::sleep(Duration::from_millis(1)).await;
    let got = l.models(&e.query(true)).await.unwrap();
    assert_eq!(got.len(), 1);
    assert_eq!(
        e.row().await.status,
        "pending",
        "expired listing not requested again"
    );
}

#[tokio::test]
async fn catalog_plan_login_uses_plan_models() {
    let Some(e) = env().await else { return };
    e.set_secret(key_secret(CC), TEST_OAUTH).await;
    let asked = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen = asked.clone();
    let mut cat = Catalog {
        require_key: true,
        secrets: Some(e.secrets.clone()),
        plan_models: Some(Arc::new(move |q: PlanQuery| {
            seen.lock().unwrap().push(q.harness);
            Box::pin(async { Err(DiscoverError::msg("Still checking.")) })
        })),
        // With discover set it wins (tests rely on that override).
        discover: Some(discover_fn(|h, _| Ok(vec![model(h, true, &[])]))),
        ..Catalog::default()
    };
    let list = e.list(&cat).await;
    assert!(
        asked.lock().unwrap().is_empty(),
        "plan_models used despite discover"
    );
    assert!(list[0].available);

    cat.discover = None;
    let list = e.list(&cat).await;
    assert_eq!(*asked.lock().unwrap(), [CC]);
    assert!(!list[0].available);
    assert_eq!(list[0].unavailable_reason, "Still checking.");
    // No Codex secret: unavailable without asking a runner.
    assert!(!list[1].available);
    assert_eq!(list[1].unavailable_reason, "no harness:openai secret");
}

#[tokio::test]
async fn catalog_plan_models_lists_models() {
    let Some(e) = env().await else { return };
    e.set_secret(key_secret(CC), TEST_OAUTH).await;
    let cat = Catalog {
        require_key: true,
        secrets: Some(e.secrets.clone()),
        plan_models: Some(Arc::new(|_| Box::pin(async { Ok(opus()) }))),
        ..Catalog::default()
    };
    let list = e.list(&cat).await;
    assert!(list[0].available && list[0].models.len() == 1 && list[0].models[0].id == "opus");
}

#[tokio::test]
async fn catalog_unreadable_secret_is_unavailable() {
    let Some(e) = env().await else { return };
    // Stored under another key: the catalog's box can't open it.
    sqlx::query(
        "INSERT INTO secrets (id, workspace_id, name, nonce, ciphertext) VALUES ($1, $2, 'harness:anthropic', $3, $4)",
    )
    .bind(Uuid::now_v7())
    .bind(e.ws)
    .bind(vec![0u8; 12])
    .bind(vec![1u8; 32])
    .execute(&e.pool)
    .await
    .unwrap();
    let cat = e.catalog(e.quick());
    let list = e.list(&cat).await;
    assert!(!list[0].available);
    assert_eq!(
        list[0].unavailable_reason,
        "model discovery requires a readable harness:anthropic secret"
    );
}

#[tokio::test]
async fn queued_listings_fresh_hit_survives_reveal_and_set_invalidates() {
    let Some(e) = env().await else { return };
    e.set_secret(key_secret(CC), TEST_OAUTH).await;
    e.request().await;
    e.runner(&opus(), "").await;
    let before = e.row().await;
    // Reveal bumps last_used_at (and updated_at) but must not invalidate.
    e.secrets.reveal(e.ws, key_secret(CC)).await.unwrap();
    assert_eq!(e.quick().models(&e.query(true)).await.unwrap().len(), 1);
    let after = e.row().await;
    assert_eq!(after.status, "done");
    assert_eq!(
        after.requested_at, before.requested_at,
        "a reveal invalidated the listing"
    );
    // Re-saving, even the same value, is a new version.
    e.set_secret(key_secret(CC), TEST_OAUTH).await;
    e.quick().models(&e.query(false)).await.unwrap();
    let after = e.row().await;
    assert_eq!(after.status, "pending");
    assert_eq!(after.login_version, e.version().await);
}

#[tokio::test]
async fn request_model_listing_keeps_in_flight_row() {
    let Some(e) = env().await else { return };
    e.set_secret(key_secret(CC), TEST_OAUTH).await;
    e.request().await;
    let first = store::claim_model_listing(&e.pool, Some(TEST_RUNNER))
        .await
        .unwrap()
        .unwrap();
    assert!(first.claim_id.is_some());
    e.request().await;
    let r = e.row().await;
    assert_eq!(r.status, "running");
    assert_eq!(
        r.claim_id, first.claim_id,
        "duplicate request disturbed the claim"
    );
    // The claim goes quiet and is reclaimed: the old claim can no longer settle it.
    sqlx::query("UPDATE harness_model_listings SET claimed_at = now() - interval '3 minutes'")
        .execute(&e.pool)
        .await
        .unwrap();
    let second = store::claim_model_listing(&e.pool, Some(TEST_RUNNER))
        .await
        .unwrap()
        .unwrap();
    assert_ne!(second.claim_id, first.claim_id);
    let empty = serde_json::json!([]);
    assert_eq!(
        store::finish_model_listing(&e.pool, first.claim_id, &empty)
            .await
            .unwrap(),
        0
    );
    assert_eq!(
        store::fail_model_listing(&e.pool, first.claim_id, "x")
            .await
            .unwrap(),
        0
    );
    let one = serde_json::json!([{"id": "opus"}]);
    assert_eq!(
        store::finish_model_listing(&e.pool, second.claim_id, &one)
            .await
            .unwrap(),
        1
    );
}

#[tokio::test]
async fn queued_listings_request_outside_callers_transaction() {
    let Some(e) = env().await else { return };
    e.set_secret(key_secret(CC), TEST_OAUTH).await;
    let mut tx = e.pool.begin().await.unwrap();
    let cat = e.catalog(e.quick());
    let start = Instant::now();
    let list = cat.list(Some(&mut tx), e.ws).await.unwrap();
    assert!(
        start.elapsed() < Duration::from_millis(200) && !list[0].available,
        "list waited or found models: {:?} {:?}",
        start.elapsed(),
        list[0]
    );
    // Visible to another connection while the transaction is still open.
    assert_eq!(e.row().await.status, "pending");
    // Resolve goes through the same path.
    let req = Selection {
        harness: CC.into(),
        ..Selection::default()
    };
    assert!(
        cat.resolve(Some(&mut tx), e.ws, &Selection::default(), &req)
            .await
            .is_err(),
        "resolve should not find a model yet"
    );
    tx.rollback().await.unwrap();
}

#[tokio::test]
async fn queued_listings_stale_pending_does_not_wait() {
    let Some(e) = env().await else { return };
    e.set_secret(key_secret(CC), TEST_OAUTH).await;
    let l = QueuedListings {
        wait: Duration::from_secs(2),
        poll: Duration::from_millis(10),
        ..QueuedListings::new(e.pool.clone())
    };
    e.request().await;
    sqlx::query("UPDATE harness_model_listings SET requested_at = now() - interval '1 minute'")
        .execute(&e.pool)
        .await
        .unwrap();
    let start = Instant::now();
    assert_eq!(
        l.models(&e.query(true)).await.unwrap_err(),
        DiscoverError::StillChecking
    );
    assert!(
        start.elapsed() < Duration::from_secs(1),
        "waited on a request nobody answers"
    );
}

// Verify (current-login-only) never passes a new login on an older login's models.
#[tokio::test]
async fn queued_listings_current_login_only() {
    let Some(e) = env().await else { return };
    e.set_secret(key_secret(CC), TEST_OAUTH).await;
    e.request().await;
    e.runner(&opus(), "").await;
    e.set_secret(key_secret(CC), &format!("{TEST_OAUTH}2"))
        .await;
    assert_eq!(
        e.quick().models(&e.strict(false)).await,
        Err(DiscoverError::StillChecking)
    );
    assert_eq!(
        e.quick().models(&e.strict(true)).await,
        Err(DiscoverError::StillChecking)
    );
    // A failed listing of the new login fails, despite the older models.
    e.runner(&[], "Claude rejected the login").await;
    assert_eq!(
        e.quick().models(&e.strict(true)).await,
        Err(DiscoverError::msg("Claude rejected the login"))
    );
    // Everyone else still gets the older models meanwhile.
    assert_eq!(e.quick().models(&e.query(true)).await.unwrap().len(), 1);
}

#[tokio::test]
async fn check_passes_current_login_only_to_plan_models() {
    let Some(e) = env().await else { return };
    e.set_secret(key_secret(CC), TEST_OAUTH).await;
    let seen = Arc::new(Mutex::new(Vec::<PlanQuery>::new()));
    let rec = seen.clone();
    let cat = Catalog {
        require_key: true,
        secrets: Some(e.secrets.clone()),
        plan_models: Some(Arc::new(move |q: PlanQuery| {
            rec.lock().unwrap().push(q);
            Box::pin(async { Ok(opus()) })
        })),
        ..Catalog::default()
    };
    let mut conn = e.pool.acquire().await.unwrap();
    let h = cat.check(Some(&mut conn), e.ws, CC).await.unwrap().unwrap();
    assert!(h.available);
    let q = seen.lock().unwrap()[0].clone();
    assert!(q.wait && q.current_login_only);
    let list = cat.list_waiting(Some(&mut conn), e.ws).await.unwrap();
    assert!(list[0].available);
    let q = seen.lock().unwrap()[1].clone();
    assert!(q.wait && !q.current_login_only && !q.force_refresh);
    let refreshed = cat.refresh(Some(&mut conn), e.ws).await.unwrap();
    assert!(refreshed[0].available);
    let q = seen.lock().unwrap()[2].clone();
    assert!(q.wait && !q.current_login_only && q.force_refresh);
}

#[tokio::test]
async fn queued_listings_force_refresh_bypasses_fresh_cache_and_waits() {
    let Some(e) = env().await else { return };
    e.set_secret(key_secret(CC), TEST_OAUTH).await;
    e.request().await;
    e.runner(&opus(), "").await;
    // Normal query returns the fresh cached listing immediately.
    let cached = e.quick().models(&e.query(true)).await.unwrap();
    assert_eq!(cached.len(), 1);
    assert_eq!(cached[0].id, "opus");

    // Force refresh ignores the fresh TTL, queues a new listing, and waits for
    // the runner's updated answer.
    let pool = e.pool.clone();
    let updated = vec![model("opus", true, &[]), model("helium", false, &["high"])];
    let runner_models = serde_json::to_value(&updated).unwrap();
    let runner = tokio::spawn(async move {
        for _ in 0..40 {
            if let Some(c) = store::claim_model_listing(&pool, Some("r")).await.unwrap() {
                store::finish_model_listing(&pool, c.claim_id, &runner_models)
                    .await
                    .unwrap();
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("expected force_refresh to queue a new model listing");
    });

    let got = e.quick().models(&e.force()).await.unwrap();
    runner.await.unwrap();
    let ids: Vec<&str> = got.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, ["opus", "helium"]);

    // If the runner never answers a subsequent force refresh, cached models are
    // still returned on timeout rather than blanking the picker.
    let fallback = e.quick().models(&e.force()).await.unwrap();
    let fallback_ids: Vec<&str> = fallback.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(fallback_ids, ["opus", "helium"]);
}

#[tokio::test]
async fn local_models_from_pool_lists_enabled_providers() {
    let Some(e) = env().await else { return };
    sqlx::query(
        "INSERT INTO local_model_providers (workspace_id, name, kind, base_url, default_model, discovered_models_json)
         VALUES ($1, 'MLX', 'mlx', 'http://127.0.0.1:1', 'qwen', '[{\"id\":\"llama\"},{\"id\":\"qwen\"}]'::jsonb)",
    )
    .bind(e.ws)
    .execute(&e.pool)
    .await
    .unwrap();
    let f = local_models_from_pool(e.pool.clone());
    let models = f(e.ws).await.unwrap();
    let ids: Vec<_> = models.iter().map(|m| (m.id.as_str(), m.default)).collect();
    assert_eq!(ids, [("llama", false), ("qwen", true)]);
}
