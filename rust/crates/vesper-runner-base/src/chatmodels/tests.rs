//! Tests of the catalog, local discovery and the database-free plan listing cases.
//! `auto`, `subagent` and `subscription` tests live with their code; the
//! database tests are in `db_tests.rs`.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::IntoResponse;
use futures_util::future::BoxFuture;
use tokio::net::TcpListener;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_harness::agentdef::{
    EFFORTS, HARNESS_ANTIGRAVITY, HARNESS_CLAUDE_CODE, HARNESS_CODEX, HARNESS_LOCAL,
};

use super::discovery::{discover_http, discover_with_env};
use super::local::discover_local_with_env;
use super::*;

pub(super) fn model(id: &str, default: bool, efforts: &[&str]) -> Model {
    Model {
        id: id.into(),
        label: String::new(),
        default,
        efforts: efforts.iter().map(|s| s.to_string()).collect(),
        default_effort: String::new(),
    }
}

/// A `Catalog::discover` from a synchronous closure of (harness, key).
pub(super) fn discover_fn(
    f: impl Fn(&str, &str) -> Result<Vec<Model>, DiscoverError> + Send + Sync + 'static,
) -> DiscoverFn {
    Arc::new(move |h, k| {
        let r = f(&h, &k);
        Box::pin(async move { r })
    })
}

/// Serves every path with `handler(uri, headers) -> (status, body)`.
async fn serve(
    handler: impl Fn(&Uri, &HeaderMap) -> (u16, String) + Clone + Send + Sync + 'static,
) -> String {
    let app = Router::new().fallback(move |uri: Uri, headers: HeaderMap| {
        let handler = handler.clone();
        async move {
            let (status, body) = handler(&uri, &headers);
            (StatusCode::from_u16(status).unwrap(), body).into_response()
        }
    });
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    format!("http://{addr}")
}

fn header<'a>(h: &'a HeaderMap, k: &str) -> &'a str {
    h.get(k).and_then(|v| v.to_str().ok()).unwrap_or_default()
}

#[tokio::test]
async fn live_discovery_pages() {
    let calls = Arc::new(AtomicUsize::new(0));
    let seen = calls.clone();
    let url = serve(move |uri, headers| {
        seen.fetch_add(1, Ordering::SeqCst);
        assert_eq!(header(headers, "x-api-key"), "secret");
        if uri.query().is_some_and(|q| q.contains("after_id=")) {
            (200, r#"{"data":[{"id":"claude-other"}],"has_more":false}"#.into())
        } else {
            (
                200,
                r#"{"data":[{"id":"claude-new","display_name":"New model"}],"has_more":true,"last_id":"claude-new"}"#.into(),
            )
        }
    })
    .await;
    let models = discover_http(&reqwest::Client::new(), &url, HARNESS_CLAUDE_CODE, "secret")
        .await
        .unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert_eq!(models.len(), 2);
    assert!(models[0].default);
    assert_eq!(models[0].label, "New model");
    assert_eq!(models[1].label, "claude-other");
    assert_eq!(models[0].efforts, EFFORTS);
}

#[tokio::test]
async fn discovery_failure_does_not_expose_provider_body() {
    let url = serve(|_, _| (401, "secret provider details".into())).await;
    let err = discover_http(&reqwest::Client::new(), &url, HARNESS_CODEX, "secret")
        .await
        .unwrap_err();
    assert_eq!(err.to_string(), "provider model discovery failed (401)");
}

#[tokio::test]
async fn discovery_rejects_stuck_pagination() {
    let url = serve(|_, _| (200, r#"{"data":[{"id":"gpt-5"}],"has_more":true}"#.into())).await;
    let err = discover_http(&reqwest::Client::new(), &url, HARNESS_CODEX, "k")
        .await
        .unwrap_err();
    assert_eq!(err.to_string(), "invalid model pagination");
}

#[tokio::test]
async fn discover_uses_provider_base_urls() {
    let url = serve(|_, headers| {
        if header(headers, "x-api-key") == "ant-key" {
            return (
                200,
                r#"{"data":[{"id":"claude-sonnet-4","display_name":"Sonnet 4"}],"has_more":false}"#
                    .into(),
            );
        }
        if header(headers, "authorization") == "Bearer oai-key" {
            return (
                200,
                r#"{"data":[{"id":"gpt-5"},{"id":"gpt-4o-realtime"},{"id":"text-embedding-3"}]}"#
                    .into(),
            );
        }
        (401, String::new())
    })
    .await;
    let env = move |k: &str| match k {
        "ANTHROPIC_BASE_URL" | "OPENAI_BASE_URL" => url.clone(),
        _ => String::new(),
    };
    let claude = discover_with_env(HARNESS_CLAUDE_CODE, "ant-key", &env)
        .await
        .unwrap();
    assert_eq!(claude.len(), 1);
    assert_eq!(claude[0].id, "claude-sonnet-4");
    let codex = discover_with_env(HARNESS_CODEX, "oai-key", &env)
        .await
        .unwrap();
    assert_eq!(codex.len(), 1);
    assert_eq!(codex[0].id, "gpt-5");

    let no_env = |_: &str| String::new();
    for (h, want) in [
        (HARNESS_CODEX, "missing provider credential"),
        (
            HARNESS_ANTIGRAVITY,
            "Antigravity lists models through `agy models`",
        ),
        ("other", "unsupported harness"),
    ] {
        let err = discover_with_env(h, "", &no_env).await.unwrap_err();
        assert_eq!(err.to_string(), want);
    }
}

/// Reveals a fixed key; a catalog that doesn't require keys must not ask.
struct LeakySecrets;

impl SecretReader for LeakySecrets {
    fn reveal<'a>(&'a self, _: Uuid, _: &'a str) -> BoxFuture<'a, Result<String, AppError>> {
        Box::pin(async { Ok("leaked".to_string()) })
    }
}

#[tokio::test]
async fn local_catalog_without_app_secret_uses_discovery() {
    let calls = Arc::new(AtomicUsize::new(0));
    let seen = calls.clone();
    let catalog = Catalog {
        secrets: Some(Arc::new(LeakySecrets)),
        discover: Some(discover_fn(move |h, key| {
            seen.fetch_add(1, Ordering::SeqCst);
            assert_eq!(key, "", "expected discovery to resolve local credentials");
            Ok(vec![model(&format!("{h}-live"), true, &[])])
        })),
        ..Catalog::default()
    };
    let list = catalog.list(None, Uuid::new_v4()).await.unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), CHAT_HARNESSES.len());
    for h in &list {
        assert!(h.available && h.models.len() == 1, "{h:?}");
    }
    let waiting = catalog.list_waiting(None, Uuid::new_v4()).await.unwrap();
    assert_eq!(waiting.len(), CHAT_HARNESSES.len());
    assert!(waiting.iter().all(|h| h.available));
}

fn sel(harness: &str, model: &str, effort: &str) -> Selection {
    Selection {
        harness: harness.into(),
        model: model.into(),
        effort: effort.into(),
        auto_model: false,
    }
}

#[tokio::test]
async fn resolve_accepts_restated_current_model() {
    let catalog = Catalog {
        discover: Some(discover_fn(|_, _| {
            Ok(vec![model("opus", true, &[]), model("sonnet", false, &[])])
        })),
        ..Catalog::default()
    };
    let ws = Uuid::new_v4();
    let cc = HARNESS_CLAUDE_CODE;
    let cur = sel(cc, "opus-5.5", "");
    let got = catalog
        .resolve(None, ws, &cur, &sel(cc, "opus-5.5", ""))
        .await
        .unwrap();
    assert_eq!(got, cur);
    match catalog
        .resolve(None, ws, &cur, &sel(cc, "haiku-5.5", ""))
        .await
    {
        Err(AppError::Invalid { field, message }) => {
            assert_eq!(field, "model");
            assert_eq!(message, r#"unknown model "haiku-5.5" for Claude Code"#);
        }
        other => panic!("expected an unlisted, changed model to be rejected: {other:?}"),
    }
    let got = catalog
        .resolve(None, ws, &cur, &sel(cc, "sonnet", ""))
        .await
        .unwrap();
    assert_eq!(got.model, "sonnet");
    // Nothing requested: the current selection, without listing.
    assert_eq!(
        catalog
            .resolve(None, ws, &cur, &Selection::default())
            .await
            .unwrap(),
        cur
    );
}

#[tokio::test]
async fn resolve_effort() {
    let catalog = Catalog {
        discover: Some(discover_fn(|h, _| {
            if h == HARNESS_CODEX {
                return Ok(vec![model("gpt", true, &["low", "medium", "high"])]);
            }
            Ok(vec![
                model("opus", true, &EFFORTS),
                model("haiku-4", false, &[]),
            ])
        })),
        ..Catalog::default()
    };
    let ws = Uuid::new_v4();
    let (cc, cx) = (HARNESS_CLAUDE_CODE, HARNESS_CODEX);
    let cur = sel(cc, "opus", "");
    let cases: Vec<(&str, Selection, Selection, &str, bool)> = vec![
        ("set", cur.clone(), sel("", "", "max"), "max", false),
        (
            "kept when omitted",
            sel(cc, "opus", "xhigh"),
            sel("", "opus", ""),
            "xhigh",
            false,
        ),
        (
            "cleared by default",
            sel(cc, "opus", "xhigh"),
            sel("", "", EFFORT_DEFAULT),
            "",
            false,
        ),
        (
            "dropped when the new model lacks it",
            sel(cc, "opus", "max"),
            sel(cx, "", ""),
            "",
            false,
        ),
        (
            "kept across harnesses when offered",
            sel(cc, "opus", "high"),
            sel(cx, "", ""),
            "high",
            false,
        ),
        (
            "alias takes the harness levels",
            sel(cc, "opus-5.5", ""),
            sel("", "", "xhigh"),
            "xhigh",
            false,
        ),
        (
            "unoffered",
            cur.clone(),
            sel("", "haiku-4", "low"),
            "",
            true,
        ),
        ("unknown", cur.clone(), sel("", "", "ultra"), "", true),
    ];
    for (name, cur, req, want, bad) in cases {
        let got = catalog.resolve(None, ws, &cur, &req).await;
        match got {
            Ok(s) if !bad => assert_eq!(s.effort, want, "{name}"),
            Err(AppError::Invalid { field, .. }) if bad => assert_eq!(field, "effort", "{name}"),
            other => panic!("{name}: {other:?}"),
        }
    }
    match catalog.resolve(None, ws, &cur, &sel("", "", "ultra")).await {
        Err(e) => assert_eq!(
            e.to_string(),
            r#"effort: opus doesn't offer effort "ultra""#
        ),
        Ok(s) => panic!("{s:?}"),
    }
}

#[tokio::test]
async fn resolve_auto_model_and_unknown_harness() {
    let catalog = Catalog {
        discover: Some(discover_fn(|h, _| {
            Ok(vec![
                model(&format!("{h}-default"), true, &[]),
                model(&format!("{h}-other"), false, &[]),
            ])
        })),
        ..Catalog::default()
    };
    let ws = Uuid::new_v4();
    let cc = HARNESS_CLAUDE_CODE;
    let cur = sel(cc, "claude-code-other", "");
    let got = catalog
        .resolve(None, ws, &cur, &sel("", MODEL_AUTO, ""))
        .await
        .unwrap();
    assert!(got.auto_model);
    assert_eq!(got.model, "claude-code-other");
    let auto_cur = Selection {
        auto_model: true,
        ..cur.clone()
    };
    let got = catalog
        .resolve(None, ws, &auto_cur, &sel(HARNESS_CODEX, "", ""))
        .await
        .unwrap();
    assert!(!got.auto_model);
    assert_eq!(got.model, "codex-default");
    match catalog.resolve(None, ws, &cur, &sel("nope", "", "")).await {
        Err(e) => assert_eq!(e.to_string(), r#"harness: unknown harness "nope""#),
        Ok(s) => panic!("{s:?}"),
    }
}

#[tokio::test]
async fn unavailable_harness_reasons() {
    let catalog = Catalog {
        discover: Some(discover_fn(|h, _| match h {
            HARNESS_CLAUDE_CODE => Ok(vec![]),
            HARNESS_CODEX => Err(DiscoverError::msg("provider details")),
            _ => Err(DiscoverError::StillChecking),
        })),
        ..Catalog::default()
    };
    let list = catalog.list(None, Uuid::new_v4()).await.unwrap();
    assert_eq!(list[0].unavailable_reason, "no chat models available");
    // Without a key the catalog lists through the CLI.
    assert_eq!(
        list[1].unavailable_reason,
        "Could not read models from the local CLI. Check that it is installed and signed in on the API host."
    );
    assert!(!list[1].checking);
    assert!(list[2].checking && !list[2].available);
    let err = catalog
        .resolve(
            None,
            Uuid::new_v4(),
            &sel(HARNESS_CLAUDE_CODE, "", ""),
            &sel(HARNESS_CODEX, "", ""),
        )
        .await
        .unwrap_err();
    assert!(
        err.to_string()
            .starts_with("harness: Codex is unavailable: "),
        "{err}"
    );
}

#[tokio::test]
async fn check_and_check_key() {
    let catalog = Catalog {
        discover: Some(discover_fn(|h, key| {
            if key == "bad" {
                return Err(DiscoverError::msg("secret provider body"));
            }
            Ok(vec![model(&format!("{h}-m"), true, &[])])
        })),
        ..Catalog::default()
    };
    let ws = Uuid::new_v4();
    assert!(catalog.check(None, ws, "unknown").await.unwrap().is_none());
    let h = catalog
        .check(None, ws, HARNESS_CODEX)
        .await
        .unwrap()
        .unwrap();
    assert!(h.available);
    assert_eq!(auto_model(ws, HARNESS_CODEX, "x", "high", true), "codex-m");
    let local = catalog
        .check(None, ws, HARNESS_LOCAL)
        .await
        .unwrap()
        .unwrap();
    assert!(!local.available);
    assert_eq!(
        local.unavailable_reason,
        "no enabled local model providers configured"
    );
    assert_eq!(
        catalog.check_key(HARNESS_CODEX, "good").await.unwrap()[0].id,
        "codex-m"
    );
    assert_eq!(
        catalog
            .check_key(HARNESS_CODEX, "bad")
            .await
            .unwrap_err()
            .to_string(),
        "model discovery failed; check provider credentials and connectivity"
    );
}

#[tokio::test]
async fn catalog_fake_ignores_plan_models() {
    // No discover: the fake backend lists through the CLI binaries (unset
    // here) and must never ask a runner.
    let catalog = Catalog {
        require_key: false,
        plan_models: Some(Arc::new(|_| {
            Box::pin(async { panic!("plan_models used by the fake backend") })
        })),
        ..Catalog::default()
    };
    let list = catalog.list(None, Uuid::new_v4()).await.unwrap();
    for h in &list {
        assert!(!h.available, "{} unexpectedly available: {h:?}", h.harness);
    }
}

#[tokio::test]
async fn require_key_without_db_is_an_error() {
    let catalog = Catalog {
        require_key: true,
        ..Catalog::default()
    };
    assert!(catalog.list(None, Uuid::new_v4()).await.is_err());
    assert!(
        catalog
            .models_for_harness(None, Uuid::new_v4(), HARNESS_CODEX)
            .await
            .is_empty()
    );
}

#[test]
fn known_efforts_drops_ultra() {
    assert_eq!(known_efforts(&["max", "ultra", "low"]), vec!["low", "max"]);
}

#[test]
fn model_json_uses_go_field_names() {
    let m = Model {
        id: "opus".into(),
        label: "Opus".into(),
        default: true,
        efforts: vec!["low".into()],
        default_effort: "low".into(),
    };
    let j = serde_json::to_string(&m).unwrap();
    assert_eq!(
        j,
        r#"{"ID":"opus","Label":"Opus","Default":true,"Efforts":["low"],"DefaultEffort":"low"}"#
    );
    let back: Model = serde_json::from_str(r#"{"id":"opus","Efforts":null}"#).unwrap();
    assert_eq!(back.id, "opus");
    assert!(back.efforts.is_empty());
}

#[test]
fn parse_agy_models_cases() {
    let raw = "Available models:\n\n\
        gemini-4-carbon-medium\tGemini 4 Carbon (Medium)\n\
        gemini-4-carbon-high\tGemini 4 Carbon (High)\n\
        gemini-4-carbon-low\tGemini 4 Carbon (Low)\n\
        gemini-pro-orchestrator-neon\tOrchestrator (Neon)\n\
        gemini-pro-orchestrator\tOrchestrator (Carbon)\n\
        gemini-pro-orchestrator-argon\tOrchestrator (Argon)\n\
        * gemini-3.8-flash-medium  Gemini 3.8 Flash (Medium)\n\
        gemini-4-hydrogen-xhigh\tGemini 4 Hydrogen (XHigh)\n  \
        gemini-4-hydrogen-high\n\
        - gemini-4-hydrogen-high duplicate\n\
        gpt-oss-120b-medium\tGPT-OSS 120B (Medium)\n\
        note: these change\n";
    let got = parse_agy_models(raw).unwrap();
    let want = [
        (
            "gemini-4-carbon",
            "Gemini 4 Carbon",
            false,
            vec!["low", "medium", "high"],
            "",
        ),
        (
            "gemini-3.8-flash",
            "Gemini 3.8 Flash",
            true,
            vec!["medium"],
            "medium",
        ),
        (
            "gemini-4-hydrogen",
            "Gemini 4 Hydrogen",
            false,
            vec!["high", "xhigh"],
            "",
        ),
        ("gpt-oss-120b", "GPT-OSS 120B", false, vec!["medium"], ""),
    ];
    assert_eq!(got.len(), want.len(), "{got:?}");
    for (g, (id, label, default, efforts, de)) in got.iter().zip(want) {
        assert_eq!(
            (
                g.id.as_str(),
                g.label.as_str(),
                g.default,
                g.default_effort.as_str()
            ),
            (id, label, default, de)
        );
        assert_eq!(g.efforts, efforts, "{id}");
    }
    assert!(parse_agy_models("ERROR: authentication required\n").is_err());
}

#[tokio::test]
async fn antigravity_filters_orchestrator_models_from_parse_and_catalog() {
    // Even if an orchestrator entry is marked default or omits a label, it is
    // dropped and the first remaining model becomes default.
    let raw = "* gemini-pro-orchestrator-neon\tOrchestrator (Neon)\n\
        gemini-pro-orchestrator\n\
        custom-orch-id\tOrchestrator Pro\n\
        gemini-4-neon-high\tGemini 4 Neon (High)\n\
        claude-opus-5-5-high\tClaude Opus 5.5 (High)\n";
    let parsed = parse_agy_models(raw).unwrap();
    let ids: Vec<&str> = parsed.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, vec!["gemini-4-neon", "claude-opus-5-5"]);
    assert!(parsed[0].default);
    assert!(!parsed[1].default);

    // Cached/discovered Antigravity listings served through Catalog::list also
    // strip Orchestrator entries while leaving other harnesses untouched.
    let ws = Uuid::new_v4();
    let catalog = Catalog {
        discover: Some(discover_fn(|h, _| {
            if h == HARNESS_ANTIGRAVITY {
                Ok(vec![
                    Model {
                        id: "gemini-pro-orchestrator-neon".into(),
                        label: "Orchestrator (Neon)".into(),
                        default: true,
                        ..Model::default()
                    },
                    Model {
                        id: "gemini-4-neon".into(),
                        label: "Gemini 4 Neon".into(),
                        ..Model::default()
                    },
                    Model {
                        id: "claude-sonnet-5-5".into(),
                        label: "Claude Sonnet 5.5".into(),
                        ..Model::default()
                    },
                ])
            } else {
                Ok(vec![model(&format!("{h}-default"), true, &["low", "high"])])
            }
        })),
        ..Catalog::default()
    };
    let list = catalog.list(None, ws).await.unwrap();
    let agy = list
        .iter()
        .find(|h| h.harness == HARNESS_ANTIGRAVITY)
        .expect("antigravity harness");
    let agy_ids: Vec<&str> = agy.models.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(agy_ids, vec!["gemini-4-neon", "claude-sonnet-5-5"]);
    assert!(agy.models[0].default);
}

#[test]
fn antigravity_is_a_chat_harness_with_native_plan_login() {
    assert!(CHAT_HARNESSES.contains(&HARNESS_ANTIGRAVITY));
    assert_eq!(key_secret(HARNESS_ANTIGRAVITY), "harness:google");
    assert_eq!(label(HARNESS_ANTIGRAVITY), "Antigravity");
    assert!(!Catalog::plan_login(HARNESS_ANTIGRAVITY, "AIzaSyExample"));
    let valid =
        r#"{"v":1,"files":{".config/antigravity/plugin-secrets.json":"{\"token\":\"ok\"}"}}"#;
    assert!(Catalog::plan_login(HARNESS_ANTIGRAVITY, valid));
}

fn local_models_fn(models: Arc<Mutex<Vec<Model>>>, ws: Uuid) -> LocalModelsFn {
    Arc::new(move |got| {
        assert_eq!(got, ws);
        let m = models.lock().unwrap().clone();
        Box::pin(async move { Ok(m) })
    })
}

#[tokio::test]
async fn local_models_included_in_catalog_and_resolved() {
    let ws = Uuid::new_v4();
    let local = Arc::new(Mutex::new(Vec::new()));
    let catalog = Catalog {
        discover: Some(discover_fn(|h, _| {
            Ok(vec![model(&format!("{h}-default"), true, &["low", "high"])])
        })),
        local_models: Some(local_models_fn(local.clone(), ws)),
        ..Catalog::default()
    };
    let cc = HARNESS_CLAUDE_CODE;

    let list = catalog.list(None, ws).await.unwrap();
    assert_eq!(list.len(), CHAT_HARNESSES.len());
    match catalog
        .resolve(
            None,
            ws,
            &sel(cc, "claude-code-default", ""),
            &sel(HARNESS_LOCAL, "apple-foundation-default", ""),
        )
        .await
    {
        Err(e) => assert!(e.to_string().contains("Local is unavailable"), "{e}"),
        Ok(s) => panic!("{s:?}"),
    }

    *local.lock().unwrap() = vec![
        Model {
            label: "apple-foundation-default".into(),
            ..model("apple-foundation-default", true, &[])
        },
        Model {
            label: "qwen2.5-coder:32b".into(),
            ..model("qwen2.5-coder:32b", false, &[])
        },
    ];
    let list = catalog.list(None, ws).await.unwrap();
    assert_eq!(list.len(), CHAT_HARNESSES.len() + 1);
    let lh = list.last().unwrap();
    assert_eq!(lh.harness, HARNESS_LOCAL);
    assert_eq!(lh.label, "Local");
    assert!(lh.available && lh.models.len() == 2 && lh.models[0].default);
    assert_eq!(lh.models[0].id, "apple-foundation-default");

    let got = catalog
        .resolve(
            None,
            ws,
            &sel(cc, "claude-code-default", "high"),
            &sel(HARNESS_LOCAL, "apple-foundation-default", ""),
        )
        .await
        .unwrap();
    assert_eq!(got, sel(HARNESS_LOCAL, "apple-foundation-default", ""));

    let got = catalog
        .resolve(
            None,
            ws,
            &sel(cc, "claude-code-default", ""),
            &sel(HARNESS_LOCAL, "", ""),
        )
        .await
        .unwrap();
    assert_eq!(got.model, "apple-foundation-default");

    let checked = catalog
        .check(None, ws, HARNESS_LOCAL)
        .await
        .unwrap()
        .unwrap();
    assert!(checked.available && checked.models.len() == 2);
}

#[test]
fn local_catalog_to_models_picks_the_default_tier() {
    let item = |id: &str, tiers: &[&str]| crate::localmodel::CatalogModel {
        provider_id: Uuid::nil(),
        provider_name: "p".into(),
        provider_kind: "mlx".into(),
        model_id: id.into(),
        owned_by: String::new(),
        context_window: 0,
        tiers: tiers.iter().map(|s| s.to_string()).collect(),
    };
    let got = local_catalog_to_models(&[
        item("a", &[]),
        item(" ", &[]),
        item("b", &["fast"]),
        item("a", &["default"]),
        item("c", &["default"]),
    ]);
    let ids: Vec<_> = got.iter().map(|m| (m.id.as_str(), m.default)).collect();
    assert_eq!(ids, [("a", true), ("b", false), ("c", false)]);
    assert!(local_catalog_to_models(&[]).is_empty());
    let first = local_catalog_to_models(&[item("x", &[]), item("y", &[])]);
    assert!(first[0].default && !first[1].default);
}

#[tokio::test]
async fn models_for_harness_caching() {
    let ws = Uuid::new_v4();
    let calls = Arc::new(AtomicUsize::new(0));
    let seen = calls.clone();
    let catalog = Catalog {
        discover: Some(discover_fn(move |h, _| {
            seen.fetch_add(1, Ordering::SeqCst);
            assert_eq!(h, HARNESS_CODEX, "single harness only");
            Ok(vec![model("gpt-6-codex", true, &["low", "medium", "high"])])
        })),
        ..Catalog::default()
    };
    let mut first = catalog.models_for_harness(None, ws, HARNESS_CODEX).await;
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(first[0].id, "gpt-6-codex");
    let second = catalog.models_for_harness(None, ws, HARNESS_CODEX).await;
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(second[0].id, "gpt-6-codex");
    first[0].id = "corrupted".into();
    let third = catalog.models_for_harness(None, ws, HARNESS_CODEX).await;
    assert_eq!(third[0].id, "gpt-6-codex");
}

#[tokio::test]
async fn resolve_subagent_uses_the_parent_harness_catalog() {
    let ws = Uuid::new_v4();
    let catalog = Catalog {
        discover: Some(discover_fn(|_, _| {
            Ok(vec![model("gpt-6-codex", true, &["low", "medium", "high"])])
        })),
        ..Catalog::default()
    };
    let mut parent = vesper_harness::agentdef::Resolved {
        harness: HARNESS_CODEX.into(),
        model: "gpt-6-codex".into(),
        ..Default::default()
    };
    parent
        .harness_options
        .insert("effort".into(), "high".into());
    let got = catalog
        .resolve_subagent(
            None,
            ws,
            &parent,
            "helper",
            "fast",
            &SubagentTierRules::default(),
        )
        .await;
    assert_eq!(
        got,
        SubagentModelResult {
            tier: "fast".into(),
            model: "gpt-6-codex".into(),
            effort: "low".into()
        }
    );
    let rules = SubagentTierRules(BTreeMap::from([(
        HARNESS_CODEX.to_string(),
        SubagentTierModels {
            fast: "gpt-6-codex".into(),
            ..Default::default()
        },
    )]));
    assert_eq!(
        catalog
            .resolve_subagent(None, ws, &parent, "helper", "", &rules)
            .await
            .tier,
        // The parent is the ladder's fast model, which caps its subagents.
        "fast"
    );
}

#[tokio::test]
async fn claude_control_models_without_inference() {
    let mut input = Vec::new();
    let output = br#"{"type":"control_response","response":{"subtype":"success","request_id":"models","response":{"models":[{"value":"default","displayName":"Recommended"},{"value":"new-live-model","displayName":"New model"}]}}}"#;
    let models = list_over_stdio(HARNESS_CLAUDE_CODE, &mut input, &output[..])
        .await
        .unwrap();
    assert_eq!(models.len(), 2);
    assert!(models[0].default);
    assert_eq!(models[1].id, "new-live-model");
    let sent = String::from_utf8(input).unwrap();
    assert!(!sent.contains(r#""user""#));
    assert_eq!(sent.matches('\n').count(), 1);
    assert!(sent.contains(r#""subtype":"initialize""#), "{sent}");
}

#[tokio::test]
async fn claude_model_labels_carry_the_version() {
    // Trimmed from Claude Code 2.1.322's initialize response.
    let output = concat!(
        r#"{"type":"control_response","response":{"subtype":"success","request_id":"models","response":{"models":["#,
        r#"{"value":"default","displayName":"Default (recommended)","description":"Use the default model (currently Opus 5.5) · $4/$20 per Mtok"},"#,
        r#"{"value":"opus","displayName":"Opus","description":"Opus 5.5 · Best for everyday, complex tasks · $4/$20 per Mtok"},"#,
        r#"{"value":"fable","displayName":"Fable","description":"Fable 5.2 · Most capable for your hardest and longest-running tasks · $8/$40 per Mtok"},"#,
        r#"{"value":"sonnet","displayName":"Sonnet","description":"Efficient for routine tasks"},"#,
        r#"{"value":"haiku","displayName":"Haiku"}]}}}"#
    );
    let models = list_over_stdio(HARNESS_CLAUDE_CODE, &mut Vec::new(), output.as_bytes())
        .await
        .unwrap();
    let got: BTreeMap<_, _> = models
        .iter()
        .map(|m| (m.id.as_str(), m.label.as_str()))
        .collect();
    let want = BTreeMap::from([
        ("default", "Default (recommended)"),
        ("opus", "Opus 5.5"),
        ("fable", "Fable 5.2"),
        ("sonnet", "Sonnet"),
        ("haiku", "Haiku"),
    ]);
    assert_eq!(got, want);
}

#[tokio::test]
async fn codex_models_pagination_and_defaults() {
    let mut input = Vec::new();
    let output = concat!(
        r#"{"id":1,"result":{}}"#,
        "\n",
        r#"{"method":"notification"}"#,
        "\n",
        r#"{"id":2,"result":{"data":[{"model":"new-codex","displayName":"New Codex","isDefault":true},{"model":"hidden-model","hidden":true}],"nextCursor":"next"}}"#,
        "\n",
        r#"{"id":3,"result":{"data":[{"model":"other-codex"}],"nextCursor":null}}"#
    );
    let models = list_over_stdio(HARNESS_CODEX, &mut input, output.as_bytes())
        .await
        .unwrap();
    assert_eq!(models.len(), 2);
    assert!(models[0].default);
    assert_eq!(models[1].label, "other-codex");
    let sent = String::from_utf8(input).unwrap();
    assert!(sent.contains(r#""cursor":"next""#), "{sent}");
    assert!(!sent.contains("thread/start") && !sent.contains("turn/start"));
}

#[tokio::test]
async fn local_discovery_fails_closed() {
    for output in [
        r#"{"id":1,"error":{"message":"private details"}}"#,
        r#"{"id":1,"result":{}}"#,
        "broken json",
    ] {
        let err = list_over_stdio(HARNESS_CODEX, &mut Vec::new(), output.as_bytes())
            .await
            .unwrap_err();
        assert!(!err.to_string().contains("private details"), "{err}");
    }
}

#[tokio::test]
async fn local_models_report_efforts() {
    let claude = concat!(
        r#"{"type":"control_response","response":{"subtype":"success","request_id":"models","response":{"models":["#,
        r#"{"value":"opus","displayName":"Opus","supportsEffort":true,"supportedEffortLevels":["low","medium","high","xhigh","max"]},"#,
        r#"{"value":"haiku-4","displayName":"Haiku 4"}]}}}"#
    );
    let models = list_over_stdio(HARNESS_CLAUDE_CODE, &mut Vec::new(), claude.as_bytes())
        .await
        .unwrap();
    assert_eq!(models.len(), 2);
    assert_eq!(models[0].efforts, EFFORTS);
    assert!(models[1].efforts.is_empty());

    let codex = concat!(
        r#"{"id":1,"result":{}}"#,
        "\n",
        r#"{"id":2,"result":{"data":[{"model":"gpt","displayName":"GPT","isDefault":true,"defaultReasoningEffort":"medium","#,
        r#""supportedReasoningEfforts":[{"reasoningEffort":"low"},{"reasoningEffort":"medium"},{"reasoningEffort":"max"},{"reasoningEffort":"ultra"}]}]}}"#
    );
    let models = list_over_stdio(HARNESS_CODEX, &mut Vec::new(), codex.as_bytes())
        .await
        .unwrap();
    assert_eq!(models.len(), 1);
    assert_eq!(models[0].efforts, ["low", "medium", "max"]);
    assert_eq!(models[0].default_effort, "medium");
}

#[tokio::test]
async fn codex_null_result_ends_listing() {
    let output = "{\"id\":1,\"result\":{}}\n{\"id\":2,\"result\":null}\n";
    let models = list_over_stdio(HARNESS_CODEX, &mut Vec::new(), output.as_bytes())
        .await
        .unwrap();
    assert!(models.is_empty());
}

// The API only ever asks a stand-in harness for models on the host; with no
// RUNNER_*_BIN it must not fall through to a real CLI on PATH.
#[tokio::test]
async fn discover_local_refuses_without_fake_binary() {
    let no_env = |_: &str| String::new();
    for (h, var) in [
        (HARNESS_CLAUDE_CODE, "RUNNER_CLAUDE_BIN"),
        (HARNESS_CODEX, "RUNNER_CODEX_BIN"),
        (HARNESS_ANTIGRAVITY, "RUNNER_ANTIGRAVITY_BIN"),
    ] {
        let err = discover_local_with_env(h, &no_env).await.unwrap_err();
        assert_eq!(
            err.to_string(),
            format!(
                "chatmodels: {var} is not set; only a fake harness is asked for models on the host"
            )
        );
    }
    assert_eq!(
        discover_local_with_env("other", &no_env)
            .await
            .unwrap_err()
            .to_string(),
        "unsupported harness"
    );
}

fn script(dir: &std::path::Path, name: &str, body: &str) -> String {
    use std::os::unix::fs::PermissionsExt as _;
    let path = dir.join(name);
    std::fs::write(&path, format!("#!/bin/sh\n{body}")).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path.to_string_lossy().into_owned()
}

#[tokio::test]
async fn discover_local_runs_the_fake_binary() {
    let dir = tempfile::tempdir().unwrap();
    let codex = script(
        dir.path(),
        "codex",
        "read init\necho '{\"id\":1,\"result\":{}}'\nread a\nread b\necho '{\"id\":2,\"result\":{\"data\":[{\"model\":\"gpt\",\"isDefault\":true}]}}'\n",
    );
    let agy = script(
        dir.path(),
        "agy",
        "echo 'gemini-4-carbon-high\tGemini 4 Carbon (High)'\n",
    );
    let missing = dir.path().join("missing").to_string_lossy().into_owned();
    let env = move |k: &str| match k {
        "RUNNER_CODEX_BIN" => codex.clone(),
        "RUNNER_ANTIGRAVITY_BIN" => agy.clone(),
        "RUNNER_CLAUDE_BIN" => missing.clone(),
        _ => String::new(),
    };
    let models = discover_local_with_env(HARNESS_CODEX, &env).await.unwrap();
    assert_eq!(models.len(), 1);
    assert_eq!(models[0].id, "gpt");
    let models = discover_local_with_env(HARNESS_ANTIGRAVITY, &env)
        .await
        .unwrap();
    assert_eq!(models[0].id, "gemini-4-carbon");
    assert_eq!(models[0].efforts, ["high"]);
    assert_eq!(
        discover_local_with_env(HARNESS_CLAUDE_CODE, &env)
            .await
            .unwrap_err()
            .to_string(),
        "local harness could not start"
    );
}

#[test]
fn discovery_argv_matches_go() {
    assert_eq!(
        discovery_argv(HARNESS_CODEX).unwrap(),
        ["codex", "app-server"]
    );
    assert_eq!(
        discovery_argv(HARNESS_ANTIGRAVITY).unwrap(),
        ["agy", "models"]
    );
    assert_eq!(discovery_argv(HARNESS_CLAUDE_CODE).unwrap()[0], "claude");
    assert!(discovery_argv("x").is_err());
}

#[test]
fn default_listing_ttl_is_one_hour() {
    assert_eq!(DEFAULT_LISTING_TTL, std::time::Duration::from_secs(3600));
}

#[tokio::test]
async fn catalog_refresh_uses_refresh_local_models_loader() {
    let normal_calls = Arc::new(AtomicUsize::new(0));
    let refresh_calls = Arc::new(AtomicUsize::new(0));
    let nc = normal_calls.clone();
    let rc = refresh_calls.clone();
    let catalog = Catalog {
        discover: Some(discover_fn(|h, _| {
            Ok(vec![model(&format!("{h}-m"), true, &["medium"])])
        })),
        local_models: Some(Arc::new(move |_| {
            nc.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Ok(vec![model("local-cached", true, &[])]) })
        })),
        refresh_local_models: Some(Arc::new(move |_| {
            rc.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Ok(vec![model("local-fresh", true, &[])]) })
        })),
        ..Catalog::default()
    };
    let ws = Uuid::new_v4();
    let listed = catalog.list_waiting(None, ws).await.unwrap();
    assert_eq!(normal_calls.load(Ordering::SeqCst), 1);
    assert_eq!(refresh_calls.load(Ordering::SeqCst), 0);
    let local = listed.iter().find(|h| h.harness == HARNESS_LOCAL).unwrap();
    assert_eq!(local.models[0].id, "local-cached");

    let refreshed = catalog.refresh(None, ws).await.unwrap();
    assert_eq!(normal_calls.load(Ordering::SeqCst), 1);
    assert_eq!(refresh_calls.load(Ordering::SeqCst), 1);
    let local = refreshed
        .iter()
        .find(|h| h.harness == HARNESS_LOCAL)
        .unwrap();
    assert_eq!(local.models[0].id, "local-fresh");
}
