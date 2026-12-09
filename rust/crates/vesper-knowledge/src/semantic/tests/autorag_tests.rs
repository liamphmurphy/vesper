//! Ports of the DB tests of `autorag_test.go`.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::BoxFuture;
use uuid::Uuid;
use vesper_core::error::AppError;

use super::super::pdf_text::tests::make_test_flate_pdf;
use super::super::test_support::{Scripted, setup};
use super::super::*;
use crate::memory::{Input, Owner, Source};

struct MemBlobReader(HashMap<String, Vec<u8>>);

impl BlobReader for MemBlobReader {
    fn read<'a>(
        &'a self,
        bucket: &'a str,
        key: &'a str,
        limit: u64,
    ) -> BoxFuture<'a, Result<Vec<u8>, AppError>> {
        Box::pin(async move {
            match self.0.get(&format!("{bucket}/{key}")) {
                Some(b) => Ok(b.iter().copied().take(limit as usize).collect()),
                None => Err(AppError::NotFound),
            }
        })
    }
}

fn ids(res: &RecallResult) -> HashMap<String, &RecalledItem> {
    res.items.iter().map(|i| (i.id.clone(), i)).collect()
}

/// Port of `TestRecallForTurnFullTranscriptLibraryPinMuteAndPrivacy`.
#[tokio::test]
async fn recall_for_turn_full_transcript_library_pin_mute_and_privacy() {
    let Some(fx) = setup().await else { return };
    let (ws, me) = (fx.ws, fx.me);

    // A Knowledge page, a long-tail Memory, a multi-turn Chat, and a PDF Library item.
    let page = fx
        .page(
            me,
            "Security/OAuth Passkey",
            "OAuth Passkey Runbook",
            "Use WebAuthn passkeys and HttpOnly cookies for zero-trust SSO authentication.",
            "private",
        )
        .await;
    // An internal agent-audience page must NEVER be recalled into a user chat.
    let agent_page = fx
        .page(
            me,
            "Internal/Agent Scratch",
            "Internal Agent Scratch",
            "WebAuthn passkeys internal agent instructions secret",
            "agent",
        )
        .await;
    let tail_mem = fx
        .memories()
        .save(
            &Owner {
                workspace_id: ws,
                user_id: me,
                ..Owner::default()
            },
            Input {
                title: "Zero-trust authentication preference".into(),
                summary: "Prefer passkeys and hardware security keys over SMS OTP for login."
                    .into(),
                r#type: "preference".into(),
                ..Input::default()
            },
            &Source {
                label: "test".into(),
                ..Source::default()
            },
        )
        .await
        .expect("save memory")
        .memory
        .id;
    let old_chat = fx
        .chat(
            me,
            "Auth migration thread",
            false,
            &[
                (
                    "user",
                    "Let us migrate WebAuthn passkeys and SSO token rotation before launch.",
                ),
                (
                    "assistant",
                    "Agreed: we will roll out passkeys with HttpOnly refresh cookies.",
                ),
            ],
        )
        .await;

    // PDF Library item indexed locally via FlateDecode extraction.
    let pdf =
        make_test_flate_pdf("Passkey SSO migration checklist and WebAuthn token verification");
    let lib_item = fx
        .library_item(
            "SSO Checklist PDF",
            "sso-checklist.pdf",
            "application/pdf",
            pdf.len() as i64,
            "docs/sso-checklist.pdf",
        )
        .await;

    // An unrelated page to test that explicit pinning overrides low similarity.
    let pin_page = fx
        .page(
            me,
            "DnD/House Rules",
            "Umbra D&D House Rules",
            "Drinking a healing potion is a bonus action in combat.",
            "private",
        )
        .await;

    let sem = Service::new(fx.pool().clone(), Some(Arc::new(LocalConceptEmbedder))).with_blobs(
        Arc::new(MemBlobReader(HashMap::from([(
            "artifacts/docs/sso-checklist.pdf".to_owned(),
            pdf,
        )]))),
        "artifacts",
    );
    sem.index_workspace(ws, 0).await.expect("index");

    let active_chat = fx.chat(me, "Current chat", false, &[]).await;

    // Pin the D&D page to this chat, and mute the OAuth page globally.
    super::super::store::upsert_chat_context_preference(
        fx.pool(),
        ws,
        me,
        Some(active_chat),
        KIND_PAGE,
        pin_page,
        "pin",
    )
    .await
    .expect("pin");
    super::super::store::upsert_chat_context_preference(
        fx.pool(),
        ws,
        me,
        None,
        KIND_PAGE,
        page,
        "mute",
    )
    .await
    .expect("mute");

    let res = sem
        .recall_for_turn(RecallQuery {
            workspace_id: ws,
            user_id: me,
            chat_id: active_chat,
            prompt: "How should we handle WebAuthn passkeys and SSO login tokens?".into(),
            // `tail_mem` is NOT in the top-50 index -> gets the tail boost.
            already_indexed_memory_ids: Some(HashSet::new()),
            ..RecallQuery::default()
        })
        .await
        .expect("recall");

    let got = ids(&res);
    let pinned = got.get(&pin_page.to_string());
    assert!(
        pinned.is_some_and(|it| it.pinned && it.pin_scope == "chat"),
        "expected chat-pinned page {pin_page} with pin_scope=chat, got {:?}",
        res.items
    );
    assert!(
        !got.contains_key(&page.to_string()),
        "muted page {page} must be excluded: {:?}",
        res.items
    );
    assert!(
        !got.contains_key(&agent_page.to_string()),
        "agent-audience page {agent_page} must never be recalled into a user chat"
    );
    assert!(
        got.contains_key(&tail_mem.to_string()),
        "expected long-tail memory {tail_mem} recalled, got {:?}",
        res.items
    );
    assert!(
        got.contains_key(&old_chat.to_string()),
        "expected past chat {old_chat} recalled, got {:?}",
        res.items
    );
    assert!(
        got.contains_key(&lib_item.to_string()),
        "expected PDF library item {lib_item} recalled, got {:?}",
        res.items
    );

    // The async bump of recalled memories updates recall_count.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    loop {
        let count: i32 = sqlx::query_scalar("SELECT recall_count FROM memories WHERE id = $1")
            .bind(tail_mem)
            .fetch_one(fx.pool())
            .await
            .expect("recall_count");
        if count >= 1 {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "expected recall_count >= 1 for recalled memory"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    // FormatAutoRAGPrompt produces a crisp XML block.
    let xml = format_auto_rag_prompt(&res);
    assert!(
        xml.contains("<relevant_context") && xml.contains("SSO Checklist PDF"),
        "unexpected formatted Auto-RAG block: {xml}"
    );

    // Context preference listing enriches pins and mutes with titles.
    let prefs = sem
        .list_context_preferences(ws, me, Some(active_chat))
        .await
        .expect("prefs");
    assert_eq!(prefs.len(), 2, "{prefs:?}");
    let pin = prefs.iter().find(|p| p.mode == "pin").expect("pin pref");
    assert_eq!(pin.title, "Umbra D&D House Rules");
    assert_eq!(pin.href, format!("/knowledge/{pin_page}"));
    assert_eq!(pin.chat_id, Some(active_chat));
    let mute = prefs.iter().find(|p| p.mode == "mute").expect("mute pref");
    assert_eq!(mute.chat_id, None);
}

/// Port of `TestRecallForTurnSuppressesNoisyAppleNLEmbeddingHits`.
#[tokio::test]
async fn recall_for_turn_suppresses_noisy_apple_nl_embedding_hits() {
    let Some(fx) = setup().await else { return };
    let (ws, me) = (fx.ws, fx.me);

    fx.page(
        me,
        "Clippings/Goldman Interview",
        "Not your typical Goldman interview question",
        "Source: reddit.com/r/TheFinanceCareer finance career interview question.",
        "private",
    )
    .await;
    fx.page(
        me,
        "Ops/K8s Ingress",
        "Kubernetes Ingress Tuning",
        "Configure NGINX proxy buffer sizes and upstream keepalive connections.",
        "private",
    )
    .await;
    let auth_page = fx
        .page(
            me,
            "Security/OAuth Passkey",
            "OAuth Passkey Runbook",
            "Use WebAuthn passkeys and HttpOnly cookies for zero-trust SSO authentication.",
            "private",
        )
        .await;
    // Unrelated prose chapter with common words ("right", "corner",
    // "attention", "window") and a single non-filler overlap ("icon"):
    // reproduces the false-recall failure mode observed on apple-nl-en-v1.
    fx.page(
        me,
        "projects/book/chapters/Chapter 1",
        "Chapter 1",
        "Luna sat near the open window sill on her right ankle. The small icon begged for her attention from the corner of his lit eye.",
        "private",
    )
    .await;

    // Vectors chosen so dot(q, doc) reproduces real apple-nl-en-v1 anisotropy.
    let emb = Scripted::arc(
        "apple-nl-en-v1",
        vec![
            ("Agreed, go ahead", vec![0.0, 0.0, 1.0, 0.0]),
            ("menu bar status icon", vec![1.0, 0.0, 0.0, 0.0]),
            ("sign-in credentials", vec![1.0, 0.0, 0.0, 0.0]),
            ("Goldman interview", vec![0.28, 0.1469, 0.95, 0.0]),
            ("Chapter 1", vec![0.72, 0.6939, 0.0, 0.0]),
            ("Kubernetes Ingress Tuning", vec![0.68, 0.7332, 0.0, 0.0]),
            ("OAuth Passkey Runbook", vec![0.48, 0.8772, 0.0, 0.0]),
        ],
        None,
    );
    let sem = Service::new(fx.pool().clone(), Some(emb));
    sem.index_workspace(ws, 0).await.expect("index");
    let recall = |prompt: &'static str| {
        sem.recall_for_turn(RecallQuery {
            workspace_id: ws,
            user_id: me,
            prompt: prompt.into(),
            ..RecallQuery::default()
        })
    };

    // 1. A conversational PR confirmation has zero substantive topic stems ->
    // semantic recall is skipped even if a doc has 0.95 cosine.
    let noisy = recall("Agreed, go ahead and fix these in a single PR please? It all looked good")
        .await
        .expect("recall");
    assert!(
        noisy.items.is_empty(),
        "expected zero recalls for generic PR prompt, got {:?}",
        noisy.items
    );

    // 2. A real-world UI question sharing filler words and one stray stem
    // ("icon") against a high-cosine (0.72) prose hub must NOT corroborate.
    let menu = recall("Can we add a macOS menu bar status icon in the top right corner when an agent needs attention?")
        .await
        .expect("recall");
    assert!(
        menu.items.is_empty(),
        "expected zero recalls for unrelated prose hub, got {:?}",
        menu.items
    );

    // 3. A concept-corroborated domain prompt recalls OAuth Passkey (~0.48 +
    // multi-term auth concept), while rejecting higher-cosine uncorroborated
    // Chapter 1 (0.72) and K8s (0.68) docs.
    let auth = recall("How should user sign-in credentials be verified?")
        .await
        .expect("recall");
    assert!(
        auth.items.len() == 1 && auth.items[0].id == auth_page.to_string(),
        "expected only authPage {auth_page} recalled, got {:?}",
        auth.items
    );
}

/// Port of `TestRecallForTurnCalibratedBGESmallThresholdsAndAsymmetricQuery`.
#[tokio::test]
async fn recall_for_turn_calibrated_bge_small_thresholds_and_asymmetric_query() {
    let Some(fx) = setup().await else { return };
    let (ws, me) = (fx.ws, fx.me);

    fx.page(
        me,
        "projects/book/Chapter 0",
        "Chapter 0",
        "Lelan sighed of suffering once more as he stepped into the dusty courtyard.",
        "private",
    )
    .await;
    let auth_page = fx
        .page(
            me,
            "Security/OAuth Passkey",
            "OAuth Passkey Runbook",
            "Use WebAuthn passkeys and HttpOnly cookies for zero-trust SSO authentication.",
            "private",
        )
        .await;
    let sword_page = fx
        .page(
            me,
            "DnD/Eclipse Greatsword",
            "Eclipse Greatsword",
            "Deals 2d6 slashing damage plus 1d6 necrotic damage with the Graze mastery property.",
            "private",
        )
        .await;

    // Mirrors the measured BAAI/bge-small-en-v1.5 cosine distribution:
    // - unrelated prose distractors: 0.48–0.55 (below the 0.66 pure floor)
    // - corroborated auth query: 0.633 (>= 0.60 corroborated floor)
    // - zero-overlap DnD blade query: 0.67 (>= 0.66 pure-semantic floor)
    let emb = Scripted::arc(
        MODEL_BGE_SMALL_EN_V15,
        vec![
            ("Chapter 0", vec![0.55, 0.744, 0.38, 0.0]),
            ("OAuth Passkey", vec![0.633, 0.6628, 0.40, 0.0]),
            ("Eclipse Greatsword", vec![0.43, 0.6051, 0.67, 0.0]),
        ],
        Some(vec![
            ("RAG sources", vec![1.0, 0.0, 0.0, 0.0]),
            ("sign-in credentials", vec![1.0, 0.0, 0.0, 0.0]),
            ("two-handed blade", vec![0.0, 0.0, 1.0, 0.0]),
        ]),
    );
    let sem = Service::new(fx.pool().clone(), Some(emb.clone()));
    sem.index_workspace(ws, 0).await.expect("index");
    let recall = |prompt: &'static str| {
        sem.recall_for_turn(RecallQuery {
            workspace_id: ws,
            user_id: me,
            prompt: prompt.into(),
            ..RecallQuery::default()
        })
    };

    // 1. An unrelated RAG question must NOT recall Chapter 0 (0.55) or OAuth
    // (0.633 uncorroborated < 0.66).
    let rag = recall("Personas are grabbing bogus RAG sources for unrelated questions")
        .await
        .expect("recall");
    assert!(
        rag.items.is_empty(),
        "expected 0 recalls on bge-small-en-v1.5, got {:?}",
        rag.items
    );

    // 2. A corroborated auth prompt recalls OAuth Passkey (0.633 >= 0.60).
    let auth = recall("How should user sign-in credentials be verified?")
        .await
        .expect("recall");
    assert!(
        auth.items.len() == 1 && auth.items[0].id == auth_page.to_string(),
        "expected OAuth Passkey {auth_page}, got {:?}",
        auth.items
    );

    // 3. A zero-lexical-overlap query with high BGE cosine (0.67 >= 0.66)
    // recalls Eclipse Greatsword.
    let dnd = recall("Which paladin two-handed blade should I equip?")
        .await
        .expect("recall");
    assert!(
        dnd.items.len() == 1 && dnd.items[0].id == sword_page.to_string(),
        "expected pure-semantic recall of Eclipse Greatsword {sword_page}, got {:?}",
        dnd.items
    );
    assert_eq!(
        emb.query_calls.load(std::sync::atomic::Ordering::SeqCst),
        3,
        "expected RecallForTurn to use asymmetric embed_query (3 calls)"
    );
    let _ = Uuid::nil();
}
