//! Tests of spaces. Research source text belongs to the research domain's
//! report rendering.

use chrono::Utc;

use super::*;

/// The section with no live repositories or Knowledge.
fn space_section(sp: Option<&ChatSpace>, files: &[SpaceFile]) -> String {
    space_section_with_context(sp, files, &SpaceLiveContext::default())
}

fn blank(title: &str) -> ChatSpaceSource {
    ChatSpaceSource {
        id: Uuid::new_v4(),
        space_id: Uuid::nil(),
        kind: "text".to_owned(),
        title: title.to_owned(),
        url: None,
        body: "x".to_owned(),
        filename: None,
        content_type: String::new(),
        size_bytes: 0,
        blob_key: None,
        tokens: 0,
        created_at: Utc::now(),
        research_job_id: None,
        chat_id: None,
    }
}

fn source(title: &str, tokens: i32) -> ChatSpaceSource {
    ChatSpaceSource {
        tokens,
        ..blank(title)
    }
}

fn space(name: &str) -> ChatSpace {
    ChatSpace {
        id: Uuid::new_v4(),
        workspace_id: Uuid::nil(),
        user_id: Uuid::nil(),
        name: name.to_owned(),
        description: String::new(),
        color: "green".to_owned(),
        instructions: String::new(),
        persona_id: None,
        connector_ids: Vec::new(),
        space_memory: false,
        created_at: Utc::now(),
        updated_at: Utc::now(),
        app: None,
        local_only: false,
        capability_profile: String::new(),
        coordinator_chat_id: None,
        coordinator_default_tier: String::new(),
        coordinator_thread_budget_tokens: None,
        coordinator_max_parallel: 4,
        vm_deps: serde_json::json!({}),
        pr_gates: serde_json::json!({}),
        resource_overrides: serde_json::json!({}),
        default_backend: "microvm".to_owned(),
        host_node_id: None,
        host_locked: false,
        host_approval_mode: "prompt".to_owned(),
    }
}

/// Sources fill the inline budget in the order they were added: one too long
/// on its own, or past what's left, is searched instead, and a later small one
/// can still fit.
#[test]
fn space_delivery_fills_budget_in_order() {
    let a = source("a", 15_000);
    let big = source("big", SPACE_INLINE_SOURCE_MAX + 1);
    let b = source("b", 20_000);
    let c = source("c", 6_000);
    let d = source("d", 4_000);
    let file = ChatSpaceSource {
        kind: "file".to_owned(),
        blob_key: Some(String::new()),
        ..blank("scan.pdf")
    };
    let all = vec![a, big, b, c, file, d];
    let want = [
        ("a", SPACE_INLINE),
        ("big", SPACE_SEARCHED),
        ("b", SPACE_INLINE),
        ("c", SPACE_SEARCHED),
        ("scan.pdf", SPACE_INLINE),
        ("d", SPACE_INLINE),
    ];
    let got = space_delivery(&all);
    for ((s, g), (title, w)) in all.iter().zip(&got).zip(want) {
        assert_eq!(s.title, title);
        assert_eq!(*g, w, "{title}");
    }
    assert_eq!(space_inline_tokens(&all), 39_000);
}

#[test]
fn estimate_tokens_is_about_four_characters() {
    assert_eq!(estimate_tokens(""), 0);
    assert_eq!(estimate_tokens("abcd"), 1);
    assert_eq!(estimate_tokens("abcde"), 2);
    assert_eq!(estimate_tokens("héllo wörld"), 3);
}

/// Paths come from the position and a slug, never the raw title, and keep a
/// file's extension.
#[test]
fn space_files_paths() {
    let name = "Bloodwork Oct 2026.PDF";
    let files = space_files(&[
        blank("../../etc/passwd"),
        ChatSpaceSource {
            filename: Some(name.to_owned()),
            blob_key: Some(String::new()),
            body: String::new(),
            ..blank(name)
        },
        ChatSpaceSource {
            body: "<svg/>".to_owned(),
            content_type: "image/svg+xml".to_owned(),
            ..blank("Diagram")
        },
        blank("!!!"),
    ]);
    let want = [
        ".vesper-run/context/space-1-etc-passwd.md",
        ".vesper-run/context/space-2-bloodwork-oct-2026-pdf.pdf",
        ".vesper-run/context/space-3-diagram.svg",
        ".vesper-run/context/space-4-source.md",
    ];
    for (i, f) in files.iter().enumerate() {
        assert_eq!(f.path, want[i], "path {i}");
    }
}

#[test]
fn space_section_renders_each_part() {
    assert_eq!(space_section(None, &[]), "");
    let mut sp = space("Health");
    sp.description = "Workouts and food".to_owned();
    sp.instructions = "Be my coach.\n```\nbreak out".to_owned();
    sp.space_memory = true;
    let mut long = source("Creatine study", SPACE_INLINE_SOURCE_MAX + 5);
    long.kind = "website".to_owned();
    let files = space_files(&[source("Training plan", 500), long]);
    let got = space_section(Some(&sp), &files);
    for want in [
        "## Space: Health",
        "Workouts and food",
        "### Space instructions",
        "````text\nBe my coach.\n```\nbreak out\n````",
        "Read the ones that bear on the person's message",
        "`.vesper-run/context/space-1-training-plan.md`: pasted text \"Training plan\"",
        "search inside them",
        "web page \"Creatine study\" (about 20005 tokens)",
        "### Space memory",
        "stays in \"Health\"",
    ] {
        assert!(got.contains(want), "section lacks {want:?}:\n{got}");
    }
    sp.space_memory = false;
    sp.instructions = String::new();
    let got = space_section(Some(&sp), &[]);
    for absent in [
        "### Space memory",
        "### Space instructions",
        "### Space sources",
        "### Space VM packages",
        "### Space resource overrides",
    ] {
        assert!(!got.contains(absent), "empty parts rendered:\n{got}");
    }
    sp.vm_deps = serde_json::json!({"nix_packages": ["cargo", "rustc"]});
    sp.resource_overrides = serde_json::json!({"desktop_overlay_gb": 24, "outbox_max_files": 32});
    let got = space_section(Some(&sp), &[]);
    for want in [
        "### Space VM packages",
        "`cargo`, `rustc`",
        "propose_space_packages",
        "### Space resource overrides",
        "desktop overlay 24 GiB",
        "outbox 32 files",
        "propose_space_resources",
    ] {
        assert!(
            got.contains(want),
            "space section lacks {want:?}:\n{got}"
        );
    }
}

/// The space section says where research reports come from only when it has
/// one.
#[test]
fn space_section_notes_research_sources() {
    let sp = space("Voice");
    let plain = space_files(&[source("notes", 10)]);
    assert!(!space_section(Some(&sp), &plain).contains("deep research"));
    let mut rep = source("Local TTS", 10);
    rep.kind = "research".to_owned();
    let s = space_section(Some(&sp), &space_files(&[rep]));
    assert!(
        s.contains("deep research") && s.contains("research report \"Local TTS\""),
        "section:\n{s}"
    );
}

#[test]
fn live_context_renders_repos_and_knowledge() {
    let sp = space("Docs");
    let live = SpaceLiveContext {
        repos: vec![ChatSpaceRepository {
            id: Uuid::new_v4(),
            space_id: sp.id,
            repo_url: "https://github.com/a/b".to_owned(),
            read_only: true,
            created_at: Utc::now(),
        }],
        knowledge_links: vec![
            SpaceKnowledgeManifestEntry {
                kind: "folder".to_owned(),
                path: "notes".to_owned(),
                page_count: 3,
                is_default_target: true,
                ..SpaceKnowledgeManifestEntry::default()
            },
            SpaceKnowledgeManifestEntry {
                kind: "page".to_owned(),
                path: "plan".to_owned(),
                pinned: true,
                pinned_body: "Ship it".to_owned(),
                ..SpaceKnowledgeManifestEntry::default()
            },
        ],
    };
    let got = space_section_with_context(Some(&sp), &[], &live);
    for want in [
        "- `https://github.com/a/b` (read-only reference",
        "- Folder `notes/` (3 pages) — default folder for new notes and promoted canvases",
        "- Page `plan` (pinned inline below)",
        "place them under `notes/`",
        "#### Pinned page: plan\n\n```text\nShip it\n```\n",
    ] {
        assert!(got.contains(want), "lacks {want:?}:\n{got}");
    }
}

#[test]
fn space_section_renders_space_pr_quality_gates_floor() {
    let mut sp = space("Vesper");
    sp.pr_gates = serde_json::json!({ "preset": "standard" });
    let got = space_section(Some(&sp), &[]);
    assert!(got.contains("### Space PR quality gates"), "got:\n{got}");
    assert!(
        got.contains("`standard` preset, 8/10 gates active"),
        "got:\n{got}"
    );
    assert!(got.contains("propose_pr_gate_settings"), "got:\n{got}");
}
