//! Ports of `anchors_test.go` and `canvas_test.go`, plus database tests for
//! the service paths the Go tests left to the HTTP layer.

use std::collections::BTreeMap;

use regex::Regex;
use sqlx::PgPool;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_db::testdb;

use super::comments::{byte_offset, move_text_anchor, new_text_anchor, svg_anchor};
use super::svg::{is_vid, scan};
use super::*;

const DOC: &str = r#"<?xml version="1.0"?>
<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10">
  <!-- keep -->
  <g fill='red'>
    <rect x="1" width="2"/>
    <text x="3">Stop &amp; go</text>
  </g>
</svg>
"#;

fn stamped(body: &str) -> String {
    stamp(body).expect("stamp")
}

fn vids(body: &str) -> Vec<String> {
    scan(body)
        .expect("scan")
        .iter()
        .skip(1)
        .map(|e| e.vid.clone())
        .collect()
}

fn op(name: &str) -> Op {
    Op {
        op: name.to_owned(),
        ..Op::default()
    }
}

fn svg_fixture() -> (&'static str, &'static str, &'static str, &'static str) {
    (
        r#"<svg xmlns="http://www.w3.org/2000/svg"><g data-vid="grp"><rect data-vid="box" x="1"/><text data-vid="lbl">Old</text></g></svg>"#,
        "grp",
        "box",
        "lbl",
    )
}

fn u16_index(s: &str, u16: i64) -> usize {
    byte_offset(s, u16).unwrap_or(0)
}

// ---- anchors_test.go ----

#[test]
fn text_anchors_count_utf16() {
    let body = "😀 héllo world";
    let a = new_text_anchor(body, 3, 8).expect("anchor"); // the emoji is two units
    assert_eq!(a.quote, "héllo");
    assert_eq!(a.prefix, "😀 ");
    assert!(
        new_text_anchor(body, 1, 4).is_err(),
        "accepted a selection splitting the emoji"
    );
    for (s, e) in [(5, 5), (8, 3), (-1, 2), (0, 99)] {
        assert!(new_text_anchor(body, s, e).is_err(), "accepted {s}..{e}");
    }
}

#[test]
fn move_text_anchor_follows_context() {
    let base = "Archive after 30 days. Delete after 90 days.";
    let a = new_text_anchor(base, 14, 21).expect("anchor"); // "30 days"
    assert_eq!(a.quote, "30 days");
    let moved = move_text_anchor(&format!("Intro added. {base}"), &a).expect("shifted");
    assert_eq!(moved.start, Some(27));
    assert_eq!(moved.quote, "30 days");
    assert!(
        move_text_anchor("Archive after 60 weeks.", &a).is_none(),
        "found a passage that was rewritten"
    );

    // The same words twice: context picks the right one.
    let twice = "x days. Archive after 30 days. Then 30 days later.";
    let moved = move_text_anchor(twice, &a).expect("twice");
    assert_eq!(
        &twice[..u16_index(twice, moved.start.expect("start"))],
        "x days. Archive after "
    );

    // Recurring with none of its context: gone, not a guess.
    let word = new_text_anchor("alpha the omega", 6, 9).expect("word");
    assert!(
        move_text_anchor("the one and the other", &word).is_none(),
        "guessed among occurrences with no matching context"
    );
    let moved = move_text_anchor("a single the here", &word).expect("single occurrence");
    assert_eq!(moved.quote, "the");
}

#[test]
fn svg_anchor_describes_the_element() {
    let (body, _, bx, lbl) = svg_fixture();
    let a = svg_anchor(body, lbl, Some(Point { x: 0.5, y: 0.5 })).expect("anchor");
    assert_eq!((a.tag.as_str(), a.label.as_str()), ("text", "Old"));
    let a = svg_anchor(body, bx, None).expect("anchor");
    assert_eq!((a.tag.as_str(), a.label.as_str()), ("rect", ""));
    assert!(
        svg_anchor(body, "nope", None).is_err(),
        "accepted an unknown element"
    );
    assert!(
        svg_anchor(body, bx, Some(Point { x: 2.0, y: 0.0 })).is_err(),
        "accepted a point off the drawing"
    );
}

// ---- canvas_test.go ----

#[test]
fn stamp_adds_ids_and_leaves_the_source_alone() {
    let out = stamped(DOC);
    let vid_out = Regex::new(r#" data-vid="[a-z0-9]+""#).expect("regex");
    assert_eq!(vid_out.replace_all(&out, ""), DOC, "source changed");
    let ids = vids(&out);
    assert!(
        ids.len() == 3 && !ids[0].is_empty() && ids[0] != ids[1] && ids[1] != ids[2],
        "ids = {ids:?}"
    );
    assert_eq!(stamped(&out), out, "stamping twice changed it");
    assert!(
        !out.split('\n').nth(1).expect("line").contains("data-vid"),
        "root was stamped"
    );
}

#[test]
fn stamp_replaces_copied_and_invalid_ids() {
    let ids = vids(&stamped(
        r#"<svg xmlns="http://www.w3.org/2000/svg"><a data-vid="abc"/><b data-vid='abc'/><c data-vid="NOT OK"/></svg>"#,
    ));
    assert!(
        ids[0] == "abc"
            && ids[1] != "abc"
            && ids[2] != "NOT OK"
            && is_vid(&ids[1])
            && is_vid(&ids[2]),
        "ids = {ids:?}"
    );
}

#[test]
fn stamp_ignores_lookalikes_inside_other_values() {
    let out = stamped(
        r#"<svg xmlns="http://www.w3.org/2000/svg"><a data-vid="ok" title=" data-vid='x'"/></svg>"#,
    );
    assert!(
        out.contains(r#"title=" data-vid='x'""#) && vids(&out)[0] == "ok",
        "{out}"
    );
}

#[test]
fn stamp_rejects_bad_documents() {
    let cases = [
        (
            "malformed",
            r#"<svg xmlns="http://www.w3.org/2000/svg"><a></svg>"#,
        ),
        ("not svg", r#"<div xmlns="http://www.w3.org/2000/svg"/>"#),
        ("no ns", "<svg/>"),
        (
            "doctype",
            r#"<!DOCTYPE svg [<!ENTITY a "b">]><svg xmlns="http://www.w3.org/2000/svg"/>"#,
        ),
        (
            "two roots",
            r#"<svg xmlns="http://www.w3.org/2000/svg"/><svg xmlns="http://www.w3.org/2000/svg"/>"#,
        ),
        (
            "stray text",
            r#"hello<svg xmlns="http://www.w3.org/2000/svg"/>"#,
        ),
        ("empty", "   "),
    ];
    for (name, body) in cases {
        assert!(stamp(body).is_err(), "{name}: accepted");
    }
}

#[test]
fn apply_svg_ops() {
    let (body, grp, bx, lbl) = svg_fixture();
    let cases: Vec<(&str, Op, &str)> = vec![
        (
            "set",
            Op {
                vid: bx.into(),
                attrs: BTreeMap::from([("x".into(), "9".into()), ("fill".into(), "a<b".into())]),
                ..op("set_attrs")
            },
            r#"<rect fill="a&lt;b" data-vid="box" x="9"/>"#,
        ),
        (
            "unset",
            Op {
                vid: bx.into(),
                attrs: BTreeMap::from([("x".into(), String::new())]),
                ..op("set_attrs")
            },
            r#"<rect data-vid="box"/>"#,
        ),
        (
            "text",
            Op {
                vid: lbl.into(),
                text: "A & B".into(),
                ..op("set_text")
            },
            r#"<text data-vid="lbl">A &amp; B</text>"#,
        ),
        (
            "remove",
            Op {
                vid: bx.into(),
                ..op("remove")
            },
            r#"<g data-vid="grp"><text"#,
        ),
        (
            "replace",
            Op {
                vid: bx.into(),
                markup: r#"<circle r="4"/>"#.into(),
                ..op("replace")
            },
            r#"<circle data-vid="box" r="4"/>"#,
        ),
        (
            "before",
            Op {
                vid: bx.into(),
                position: "before".into(),
                markup: r#"<line data-vid="new"/>"#.into(),
                ..op("insert")
            },
            r#"<line data-vid="new"/><rect"#,
        ),
        (
            "after",
            Op {
                vid: lbl.into(),
                position: "after".into(),
                markup: r#"<line data-vid="new"/>"#.into(),
                ..op("insert")
            },
            r#"Old</text><line data-vid="new"/>"#,
        ),
        (
            "append",
            Op {
                vid: grp.into(),
                position: "append".into(),
                markup: r#"<line data-vid="new"/>"#.into(),
                ..op("insert")
            },
            r#"<line data-vid="new"/></g>"#,
        ),
        (
            "append0",
            Op {
                position: "append".into(),
                markup: r#"<line data-vid="new"/>"#.into(),
                ..op("insert")
            },
            r#"</g><line data-vid="new"/></svg>"#,
        ),
    ];
    for (name, o, want) in cases {
        let out = apply(KIND_SVG, body, &[o]).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert!(out.contains(want), "{name}: {out}");
    }
}

#[test]
fn apply_svg_refusals() {
    let (body, _, bx, lbl) = svg_fixture();
    let cases: Vec<(&str, Op)> = vec![
        (
            "unknown vid",
            Op {
                vid: "nope".into(),
                ..op("remove")
            },
        ),
        (
            "root",
            Op {
                vid: String::new(),
                ..op("remove")
            },
        ),
        (
            "own id",
            Op {
                vid: bx.into(),
                attrs: BTreeMap::from([(VID_ATTR.into(), "x".into())]),
                ..op("set_attrs")
            },
        ),
        (
            "bad attr",
            Op {
                vid: bx.into(),
                attrs: BTreeMap::from([(r#"x" onload="y"#.into(), "1".into())]),
                ..op("set_attrs")
            },
        ),
        (
            "text on empty",
            Op {
                vid: bx.into(),
                text: "x".into(),
                ..op("set_text")
            },
        ),
        (
            "two elements",
            Op {
                vid: lbl.into(),
                markup: "<a/><b/>".into(),
                ..op("replace")
            },
        ),
        (
            "bad markup",
            Op {
                vid: lbl.into(),
                markup: "<a>".into(),
                ..op("replace")
            },
        ),
        (
            "escape parent",
            Op {
                vid: lbl.into(),
                markup: "</g><a/><g>".into(),
                ..op("replace")
            },
        ),
        (
            "bad position",
            Op {
                vid: lbl.into(),
                position: "under".into(),
                markup: "<a/>".into(),
                ..op("insert")
            },
        ),
        (
            "unknown op",
            Op {
                vid: lbl.into(),
                ..op("shrink")
            },
        ),
    ];
    for (name, o) in cases {
        assert!(apply(KIND_SVG, body, &[o]).is_err(), "{name}: accepted");
    }
}

#[test]
fn apply_keeps_ids_through_a_sequence() {
    let (body, _, bx, lbl) = svg_fixture();
    let out = apply(
        KIND_SVG,
        body,
        &[
            Op {
                vid: bx.into(),
                position: "before".into(),
                markup: r#"<circle r="1"/>"#.into(),
                ..op("insert")
            },
            Op {
                vid: lbl.into(),
                text: "New".into(),
                ..op("set_text")
            },
        ],
    )
    .expect("apply");
    let ids = vids(&out);
    assert!(
        ids.len() == 4 && ids[0] == "grp" && !ids[1].is_empty() && ids[2] == bx && ids[3] == lbl,
        "ids = {ids:?} in {out}"
    );
}

#[test]
fn apply_text() {
    let find = |f: &str, r: &str| Op {
        find: f.into(),
        replace: r.into(),
        ..Op::default()
    };
    let out = apply(
        KIND_TEXT,
        "one two three",
        &[find("two", "2"), find(" three", "")],
    )
    .expect("apply");
    assert_eq!(out, "one 2");
    for (name, o) in [
        ("missing", find("zzz", "")),
        ("ambiguous", find("o", "")),
        ("empty", Op::default()),
    ] {
        let e = apply(KIND_TEXT, "one two", &[o]).expect_err(name);
        assert!(
            matches!(&e, AppError::Invalid { field, .. } if field == "ops"),
            "{name}: {e:?}"
        );
    }
    assert!(apply(KIND_TEXT, "x", &[]).is_err(), "no ops accepted");
}

#[test]
fn deck_and_design_ops_route_to_their_modules() {
    let body = crate::deck::new_deck("Hi", "light").encode().expect("deck");
    let o = Op {
        op: "insert_slide".into(),
        value: serde_json::from_str(r#"{"layout":"blank"}"#).expect("json"),
        ..Op::default()
    };
    let out = apply(KIND_DECK, &body, std::slice::from_ref(&o)).expect("deck apply");
    assert_eq!(crate::deck::parse(&out).expect("parse").slides.len(), 2);
    assert!(normalize(KIND_DECK, &body).is_ok());
    let d = design_ops(&[Op {
        op: "set".into(),
        id: "n_1".into(),
        after: "n_0".into(),
        value: serde_json::from_str(r#"{"why":"because"}"#).expect("json"),
        ..Op::default()
    }]);
    assert_eq!(d[0]["op"], "set");
    assert_eq!(d[0]["id"], "n_1");
    assert_eq!(d[0]["after"], "n_0");
    assert_eq!(d[0]["why"], "because");
    assert!(normalize(KIND_TEXT, "  ").is_err());
}

// ---- database tests ----

struct Env {
    db: testdb::TestDb,
    chat: Uuid,
    user: Actor,
}

async fn setup() -> Option<Env> {
    let db = match testdb::new().await {
        Ok(db) => db,
        Err(e) if e.is_skip() => return None,
        Err(e) => panic!("{e}"),
    };
    let ws: Uuid =
        sqlx::query_scalar("INSERT INTO workspaces (slug, name) VALUES ('cv', 'CV') RETURNING id")
            .fetch_one(&db.pool)
            .await
            .expect("ws");
    let user: Uuid = sqlx::query_scalar(
        "INSERT INTO users (workspace_id, email, name, initials, password_hash)
         VALUES ($1, 'cv@example.com', 'CV User', 'CU', 'hash') RETURNING id",
    )
    .bind(ws)
    .fetch_one(&db.pool)
    .await
    .expect("user");
    let agent: Uuid = sqlx::query_scalar(
        "INSERT INTO agents (workspace_id, name, handle) VALUES ($1, 'CV Agent', 'cv-agent') RETURNING id",
    )
    .bind(ws)
    .fetch_one(&db.pool)
    .await
    .expect("agent");
    let chat: Uuid = sqlx::query_scalar(
        "INSERT INTO chat_sessions (workspace_id, title, created_by, agent_id, harness, model)
         VALUES ($1, 'Canvas chat', $2, $3, 'claude', 'sonnet') RETURNING id",
    )
    .bind(ws)
    .bind(user)
    .bind(agent)
    .fetch_one(&db.pool)
    .await
    .expect("chat");
    Some(Env {
        db,
        chat,
        user: Actor {
            kind: "user".into(),
            id: user,
        },
    })
}

fn svc(pool: &PgPool) -> Service {
    Service::new(pool.clone())
}

fn find_op(f: &str, r: &str) -> Op {
    Op {
        find: f.into(),
        replace: r.into(),
        ..Op::default()
    }
}

#[tokio::test]
async fn create_patch_and_restore() {
    let Some(env) = setup().await else { return };
    let s = svc(&env.db.pool);
    let (c, v) = s
        .create(
            env.chat,
            NewCanvas {
                kind: KIND_TEXT.into(),
                title: "  My   doc ".into(),
                body: "# Hi\n".into(),
                note: String::new(),
            },
            &env.user,
        )
        .await
        .expect("create");
    assert_eq!((c.title.as_str(), v.seq), ("My doc", 1));
    for (kind, title) in [("bogus", "x"), (KIND_TEXT, " ")] {
        let e = s
            .create(
                env.chat,
                NewCanvas {
                    kind: kind.into(),
                    title: title.into(),
                    body: "x".into(),
                    note: String::new(),
                },
                &env.user,
            )
            .await;
        assert!(matches!(e, Err(AppError::Invalid { .. })), "{kind}/{title}");
    }
    let v2 = s
        .patch(
            env.chat,
            c.id,
            1,
            &[find_op("Hi", "Hello")],
            "edit",
            &env.user,
        )
        .await
        .expect("patch");
    assert_eq!((v2.seq, v2.body.as_str()), (2, "# Hello\n"));
    // A stale base is a conflict; a no-op patch is invalid.
    let e = s
        .patch(env.chat, c.id, 1, &[find_op("Hello", "Yo")], "", &env.user)
        .await;
    assert!(matches!(e, Err(AppError::Conflict { .. })), "{e:?}");
    let e = s
        .patch(
            env.chat,
            c.id,
            2,
            &[find_op("Hello", "Hello")],
            "",
            &env.user,
        )
        .await;
    assert!(matches!(e, Err(AppError::Invalid { .. })), "{e:?}");
    let v3 = s
        .restore(env.chat, c.id, 1, &env.user)
        .await
        .expect("restore");
    assert_eq!(
        (v3.seq, v3.body.as_str(), v3.note.as_str()),
        (3, "# Hi\n", "Restored v1")
    );
    let e = s.restore(env.chat, c.id, 99, &env.user).await;
    assert!(matches!(e, Err(AppError::NotFound)));
    let v4 = s
        .save(env.chat, c.id, 3, "# Saved\n", "", &env.user)
        .await
        .expect("save");
    assert_eq!(v4.seq, 4);
    let e = s.save(env.chat, c.id, 3, "# Again\n", "", &env.user).await;
    assert!(matches!(e, Err(AppError::Conflict { .. })));
    // Another chat can't reach the canvas.
    let e = s.lock(Uuid::new_v4(), c.id).await;
    assert!(matches!(e, Err(AppError::NotFound)));
    env.db.close().await;
}

#[tokio::test]
async fn comment_threads_follow_edits() {
    let Some(env) = setup().await else { return };
    let s = svc(&env.db.pool);
    let (c, _) = s
        .create(
            env.chat,
            NewCanvas {
                kind: KIND_TEXT.into(),
                title: "Plan".into(),
                body: "Archive after 30 days.".into(),
                note: String::new(),
            },
            &env.user,
        )
        .await
        .expect("create");
    let agent = Actor {
        kind: "agent".into(),
        id: Uuid::new_v4(),
    };
    let agent = Actor {
        id: env.user.id,
        ..agent
    };
    let draft = s
        .add_comment(
            env.chat,
            c.id,
            NewComment {
                seq: 1,
                start: Some(14),
                end: Some(21),
                body: " Why 30? ".into(),
                ..NewComment::default()
            },
            &env.user,
        )
        .await
        .expect("comment");
    assert_eq!(
        (draft.status.as_str(), draft.body.as_str()),
        ("draft", "Why 30?")
    );
    let e = s
        .add_comment(
            env.chat,
            c.id,
            NewComment {
                seq: 7,
                start: Some(0),
                end: Some(3),
                body: "x".into(),
                ..NewComment::default()
            },
            &env.user,
        )
        .await;
    assert!(matches!(e, Err(AppError::Conflict { .. })));
    // A reply to a draft is refused until it's sent.
    let e = s
        .reply(env.chat, c.id, draft.id, "later", false, &agent)
        .await;
    assert!(matches!(e, Err(AppError::Invalid { .. })));
    let opened = s.open(env.chat, c.id, &[draft.id]).await.expect("open");
    assert_eq!(opened, vec![draft.id]);
    let e = s.delete_draft(env.chat, c.id, draft.id).await;
    assert!(
        matches!(e, Err(AppError::NotFound)),
        "an open comment isn't a draft"
    );
    // An edit before the passage moves the anchor.
    s.patch(
        env.chat,
        c.id,
        1,
        &[find_op("Archive", "Please archive")],
        "",
        &env.user,
    )
    .await
    .expect("patch");
    let mut conn = env.db.pool.acquire().await.expect("conn");
    let (title, doc) = context_doc(&mut conn, env.chat, c.id).await.expect("doc");
    assert_eq!(title, "Plan");
    assert!(
        doc.contains("> 30 days") && doc.contains("Person: Why 30?") && doc.contains("version: 2"),
        "{doc}"
    );
    drop(conn);
    let r = s
        .reply(env.chat, c.id, draft.id, "Because policy.", true, &agent)
        .await
        .expect("reply");
    assert_eq!(r.parent_id, Some(draft.id));
    let t = s
        .set_status(env.chat, c.id, draft.id, "resolved")
        .await
        .expect("status");
    assert_eq!(t.status, "resolved");
    assert!(
        s.set_status(env.chat, c.id, draft.id, "nope")
            .await
            .is_err()
    );
    // A passage the edit removed is lost.
    let sug = s
        .add_agent_comment(
            env.chat,
            c.id,
            AgentComment {
                quote: "30 days".into(),
                body: "Say 90".into(),
                suggestion: Some("90 days".into()),
                ..AgentComment::default()
            },
            &agent,
        )
        .await
        .expect("agent comment");
    assert_eq!(sug.suggestion.as_deref(), Some("90 days"));
    let e = s
        .add_agent_comment(
            env.chat,
            c.id,
            AgentComment {
                quote: "zzz".into(),
                body: "x".into(),
                ..AgentComment::default()
            },
            &agent,
        )
        .await;
    assert!(matches!(e, Err(AppError::Invalid { .. })));
    let v = s
        .apply_suggestion(env.chat, c.id, sug.id, &env.user)
        .await
        .expect("apply");
    assert_eq!(v.body, "Please archive after 90 days.");
    let e = s.apply_suggestion(env.chat, c.id, sug.id, &env.user).await;
    assert!(
        matches!(e, Err(AppError::Conflict { .. })),
        "suggestion is spent"
    );
    env.db.close().await;
}

#[tokio::test]
async fn svg_comments_and_context() {
    let Some(env) = setup().await else { return };
    let s = svc(&env.db.pool);
    let (c, v) = s
        .create(
            env.chat,
            NewCanvas {
                kind: KIND_SVG.into(),
                title: "Logo".into(),
                body: r#"<svg xmlns="http://www.w3.org/2000/svg"><text data-vid="lbl">Old</text></svg>"#.into(),
                note: String::new(),
            },
            &env.user,
        )
        .await
        .expect("create");
    let cm = s
        .add_comment(
            env.chat,
            c.id,
            NewComment {
                seq: v.seq,
                vid: "lbl".into(),
                body: "bigger".into(),
                ..NewComment::default()
            },
            &env.user,
        )
        .await
        .expect("comment");
    s.open(env.chat, c.id, &[cm.id]).await.expect("open");
    // Removing the element marks the thread's target lost.
    s.patch(
        env.chat,
        c.id,
        1,
        &[Op {
            vid: "lbl".into(),
            ..op("remove")
        }],
        "",
        &env.user,
    )
    .await
    .expect("patch");
    let mut conn = env.db.pool.acquire().await.expect("conn");
    let (_, doc) = context_doc(&mut conn, env.chat, c.id).await.expect("doc");
    drop(conn);
    assert!(doc.contains("no longer in this version"), "{doc}");
    env.db.close().await;
}

#[tokio::test]
async fn deck_canvas_takes_no_comments() {
    let Some(env) = setup().await else { return };
    let s = svc(&env.db.pool);
    let body = crate::deck::new_deck("Hi", "light").encode().expect("deck");
    let (c, _) = s
        .create(
            env.chat,
            NewCanvas {
                kind: KIND_DECK.into(),
                title: "Deck".into(),
                body,
                note: String::new(),
            },
            &env.user,
        )
        .await
        .expect("create");
    let e = s
        .add_comment(
            env.chat,
            c.id,
            NewComment {
                seq: 1,
                start: Some(0),
                end: Some(1),
                body: "x".into(),
                ..NewComment::default()
            },
            &env.user,
        )
        .await;
    assert!(matches!(e, Err(AppError::Invalid { field, .. }) if field == "canvas_id"));
    env.db.close().await;
}

#[test]
fn selection_check() {
    let ok = Selection {
        page: "p_1".into(),
        nodes: vec!["n_a".into()],
        viewport: Viewport {
            x: 0.0,
            y: 0.0,
            w: 100.0,
            h: 100.0,
            zoom: 1.0,
        },
    };
    assert!(ok.check().is_ok());
    let mut bad = ok.clone();
    bad.page = "page".into();
    assert!(bad.check().is_err());
    let mut bad = ok.clone();
    bad.nodes = vec!["x".into()];
    assert!(bad.check().is_err());
    let mut bad = ok.clone();
    bad.viewport.zoom = 0.0;
    assert!(bad.check().is_err());
    let mut bad = ok;
    bad.viewport.x = f64::NAN;
    assert!(bad.check().is_err());
}
