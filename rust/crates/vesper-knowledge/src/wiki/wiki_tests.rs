//! Ports of `wiki_test.go` and `resolve_nested_test.go`.

use std::collections::HashMap;

use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_harness::agentdef::Mode;

use super::Save;
use super::backlinks::{Ref, backlinks, unlinked_mentions};
use super::graph::{autocomplete, local_graph, search};
use super::notes::{Decision, MODE_APPEND, MODE_CREATE, decide};
use super::queries::list_notes;
use super::test_support::setup;
use super::vault::export;
use crate::artifacts::{PUBLISHED, SUGGESTED};
use crate::links::{self, KIND_AGENT, KIND_ARTIFACT, KIND_SECTION, KIND_UNRESOLVED, Target};

async fn count_suggestions(pool: &sqlx::PgPool, ws: Uuid) -> i32 {
    sqlx::query_scalar::<_, i32>(
        "SELECT count(*)::int FROM artifact_versions v JOIN artifacts ar ON ar.id = v.artifact_id
WHERE artifact_visible(ar.audience, ar.owner_user_id, $2::uuid) AND ar.workspace_id = $1 AND v.state = 'suggested'",
    )
    .bind(ws)
    .bind(None::<Uuid>)
    .fetch_one(pool)
    .await
    .expect("count")
}

fn is_invalid<T>(r: &Result<T, AppError>) -> bool {
    matches!(r, Err(AppError::Invalid { .. }))
}

fn is_conflict<T>(r: &Result<T, AppError>) -> bool {
    matches!(r, Err(AppError::Conflict { .. }))
}

#[tokio::test]
async fn links_ghosts_and_rename() {
    let Some(e) = setup().await else { return };
    let r = e
        .save(
            "Ops/Rollback plan",
            "# Rollback runbook\n\nFollow [[ADR-012#Decision]], ask [[@atlas]], and see [[Partition gotchas]].\n",
        )
        .await;
    assert!(r.created && r.state == PUBLISHED && r.note.title == "Rollback plan");
    let kinds: Vec<String> = e
        .links_from(r.note.id)
        .await
        .into_iter()
        .map(|l| l.target_kind)
        .collect();
    assert_eq!(kinds.join(","), "section,agent,unresolved");

    // The ghost resolves when the page is created.
    let g = e
        .save(
            "Payments/Partition gotchas",
            "Triggers block ALTER on ledger_entries.",
        )
        .await;
    let ls = e.links_from(r.note.id).await;
    assert_eq!(
        ls[2].target_kind, "artifact",
        "ghost not resolved: {:?}",
        ls[2]
    );
    assert_eq!(ls[2].target_id, Some(g.note.id));

    // Backlinks on ADR-012 count the runbook (as a section citation).
    let mut c = e.pool().acquire().await.expect("conn");
    let bl = backlinks(
        &mut c,
        e.ws,
        &Ref {
            kind: "artifact".into(),
            id: e.adr.id,
        },
    )
    .await
    .expect("backlinks");
    assert!(
        !bl.is_empty() && bl[0].source_id == r.note.id && bl[0].anchors == ["decision".to_owned()],
        "backlinks {bl:?}"
    );
    drop(c);

    // Rename keeps links (by id) and the old path keeps resolving.
    e.svc
        .rename(e.ws, g.note.id, "Payments/Ledger/Partition gotchas")
        .await
        .expect("rename");
    assert_eq!(e.links_from(r.note.id).await[2].target_id, Some(g.note.id));
    let mut c = e.pool().acquire().await.expect("conn");
    let tg = links::resolve(&mut c, e.ws, "Payments/Partition gotchas", "")
        .await
        .expect("resolve");
    drop(c);
    assert!(
        tg.kind == "artifact"
            && tg.id == Some(g.note.id)
            && tg.path == "Payments/Ledger/Partition gotchas",
        "alias: {tg:?}"
    );
    // Writing to the old name writes to the moved page.
    let w = e.save("Payments/Partition gotchas", "Updated.").await;
    assert!(w.note.id == g.note.id && !w.created, "old-path write");
    // A new page can take the old path back.
    let n = e
        .svc
        .save_as_user(
            e.ws,
            e.me,
            Save {
                path: "Payments/Partition gotchas".into(),
                body: "A new page".into(),
                mode: MODE_CREATE.into(),
                audience: "shared".into(),
                ..Save::default()
            },
        )
        .await
        .expect("old path reusable");
    assert!(n.created);

    // Conflicting edit from a stale editor.
    let stale = e
        .svc
        .save_as_user(
            e.ws,
            e.me,
            Save {
                path: "Ops/Rollback plan".into(),
                body: "x".into(),
                base_id: Some(Uuid::new_v4()),
                ..Save::default()
            },
        )
        .await;
    assert!(is_conflict(&stale), "stale save: {stale:?}");
    // Bad paths.
    for p in ["", "a/[[b]]", "x#y", "../up"] {
        let res = e
            .svc
            .save_as_user(
                e.ws,
                e.me,
                Save {
                    path: p.into(),
                    body: "x".into(),
                    ..Save::default()
                },
            )
            .await;
        assert!(is_invalid(&res), "path {p:?}: {res:?}");
    }
}

#[tokio::test]
async fn unlinked_mentions_and_link_it() {
    let Some(e) = setup().await else { return };
    let p = e
        .save(
            "Glossary",
            "We partition per ADR-012. Code: `ADR-012`. Linked: [[ADR-012]].",
        )
        .await;
    let other = e
        .save(
            "Notes/Ledger",
            "Plain mention of ADR-012 here, and ADR-0123 isn't one.",
        )
        .await;
    let r = Ref {
        kind: "artifact".into(),
        id: e.adr.id,
    };
    let mut c = e.pool().acquire().await.expect("conn");
    let linked = backlinks(&mut c, e.ws, &r).await.unwrap_or_default();
    let un = unlinked_mentions(&mut c, e.ws, &r, &linked)
        .await
        .expect("unlinked");
    let found: Vec<Uuid> = un.iter().map(|m| m.source_id).collect();
    assert!(
        !found.contains(&p.note.id) && found.contains(&other.note.id),
        "unlinked: {un:?}"
    );
    // "Link it" rewrites the first plain mention.
    e.svc
        .link_mention(e.ws, e.me, &r, "artifact", other.note.id)
        .await
        .expect("link it");
    let (_, v) = super::open_page(&mut c, e.ws, &other.note.id.to_string())
        .await
        .expect("open");
    assert_eq!(
        v.body_md.as_deref(),
        Some("Plain mention of [[ADR-012]] here, and ADR-0123 isn't one.")
    );
    let again = e
        .svc
        .link_mention(e.ws, e.me, &r, "artifact", other.note.id)
        .await;
    assert!(is_invalid(&again), "second link-it: {again:?}");
}

#[tokio::test]
async fn agent_permissions_and_suggestions() {
    let Some(e) = setup().await else { return };
    assert!(
        decide("atlas", "agents/atlas/x", &Mode::Denied, true) == Decision::Direct
            && decide("atlas", "Agents/Echo/x", &Mode::Allowed, true) == Decision::Refuse
            && decide("atlas", "Payments/x", &Mode::Allowed, false) == Decision::Suggest
            && decide("atlas", "Payments/x", &Mode::Allowed, true) == Decision::Direct
            && decide("atlas", "Payments/x", &Mode::Denied, true) == Decision::Refuse,
        "Decide"
    );
    let atlas = e.agent("atlas").await;
    let echo = e.agent("echo").await;

    // Own memory: published directly, and listed on the Memory index.
    let none: HashMap<String, Mode> = HashMap::new();
    let r = e
        .svc
        .agent_write(
            &atlas,
            &none,
            Save {
                path: "agents/atlas/Partition rollback gotchas".into(),
                body: "Keep the legacy index 72h. See [[ADR-012]], [[PAY-214]].".into(),
                ..Save::default()
            },
        )
        .await
        .expect("memory write");
    assert_eq!(r.state, PUBLISHED);
    let mut c = e.pool().acquire().await.expect("conn");
    let idx = links::get_note_by_path(&mut c, e.ws, "agents/atlas/Memory", None)
        .await
        .expect("query")
        .expect("no memory index");
    let ls = e.links_from(idx.id).await;
    assert!(
        ls.len() == 1 && ls[0].target_id == Some(r.note.id),
        "index links {ls:?}"
    );
    // Writing again doesn't list it twice.
    e.svc
        .agent_write(
            &atlas,
            &none,
            Save {
                path: "agents/atlas/Partition rollback gotchas".into(),
                body: "More.".into(),
                mode: MODE_APPEND.into(),
                ..Save::default()
            },
        )
        .await
        .expect("append");
    assert_eq!(e.links_from(idx.id).await.len(), 1, "index listed twice");
    // Another agent's namespace: refused.
    let res = e
        .svc
        .agent_write(
            &echo,
            &none,
            Save {
                path: "agents/atlas/Sneaky".into(),
                body: "x".into(),
                ..Save::default()
            },
        )
        .await;
    assert!(is_invalid(&res), "cross-namespace: {res:?}");
    // Denied: refused.
    let denied = HashMap::from([("wiki:write".to_owned(), Mode::Denied)]);
    let res = e
        .svc
        .agent_write(
            &echo,
            &denied,
            Save {
                path: "Shared".into(),
                body: "x".into(),
                ..Save::default()
            },
        )
        .await;
    assert!(is_invalid(&res), "denied: {res:?}");

    // Shared page, wiki:write unset → suggestion; the page isn't visible yet.
    let s1 = e
        .svc
        .agent_write(
            &echo,
            &none,
            Save {
                path: "Payments/Conventions".into(),
                body: "Use [[ADR-012]].".into(),
                ..Save::default()
            },
        )
        .await
        .expect("suggest new");
    assert!(s1.state == SUGGESTED && s1.note.current_version_id.is_none());
    let tg = links::resolve(&mut c, e.ws, "Payments/Conventions", "")
        .await
        .expect("resolve");
    assert_eq!(
        tg.kind, KIND_UNRESOLVED,
        "suggested page resolves before acceptance"
    );
    // Rejecting the only suggestion removes the page.
    let vid = s1.version.as_ref().expect("version").id;
    e.svc
        .decide_suggestion(e.ws, e.me, vid, false)
        .await
        .expect("reject");
    assert!(
        links::get_note_by_path(&mut c, e.ws, "Payments/Conventions", None)
            .await
            .expect("query")
            .is_none(),
        "rejected new page still exists"
    );

    let before = count_suggestions(e.pool(), e.ws).await;
    // Existing page: suggestion, then accept → published as v2, links indexed.
    let base = e.save("Payments/Conventions", "Original.").await;
    let s2 = e
        .svc
        .agent_write(
            &echo,
            &none,
            Save {
                path: "Payments/Conventions".into(),
                body: "See [[ADR-012]].".into(),
                mode: MODE_APPEND.into(),
                ..Save::default()
            },
        )
        .await
        .expect("suggest edit");
    assert_eq!(s2.state, SUGGESTED);
    assert_eq!(count_suggestions(e.pool(), e.ws).await, before + 1);
    assert!(
        e.links_from(base.note.id).await.is_empty(),
        "suggestion indexed before acceptance"
    );
    let vid = s2.version.as_ref().expect("version").id;
    let a = e
        .svc
        .decide_suggestion(e.ws, e.me, vid, true)
        .await
        .expect("accept");
    let cur = a.current_version_id.expect("current");
    let v = super::queries::get_artifact_version(&mut c, e.ws, a.id, cur, None)
        .await
        .expect("version")
        .expect("version row");
    assert_eq!(v.label, "v2");
    assert_eq!(v.body_md.as_deref(), Some("Original.\n\nSee [[ADR-012]]."));
    assert_eq!(e.links_from(a.id).await.len(), 1);
    let twice = e.svc.decide_suggestion(e.ws, e.me, vid, true).await;
    assert!(is_conflict(&twice), "decide twice: {twice:?}");
    // Allowed: direct.
    let allowed = HashMap::from([("wiki:write".to_owned(), Mode::Allowed)]);
    let d = e
        .svc
        .agent_write(
            &echo,
            &allowed,
            Save {
                path: "Payments/Conventions".into(),
                body: "Direct.".into(),
                ..Save::default()
            },
        )
        .await
        .expect("allowed");
    assert_eq!(d.state, PUBLISHED);
}

#[tokio::test]
async fn graph_search_vault() {
    let Some(e) = setup().await else { return };
    let a = e.save("Hub", "[[ADR-012]] [[Spoke]]").await;
    e.save("Spoke", "Back to [[Hub]].").await;
    let mut c = e.pool().acquire().await.expect("conn");
    let (nodes, edges) = local_graph(
        &mut c,
        e.ws,
        &Ref {
            kind: "artifact".into(),
            id: a.note.id,
        },
        1,
    )
    .await
    .expect("graph");
    assert!(
        nodes.len() == 3 && edges.len() == 3,
        "graph: {} nodes, {} edges",
        nodes.len(),
        edges.len()
    );
    let hits = search(&mut c, e.ws, "partitioning", &[], 10)
        .await
        .expect("search");
    assert!(!hits.is_empty(), "search found nothing");
    let ac = autocomplete(&mut c, e.ws, "ADR-01")
        .await
        .expect("autocomplete");
    assert!(
        !ac.is_empty() && ac[0].display_id == "ADR-012",
        "autocomplete: {ac:?}"
    );

    let notes = list_notes(&mut c, e.ws, None, false, None)
        .await
        .expect("notes");
    let mut buf = Vec::new();
    export(&mut c, e.ws, &mut buf).await.expect("export");
    drop(c);
    let res = e.svc.import(e.ws, e.me, &buf).await.expect("re-import");
    assert!(
        res.unchanged == notes.len() as i64 && res.created == 0,
        "re-import: {res:?}"
    );
    let bad = e.svc.import(e.ws, e.me, b"not a zip").await;
    assert!(is_invalid(&bad), "bad zip accepted");
}

// ----------------------------------------------------------- resolve_nested

#[tokio::test]
async fn bare_link_to_nested_page() {
    let Some(e) = setup().await else { return };
    let deep = e
        .save("Payments/Ledger/Partition gotchas", "Triggers block ALTER.")
        .await;
    let resolve = |text: &'static str| {
        let pool = e.pool().clone();
        let ws = e.ws;
        async move {
            let mut c = pool.acquire().await.expect("conn");
            links::resolve(&mut c, ws, text, "").await.expect("resolve")
        }
    };
    let is = |text: &'static str, want: &'static str| {
        let r = resolve(text);
        async move {
            let tg: Target = r.await;
            if want.is_empty() {
                assert_eq!(
                    tg.kind, KIND_UNRESOLVED,
                    "[[{text}]] resolved to {:?}, expected a ghost",
                    tg.path
                );
            } else {
                assert!(
                    tg.kind == KIND_ARTIFACT && tg.path == want,
                    "[[{text}]] = {} {:?}, want {want:?}",
                    tg.kind,
                    tg.path
                );
            }
        }
    };
    let _ = (KIND_AGENT, KIND_SECTION);

    // 1. A bare name finds the nested page.
    is("Partition gotchas", "Payments/Ledger/Partition gotchas").await;
    is("partition GOTCHAS", "Payments/Ledger/Partition gotchas").await;
    is(
        "Payments/Ledger/Partition gotchas",
        "Payments/Ledger/Partition gotchas",
    )
    .await;
    // 2. Gap: a trailing part of the path doesn't resolve.
    is("Ledger/Partition gotchas", "").await;
    // 3. Gap: [[Name.md]] works as a full path but not as a bare name.
    is(
        "Payments/Ledger/Partition gotchas.md",
        "Payments/Ledger/Partition gotchas",
    )
    .await;
    is("Partition gotchas.md", "").await;
    // 4. Same name in several folders: shortest path, then alphabetical.
    let shallow = e.save("Ops/Partition gotchas", "Ops copy.").await;
    is("Partition gotchas", "Ops/Partition gotchas").await;
    e.save("Archive/Partition gotchas", "Archive copy.").await;
    is("Partition gotchas", "Ops/Partition gotchas").await;
    e.save(
        "Abc/Partition gotchas",
        "Same length as Ops/: alphabetical wins.",
    )
    .await;
    is("Partition gotchas", "Abc/Partition gotchas").await;
    // 5. A link is stored by id when it's written.
    let src = e.save("Notes/Uses ledger", "See [[Ledger notes]].").await;
    let ledger = e.save("Payments/Deep/Ledger notes", "x").await;
    e.save("Ledger notes", "a shorter, later page").await;
    let ls = e.links_from(src.note.id).await;
    assert!(
        ls.len() == 1 && ls[0].target_id == Some(ledger.note.id),
        "stored link moved: {ls:?}"
    );
    is("Ledger notes", "Ledger notes").await;
    // 6. Moving a page preserves its display title and the old full path.
    e.svc
        .rename(e.ws, shallow.note.id, "Ops/Hot partitions")
        .await
        .expect("rename");
    is("Ops/Partition gotchas", "Ops/Hot partitions").await;
    is("Partition gotchas", "Ops/Hot partitions").await;
    e.svc
        .rename(e.ws, deep.note.id, "Payments/Ledger/Trigger locks")
        .await
        .expect("rename");
    is(
        "Payments/Ledger/Partition gotchas",
        "Payments/Ledger/Trigger locks",
    )
    .await;
    let solo = e.save("Runbooks/Deep/Failover drill", "x").await;
    e.svc
        .rename(e.ws, solo.note.id, "Runbooks/Deep/Region failover")
        .await
        .expect("rename");
    is(
        "Runbooks/Deep/Failover drill",
        "Runbooks/Deep/Region failover",
    )
    .await;
    is("Failover drill", "Runbooks/Deep/Region failover").await;
    // 7. A name an ADR id would match resolves to the ADR.
    e.save("Glossary/ADR-012", "a page named like an ADR").await;
    let tg = resolve("ADR-012").await;
    assert!(
        tg.kind == KIND_ARTIFACT && tg.id == Some(e.adr.id),
        "[[ADR-012]] = {tg:?}"
    );
}
