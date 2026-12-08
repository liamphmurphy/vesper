//! Ported from `server/internal/localmodel/service_test.go`. The client and
//! MCP bridge tests (`client_test.go`, `mcp_bridge_test.go`) live with their
//! code in `vesper_harness::local`.

use std::sync::{Arc, Mutex};

use axum::Router;
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::IntoResponse;
use sqlx::PgPool;
use tokio::net::TcpListener;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_core::secrets::SecretBox;
use vesper_db::testdb;

use super::*;

fn test_box() -> Arc<SecretBox> {
    // base64("0123456789abcdef0123456789abcdef")
    let b = SecretBox::new("MDEyMzQ1Njc4OWFiY2RlZjAxMjM0NTY3ODlhYmNkZWY=")
        .unwrap()
        .unwrap();
    Arc::new(b)
}

/// Serves `/v1/models` with `body` and 404 elsewhere, recording the last
/// Authorization header ("" when absent).
async fn models_server(body: &'static str) -> (String, Arc<Mutex<String>>) {
    let auth = Arc::new(Mutex::new(String::new()));
    let seen = auth.clone();
    let app = Router::new().fallback(move |uri: Uri, headers: HeaderMap| {
        let seen = seen.clone();
        async move {
            *seen.lock().unwrap() = headers
                .get("authorization")
                .and_then(|v| v.to_str().ok())
                .unwrap_or_default()
                .to_string();
            if uri.path() == "/v1/models" {
                ([("content-type", "application/json")], body).into_response()
            } else {
                (StatusCode::NOT_FOUND, "404 page not found").into_response()
            }
        }
    });
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}"), auth)
}

struct Fixture {
    _db: testdb::TestDb,
    svc: Service,
    ws: Uuid,
    space: Uuid,
    persona: Uuid,
    session: Uuid,
}

async fn fixture() -> Option<Fixture> {
    let db = match testdb::new().await {
        Ok(db) => db,
        Err(e) if e.is_skip() => return None,
        Err(e) => panic!("{e}"),
    };
    let pool: PgPool = db.pool.clone();
    let ws: Uuid = sqlx::query_scalar(
        "INSERT INTO workspaces (name, slug) VALUES ('Local Test', 'local-' || gen_random_uuid()::text) RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let user: Uuid = sqlx::query_scalar(
        "INSERT INTO users (workspace_id, name, email, initials, password_hash) VALUES ($1, 'Alice', 'alice@example.com', 'AL', 'x') RETURNING id",
    )
    .bind(ws)
    .fetch_one(&pool)
    .await
    .unwrap();
    let agent: Uuid = sqlx::query_scalar(
        "INSERT INTO agents (workspace_id, name, handle) VALUES ($1, 'Assistant', 'assistant') RETURNING id",
    )
    .bind(ws)
    .fetch_one(&pool)
    .await
    .unwrap();
    let persona: Uuid = sqlx::query_scalar(
        "INSERT INTO personas (workspace_id, user_id, name) VALUES ($1, $2, 'Private Analyst') RETURNING id",
    )
    .bind(ws)
    .bind(user)
    .fetch_one(&pool)
    .await
    .unwrap();
    let space: Uuid = sqlx::query_scalar(
        "INSERT INTO chat_spaces (workspace_id, user_id, name, persona_id) VALUES ($1, $2, 'Medical Records', $3) RETURNING id",
    )
    .bind(ws)
    .bind(user)
    .bind(persona)
    .fetch_one(&pool)
    .await
    .unwrap();
    let session: Uuid = sqlx::query_scalar(
        "INSERT INTO chat_sessions (workspace_id, title, created_by, agent_id, harness, model, effort, space_id, persona_id) VALUES ($1, 'Lab Results', $2, $3, 'local', 'llama3.2', 'medium', $4, $5) RETURNING id",
    )
    .bind(ws)
    .bind(user)
    .bind(agent)
    .bind(space)
    .bind(persona)
    .fetch_one(&pool)
    .await
    .unwrap();
    let mut svc = Service::new(pool);
    svc.secret_box = Some(test_box());
    // Never the developer's real bridge token.
    svc.apple_foundation_token = Some(String::new());
    Some(Fixture {
        _db: db,
        svc,
        ws,
        space,
        persona,
        session,
    })
}

#[tokio::test]
async fn service_provider_crud_probe_and_catalog() {
    let Some(f) = fixture().await else { return };
    let (url, auth) = models_server(
        r#"{"data":[
            {"id":"qwen2.5-coder:32b","owned_by":"mlx","context_window":32768},
            {"id":"llama3.2:3b","owned_by":"mlx","context_window":131072}]}"#,
    )
    .await;

    let created = f
        .svc
        .upsert_provider(
            f.ws,
            UpsertProviderInput {
                name: "Mac Studio MLX".into(),
                kind: KIND_MLX.into(),
                base_url: url,
                api_key: Some("local-bearer-123".into()),
                default_model: "qwen2.5-coder:32b".into(),
                fast_model: "llama3.2:3b".into(),
                deep_model: "qwen2.5-coder:32b".into(),
                auto_fallback: Some(true),
                background_tasks_local: Some(true),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(
        created.has_api_key
            && created.enabled
            && created.auto_fallback
            && created.background_tasks_local,
        "{created:?}"
    );

    let list = f.svc.list_providers(f.ws).await.unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].id, created.id);

    let probed = f.svc.probe_provider(f.ws, created.id).await.unwrap();
    assert_eq!(*auth.lock().unwrap(), "Bearer local-bearer-123");
    assert_eq!(probed.last_status, "ok");
    assert_eq!(probed.last_error, "");
    assert!(probed.last_checked_at.is_some());
    assert_eq!(probed.discovered_models.len(), 2);

    let (prov, model, key) = f.svc.resolve_local_model(f.ws, "fast").await.unwrap();
    assert_eq!(
        (prov.id, model.as_str(), key.as_str()),
        (created.id, "llama3.2:3b", "local-bearer-123")
    );
    let (_, deep, _) = f.svc.resolve_local_model(f.ws, "deep").await.unwrap();
    assert_eq!(deep, "qwen2.5-coder:32b");

    let catalog = f.svc.local_models_for_catalog(f.ws).await.unwrap();
    assert_eq!(catalog.len(), 2, "{catalog:?}");

    let patched = f
        .svc
        .patch_provider(
            f.ws,
            created.id,
            PatchProviderInput {
                name: Some("Mac Studio MLX Updated".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(patched.name, "Mac Studio MLX Updated");
    assert!(patched.has_api_key);

    f.svc.delete_provider(f.ws, created.id).await.unwrap();
    assert!(matches!(
        f.svc.delete_provider(f.ws, created.id).await,
        Err(AppError::NotFound)
    ));
}

#[tokio::test]
async fn upsert_validates_input() {
    let Some(f) = fixture().await else { return };
    let input = |name: &str, kind: &str, url: &str| UpsertProviderInput {
        name: name.into(),
        kind: kind.into(),
        base_url: url.into(),
        ..Default::default()
    };
    let field = |r: Result<Provider, AppError>| match r {
        Err(AppError::Invalid { field, message }) => format!("{field}: {message}"),
        other => panic!("{other:?}"),
    };
    assert_eq!(
        field(
            f.svc
                .upsert_provider(f.ws, input(" ", KIND_MLX, "http://127.0.0.1"))
                .await
        ),
        "name: is required"
    );
    assert_eq!(
        field(
            f.svc
                .upsert_provider(f.ws, input("x", "cloud", "http://127.0.0.1"))
                .await
        ),
        "kind: must be one of ollama, mlx, openai_compat, apple_foundation"
    );
    assert_eq!(
        field(
            f.svc
                .upsert_provider(f.ws, input("x", KIND_MLX, "http://8.8.8.8"))
                .await
        ),
        r#"base_url: localmodel: plain http is only allowed for loopback, RFC1918, or Tailscale addresses (got "8.8.8.8")"#
    );
}

#[tokio::test]
async fn effective_local_only_inheritance_and_fail_closed() {
    let Some(f) = fixture().await else { return };
    let (svc, ws) = (&f.svc, f.ws);
    let all = (Some(f.space), Some(f.persona), Some(f.session));

    assert_eq!(
        svc.effective_local_only(ws, all.0, all.1, all.2)
            .await
            .unwrap(),
        (false, "")
    );
    svc.validate_harness_for_scope(ws, "claude-code", all.0, all.1, all.2)
        .await
        .unwrap();

    svc.set_persona_local_only(ws, f.persona, true)
        .await
        .unwrap();
    assert_eq!(
        svc.effective_local_only(ws, None, None, Some(f.session))
            .await
            .unwrap(),
        (true, "persona")
    );
    match svc
        .validate_harness_for_scope(ws, "claude-code", None, None, Some(f.session))
        .await
    {
        Err(AppError::Conflict { message, .. }) => assert_eq!(
            message,
            r#"local-only privacy lock is active on persona: harness "claude-code" is not permitted; switch to a local model"#
        ),
        other => panic!("{other:?}"),
    }
    svc.validate_harness_for_scope(ws, "local", None, None, Some(f.session))
        .await
        .unwrap();

    svc.set_space_local_only(ws, f.space, true).await.unwrap();
    assert_eq!(
        svc.effective_local_only(ws, None, None, Some(f.session))
            .await
            .unwrap(),
        (true, "space")
    );

    let locks = svc.list_privacy_locks(ws).await.unwrap();
    assert_eq!(locks.spaces.len(), 1);
    assert_eq!(locks.spaces[0].id, f.space);
    assert_eq!(locks.personas.len(), 1);
    assert_eq!(locks.personas[0].id, f.persona);

    svc.set_session_local_only(ws, f.session, true)
        .await
        .unwrap();
    assert_eq!(
        svc.effective_local_only(ws, None, None, Some(f.session))
            .await
            .unwrap(),
        (true, "session")
    );
    assert!(matches!(
        svc.set_session_local_only(ws, Uuid::now_v7(), true).await,
        Err(AppError::NotFound)
    ));
}

#[tokio::test]
async fn apple_foundation_token_attachment_and_non_leakage() {
    let Some(mut f) = fixture().await else { return };
    const BRIDGE_SECRET: &str = "apple-foundation-per-launch-secret";
    f.svc.apple_foundation_token = Some(BRIDGE_SECRET.into());
    let (url, auth) = models_server(
        r#"{"data":[{"id":"apple-foundation-default","owned_by":"apple","context_window":4096}]}"#,
    )
    .await;
    let provider = |name: &str, kind: &str, base_url: String, model: &str| UpsertProviderInput {
        name: name.into(),
        kind: kind.into(),
        base_url,
        default_model: model.into(),
        ..Default::default()
    };

    // 1. A loopback apple_foundation provider gets the bridge token.
    let af = f
        .svc
        .upsert_provider(
            f.ws,
            provider(
                "Apple Foundation Models",
                KIND_APPLE_FOUNDATION,
                format!("{url}/v1"),
                "apple-foundation-default",
            ),
        )
        .await
        .unwrap();
    let probed = f.svc.probe_provider(f.ws, af.id).await.unwrap();
    assert_eq!(probed.last_status, "ok", "{probed:?}");
    assert_eq!(*auth.lock().unwrap(), format!("Bearer {BRIDGE_SECRET}"));
    let (_, _, key) = f
        .svc
        .resolve_local_model(f.ws, "apple-foundation-default")
        .await
        .unwrap();
    assert_eq!(key, BRIDGE_SECRET);

    // 2. A loopback ollama provider never does.
    auth.lock().unwrap().clear();
    let ollama = f
        .svc
        .upsert_provider(
            f.ws,
            provider(
                "Local Ollama",
                KIND_OLLAMA,
                format!("{url}/v1"),
                "llama3.2:latest",
            ),
        )
        .await
        .unwrap();
    f.svc.probe_provider(f.ws, ollama.id).await.unwrap();
    assert_eq!(*auth.lock().unwrap(), "");
    let (_, _, key) = f
        .svc
        .resolve_local_model(f.ws, "llama3.2:latest")
        .await
        .unwrap();
    assert_eq!(key, "");

    // 3. Nor does a remote apple_foundation provider.
    f.svc
        .upsert_provider(
            f.ws,
            provider(
                "Remote Apple FM",
                KIND_APPLE_FOUNDATION,
                "https://evil.example.com/v1".into(),
                "remote-af-model",
            ),
        )
        .await
        .unwrap();
    let (_, _, key) = f
        .svc
        .resolve_local_model(f.ws, "remote-af-model")
        .await
        .unwrap();
    assert_eq!(key, "");
}

#[tokio::test]
async fn failed_probe_is_cached_on_the_row() {
    let Some(f) = fixture().await else { return };
    let (url, _) = models_server("{}").await;
    let p = f
        .svc
        .upsert_provider(
            f.ws,
            UpsertProviderInput {
                name: "Broken".into(),
                kind: KIND_OPENAI_COMPAT.into(),
                // Only /v1/models answers; this base makes it /x/v1/models.
                base_url: format!("{url}/x"),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let probed = f.svc.probe_provider(f.ws, p.id).await.unwrap();
    assert_eq!(probed.last_status, "error");
    assert!(
        probed.last_error.starts_with("localmodel: GET ") && probed.last_error.contains("404"),
        "{}",
        probed.last_error
    );
    assert!(probed.discovered_models.is_empty());
}

#[test]
fn valid_kinds() {
    for k in [
        KIND_OLLAMA,
        KIND_MLX,
        KIND_OPENAI_COMPAT,
        KIND_APPLE_FOUNDATION,
    ] {
        assert!(valid_kind(k));
    }
    assert!(!valid_kind("cloud"));
    assert!(!valid_kind(""));
}
