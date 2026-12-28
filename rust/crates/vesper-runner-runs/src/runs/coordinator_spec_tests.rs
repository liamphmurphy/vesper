use vesper_harness::agentdef::{HARNESS_CLAUDE_CODE, Mode, Resolved, ResolvedScope, Source};

use super::*;
use crate::runs::{PURPOSE_CHAT, PURPOSE_SPACE_COORDINATOR, is_chat_purpose};

#[test]
fn is_chat_purpose_is_only_chat_and_space_coordinator() {
    assert!(is_chat_purpose(PURPOSE_CHAT) && is_chat_purpose(PURPOSE_SPACE_COORDINATOR));
    // The research, workflow and learning purposes aren't ported yet.
    for p in ["ticket", "planning", "research", "workflow", "learning", ""] {
        assert!(!is_chat_purpose(p), "is_chat_purpose({p:?}) = true");
    }
}

#[test]
fn space_coordinator_spec_is_orchestration_only() {
    let scope = |s: &str| ResolvedScope {
        scope: s.into(),
        mode: Mode::Allowed,
        source: Source::Agent,
    };
    let base = Resolved {
        harness: HARNESS_CLAUDE_CODE.into(),
        model: "claude-sonnet-4-6".into(),
        scopes: vec![scope("repo:read"), scope("repo:write"), scope("tests:run")],
        ..Resolved::default()
    };
    // Even when the persona has CanCode + an attached repo, a Space
    // Coordinator stays orchestration-only: read-only sandbox, no coding
    // scopes, and explicit Coordinator instructions.
    let spec = space_coordinator_spec(
        &base,
        &ChatCaps {
            code: true,
            repo_url: "https://github.com/example/repo".into(),
            work_branches: vec!["feat/a".into()],
            code_mode: true,
            ..ChatCaps::default()
        },
    );
    assert_eq!(spec.option("sandbox"), "read-only");
    assert_eq!(spec.option("readonly"), "true");
    for scope in ["repo:read", "repo:write", "tests:run"] {
        assert_eq!(spec.mode(scope), Mode::Denied, "{scope}");
    }
    assert!(
        spec.instructions.contains("spawn_space_thread")
            && spec.instructions.contains("read_thread_digest"),
        "coordinator instructions missing orchestration guidance"
    );
}

#[test]
fn coordinator_tools_allowlist() {
    let base = Resolved {
        harness: HARNESS_CLAUDE_CODE.into(),
        ..Resolved::default()
    };
    let spec = space_coordinator_spec(&base, &ChatCaps::default());
    let tools = coordinator_tools_for(&spec);
    let has = |name: &str| tools.iter().any(|t| t == name);

    for want in COORDINATOR_ONLY_TOOLS.iter() {
        assert!(has(want), "missing {want}");
        assert!(!CHAT_TOOLS.contains(want), "{want} is in ChatTools");
    }
    for excluded in [
        "use_repository",
        "request_push",
        "start_playground",
        "run_pr_gates",
        "run_script",
        "search_tools",
    ] {
        assert!(!has(excluded), "includes {excluded}");
    }
}

/// The Coordinator's own section names only tools it has: it once sent the
/// model to `run_script` after Code Mode was gone.
#[test]
fn coordinator_section_names_only_coordinator_tools() {
    let base = Resolved {
        harness: HARNESS_CLAUDE_CODE.into(),
        ..Resolved::default()
    };
    let tools = coordinator_tools_for(&space_coordinator_spec(&base, &ChatCaps::default()));
    let text = SPACE_COORDINATOR_INSTRUCTIONS;
    let named = |name: &str| {
        let word = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
        text.match_indices(name).any(|(i, _)| {
            !word(text[..i].chars().next_back()) && !word(text[i + name.len()..].chars().next())
        })
    };
    let removed = ["run_script", "search_tools"];
    for name in CHAT_TOOLS
        .iter()
        .chain(COORDINATOR_ONLY_TOOLS.iter())
        .chain(removed.iter())
    {
        if named(name) {
            assert!(
                tools.iter().any(|t| t == name),
                "the Coordinator section names {name}, which it doesn't have"
            );
        }
    }
}
