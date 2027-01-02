//! Persona service tests against a migrated clone (`TEST_DATABASE_URL`).
//! These check the SQL and transaction logic directly (the HTTP API tests
//! cover the routes).

use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_db::testdb::{self, TestDb};

use super::prgates_policy::{PRESET_FAST, Policy};
use super::service::{NewInput, Owner, Patch, Service};

pub(crate) async fn migrated() -> Option<TestDb> {
    match testdb::new().await {
        Ok(db) => Some(db),
        Err(e) if e.is_skip() => {
            eprintln!("skipping: {e}");
            None
        }
        Err(e) => panic!("{e}"),
    }
}

/// Seeds the first workspace (local user plus the built-in "Assistant"
/// default persona) and returns its owner.
pub(crate) async fn seeded_owner(db: &TestDb) -> Owner {
    vesper_db::seed::run(&db.pool, &vesper_db::seed::Options::default(), |p| {
        Ok::<_, std::convert::Infallible>(p.to_owned())
    })
    .await
    .unwrap();
    let me = vesper_db::identity::get_local_user(&db.pool)
        .await
        .unwrap()
        .unwrap();
    Owner {
        workspace_id: me.workspace_id,
        user_id: me.id,
    }
}

fn input(name: &str) -> NewInput {
    NewInput {
        name: name.to_owned(),
        ..NewInput::default()
    }
}

#[tokio::test]
async fn personas_create_update_default_and_delete() {
    let Some(db) = migrated().await else { return };
    let o = seeded_owner(&db).await;
    let svc = Service {
        pool: db.pool.clone(),
    };
    let seeded = svc.default(o).await.unwrap().unwrap();
    assert_eq!(seeded.name, "Assistant");
    assert!(seeded.stream_enabled);

    let coder = svc
        .create(
            o,
            &NewInput {
                color: Some("#AABBCC".into()),
                code: Some(true),
                repos: Some(vec!["https://GitHub.com/a/b/".into()]),
                image_engine: Some("codex".into()),
                default_harness: Some("codex".into()),
                default_model: Some("gpt-5".into()),
                pr_gates: Some(Policy {
                    preset: PRESET_FAST.into(),
                    ..Policy::default()
                }),
                is_default: true,
                ..input("Coder")
            },
        )
        .await
        .unwrap();
    assert_eq!(coder.color, "#aabbcc");
    assert_eq!(coder.repos, ["https://github.com/a/b"]);
    assert_eq!(coder.image_engine, "codex");
    assert_eq!(
        (coder.default_harness.as_str(), coder.default_model.as_str()),
        ("codex", "gpt-5")
    );
    assert!(coder.is_default && coder.can_code && coder.suggest_followups && coder.stream_enabled);
    assert_eq!(coder.pr_gates["preset"], "fast");
    assert_eq!(coder.vm_deps, serde_json::json!({}));
    assert!(!svc.get(o, seeded.id).await.unwrap().is_default);

    // Non-default personas default to stream_enabled = false until opted in.
    let helper = svc.create(o, &input("Helper")).await.unwrap();
    assert!(!helper.is_default);
    assert!(!helper.stream_enabled);
    let opted_in = svc
        .update(
            o,
            helper.id,
            &Patch {
                revision: helper.revision,
                stream_enabled: Some(true),
                ..Patch::default()
            },
        )
        .await
        .unwrap();
    assert!(opted_in.stream_enabled);
    svc.delete(o, opted_in.id, None).await.unwrap();

    // Names are unique per person, case-insensitively and trimmed.
    match svc.create(o, &input("  coder ")).await {
        Err(AppError::Invalid { field, .. }) if field == "name" => {}
        other => panic!("duplicate name: {other:?}"),
    }
    match svc.create(o, &input("")).await {
        Err(AppError::Invalid { field, .. }) if field == "name" => {}
        other => panic!("empty name: {other:?}"),
    }

    // A stale revision is a conflict; a fresh one bumps it.
    let stale = Patch {
        revision: coder.revision - 1,
        name: Some("Coder 2".into()),
        ..Patch::default()
    };
    assert!(matches!(
        svc.update(o, coder.id, &stale).await,
        Err(AppError::Conflict { .. })
    ));
    let updated = svc
        .update(
            o,
            coder.id,
            &Patch {
                revision: coder.revision,
                name: Some("Coder 2".into()),
                default_model: Some("auto".into()),
                voice_name: Some("  alloy ".into()),
                repos: Some(vec![]),
                ..Patch::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(updated.name, "Coder 2");
    assert_eq!(updated.revision, coder.revision + 1);
    assert_eq!(
        (
            updated.default_harness.as_str(),
            updated.default_model.as_str()
        ),
        ("", "")
    );
    assert_eq!(updated.voice_name, "alloy");
    assert!(updated.repos.is_empty());
    match svc
        .update(
            o,
            coder.id,
            &Patch {
                revision: updated.revision,
                name: Some("assistant".into()),
                ..Patch::default()
            },
        )
        .await
    {
        Err(AppError::Invalid { field, .. }) if field == "name" => {}
        other => panic!("rename onto another persona: {other:?}"),
    }

    // Default swaps are idempotent; deleting the default promotes another.
    let back = svc.set_default(o, seeded.id).await.unwrap();
    assert!(back.is_default);
    let again = svc.set_default(o, seeded.id).await.unwrap();
    assert_eq!(again.revision, back.revision);
    assert!(matches!(
        svc.delete(o, seeded.id, Some(back.revision + 5)).await,
        Err(AppError::Conflict { .. })
    ));
    let gone = svc.delete(o, seeded.id, Some(back.revision)).await.unwrap();
    assert!(gone.is_default);
    let promoted = svc.default(o).await.unwrap().unwrap();
    assert_eq!(promoted.id, coder.id);
    assert_eq!(svc.list(o).await.unwrap().len(), 1);

    // Another person never sees it.
    let stranger = Owner {
        workspace_id: o.workspace_id,
        user_id: Uuid::new_v4(),
    };
    assert!(matches!(
        svc.get(stranger, coder.id).await,
        Err(AppError::NotFound)
    ));
    db.close().await;
}

#[tokio::test]
async fn personas_avatar_and_character() {
    let Some(db) = migrated().await else { return };
    let o = seeded_owner(&db).await;
    let svc = Service {
        pool: db.pool.clone(),
    };
    let p = svc.create(o, &input("Painter")).await.unwrap();

    // Clearing an avatar that isn't there changes nothing.
    let (same, old) = svc.set_avatar(o, p.id, None, None).await.unwrap();
    assert_eq!((same.revision, old), (p.revision, None));
    assert!(svc.set_avatar(o, p.id, Some("k"), None).await.is_err());

    let (with, old) = svc
        .set_avatar(o, p.id, Some("key-1"), Some("image/png"))
        .await
        .unwrap();
    assert_eq!((with.avatar_key.as_deref(), old), (Some("key-1"), None));
    let (_, old) = svc
        .set_avatar(o, p.id, Some("key-2"), Some("image/png"))
        .await
        .unwrap();
    assert_eq!(old.as_deref(), Some("key-1"));

    let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64"><circle cx="32" cy="32" r="9"/></svg>"#;
    let (ch, old) = svc.set_character(o, p.id, svg, None, None).await.unwrap();
    assert_eq!(ch.character_svg.as_deref(), Some(svg));
    assert_eq!((ch.avatar_key, old.as_deref()), (None, Some("key-2")));
    let (fb, old) = svc
        .set_character_fallback(o, p.id, "fallback", "image/png")
        .await
        .unwrap();
    assert_eq!((fb.avatar_key.as_deref(), old), (Some("fallback"), None));
    let (cleared, old) = svc.clear_character(o, p.id).await.unwrap();
    assert!(cleared.character_svg.is_none() && cleared.avatar_key.is_none());
    assert_eq!(old.as_deref(), Some("fallback"));
    let (noop, old) = svc.clear_character(o, p.id).await.unwrap();
    assert_eq!((noop.revision, old), (cleared.revision, None));

    match svc.set_character(o, p.id, "<svg/>", None, None).await {
        Err(AppError::Invalid { field, .. }) if field == "character_svg" => {}
        other => panic!("bad svg: {other:?}"),
    }
    db.close().await;
}
