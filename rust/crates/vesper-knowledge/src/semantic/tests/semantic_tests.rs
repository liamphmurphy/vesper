//! Port of `TestLocalSemanticIndexSearchPrivacyAndRelated` (`semantic_test.go`).
//!
//! Go seeds pages with `wiki.Save`; wiki is not ported yet, so pages are seeded through `crate::artifacts` and direct SQL (see `test_support::Fx::page`). The same applies to the sibling test files.

use super::super::test_support::setup;
use super::super::*;
use crate::memory::{Input, Owner, Scope, Source};

#[tokio::test]
async fn local_semantic_index_search_privacy_and_related() {
    let Some(fx) = setup().await else { return };
    let (ws, me) = (fx.ws, fx.me);
    let other = fx.other_user("other@example.com").await;
    let mem_svc = fx.memories();

    // 1. Knowledge pages: one shared OAuth page, one private page owned by `other`.
    let auth_page = fx
        .page(
            me,
            "Security/OAuth Passkeys",
            "OAuth Passkeys and Session Cookies",
            "Passkey rotation, browser cookies, and JWT refresh flow for single sign-on.",
            "shared",
        )
        .await;
    let priv_page = fx
        .page(
            other,
            "Private/Secret Login",
            "Secret Login Runbook",
            "Private credentials and password recovery steps for another person.",
            "private",
        )
        .await;

    // 2. Memories: one work memory about deployments, one life memory about workouts.
    let me_owner = Owner {
        workspace_id: ws,
        user_id: me,
        ..Owner::default()
    };
    let src = Source {
        label: "test".into(),
        ..Source::default()
    };
    let deploy_mem = mem_svc
        .save(
            &me_owner,
            Input {
                title: "Production rollout checklist".into(),
                summary:
                    "Always verify staging cutover and release rollback steps before shipping."
                        .into(),
                r#type: "work".into(),
                ..Input::default()
            },
            &src,
        )
        .await
        .expect("save deploy memory");
    let life_mem = mem_svc
        .save(
            &me_owner,
            Input {
                title: "Morning exercise routine".into(),
                summary: "Lift weights and prioritize protein intake for nutrition and muscle."
                    .into(),
                r#type: "life".into(),
                ..Input::default()
            },
            &src,
        )
        .await
        .expect("save life memory");

    // 3. Chats: one normal chat about passkeys, one temporary chat that MUST
    // NEVER be indexed.
    let p = fx.persona("Tester").await;
    let normal_chat = fx
        .chat(
            me,
            "Passkey review",
            false,
            &[(
                "user",
                "Let's review our signin token and OAuth session architecture.",
            )],
        )
        .await;
    let temp_chat = fx
        .chat(
            me,
            "Temporary",
            true,
            &[("user", "Temporary private login credentials discussion.")],
        )
        .await;

    let svc = Service::new(
        fx.pool().clone(),
        Some(std::sync::Arc::new(LocalConceptEmbedder)),
    );
    let stats = svc.index_workspace(ws, 0).await.expect("index");
    assert!(
        stats.embedded >= 4,
        "expected >= 4 embedded items, got {stats:?}"
    );

    // A second pass must skip unchanged items via content_hash.
    let stats2 = svc.index_workspace(ws, 0).await.expect("reindex");
    assert!(
        stats2.embedded == 0 && stats2.skipped >= 4,
        "expected incremental pass to skip unchanged rows, got {stats2:?}"
    );

    // A zero-lexical-overlap query ("login credentials") should hit the OAuth
    // Passkeys page and MUST NOT leak the other user's private page.
    let page_hits = svc
        .search_pages(ws, Some(me), false, None, "login credentials", 10)
        .await
        .expect("search pages");
    assert!(
        page_hits.iter().all(|h| h.id != priv_page),
        "leaked other user's private page: {page_hits:?}"
    );
    assert!(
        page_hits.iter().any(|h| h.id == auth_page),
        "expected 'login credentials' to find OAuth Passkeys page, got {page_hits:?}"
    );

    // ScopeRun must find work/project memory ("deploy pipeline") and NEVER
    // return the life memory ("fitness").
    let run_owner = Owner {
        workspace_id: ws,
        user_id: me,
        persona_id: Some(p),
        scope: Scope::Run,
        space_id: None,
    };
    let mem_hits = svc
        .search_memories(&run_owner, "", None, "deploy pipeline release", 10)
        .await
        .expect("search memories");
    assert!(
        mem_hits
            .first()
            .is_some_and(|h| h.id == deploy_mem.memory.id),
        "expected deploy memory hit, got {mem_hits:?}"
    );
    let life_hits = svc
        .search_memories(&run_owner, "", None, "fitness workout nutrition", 10)
        .await
        .expect("search life memories");
    assert!(
        life_hits.iter().all(|h| h.id != life_mem.memory.id),
        "ScopeRun leaked private life memory: {life_hits:?}"
    );

    // A temporary chat must NEVER be indexed or returned by chat search.
    let chat_hits = svc
        .search_chats(ws, me, None, "login credentials token", 10)
        .await
        .expect("search chats");
    assert!(
        chat_hits.iter().all(|h| h.id != temp_chat),
        "temporary chat was indexed or returned: {chat_hits:?}"
    );
    assert!(
        chat_hits.iter().any(|h| h.id == normal_chat),
        "expected normal chat in semantic search hits, got {chat_hits:?}"
    );

    // Related(chat -> page) should surface the OAuth Passkeys page and exclude
    // the source chat itself.
    let related = svc
        .related(RelatedQuery {
            workspace_id: ws,
            user_id: me,
            kind: KIND_CHAT.into(),
            source_id: normal_chat,
            limit: 10,
            ..RelatedQuery::default()
        })
        .await
        .expect("related");
    assert!(
        related
            .iter()
            .all(|r| !(r.kind == KIND_CHAT && r.id == normal_chat)),
        "Related returned the source chat itself"
    );
    assert!(
        related
            .iter()
            .all(|r| !(r.kind == KIND_PAGE && r.id == priv_page)),
        "Related leaked other user's private page"
    );
    assert!(
        related
            .iter()
            .any(|r| r.kind == KIND_PAGE && r.id == auth_page),
        "expected Related(chat) to surface OAuth Passkeys page, got {related:?}"
    );

    // Status counts what was indexed; throttling is reported.
    svc.set_throttled(true);
    let st = svc.status(ws).await.expect("status");
    assert_eq!(st.model, LocalConceptEmbedder.model());
    assert!(
        st.throttled && st.docs.get(KIND_PAGE).copied().unwrap_or(0) >= 2,
        "{st:?}"
    );
    assert!(
        st.chunks.get(KIND_CHAT).copied().unwrap_or(0) >= 1,
        "{st:?}"
    );

    // A removed source's embeddings are dropped by the orphan sweep.
    sqlx::query("DELETE FROM memories WHERE id = $1")
        .bind(life_mem.memory.id)
        .execute(fx.pool())
        .await
        .expect("delete memory");
    svc.index_workspace(ws, 0).await.expect("sweep");
    let remaining = svc.workspace_entries(ws).await.expect("entries");
    assert!(remaining.iter().all(|e| e.source_id != life_mem.memory.id));
    // A page that shrinks drops its stale trailing chunks.
    let long = "OAuth token rotation details. ".repeat(60);
    let big = fx
        .page(me, "Big/Long Page", "Long Page", &long, "shared")
        .await;
    svc.index_workspace(ws, 0).await.expect("index big");
    let chunks_before = svc
        .workspace_entries(ws)
        .await
        .expect("entries")
        .iter()
        .filter(|e| e.source_id == big)
        .count();
    assert!(
        chunks_before > 1,
        "long page should chunk, got {chunks_before}"
    );
    sqlx::query(
        "UPDATE artifact_versions SET body_md = 'short now' WHERE id = (SELECT current_version_id FROM artifacts WHERE id = $1)",
    )
    .bind(big)
    .execute(fx.pool())
    .await
    .expect("shrink");
    svc.index_workspace(ws, 0).await.expect("reindex shrunk");
    let chunks_after = svc
        .workspace_entries(ws)
        .await
        .expect("entries")
        .iter()
        .filter(|e| e.source_id == big)
        .count();
    assert_eq!(chunks_after, 1);
}
