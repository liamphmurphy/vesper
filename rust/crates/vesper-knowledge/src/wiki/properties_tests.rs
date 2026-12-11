//! Port of `properties_test.go`.

use std::collections::HashMap;
use std::io::{Cursor, Read, Write};

use futures_util::future::join_all;
use serde_json::{Value, json};
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_core::pageview;
use vesper_harness::agentdef::Mode;
use zip::write::SimpleFileOptions;
use zip::{ZipArchive, ZipWriter};

use super::graph::search;
use super::notes::{MODE_CREATE, Save};
use super::queries::{get_artifact, get_artifact_version, list_notes};
use super::test_support::{Env, setup};
use super::vault::export;
use crate::artifacts::{
    MetaPatch, Properties, decode_properties, normalize_properties, string_list, valid_note_path,
};
use crate::links::{self, KIND_UNRESOLVED, find_note_by_alias, get_note_by_path};

fn props(v: Value) -> Properties {
    v.as_object().cloned().expect("object")
}

fn invalid<T>(r: &Result<T, AppError>) -> bool {
    matches!(r, Err(AppError::Invalid { .. }))
}

fn create(title: &str) -> Save {
    Save {
        audience: "shared".into(),
        title: Some(title.into()),
        body: "body".into(),
        mode: MODE_CREATE.into(),
        ..Save::default()
    }
}

async fn page_tags(e: &Env, id: Uuid) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT pt.tag FROM page_tags pt JOIN artifacts a ON a.id=pt.artifact_id WHERE pt.artifact_id = $1 AND artifact_visible(a.audience,a.owner_user_id,$2::uuid) ORDER BY pt.tag",
    )
    .bind(id)
    .bind(Some(e.me))
    .fetch_all(e.pool())
    .await
    .expect("tags")
}

async fn resolve(e: &Env, text: &str) -> links::Target {
    let mut c = e.pool().acquire().await.expect("conn");
    links::resolve(&mut c, e.ws, text, "")
        .await
        .expect("resolve")
}

fn strs(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| (*s).to_owned()).collect()
}

#[tokio::test]
async fn free_titles_and_duplicate_paths() {
    let Some(e) = setup().await else { return };
    Box::pin(pageview::person(e.me, async {
        let title = "A [title] # | ^";
        let first = e
            .svc
            .save_as_user(e.ws, e.me, create(title))
            .await
            .expect("first");
        let second = e
            .svc
            .save_as_user(e.ws, e.me, create(title))
            .await
            .expect("second");
        assert!(
            first.note.title == title
                && second.note.title == title
                && first.note.path != second.note.path,
            "titles/paths: {:?} {:?}",
            first.note,
            second.note
        );
        for p in [&first.note.path, &second.note.path] {
            valid_note_path(p.as_deref().expect("path")).expect("valid path");
        }
        let changed = "Renamed [display]";
        let r = e
            .svc
            .save_as_user(
                e.ws,
                e.me,
                Save {
                    audience: "shared".into(),
                    path: first.note.path.clone().expect("path"),
                    title: Some(changed.into()),
                    body: "body".into(),
                    ..Save::default()
                },
            )
            .await
            .expect("title edit");
        assert!(
            r.note.title == changed && r.note.path.as_deref() == Some("Renamed display"),
            "title edit did not derive path: {:?}",
            r.note
        );
        let target = resolve(&e, first.note.path.as_deref().expect("path")).await;
        assert_eq!(target.id, Some(r.note.id), "title rename lost old path");
    }))
    .await;
}

#[tokio::test]
async fn folder_move_keeps_links() {
    let Some(e) = setup().await else { return };
    Box::pin(pageview::person(e.me, async {
        for n in 0..12 {
            let old = format!("Old/Nested/Page {n}");
            let new_path = format!("New/Nested/Page {n}");
            let page = e.save(&old, "body").await;
            let source = e.save(&format!("Sources/{n}"), &format!("[[{old}]]")).await;
            e.svc
                .rename(e.ws, page.note.id, &new_path)
                .await
                .expect("rename");
            // Reparse, as rendering and fresh saves do, instead of relying only on
            // a knowledge_links row that already happens to contain the page id.
            let target = resolve(&e, &old).await;
            assert!(
                target.id == Some(page.note.id) && target.path == new_path,
                "resolve moved {old}: {target:?}"
            );
            e.save(&format!("Sources/{n}"), &format!("still [[{old}]]"))
                .await;
            let ls = e.links_from(source.note.id).await;
            assert!(
                ls.len() == 1 && ls[0].target_id == Some(page.note.id),
                "moved link: {ls:?}"
            );
        }
    }))
    .await;
}

#[tokio::test]
async fn properties_aliases_tags_vault() {
    let Some(e) = setup().await else { return };
    let p = props(
        json!({"text": "before\n---\nafter\n", "number": 12.5, "date": "2026-11-13", "checkbox": true, "list": ["one", "two"], "link": "[[Target]]", "tags": ["#Explicit"], "aliases": ["Alternate name"]}),
    );
    let one = Box::pin(pageview::person(e.me, async {
        let title = "A display [title]";
        let ghost = e.save("Alias source", "[[Alternate name]]").await;
        let r = e
            .svc
            .save_as_user(
                e.ws,
                e.me,
                Save {
                    audience: "shared".into(),
                    path: "Metadata/page".into(),
                    title: Some(title.into()),
                    body: "# heading\n\n#Inline/nested #inline/nested `#code`\n```\n#fenced\n```"
                        .into(),
                    properties: Some(p.clone()),
                    ..Save::default()
                },
            )
            .await
            .expect("save");
        let target = resolve(&e, "Alternate name").await;
        assert_eq!(target.id, Some(r.note.id), "alias: {target:?}");
        let ls = e.links_from(ghost.note.id).await;
        assert!(
            ls.len() == 1 && ls[0].target_id == Some(r.note.id),
            "alias did not resolve ghost: {ls:?}"
        );
        assert_eq!(
            page_tags(&e, r.note.id).await,
            strs(&["explicit", "inline/nested"])
        );
        let mut c = e.pool().acquire().await.expect("conn");
        let rows = list_notes(&mut c, e.ws, Some(e.me), false, Some("INLINE/nested"))
            .await
            .expect("tag filter");
        assert!(rows.len() == 1 && rows[0].id == r.note.id, "tag filter");
        let hits = search(&mut c, e.ws, "explicit", &strs(&["note"]), 50)
            .await
            .expect("search");
        assert!(
            hits.iter().any(|h| h.target.id == Some(r.note.id)),
            "tag search"
        );
        let mut buf = Vec::new();
        export(&mut c, e.ws, &mut buf).await.expect("export");
        let mut archive = ZipArchive::new(Cursor::new(buf)).expect("zip");
        let mut out = ZipWriter::new(Cursor::new(Vec::new()));
        for i in 0..archive.len() {
            let mut f = archive.by_index(i).expect("entry");
            if f.name().is_ok_and(|n| n == "Metadata/page.md") {
                let mut b = String::new();
                f.read_to_string(&mut b).expect("read");
                assert!(
                    b.contains("checkbox: true") && b.contains("aliases:"),
                    "frontmatter: {b}"
                );
                out.start_file("Metadata/page.md", SimpleFileOptions::default())
                    .expect("start");
                out.write_all(b.as_bytes()).expect("write");
            }
        }
        let one = out.finish().expect("finish").into_inner();
        (one, r.version.expect("version").body_md, title)
    }))
    .await;
    let (one, body, title) = one;
    // A different workspace database proves the values came from YAML, rather
    // than merely being inherited from an existing version.
    let Some(other) = setup().await else { return };
    Box::pin(pageview::person(other.me, async {
        let res = other
            .svc
            .import(other.ws, other.me, &one)
            .await
            .expect("import");
        assert_eq!(res.created, 1, "import: {res:?}");
        let mut c = other.pool().acquire().await.expect("conn");
        let imported = get_note_by_path(&mut c, other.ws, "Metadata/page", Some(other.me))
            .await
            .expect("query")
            .expect("imported");
        let version = get_artifact_version(
            &mut c,
            other.ws,
            imported.id,
            imported.current_version_id.expect("cur"),
            Some(other.me),
        )
        .await
        .expect("v")
        .expect("version");
        let want = normalize_properties(&p).expect("want");
        let got = normalize_properties(&decode_properties(&version.properties)).expect("got");
        assert!(
            want == got && imported.title == title && version.body_md == body,
            "roundtrip: {got} != {want}, title {:?}",
            imported.title
        );
        let res = other
            .svc
            .import(other.ws, other.me, &one)
            .await
            .expect("import");
        assert_eq!(res.unchanged, 1, "idempotence: {res:?}");
    }))
    .await;
}

#[tokio::test]
async fn properties_stay_with_versions() {
    let Some(e) = setup().await else { return };
    Box::pin(pageview::person(e.me, async {
        let r = e
            .svc
            .save_as_user(
                e.ws,
                e.me,
                Save {
                    audience: "shared".into(),
                    path: "Versioned".into(),
                    title: Some("A stable display title".into()),
                    body: "body #old".into(),
                    properties: Some(props(json!({"aliases": ["Old alias"], "tags": ["old"]}))),
                    ..Save::default()
                },
            )
            .await
            .expect("save");
        e.svc
            .rename(e.ws, r.note.id, "Versions/Moved")
            .await
            .expect("rename");
        // Body-only saves retain explicit frontmatter while replacing inline tags.
        let r = e
            .svc
            .save_as_user(
                e.ws,
                e.me,
                Save {
                    audience: "shared".into(),
                    path: "Versioned".into(),
                    body: "edited #new".into(),
                    ..Save::default()
                },
            )
            .await
            .expect("body save");
        assert_eq!(page_tags(&e, r.note.id).await, strs(&["new", "old"]));
        let atlas = e.agent("atlas").await;
        let suggested = e
            .svc
            .agent_write(
                &atlas,
                &HashMap::<String, Mode>::new(),
                Save {
                    path: "Versioned".into(),
                    body: "suggestion #pending".into(),
                    properties: Some(props(
                        json!({"aliases": ["Pending alias"], "tags": ["pending"]}),
                    )),
                    ..Save::default()
                },
            )
            .await
            .expect("suggest");
        assert_eq!(
            resolve(&e, "Pending alias").await.kind,
            KIND_UNRESOLVED,
            "suggested alias published"
        );
        assert_eq!(page_tags(&e, r.note.id).await, strs(&["new", "old"]));
        e.svc
            .decide_suggestion(e.ws, e.me, suggested.version.as_ref().expect("v").id, true)
            .await
            .expect("accept");
        assert_eq!(
            resolve(&e, "Pending alias").await.id,
            Some(r.note.id),
            "accepted alias missing"
        );
        let mut c = e.pool().acquire().await.expect("conn");
        let moved = find_note_by_alias(&mut c, e.ws, "Versioned", Some(e.me))
            .await
            .expect("alias query");
        assert_eq!(
            moved.map(|a| a.id),
            Some(r.note.id),
            "moved alias lost during property replacement"
        );
        drop(c);
        assert_eq!(
            resolve(&e, "Old alias").await.kind,
            KIND_UNRESOLVED,
            "removed alias still resolves"
        );
        assert_eq!(page_tags(&e, r.note.id).await, strs(&["pending"]));
        let stale = e
            .svc
            .save_as_user(
                e.ws,
                e.me,
                Save {
                    audience: "shared".into(),
                    path: "Versioned".into(),
                    body: "stale".into(),
                    base_id: Some(r.version.as_ref().expect("v").id),
                    properties: Some(props(json!({"tags": ["stale"]}))),
                    ..Save::default()
                },
            )
            .await;
        assert!(stale.is_err(), "stale metadata accepted");
    }))
    .await;
}

#[tokio::test]
async fn derived_path_normalizes_before_checking_uniqueness() {
    let Some(e) = setup().await else { return };
    Box::pin(pageview::person(e.me, async {
        e.save("Suffix", "original").await;
        for title in ["Suffix.md", "Suffix.md.md"] {
            let r = e
                .svc
                .save_as_user(e.ws, e.me, create(title))
                .await
                .expect("create");
            assert!(
                r.note.title == title && r.note.path.as_deref() != Some("Suffix"),
                "derived path replaced existing: {:?}",
                r.note
            );
        }
    }))
    .await;
}

#[tokio::test]
async fn concurrent_duplicate_titles() {
    let Some(e) = setup().await else { return };
    Box::pin(pageview::person(e.me, async {
        let results =
            join_all((0..8).map(|_| e.svc.save_as_user(e.ws, e.me, create("Concurrent [title]"))))
                .await;
        let mut paths = std::collections::HashSet::new();
        for r in results {
            let r = r.expect("save");
            let p = r.note.path.expect("path");
            assert!(paths.insert(p.clone()), "duplicate path {p}");
        }
    }))
    .await;
}

fn vault(files: &[(&str, &str)]) -> Vec<u8> {
    let mut z = ZipWriter::new(Cursor::new(Vec::new()));
    for (name, body) in files {
        z.start_file(*name, SimpleFileOptions::default())
            .expect("start");
        z.write_all(body.as_bytes()).expect("write");
    }
    z.finish().expect("finish").into_inner()
}

#[tokio::test]
async fn import_native_yaml_and_malformed_rollback() {
    let Some(e) = setup().await else { return };
    Box::pin(pageview::person(e.me, async {
        let data = vault(&[("Yaml.md", "---\ntags: [YAML]\naliases: [From YAML]\ndate: 2026-11-13\nnumber: 2\ncheckbox: true\nlist: [one, two]\nlink: '[[Target]]'\nunknown:\n  nested: value\ntext: |\n  before\n  ---\n  after\n---\n\nbody")]);
        let res = e.svc.import(e.ws, e.me, &data).await.expect("native YAML");
        assert_eq!(res.created, 1, "native YAML: {res:?}");
        let mut c = e.pool().acquire().await.expect("conn");
        let a = get_note_by_path(&mut c, e.ws, "Yaml", Some(e.me))
            .await
            .expect("q")
            .expect("note");
        let v = get_artifact_version(&mut c, e.ws, a.id, a.current_version_id.expect("cur"), Some(e.me))
            .await
            .expect("v")
            .expect("version");
        let p = decode_properties(&v.properties);
        assert!(
            p["text"] == "before\n---\nafter\n"
                && p["date"] == "2026-11-13"
                && p["number"].as_f64() == Some(2.0)
                && p["checkbox"] == true
                && p["unknown"].as_str().is_some_and(|s| s.contains("nested: value")),
            "native YAML properties: {p:?}"
        );
        let mut buf = Vec::new();
        export(&mut c, e.ws, &mut buf).await.expect("export");
        drop(c);
        let res = e.svc.import(e.ws, e.me, &buf).await.expect("roundtrip");
        assert!(res.updated == 0 && res.created == 0, "native roundtrip: {res:?}");
        let bad = vault(&[("Bad.md", "---\ntags: [unclosed\n---\nbody")]);
        let res = e.svc.import(e.ws, e.me, &bad).await;
        assert!(invalid(&res), "malformed YAML accepted: {res:?}");
    }))
    .await;
}

#[tokio::test]
async fn explicit_creation_preserves_property_aliases() {
    let Some(e) = setup().await else { return };
    Box::pin(pageview::person(e.me, async {
        let r = e
            .svc
            .save_as_user(
                e.ws,
                e.me,
                Save {
                    audience: "shared".into(),
                    path: "Original".into(),
                    body: "body".into(),
                    aliases: Some(strs(&["Alternate"])),
                    ..Save::default()
                },
            )
            .await
            .expect("save");
        let steal = e
            .svc
            .save_as_user(
                e.ws,
                e.me,
                Save {
                    audience: "shared".into(),
                    path: "alternate".into(),
                    body: "steal".into(),
                    mode: MODE_CREATE.into(),
                    ..Save::default()
                },
            )
            .await;
        assert!(
            invalid(&steal),
            "explicit create stole property alias: {steal:?}"
        );
        let atlas = e.agent("atlas").await;
        let sug = e
            .svc
            .agent_write(
                &atlas,
                &HashMap::<String, Mode>::new(),
                Save {
                    path: "Alternate".into(),
                    body: "suggestion".into(),
                    mode: MODE_CREATE.into(),
                    ..Save::default()
                },
            )
            .await;
        assert!(
            invalid(&sug),
            "suggested create stole property alias: {sug:?}"
        );
        assert_eq!(
            resolve(&e, "Alternate").await.id,
            Some(r.note.id),
            "alias ownership"
        );
        e.svc
            .save_as_user(
                e.ws,
                e.me,
                Save {
                    audience: "shared".into(),
                    path: "Original".into(),
                    body: "body-only edit".into(),
                    ..Save::default()
                },
            )
            .await
            .expect("inherited alias broke body edit");
    }))
    .await;
}

#[tokio::test]
async fn concurrent_creation_and_alias_publication() {
    let Some(e) = setup().await else { return };
    Box::pin(pageview::person(e.me, async {
        for n in 0..6 {
            let original = format!("Original {n}");
            let alias = format!("Racing alias {n}");
            let r = e.save(&original, "body").await;
            let publish = e.svc.save_as_user(
                e.ws,
                e.me,
                Save {
                    audience: "shared".into(),
                    path: original.clone(),
                    body: "body".into(),
                    aliases: Some(vec![alias.clone()]),
                    ..Save::default()
                },
            );
            let make = e.svc.save_as_user(
                e.ws,
                e.me,
                Save {
                    audience: "shared".into(),
                    path: alias.clone(),
                    body: "created".into(),
                    mode: MODE_CREATE.into(),
                    ..Save::default()
                },
            );
            let (a, b) = tokio::join!(publish, make);
            let mut success = 0;
            for res in [a, b] {
                match res {
                    Ok(_) => success += 1,
                    Err(AppError::Invalid { .. }) => {}
                    Err(other) => panic!("{other:?}"),
                }
            }
            assert_eq!(
                success, 1,
                "create and alias publication: {success} successes"
            );
            e.svc
                .save_as_user(
                    e.ws,
                    e.me,
                    Save {
                        audience: "shared".into(),
                        path: original.clone(),
                        body: "still editable".into(),
                        ..Save::default()
                    },
                )
                .await
                .expect("still editable");
            let mut c = e.pool().acquire().await.expect("conn");
            let v = get_artifact(&mut c, e.ws, r.note.id, Some(e.me))
                .await
                .expect("get")
                .expect("page");
            let current = get_artifact_version(
                &mut c,
                e.ws,
                v.id,
                v.current_version_id.expect("cur"),
                Some(e.me),
            )
            .await
            .expect("v")
            .expect("version");
            drop(c);
            let aliases = string_list(decode_properties(&current.properties).get("aliases"))
                .unwrap_or_default();
            if !aliases.is_empty() {
                assert_eq!(
                    resolve(&e, &alias).await.id,
                    Some(r.note.id),
                    "publication lost race ownership"
                );
            }
        }
    }))
    .await;
}

#[tokio::test]
async fn title_renames_last_segment_with_suffix() {
    let Some(e) = setup().await else { return };
    Box::pin(pageview::person(e.me, async {
        e.save("Ops/New", "occupied").await;
        let old = e.save("Ops/Old", "body").await;
        let renamed = e
            .svc
            .update_as_user(
                e.ws,
                e.me,
                old.note.id,
                Save {
                    title: Some("New".into()),
                    ..Save::default()
                },
                None,
                None,
            )
            .await
            .expect("update");
        assert!(
            renamed.note.title == "New" && renamed.note.path.as_deref() == Some("Ops/New 2"),
            "rename path: {:?}",
            renamed.note
        );
        assert_eq!(
            resolve(&e, "Ops/Old").await.id,
            Some(old.note.id),
            "old path"
        );
        // A generic artifact title edit must follow the same ADR behavior.
        let title = "Third [name]".to_owned();
        let a = e
            .svc
            .artifacts
            .update_meta(
                e.ws,
                old.note.id,
                MetaPatch {
                    title: Some(title.clone()),
                    ..MetaPatch::default()
                },
            )
            .await
            .expect("meta");
        assert!(
            a.title == title && a.path.as_deref() == Some("Ops/Third name"),
            "generic title rename: {a:?}"
        );
        for bad in [String::new(), "界".repeat(201)] {
            let upd = e
                .svc
                .update_as_user(
                    e.ws,
                    e.me,
                    a.id,
                    Save {
                        title: Some(bad.clone()),
                        ..Save::default()
                    },
                    None,
                    None,
                )
                .await;
            assert!(invalid(&upd), "invalid title length accepted: {upd:?}");
            let cr = e.svc.save_as_user(e.ws, e.me, create(&bad)).await;
            assert!(invalid(&cr), "invalid create title length accepted: {cr:?}");
        }
        e.svc
            .update_as_user(
                e.ws,
                e.me,
                a.id,
                Save {
                    title: Some("界".repeat(200)),
                    ..Save::default()
                },
                None,
                None,
            )
            .await
            .expect("200-rune title rejected");
    }))
    .await;
}

fn future_size<F: std::future::Future>(_: fn() -> F) -> usize {
    std::mem::size_of::<F>()
}

fn phantom_arg<T>() -> T {
    unreachable!("only used for compile-time Future size measurement")
}

#[test]
fn wiki_write_futures_fit_comfortably_on_stack() {
    use super::service::Service;
    fn mk_save_as_user() -> impl std::future::Future {
        let svc: &Service = phantom_arg();
        svc.save_as_user(Uuid::nil(), Uuid::nil(), Save::default())
    }
    fn mk_update_as_user() -> impl std::future::Future {
        let svc: &Service = phantom_arg();
        svc.update_as_user(
            Uuid::nil(),
            Uuid::nil(),
            Uuid::nil(),
            Save::default(),
            None,
            None,
        )
    }
    fn mk_agent_write() -> impl std::future::Future {
        let svc: &Service = phantom_arg();
        let agent: &vesper_db::models::Agent = phantom_arg();
        let scopes: &HashMap<String, Mode> = phantom_arg();
        svc.agent_write(agent, scopes, Save::default())
    }
    fn mk_decide_suggestion() -> impl std::future::Future {
        let svc: &Service = phantom_arg();
        svc.decide_suggestion(Uuid::nil(), Uuid::nil(), Uuid::nil(), true)
    }
    fn mk_resolve_changes() -> impl std::future::Future {
        let svc: &Service = phantom_arg();
        svc.resolve_changes(Uuid::nil(), Uuid::nil(), Uuid::nil(), Uuid::nil(), &[])
    }
    // Regression guard: nested `pageview::person` async wrappers previously
    // inflated `decide_suggestion` to ~58 KiB and `save_as_user`/`update_as_user`
    // to ~24 KiB, causing `properties_stay_with_versions` to overflow the 2 MiB
    // test stack in debug builds.
    const MAX_BYTES: usize = 16 * 1024;
    for (name, bytes) in [
        ("save_as_user", future_size(mk_save_as_user)),
        ("update_as_user", future_size(mk_update_as_user)),
        ("agent_write", future_size(mk_agent_write)),
        ("decide_suggestion", future_size(mk_decide_suggestion)),
        ("resolve_changes", future_size(mk_resolve_changes)),
    ] {
        assert!(
            bytes <= MAX_BYTES,
            "{name} future grew to {bytes} B (limit {MAX_BYTES} B)"
        );
    }
}
