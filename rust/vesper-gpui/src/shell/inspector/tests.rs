use super::*;
use changes::{live_files, numbered, push_allowed};
use core::prelude::v1::test;

#[test]
fn changes_prefer_last_nonempty_turn_and_fill_missing_patches_per_repository() {
    let messages = json!({"messages":[{"code_changes":[{"path":"old"}]},
        {"code_changes":[{"repository":"a","path":"lib.rs"},{"repository":"b","path":"lib.rs","patch":"turn"}]},
        {"body_md":"done"}]});
    let repos = json!({"repositories":[
        {"repository":"b","files":[{"path":"lib.rs","patch":"branch"}]},
        {"repository":"a","files":[{"path":"lib.rs","patch":"fallback"}]},
        {"repository":"c","files":[{"path":"lib.rs","patch":"other"}]}]});
    let files = live_files(list(&messages, "messages"), list(&repos, "repositories"));
    assert_eq!(
        files
            .iter()
            .map(|(r, f)| (*r, field(f, "patch")))
            .collect::<Vec<_>>(),
        [("a", "fallback"), ("b", "turn"), ("c", "other")]
    );
}

#[test]
fn steer_numbering_tracks_new_side_across_hunks() {
    let patch = "@@ -20,2 +9,2 @@ fn\n-removed\n context\n+追加\n\\ No newline at end of file\n@@ -1 +30 @@\n+new\n@@ invalid\n+bad";
    assert_eq!(
        numbered(patch).map(|(n, _)| n).collect::<Vec<_>>(),
        [
            None,
            None,
            Some(9),
            Some(10),
            None,
            None,
            Some(30),
            None,
            None
        ]
    );
}

#[test]
fn review_never_bypasses_gates_or_redecides_a_push() {
    let mut req = json!({"id":"push-1","state":"pending","head_sha":"a"});
    assert!(push_allowed(&req));
    req["gate_report"] = json!({"status":"passed","head_sha":"a","require_override":false});
    assert!(push_allowed(&req));
    for status in ["running", "failed", "unknown"] {
        req["gate_report"]["status"] = json!(status);
        assert!(!push_allowed(&req));
    }
    req["gate_report"]["status"] = json!("passed");
    req["gate_report"]["require_override"] = json!(true);
    assert!(!push_allowed(&req));
    req["gate_report"]["require_override"] = json!(false);
    req["head_sha"] = json!("b");
    assert!(!push_allowed(&req));
    req["gate_report"] = Value::Null;
    req["state"] = json!("pushed");
    assert!(!push_allowed(&req));
}

#[test]
fn review_pushes_when_the_person_skipped_the_gates() {
    let mut req = json!({"id":"push-1","state":"pending","head_sha":"a","gate_report":
        {"status":"skipped","gates_skipped":true,"head_sha":"a","require_override":true}});
    assert!(push_allowed(&req));
    // A skip without the person's request still needs the override setting off.
    req["gate_report"]["gates_skipped"] = json!(false);
    assert!(!push_allowed(&req));
    req["gate_report"]["gates_skipped"] = json!(true);
    // The secrets scan still runs, and still blocks when it fails or is unfinished.
    for status in ["failed", "running"] {
        req["gate_report"]["status"] = json!(status);
        assert!(!push_allowed(&req));
    }
    req["gate_report"]["status"] = json!("skipped");
    req["head_sha"] = json!("b");
    assert!(!push_allowed(&req));
}

#[test]
fn prompt_requires_current_run_and_explicit_text() {
    let mut r = Review {
        chat: "c".into(),
        ..Default::default()
    };
    let target = Target::Steer {
        run: "run1".into(),
        path: "src/λ.rs".into(),
        line: 7,
    };
    r.data
        .insert("chat", json!({"state":"running","current_run_id":"run1"}));
    assert!(r.prompt_request(&target, "   ").is_none());
    assert_eq!(
        r.prompt_request(&target, "check"),
        Some((
            "/api/v1/chats/c/steer".into(),
            json!({"body":"check","file_path":"src/λ.rs","line_number":7})
        ))
    );
    r.data
        .insert("chat", json!({"state":"running","current_run_id":"run2"}));
    assert!(r.prompt_request(&target, "old").is_none());
}

#[test]
fn threads_target_only_the_selected_aside() {
    let mut r = Review {
        chat: "c".into(),
        panel: Threads,
        thread: Some("a".into()),
        ..Default::default()
    };
    r.data.insert(
        "asides",
        json!({"asides":[{"id":"a","state":"idle"},{"id":"b","state":"idle"}]}),
    );
    assert_eq!(
        r.prompt_request(&Target::Reply("a".into()), "hello"),
        Some(("/api/v1/chats/a/messages".into(), json!({"body":"hello"})))
    );
    assert!(
        r.prompt_request(&Target::Reply("b".into()), "hello")
            .is_none()
    );
    assert_eq!(
        r.prompt_request(&Target::Thread("m".into()), "why?"),
        Some((
            "/api/v1/chats/c/asides".into(),
            json!({"body":"why?","anchor_message_id":"m"})
        ))
    );
    for id in ["", "..", "x?url=x", "x/y", "https://example.com", "%2e%2e"] {
        assert!(!valid(id));
    }
}

#[test]
fn outline_matches_metadata_and_literal_markdown() {
    let m = json!({"bookmarked":true,"attachments":[{}],"code_changes":[{}]});
    assert_eq!(
        panels::tags("- [x] https://example.com\n```rs", &m),
        ["Pin", "Link", "Checklist", "Code", "Diff", "Files"]
    );
    assert_eq!(short("🦀λa", 2), "🦀λ…");
}
