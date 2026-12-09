//! Ports of `audience_test.go` and `reviews_test.go`.

use std::collections::HashMap;

use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_core::pageview;
use vesper_harness::agentdef::Mode;

use super::Save;
use super::backlinks::{Ref, backlinks, lookup_ref};
use super::graph::{autocomplete, local_graph, search};
use super::notes::{MODE_CREATE, set_page_controls};
use super::queries::{get_artifact, get_artifact_version, list_notes};
use super::reviews::ReviewDecision;
use super::test_support::setup;
use crate::artifacts::{PUBLISHED, PageChange, SUGGESTED};
use crate::links::{self, KIND_UNRESOLVED, get_note_by_path};

fn art_ref(id: Uuid) -> Ref {
    Ref {
        kind: "artifact".into(),
        id,
    }
}

#[tokio::test]
async fn private_page_never_reaches_agent_or_shared_views() {
    let Some(e) = setup().await else { return };
    let needle = "PrivatePayloadNeedle9cfe";
    let secret = e
        .save(
            &format!("Hidden/{needle}"),
            "Private payload 9cfe [[ADR-012]]",
        )
        .await;
    sqlx::query("UPDATE artifacts SET audience='private',owner_user_id=$2 WHERE id=$1")
        .bind(secret.note.id)
        .bind(e.me)
        .execute(e.pool())
        .await
        .expect("privatize");
    let mut c = e.pool().acquire().await.expect("conn");
    let rows = list_notes(&mut c, e.ws, None, true, None)
        .await
        .expect("notes");
    assert!(
        rows.iter().all(|r| r.id != secret.note.id),
        "note list leak"
    );
    let listed: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM artifacts WHERE workspace_id=$1 AND type='note' AND artifact_visible(audience, owner_user_id, $2::uuid)",
    )
    .bind(e.ws)
    .bind(None::<Uuid>)
    .fetch_all(&mut *c)
    .await
    .expect("list");
    assert!(!listed.contains(&secret.note.id), "artifact list leak");
    let owner = get_artifact(&mut c, e.ws, secret.note.id, Some(e.me))
        .await
        .expect("owner get");
    assert!(owner.is_some(), "owner can't see their page");
    let hits = search(&mut c, e.ws, needle, &[], 50).await.expect("search");
    assert!(
        hits.iter().all(|h| h.target.id != Some(secret.note.id)),
        "search leak"
    );
    let ac = autocomplete(&mut c, e.ws, needle)
        .await
        .expect("autocomplete");
    assert!(
        ac.iter().all(|h| h.id != Some(secret.note.id)),
        "autocomplete leak"
    );
    let bl = backlinks(&mut c, e.ws, &art_ref(e.adr.id))
        .await
        .expect("backlinks");
    assert!(
        bl.iter().all(|b| b.source_id != secret.note.id),
        "backlink leak"
    );
    let hidden = backlinks(&mut c, e.ws, &art_ref(secret.note.id))
        .await
        .expect("hidden backlinks");
    assert!(hidden.is_empty(), "hidden target backlinks: {hidden:?}");
    let (nodes, edges) = local_graph(&mut c, e.ws, &art_ref(secret.note.id), 2)
        .await
        .expect("graph");
    let dump = format!("{nodes:?}{edges:?}");
    assert!(!dump.contains(&secret.note.id.to_string()), "graph leak");
    assert!(
        lookup_ref(&mut c, e.ws, &secret.note.id.to_string())
            .await
            .is_err(),
        "id lookup leaked"
    );
    let path = secret.note.path.clone().expect("path");
    let target = links::resolve(&mut c, e.ws, &path, "")
        .await
        .expect("resolve");
    assert_eq!(target.kind, KIND_UNRESOLVED, "resolver {target:?}");
    let v = get_artifact_version(
        &mut c,
        e.ws,
        secret.note.id,
        secret.version.as_ref().expect("version").id,
        None,
    )
    .await
    .expect("version query");
    assert!(v.is_none(), "version leak");
    // Runs may create a shared page at the same path without learning that a
    // private page exists.
    let atlas = e.agent("atlas").await;
    let shared = e
        .svc
        .agent_write(
            &atlas,
            &HashMap::from([("wiki:write".to_owned(), Mode::Allowed)]),
            Save {
                path,
                body: "Public independent page".into(),
                mode: MODE_CREATE.into(),
                ..Save::default()
            },
        )
        .await
        .expect("run write");
    assert_ne!(shared.note.id, secret.note.id);
}

#[tokio::test]
async fn person_discovery_excludes_agent_pages_unless_requested() {
    let Some(e) = setup().await else { return };
    let atlas = e.agent("atlas").await;
    let r = e
        .svc
        .agent_write(
            &atlas,
            &HashMap::new(),
            Save {
                path: "agents/atlas/Uniqueneedle".into(),
                body: "Uniqueneedle [[ADR-012]]".into(),
                ..Save::default()
            },
        )
        .await
        .expect("agent write");
    for include in [false, true] {
        pageview::person(
            e.me,
            pageview::include_agents(include, async {
                let mut c = e.pool().acquire().await.expect("conn");
                let hits = search(&mut c, e.ws, "Uniqueneedle", &[], 20)
                    .await
                    .expect("search");
                let found = hits.iter().any(|h| h.target.id == Some(r.note.id));
                assert_eq!(found, include, "search include={include}");
                let ac = autocomplete(&mut c, e.ws, "Uniqueneedle")
                    .await
                    .expect("ac");
                let found = ac.iter().any(|h| h.id == Some(r.note.id));
                assert_eq!(found, include, "autocomplete include={include}");
                let (nodes, _) = local_graph(&mut c, e.ws, &art_ref(e.adr.id), 1)
                    .await
                    .expect("graph");
                let found = nodes.iter().any(|n| n.target.id == Some(r.note.id));
                assert_eq!(found, include, "graph include={include}");
            }),
        )
        .await;
    }
}

#[tokio::test]
async fn private_page_owner_isolation() {
    let Some(e) = setup().await else { return };
    let r = e.save("Owner's note", "Private text").await;
    sqlx::query("UPDATE artifacts SET audience='private',owner_user_id=$2 WHERE id=$1")
        .bind(r.note.id)
        .bind(e.me)
        .execute(e.pool())
        .await
        .expect("privatize");
    let path = r.note.path.clone().expect("path");
    let mut c = e.pool().acquire().await.expect("conn");
    for viewer in [None, Some(Uuid::new_v4()), Some(e.me)] {
        let a = get_note_by_path(&mut c, e.ws, &path, viewer)
            .await
            .expect("query");
        if viewer == Some(e.me) {
            assert_eq!(a.map(|a| a.id), Some(r.note.id), "owner can't see note");
        } else {
            assert!(a.is_none(), "non-owner saw note");
        }
    }
}

#[tokio::test]
async fn private_creation_and_sharing_conflicts() {
    let Some(e) = setup().await else { return };
    e.save("Same path", "Shared text").await;
    let p = e
        .svc
        .save_as_user(
            e.ws,
            e.me,
            Save {
                path: "Same path".into(),
                body: "Private text".into(),
                mode: MODE_CREATE.into(),
                ..Save::default()
            },
        )
        .await
        .expect("private create");
    assert!(
        p.note.audience == "private" && p.note.owner_user_id == Some(e.me),
        "private default: {:?}",
        p.note
    );
    let res = e
        .svc
        .save_as_user(
            e.ws,
            e.me,
            Save {
                path: "Same path".into(),
                body: "Private text".into(),
                audience: "shared".into(),
                ..Save::default()
            },
        )
        .await;
    assert!(
        res.as_ref()
            .err()
            .is_some_and(|e| e.to_string().contains("Rename it first")),
        "sharing collision: {res:?}"
    );
    let atlas = e.agent("atlas").await;
    let res = e
        .svc
        .agent_write(
            &atlas,
            &HashMap::new(),
            Save {
                path: "Same path".into(),
                body: "Agent text".into(),
                audience: "private".into(),
                ..Save::default()
            },
        )
        .await;
    assert!(res.is_err(), "agent accepted audience");
}

// ------------------------------------------------------------------ reviews

#[tokio::test]
async fn page_review_rebases_and_preserves_human_edits() {
    let Some(e) = setup().await else { return };
    pageview::person(e.me, async {
        let base = e
            .save("Reviews/Test", "# Review\n\nFirst.\n\nMiddle.\n\nLast.\n")
            .await;
        let chat: Uuid = sqlx::query_scalar(
            "INSERT INTO chat_sessions (workspace_id, title, created_by, agent_id, harness, model, effort) VALUES ($1, 'Review conversation', $2, $3, 'codex', 'test', 'high') RETURNING id",
        )
        .bind(e.ws)
        .bind(e.me)
        .bind(e.atlas)
        .fetch_one(e.pool())
        .await
        .expect("chat");
        sqlx::query(
            "WITH page AS (
  UPDATE artifacts a SET chat_session_id = $1
  WHERE a.id = $2::uuid AND a.workspace_id = $3::uuid
  AND artifact_visible(a.audience, a.owner_user_id, $4::uuid)
  RETURNING a.id, a.workspace_id
)
INSERT INTO dock_chats (workspace_id, user_id, scope, chat_id)
SELECT page.workspace_id, c.created_by, 'page:' || page.id, c.id
FROM page JOIN chat_sessions c ON c.id = $1::uuid AND c.workspace_id = page.workspace_id
ON CONFLICT (user_id, scope, chat_id) DO UPDATE SET attached_at = now()",
        )
        .bind(chat)
        .bind(base.note.id)
        .bind(e.ws)
        .bind(e.me)
        .execute(e.pool())
        .await
        .expect("set chat");
        let atlas = e.agent("atlas").await;
        let proposed = e
            .svc
            .agent_write(
                &atlas,
                &HashMap::from([("wiki:write".to_owned(), Mode::Allowed)]),
                Save {
                    path: base.note.path.clone().expect("path"),
                    body: "# Review\n\nFirst changed.\n\nMiddle.\n\nLast changed.\n".into(),
                    force_suggestion: true,
                    ..Save::default()
                },
            )
            .await
            .expect("propose");
        assert_eq!(proposed.state, SUGGESTED);
        let pv = proposed.version.clone().expect("version");
        let changes: Vec<PageChange> = serde_json::from_value(pv.changes.clone()).expect("changes");
        assert_eq!(changes.len(), 2, "changes {changes:?}");
        e.save(
            base.note.path.as_deref().expect("path"),
            "# Review\n\nHuman changed first.\n\nMiddle.\n\nLast.\n",
        )
        .await;
        let decisions = [
            ReviewDecision { index: 0, accept: true, reason: String::new() },
            ReviewDecision { index: 1, accept: true, reason: String::new() },
        ];
        e.svc
            .resolve_changes(e.ws, e.me, base.note.id, pv.id, &decisions)
            .await
            .expect("resolve");
        let mut c = e.pool().acquire().await.expect("conn");
        let a = get_artifact(&mut c, e.ws, base.note.id, Some(e.me))
            .await
            .expect("get")
            .expect("page");
        let v = get_artifact_version(&mut c, e.ws, a.id, a.current_version_id.expect("cur"), Some(e.me))
            .await
            .expect("v")
            .expect("version");
        let body = v.body_md.clone().unwrap_or_default();
        assert!(
            body.contains("Human changed first.") && body.contains("Last changed."),
            "{body}"
        );
        assert_eq!(v.created_by_type, "user");
        let reviewed = get_artifact_version(&mut c, e.ws, a.id, pv.id, Some(e.me))
            .await
            .expect("v")
            .expect("reviewed");
        let changes: Vec<PageChange> = serde_json::from_value(reviewed.changes).expect("changes");
        assert!(
            changes[0].state == "stale" && changes[1].state == "accepted",
            "changes {changes:?}"
        );
        let again = e
            .svc
            .resolve_changes(
                e.ws,
                e.me,
                a.id,
                pv.id,
                &[ReviewDecision { index: 0, accept: true, reason: String::new() }],
            )
            .await;
        assert!(again.is_err(), "repeated review accepted");
        let messages: Vec<String> = sqlx::query_scalar(
            "SELECT body_md FROM chat_messages WHERE session_id = $1 AND seq > 0 ORDER BY seq LIMIT 10",
        )
        .bind(chat)
        .fetch_all(e.pool())
        .await
        .expect("messages");
        assert!(
            messages.len() == 1 && messages[0].contains("stale"),
            "review feedback missing: {messages:?}"
        );
        let base_version = base.version.as_ref().expect("base version");
        let restored = e
            .svc
            .restore_page(e.ws, e.me, a.id, base_version.id)
            .await
            .expect("restore");
        assert_eq!(
            restored.version.as_ref().and_then(|v| v.body_md.clone()),
            base_version.body_md
        );
    })
    .await;
}

#[tokio::test]
async fn private_direct_review_and_pause() {
    let Some(e) = setup().await else { return };
    pageview::person(e.me, async {
        let base = e
            .svc
            .save_as_user(
                e.ws,
                e.me,
                Save {
                    path: "Private review".into(),
                    body: "original\n".into(),
                    ..Save::default()
                },
            )
            .await
            .expect("base");
        let path = base.note.path.clone().expect("path");
        let bv = base.version.clone().expect("version");
        let atlas = e.agent("atlas").await;
        let none = HashMap::new();
        let edit = e
            .svc
            .agent_write(
                &atlas,
                &none,
                Save {
                    path: path.clone(),
                    body: "persona\n".into(),
                    base_id: Some(bv.id),
                    ..Save::default()
                },
            )
            .await
            .expect("edit");
        assert_eq!(edit.state, PUBLISHED);
        let ev = edit.version.clone().expect("edit version");
        assert_eq!(
            ev.review_state.as_deref(),
            Some("pending"),
            "missing direct review"
        );
        let reverted = e
            .svc
            .resolve_changes(
                e.ws,
                e.me,
                base.note.id,
                ev.id,
                &[ReviewDecision {
                    index: 0,
                    accept: false,
                    reason: "Keep original".into(),
                }],
            )
            .await
            .expect("revert");
        assert_eq!(reverted.body_md.as_deref(), Some("original\n"));
        let mut c = e.pool().acquire().await.expect("conn");
        set_page_controls(&mut c, e.ws, base.note.id, Some(e.me), false, false)
            .await
            .expect("controls");
        let suggestion = e
            .svc
            .agent_write(
                &atlas,
                &none,
                Save {
                    path: path.clone(),
                    body: "suggestion\n".into(),
                    ..Save::default()
                },
            )
            .await
            .expect("suggestion");
        assert_eq!(suggestion.state, SUGGESTED);
        set_page_controls(&mut c, e.ws, base.note.id, Some(e.me), false, true)
            .await
            .expect("pause");
        let refused: Result<_, AppError> = e
            .svc
            .agent_write(
                &atlas,
                &none,
                Save {
                    path,
                    body: "refused".into(),
                    ..Save::default()
                },
            )
            .await;
        assert!(refused.is_err(), "pause ignored");
    })
    .await;
}
