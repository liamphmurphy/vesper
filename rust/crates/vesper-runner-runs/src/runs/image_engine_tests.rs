//! Tests of `image_engine.rs`, plus the service
//! methods against a database.

use std::sync::Arc;

use vesper_db::testdb;

use super::*;
use crate::chatmodels::Model;

fn harness(name: &str, available: bool, reason: &str, models: Vec<Model>) -> Harness {
    Harness {
        harness: name.to_owned(),
        available,
        unavailable_reason: reason.to_owned(),
        models,
        ..Harness::default()
    }
}

/// The pick with Gemini API unconfigured.
fn pick_image_engine(catalog: &[Harness], preference: &str) -> Result<(String, String), String> {
    pick_image_engine_with(catalog, &GeminiImageInfo::default(), preference)
}

#[test]
fn pick_image_engine_with_gemini() {
    let codex_ready = harness(
        HARNESS_CODEX,
        true,
        "",
        vec![Model {
            id: "codex-main".into(),
            default: true,
            ..Model::default()
        }],
    );
    let codex_down = harness(HARNESS_CODEX, false, "not connected", vec![]);
    let agy_down = harness(HARNESS_ANTIGRAVITY, false, "not connected", vec![]);
    let gemini_ready = GeminiImageInfo {
        available: true,
        model: "gemini-3-pro-image".into(),
        reason: String::new(),
    };
    let gemini_down = GeminiImageInfo {
        available: false,
        model: String::new(),
        reason: "Add a Gemini API key in Settings → Workspace → Media providers.".into(),
    };

    assert!(valid_image_engine(ENGINE_GEMINI));
    assert_eq!(image_engine_label(ENGINE_GEMINI), "Gemini API");

    // Explicit Gemini API selection works even when Codex is also connected.
    let got = pick_image_engine_with(
        &[codex_ready.clone(), agy_down.clone()],
        &gemini_ready,
        ENGINE_GEMINI,
    );
    assert_eq!(got, Ok((ENGINE_GEMINI.into(), "gemini-3-pro-image".into())));

    // Explicit Gemini API when unconfigured reports Gemini's reason.
    let got = pick_image_engine_with(
        std::slice::from_ref(&codex_ready),
        &gemini_down,
        ENGINE_GEMINI,
    );
    assert_eq!(
        got,
        Err("Gemini API Add a Gemini API key in Settings → Workspace → Media providers.".into())
    );

    // Auto prefers Codex over Gemini when Codex is connected.
    let got = pick_image_engine_with(
        &[codex_ready.clone(), agy_down.clone()],
        &gemini_ready,
        ENGINE_AUTO,
    );
    assert_eq!(got, Ok((ENGINE_CODEX.into(), "codex-main".into())));

    // Auto falls back to Gemini API when neither Codex nor Antigravity is connected.
    let got = pick_image_engine_with(
        &[codex_down.clone(), agy_down.clone()],
        &gemini_ready,
        ENGINE_AUTO,
    );
    assert_eq!(got, Ok((ENGINE_GEMINI.into(), "gemini-3-pro-image".into())));

    // Nothing connected: each candidate is named.
    let got = pick_image_engine(&[codex_down, agy_down], "");
    assert_eq!(
        got,
        Err("no image engine is connected (Codex isn't available: not connected; Antigravity isn't available: not connected; Gemini API isn't configured)".into())
    );
}

#[test]
fn picks_the_default_model_else_the_last_listed() {
    let models = |ms: &[(&str, bool)]| {
        ms.iter()
            .map(|(id, default)| Model {
                id: (*id).into(),
                default: *default,
                ..Model::default()
            })
            .collect::<Vec<_>>()
    };
    let c = [harness(
        HARNESS_CODEX,
        true,
        "",
        models(&[("a", false), ("b", true), ("c", false)]),
    )];
    assert_eq!(
        pick_image_engine(&c, ENGINE_CODEX),
        Ok((ENGINE_CODEX.into(), "b".into()))
    );
    let c = [harness(
        HARNESS_CODEX,
        true,
        "",
        models(&[("a", false), ("c", false)]),
    )];
    assert_eq!(
        pick_image_engine(&c, ENGINE_CODEX),
        Ok((ENGINE_CODEX.into(), "a".into()))
    );
    let c = [harness(HARNESS_CODEX, true, "", vec![])];
    assert_eq!(
        pick_image_engine(&c, ENGINE_CODEX),
        Err("Codex has no models available".into())
    );
    assert_eq!(
        pick_image_engine(&[], "bogus"),
        Err("an image engine isn't available".into())
    );
}

struct Env {
    svc: Service,
    ws: Uuid,
    _db: testdb::TestDb,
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
    Some(Env {
        svc: Service::new(pool),
        ws: me.workspace_id,
        _db: db,
    })
}

#[tokio::test]
async fn the_workspace_choice_round_trips_and_is_validated() {
    let Some(e) = env().await else { return };
    assert_eq!(
        e.svc.workspace_image_engine(e.ws).await.unwrap(),
        ENGINE_AUTO
    );
    e.svc
        .set_workspace_image_engine(e.ws, ENGINE_GEMINI)
        .await
        .unwrap();
    assert_eq!(
        e.svc.workspace_image_engine(e.ws).await.unwrap(),
        ENGINE_GEMINI
    );
    let err = e.svc.set_workspace_image_engine(e.ws, "dalle").await;
    assert!(matches!(err, Err(AppError::Invalid { .. })), "{err:?}");

    let mut conn = e.svc.pool.acquire().await.unwrap();
    // A persona's own choice wins; auto means auto; "" inherits.
    assert_eq!(
        image_engine_preference(&mut conn, e.ws, ENGINE_CODEX)
            .await
            .unwrap(),
        ENGINE_CODEX
    );
    assert_eq!(
        image_engine_preference(&mut conn, e.ws, ENGINE_AUTO)
            .await
            .unwrap(),
        ENGINE_AUTO
    );
    assert_eq!(
        image_engine_preference(&mut conn, e.ws, "").await.unwrap(),
        ENGINE_GEMINI
    );
    // A workspace that doesn't exist reads as auto.
    assert_eq!(
        image_engine_preference(&mut conn, Uuid::new_v4(), "")
            .await
            .unwrap(),
        ENGINE_AUTO
    );
}

#[tokio::test]
async fn options_report_each_engine_and_the_gemini_status() {
    let Some(mut e) = env().await else { return };
    let opts = e.svc.image_engine_options(e.ws).await.unwrap();
    assert_eq!(
        opts.iter().map(|o| o.engine.as_str()).collect::<Vec<_>>(),
        IMAGE_ENGINES
    );
    let gemini = &opts[2];
    assert!(!gemini.available);
    assert_eq!(gemini.reason, "isn't configured");
    assert_eq!(gemini.label, "Gemini API");

    e.svc.gemini_image_status = Some(Arc::new(|_ws| {
        Box::pin(async { ("gemini-img".to_owned(), true, String::new()) })
    }));
    let opts = e.svc.image_engine_options(e.ws).await.unwrap();
    assert!(opts[2].available);
    assert_eq!(opts[2].model, "gemini-img");
    assert_eq!(opts[2].reason, "");
}
