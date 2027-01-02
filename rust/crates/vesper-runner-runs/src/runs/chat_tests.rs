//! Tests of chats: capabilities, refresh, titles, custom apps, personas,
//! checklists and the logging of classifier firings.

use std::collections::BTreeMap;

use chrono::Utc;
use vesper_db::testdb;
use vesper_harness::agentdef::{Budget, Fallback, HARNESS_CLAUDE_CODE, HARNESS_CODEX, Skill};

use super::chat_checklists::{apply_checklist_state, extract_checklist_items};
use super::*;
use crate::agents::assistant::ASSISTANT_INSTRUCTIONS;
use crate::personas::service as personas;
use crate::runs::chat_personas::{MAX_RELAY_LIMIT, persona_mentions};
use crate::runs::chat_tools::CHAT_TOOLS;
use crate::store::chat as qc;
use crate::store::runs as q;

fn scope(scope: &str, mode: Mode) -> ResolvedScope {
    ResolvedScope {
        scope: scope.to_owned(),
        mode,
        source: Source::Agent,
    }
}

fn opts(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect()
}

fn connector(name: &str) -> McpServer {
    McpServer {
        name: name.to_owned(),
        url: "vesper".to_owned(),
        connector: true,
        ..McpServer::default()
    }
}

#[test]
fn chat_spec_read_only() {
    let skills = vec![Skill {
        name: "context".to_owned(),
        body: "Read sources".to_owned(),
        ..Skill::default()
    }];
    let input = Resolved {
        instructions: "Agent persona".to_owned(),
        scopes: vec![
            scope("repo:*", Mode::Allowed),
            scope("custom:write", Mode::Allowed),
            scope("wiki:write", Mode::Allowed),
        ],
        setup: vec!["exit 79".to_owned()],
        mcp_servers: vec![McpServer {
            name: "external".to_owned(),
            url: "https://example.com".to_owned(),
            ..McpServer::default()
        }],
        harness_options: opts(&[("sandbox", "danger-full-access")]),
        fallbacks: vec![Fallback {
            harness: "codex".to_owned(),
            model: "other".to_owned(),
            ..Fallback::default()
        }],
        skills: skills.clone(),
        ..Resolved::default()
    };
    let got = chat_spec(&input, &ChatCaps::default());
    for s in [
        "repo:read",
        "repo:write",
        "tests:run",
        "db:migrate",
        "deploy:staging",
        "custom:write",
        "future:scope",
    ] {
        assert_eq!(got.mode(s), Mode::Denied, "{s} is not denied");
    }
    // A chat never publishes to the shared wiki: what the persona may write
    // becomes a suggestion the person accepts or rejects.
    assert_eq!(got.mode("wiki:write"), Mode::RequiresApproval);
    assert!(
        got.setup.len() + got.mcp_servers.len() + got.fallbacks.len() == 0
            && got.option("readonly") == "true"
            && got.option("sandbox") == "read-only",
        "unsafe chat spec: {got:?}"
    );
    // Every chat is the Personal Assistant, whatever agent it was started with.
    assert_eq!(got.instructions, ASSISTANT_INSTRUCTIONS);
    assert!(!got.instructions.contains("Agent persona"));
    assert_eq!(got.skills, skills);
    assert!(
        input.scopes[0].mode == Mode::Allowed
            && input.option("sandbox") == "danger-full-access"
            && input.fallbacks.len() == 1,
        "mutated original definition"
    );
}

/// The matrix: capabilities widen a chat's spec only as coded, per harness.
#[test]
fn chat_spec_capabilities() {
    let base = |h: &str| Resolved {
        harness: h.to_owned(),
        model: "m".to_owned(),
        scopes: vec![
            scope("repo:*", Mode::Allowed),
            scope("wiki:write", Mode::Allowed),
            scope("deploy:staging", Mode::Allowed),
        ],
        ..Resolved::default()
    };
    let repo = "https://github.com/a/b".to_owned();
    let code = ChatCaps {
        code: true,
        repo_url: repo.clone(),
        work_branches: vec!["feat/add-search".to_owned()],
        ..ChatCaps::default()
    };
    for h in [HARNESS_CLAUDE_CODE, HARNESS_CODEX] {
        let codex = h == HARNESS_CODEX;
        // (name, caps, coding, scratch, images)
        let cases = [
            ("none", ChatCaps::default(), false, false, false),
            ("code", code.clone(), true, false, false),
            (
                "images",
                ChatCaps {
                    images: true,
                    ..ChatCaps::default()
                },
                false,
                false,
                codex,
            ),
            (
                "both",
                ChatCaps {
                    code: true,
                    repo_url: repo.clone(),
                    images: true,
                    ..ChatCaps::default()
                },
                true,
                false,
                codex,
            ),
            // Without a repository a coding persona still writes and runs
            // code, in a scratch workspace.
            (
                "code without repo",
                ChatCaps {
                    code: true,
                    ..ChatCaps::default()
                },
                true,
                false,
                false,
            ),
            (
                "repo without code",
                ChatCaps {
                    repo_url: repo.clone(),
                    ..ChatCaps::default()
                },
                false,
                false,
                false,
            ),
        ];
        for (name, caps, coding, scratch, images) in cases {
            let ctx = format!("{h}/{name}");
            let got = chat_spec(&base(h), &caps);
            for s in ["repo:read", "repo:write", "tests:run"] {
                let want = if coding { Mode::Allowed } else { Mode::Denied };
                assert_eq!(got.mode(s), want, "{ctx}: {s}");
            }
            for s in ["deploy:staging", "repo:admin", "web:read", "db:migrate"] {
                assert_eq!(got.mode(s), Mode::Denied, "{ctx}: {s} widened");
            }
            assert_eq!(got.mode("wiki:write"), Mode::RequiresApproval, "{ctx}");
            let o = &got.harness_options;
            assert_eq!(
                o.contains_key(OPTION_IMAGE_GENERATION),
                images,
                "{ctx}: image option {o:?}"
            );
            if coding {
                // A coding chat gets the assistant's web option, never the
                // web:read scope.
                assert!(
                    got.option("sandbox") == "workspace-write" && got.option("readonly").is_empty(),
                    "{ctx}: coding options {o:?}"
                );
                assert!(
                    got.option(OPTION_WEB_SEARCH) == "true"
                        && got.mode("web:read") == Mode::Denied
                        && !got.instructions.contains("no web access"),
                    "{ctx}: coding chat web {o:?}"
                );
            } else {
                // Image-only chats stay read-only; the Codex harness grants
                // the outbox alone.
                assert!(
                    got.option("sandbox") == "read-only"
                        && got.option("readonly") == "true"
                        && got.option(OPTION_WEB_SEARCH) == "true",
                    "{ctx}: options {o:?}"
                );
            }
            let ins = &got.instructions;
            assert_eq!(
                ins.contains("## Working in code"),
                coding,
                "{ctx}: code instructions"
            );
            assert_eq!(
                ins.contains("git checkout -b TYPE/short-description"),
                coding && !scratch,
                "{ctx}: branch and push instructions"
            );
            assert_eq!(
                ins.contains("This chat has no repository."),
                scratch,
                "{ctx}: scratch workspace instructions"
            );
            assert!(
                !ins.contains(
                    "Branches you already pushed in this chat, oldest first: feat/add-search."
                ),
                "{ctx}: pushed branches listed"
            );
            assert_ne!(
                coding,
                ins.contains("Never change code or hand work to other personas."),
                "{ctx}: the no-code bullet must go exactly when coding"
            );
            assert!(
                !coding || ins.contains("Don't hand work to other personas."),
                "{ctx}: the coder bullet lost the delegation limit"
            );
            assert!(
                !ins.contains("write the shared wiki"),
                "{ctx}: instructions must not forbid writing the shared wiki"
            );
            assert_eq!(
                ins.contains("## Images"),
                caps.images,
                "{ctx}: images section"
            );
            assert_eq!(
                ins.contains(".vesper-run/outbox/"),
                caps.images && codex,
                "{ctx}: outbox"
            );
            if caps.images && !codex {
                assert!(ins.contains("call generate_image"), "{ctx}");
                assert!(
                    ins.contains("say you're trying") && ins.contains("follow-up turn"),
                    "{ctx}: non-Codex chat should be told it's only trying"
                );
            }
            assert!(
                !ins.contains("Codex model") && !(codex && ins.contains("generate_image")),
                "{ctx}: image instructions"
            );
        }
    }
    // Existing behaviour: no capabilities is exactly the old output.
    let got = chat_spec(&base(HARNESS_CODEX), &ChatCaps::default());
    assert_eq!(got.instructions, ASSISTANT_INSTRUCTIONS);
    assert_eq!(got.harness_options.len(), 3, "plain chat changed: {got:?}");
}

#[test]
fn same_capabilities_ignores_unrelated_edits() {
    let base = Resolved {
        harness: HARNESS_CODEX.to_owned(),
        scopes: vec![scope("repo:read", Mode::Allowed)],
        ..Resolved::default()
    };
    let none = ChatCaps::default();
    let a = chat_spec(&base, &none);
    let code = ChatCaps {
        code: true,
        repo_url: "https://github.com/a/b".to_owned(),
        ..ChatCaps::default()
    };
    let images = ChatCaps {
        images: true,
        ..ChatCaps::default()
    };
    assert!(same_capabilities(&a, &chat_spec(&base, &none)));
    assert!(!same_capabilities(&a, &chat_spec(&base, &images)));
    assert!(!same_capabilities(&a, &chat_spec(&base, &code)));
    // A secret granted mid-chat reaches the next message as its own MCP server.
    let with_secrets = chat_spec(
        &base,
        &ChatCaps {
            secrets: true,
            ..ChatCaps::default()
        },
    );
    assert!(!same_capabilities(&a, &with_secrets));
    assert_eq!(with_secrets.mcp_servers.len(), 1);
    assert_eq!(with_secrets.mcp_servers[0].name, SECRETS_MCP_NAME);
    assert!(with_secrets.mcp_servers[0].connector);
    // Unrelated edits to the assistant's definition don't count.
    let edited = Resolved {
        instructions: "different".to_owned(),
        skills: vec![Skill {
            name: "s".to_owned(),
            body: "b".to_owned(),
            ..Skill::default()
        }],
        budget: Budget {
            max_turns: 3,
            ..Budget::default()
        },
        scopes: vec![
            scope("wiki:write", Mode::Allowed),
            scope("repo:read", Mode::Denied),
        ],
        ..base.clone()
    };
    assert!(
        same_capabilities(&a, &chat_spec(&edited, &none)),
        "editing the assistant's instructions, skills or scopes must not change what a chat can do"
    );
    assert!(
        same_capabilities(&chat_spec(&base, &code), &chat_spec(&edited, &code)),
        "coding chat: unrelated edits changed the capabilities"
    );
    assert_eq!(a.budget.max_runtime, DEFAULT_CHAT_MAX_RUNTIME);
    assert_eq!(
        chat_spec(&edited, &none).budget.max_runtime,
        DEFAULT_CHAT_MAX_RUNTIME
    );
}

/// wiki:write in a chat is never more than a suggestion, and a persona
/// denied it stays denied.
#[test]
fn chat_spec_wiki_write() {
    let cases: [(&str, Vec<ResolvedScope>, Mode); 5] = [
        (
            "allowed",
            vec![scope("wiki:write", Mode::Allowed)],
            Mode::RequiresApproval,
        ),
        (
            "requires approval",
            vec![scope("wiki:write", Mode::RequiresApproval)],
            Mode::RequiresApproval,
        ),
        (
            "wildcard allowed",
            vec![scope("wiki:*", Mode::Allowed)],
            Mode::RequiresApproval,
        ),
        (
            "denied",
            vec![scope("wiki:write", Mode::Denied)],
            Mode::Denied,
        ),
        ("unmentioned", vec![], Mode::RequiresApproval),
    ];
    for (name, scopes, want) in cases {
        let got = chat_spec(
            &Resolved {
                scopes,
                ..Resolved::default()
            },
            &ChatCaps::default(),
        );
        let (mut mode, set) = mode_for(&scope_modes(&got), "wiki:write");
        if want == Mode::RequiresApproval && !set {
            mode = Mode::RequiresApproval; // unset means suggest (wiki.Decide)
        }
        assert_eq!(mode, want, "{name}");
    }
}

/// A refreshed segment takes the persona's new capabilities and
/// instructions but keeps what it chose itself, and the model is told what
/// changed.
#[test]
fn refresh_chat_spec_and_notice() {
    let have = Resolved {
        harness: HARNESS_CLAUDE_CODE.to_owned(),
        model: "m".to_owned(),
        instructions: "old".to_owned(),
        mcp_servers: vec![connector("linear")],
        harness_options: opts(&[
            ("sandbox", "read-only"),
            ("readonly", "true"),
            ("effort", "high"),
            (OPTION_WEB_SEARCH, "true"),
        ]),
        ..Resolved::default()
    };
    let want = Resolved {
        harness: HARNESS_CLAUDE_CODE.to_owned(),
        model: "other".to_owned(),
        instructions: "new".to_owned(),
        mcp_servers: vec![connector("github"), connector(SECRETS_MCP_NAME)],
        harness_options: opts(&[
            ("sandbox", "read-only"),
            ("readonly", "true"),
            (OPTION_WEB_SEARCH, "true"),
        ]),
        ..Resolved::default()
    };
    assert!(
        same_workspace(&want, &have),
        "connectors and instructions don't need a new workspace"
    );
    let got = refresh_chat_spec(&have, &want);
    assert!(
        got.model == "m"
            && got.option("effort") == "high"
            && got.instructions == "new"
            && got.mcp_servers.len() == 2,
        "refreshed spec {got:?}"
    );
    assert!(have.option("effort") == "high" && have.mcp_servers.len() == 1);
    let note = capability_notice(&have, &got);
    for part in [
        "now use: github",
        "no longer use: linear",
        "API secrets",
        "instructions were updated",
    ] {
        assert!(note.contains(part), "notice {note:?} lacks {part:?}");
    }
    assert_eq!(capability_notice(&got, &got), "");
    let coding = Resolved {
        harness_options: opts(&[("sandbox", "workspace-write")]),
        ..want
    };
    assert!(
        !same_workspace(&coding, &have),
        "turning code on must need a fresh segment"
    );
}

#[test]
fn tool_notice_names_changes() {
    let s = |v: &[&str]| v.iter().map(|x| (*x).to_owned()).collect::<Vec<_>>();
    assert_eq!(tool_notice(None, &s(&["a"])), "");
    assert_eq!(tool_notice(Some(&s(&["a"])), &s(&["a"])), "");
    let n = tool_notice(Some(&s(&["a", "b"])), &s(&["a", "c"]));
    assert!(
        n.contains("New: c.") && n.contains("Gone: b."),
        "notice {n:?}"
    );
}

/// The person's note names what they'd notice and leaves instruction
/// updates out.
#[test]
fn refresh_note_names_what_the_person_notices() {
    assert_eq!(refresh_note(&[], &[], &[]), "");
    let added: Vec<String> = ["a", "b", "c", "d", "e"].map(str::to_owned).to_vec();
    let n = refresh_note(
        &["connectors you can now use: github".to_owned()],
        &added,
        &[],
    );
    for part in [
        "connectors you can now use: github",
        "new tools: a, b, c and 2 more",
        "no restart",
    ] {
        assert!(n.contains(part), "note {n:?} lacks {part:?}");
    }
}

/// No chat is offered Code Mode's tools any more, whatever it is or where
/// it runs, including a segment whose spec was frozen with the old option.
#[test]
fn chat_tools_never_include_code_mode() {
    let base = Resolved {
        harness: HARNESS_CLAUDE_CODE.to_owned(),
        ..Resolved::default()
    };
    let mut frozen = chat_spec(&base, &ChatCaps::default());
    frozen
        .harness_options
        .insert("code_mode".to_owned(), "true".to_owned());
    let specs = [
        chat_spec(&base, &ChatCaps::default()),
        chat_spec(
            &base,
            &ChatCaps {
                code: true,
                repo_url: "https://github.com/a/b".to_owned(),
                ..ChatCaps::default()
            },
        ),
        chat_spec(
            &base,
            &ChatCaps {
                outside_space: true,
                ..ChatCaps::default()
            },
        ),
        frozen,
    ];
    for spec in &specs {
        let tools = chat_tools_for(spec);
        for gone in ["run_script", "search_tools"] {
            assert!(!tools.iter().any(|t| t == gone), "a chat lists {gone}");
        }
    }
}

#[test]
fn unconfigured_cloud_harnesses_hide_vesper_web_search_tool() {
    for harness in ["claude-code", "codex", "antigravity"] {
        let unconfigured = Resolved {
            harness: harness.into(),
            ..Default::default()
        };
        assert!(
            !chat_tools_for(&unconfigured)
                .iter()
                .any(|t| t == "web_search"),
            "{harness} without a configured backend must hide web_search"
        );

        let mut configured = unconfigured;
        configured
            .harness_options
            .insert(OPTION_VESPER_WEB_SEARCH.into(), "true".into());
        assert!(
            chat_tools_for(&configured)
                .iter()
                .any(|t| t == "web_search"),
            "{harness} with a configured backend should expose web_search as fallback"
        );
    }

    let local = Resolved {
        harness: "local".into(),
        ..Default::default()
    };
    assert!(
        chat_tools_for(&local).iter().any(|t| t == "web_search"),
        "local has no native search and must keep web_search"
    );
}

// A feature the workspace turned off leaves the chat on every harness: its
// tools (a chat's and a Space Coordinator's), its name in the brief, and a
// segment refreshed in place says which features changed.
#[test]
fn optional_features_off_leave_the_chat() {
    let off = vec![OptionalFeature::Recorder, OptionalFeature::WarRoom];
    let caps = |features_off: Vec<OptionalFeature>| ChatCaps {
        features_off,
        ..ChatCaps::default()
    };
    for h in vesper_harness::agentdef::HARNESSES {
        let base = Resolved {
            harness: (*h).to_owned(),
            ..Resolved::default()
        };
        let all_on = chat_spec(&base, &caps(Vec::new()));
        let some_off = chat_spec(&base, &caps(off.clone()));
        assert_eq!(all_on.option(OPTION_FEATURES_OFF), "", "{h}");
        assert_eq!(
            some_off.option(OPTION_FEATURES_OFF),
            "recorder,war_room",
            "{h}"
        );

        let tools = chat_tools_for(&some_off);
        let coordinator = coordinator_tools_for(&space_coordinator_spec(&base, &caps(off.clone())));
        for t in off.iter().flat_map(|f| f.tools()) {
            assert!(!tools.iter().any(|x| x == t), "{h}: chat lists {t}");
            assert!(
                !coordinator.iter().any(|x| x == t),
                "{h}: coordinator lists {t}"
            );
            assert!(
                chat_tools_for(&all_on).iter().any(|x| x == t),
                "{h}: {t} missing when on"
            );
        }
        assert!(
            tools.iter().any(|t| t == "run_eval"),
            "{h}: a feature that's on stays"
        );
        assert!(all_on.instructions.contains("War Room"), "{h}");
        assert!(
            !some_off.instructions.contains("War Room"),
            "{h}: brief names War Room"
        );
        assert!(
            !some_off.instructions.contains("Recordings"),
            "{h}: brief names Recordings"
        );

        assert!(
            same_workspace(&all_on, &some_off) && !same_capabilities(&all_on, &some_off),
            "{h}: turning a feature off must refresh the segment in place"
        );
        let got = refresh_chat_spec(&all_on, &some_off);
        assert_eq!(got.option(OPTION_FEATURES_OFF), "recorder,war_room", "{h}");
        let notice = capability_notice(&all_on, &got);
        assert!(
            notice.contains("features now off in this workspace: Recorder, War Room"),
            "{h}: {notice:?}"
        );
        let back = refresh_chat_spec(&got, &all_on);
        assert_eq!(
            back.option(OPTION_FEATURES_OFF),
            "",
            "{h}: refresh kept the old option"
        );
        assert!(
            capability_notice(&got, &back)
                .contains("features now on in this workspace: Recorder, War Room"),
            "{h}"
        );
    }
}

// The catalog names real chat tools, so a renamed tool can't silently stay on.
#[test]
fn optional_feature_tools_are_chat_tools() {
    for f in OptionalFeature::ALL {
        for t in f.tools() {
            assert!(
                CHAT_TOOLS.contains(t),
                "{} names {t}, which isn't a chat tool",
                f.key()
            );
        }
    }
}

#[test]
fn first_line_trims_and_cuts() {
    assert_eq!(
        first_line("  Plan the refund flow\nwith details", 80),
        "Plan the refund flow"
    );
    assert_eq!(first_line("abcdef", 4), "abc…");
    assert_eq!(first_line("abcd", 4), "abcd");
}

#[test]
fn artifact_target_links() {
    let id = Uuid::nil();
    let note = artifact_target(id, "note", "N", Some("Ideas/a b?.md"), None, "");
    assert_eq!(note["href"], "/wiki/Ideas/a%20b%3F.md");
    assert_eq!(note["kind"], "artifact");
    assert_eq!(note["path"], "Ideas/a b?.md");
    let adr = artifact_target(id, "adr", "A", None, Some(7), "why");
    assert_eq!(adr["display_id"], "ADR-007");
    assert_eq!(adr["kind"], "section");
    assert_eq!(adr["anchor"], "why");
    assert_eq!(adr["href"], format!("/artifacts/{id}#why"));
}

fn persona(name: &str) -> Persona {
    let now = Utc::now();
    Persona {
        id: Uuid::new_v4(),
        workspace_id: Uuid::nil(),
        user_id: Uuid::nil(),
        name: name.to_owned(),
        tone: String::new(),
        color: String::new(),
        avatar_key: None,
        avatar_content_type: None,
        custom_instructions: String::new(),
        is_default: false,
        last_used_at: None,
        revision: 1,
        created_at: now,
        updated_at: now,
        can_code: false,
        can_generate_images: false,
        repos: Vec::new(),
        can_create_personas: false,
        can_create_svgs: false,
        can_create_workflows: false,
        can_create_connectors: false,
        image_engine: String::new(),
        in_chat_list: true,
        default_harness: String::new(),
        default_model: String::new(),
        default_effort: String::new(),
        character_svg: None,
        voice_mode: String::new(),
        voice_name: String::new(),
        voice_style: String::new(),
        suggest_followups: false,
        stream_enabled: false,
        pr_gates: Value::Null,
        vm_deps: Value::Null,
    }
}

#[test]
fn persona_mentions_in_order() {
    let ada = persona("Ada");
    let ada_l = persona("Ada Lovelace");
    let bea = persona("Writing coach");
    let ps = [ada.clone(), ada_l.clone(), bea.clone()];
    let cases: Vec<(&str, Vec<Uuid>)> = vec![
        ("no mentions here", vec![]),
        ("@ada what do you think?", vec![ada.id]),
        (
            "Hey @Ada Lovelace, and @writing coach too",
            vec![ada_l.id, bea.id],
        ),
        (
            "@Writing coach, then @Ada. Again @ada",
            vec![bea.id, ada.id],
        ),
        ("mail me at me@ada.dev", vec![]),
        ("@Adam isn't anyone", vec![]),
        ("(@Ada)", vec![ada.id]),
        ("@", vec![]),
        (
            "Explain this\n\n<!-- vesper:knowledge-context -->\nSelected passage:\n> @Ada",
            vec![],
        ),
        (
            "@Writing coach, explain this\n\n<!-- vesper:knowledge-context -->\n> @Ada Lovelace",
            vec![bea.id],
        ),
        (
            "Is this safe?\n\n<!-- vesper:work-context -->\nViewing run \"Ask @Ada\"",
            vec![],
        ),
        (
            "What's the route today?\n\n<!-- vesper:maps-context -->\n- 10:00 AM: Coffee with @Ada",
            vec![],
        ),
    ];
    for (body, want) in cases {
        assert_eq!(persona_mentions(body, &ps), want, "{body:?}");
    }
}

#[test]
fn relay_limit_in_reads_counts() {
    let cases = [
        ("@Ada and @Bea, discuss", 0),
        ("@Ada @Bea talk up to 25 messages about this", 25),
        ("Go for another ten rounds", 10),
        ("keep it to 2 replies please", 2),
        ("no more than 6 more turns", 6),
        ("chat 12 messages", 12),
        ("talk up to 500 messages", MAX_RELAY_LIMIT),
        ("argue it out, no limit", MAX_RELAY_LIMIT),
        ("I read 25 messages today", 0),
        ("fix these 3 replies", 0),
        ("talk up to 0 messages", 0),
        (
            "Explain this\n\n<!-- vesper:knowledge-context -->\n> argue it out, no limit",
            0,
        ),
        (
            "talk up to 2 replies\n\n<!-- vesper:knowledge-context -->\n> talk up to 25 messages",
            2,
        ),
    ];
    for (body, want) in cases {
        assert_eq!(relay_limit_in(body), want, "{body:?}");
    }
}

#[test]
fn apply_checklist_state_outside_fences() {
    let body = [
        "Here is the plan:",
        "- [ ] First step",
        "- [x] Second step",
        "```md",
        "- [ ] Ignored inside fence",
        "```",
        "  * [ ] Third step",
    ]
    .join("\n");
    let items = extract_checklist_items(&body);
    assert_eq!(items.len(), 3, "{items:?}");
    assert!(
        !items[0].checked && items[1].checked && !items[2].checked,
        "{items:?}"
    );
    let state: BTreeMap<String, bool> = [("0", true), ("1", false), ("2", true)]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v))
        .collect();
    let got = apply_checklist_state(&body, &state);
    for want in [
        "- [x] First step",
        "- [ ] Second step",
        "- [ ] Ignored inside fence",
        "  * [x] Third step",
    ] {
        assert!(got.contains(want), "{want:?} missing from {got}");
    }
}

struct Env {
    svc: Service,
    ws: Uuid,
    user: Uuid,
    _db: testdb::TestDb,
}

async fn env() -> Option<Env> {
    let db = match testdb::new().await {
        Ok(db) => db,
        Err(e) if e.is_skip() => return None,
        Err(e) => panic!("{e}"),
    };
    let pool = db.pool.clone();
    vesper_db::seed::run(&pool, &vesper_db::seed::Options::default(), |p| {
        Ok::<_, std::convert::Infallible>(p.to_string())
    })
    .await
    .unwrap();
    let me = vesper_db::identity::get_local_user(&pool)
        .await
        .unwrap()
        .unwrap();
    Some(Env {
        svc: Service::new(pool),
        ws: me.workspace_id,
        user: me.id,
        _db: db,
    })
}

impl Env {
    async fn chat(&self, id: Uuid) -> ChatSession {
        qc::get_chat_session(&self.svc.pool, id, self.ws)
            .await
            .unwrap()
            .unwrap()
    }

    async fn post(&self, chat: Uuid, body: &str) {
        self.svc
            .post_chat_message(
                self.ws,
                self.user,
                chat,
                ChatMessageInput {
                    body: body.to_owned(),
                    ..ChatMessageInput::default()
                },
            )
            .await
            .unwrap();
    }

    /// Hands the chat's turn back so the next message can arrive.
    async fn release(&self, chat: Uuid) -> Uuid {
        let run = self.chat(chat).await.current_run_id.unwrap();
        qc::set_chat_run_state(&self.svc.pool, chat, Some(run), "idle")
            .await
            .unwrap()
            .unwrap();
        q::set_run_state(&self.svc.pool, run, "waiting", None, None)
            .await
            .unwrap()
            .unwrap();
        run
    }

    async fn spec_of(&self, run: Uuid) -> Resolved {
        let run = q::get_run(&self.svc.pool, run, self.ws)
            .await
            .unwrap()
            .unwrap();
        spec(&run).unwrap()
    }
}

/// Segments end only for what a persona's capabilities change: removing a
/// repository shortcut keeps coding, revoking coding ends the segment, and a
/// new chat takes the default persona resolved when it was created.
#[tokio::test]
async fn chat_segments_and_capabilities() {
    let Some(e) = env().await else { return };
    let ps = personas::Service {
        pool: e.svc.pool.clone(),
    };
    let owner = personas::Owner {
        workspace_id: e.ws,
        user_id: e.user,
    };
    let repo = "https://github.com/acme/app";
    let mut p = ps
        .create(
            owner,
            &personas::NewInput {
                name: "Pair".to_owned(),
                is_default: true,
                code: Some(true),
                repos: Some(vec![repo.to_owned()]),
                ..personas::NewInput::default()
            },
        )
        .await
        .unwrap();

    // Coding happens in a Space; outside one the chat would drop code.
    let space: Uuid = sqlx::query_scalar(
        "INSERT INTO chat_spaces (workspace_id, user_id, name) VALUES ($1, $2, 'App') RETURNING id",
    )
    .bind(e.ws)
    .bind(e.user)
    .fetch_one(&e.svc.pool)
    .await
    .unwrap();

    // No persona given: the default's id is stored on the chat.
    let chat = e
        .svc
        .start_chat(
            e.ws,
            e.user,
            ChatInput {
                space_id: Some(space),
                ..ChatInput::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(chat.persona_id, Some(p.id));
    assert_eq!(chat.repo_url.as_deref(), Some(repo));

    e.post(chat.id, "one").await;
    let first = e.release(chat.id).await;
    assert_eq!(
        e.spec_of(first).await.mode("repo:write"),
        Mode::Allowed,
        "a coding chat must start coding"
    );

    // Removing a discovery shortcut does not revoke coding or end the segment.
    p = ps
        .update(
            owner,
            p.id,
            &personas::Patch {
                revision: p.revision,
                repos: Some(Vec::new()),
                ..personas::Patch::default()
            },
        )
        .await
        .unwrap();
    let row = e.chat(chat.id).await;
    let mut conn = e.svc.pool.acquire().await.unwrap();
    let caps = chat_caps(&mut conn, &row).await.unwrap();
    drop(conn);
    assert!(
        caps.coding(),
        "removing a shortcut revoked coding: {caps:?}"
    );
    e.post(chat.id, "three").await;
    assert_eq!(
        e.release(chat.id).await,
        first,
        "removing a shortcut ended the segment"
    );

    ps.update(
        owner,
        p.id,
        &personas::Patch {
            revision: p.revision,
            code: Some(false),
            ..personas::Patch::default()
        },
    )
    .await
    .unwrap();
    e.post(chat.id, "three").await;
    let second = e.release(chat.id).await;
    assert_ne!(second, first, "revoking coding must end the segment");
    let s = e.spec_of(second).await;
    assert_eq!(
        s.mode("repo:write"),
        Mode::Denied,
        "new segment still codes"
    );
    assert_eq!(s.mode("tests:run"), Mode::Denied, "new segment still codes");
}

#[tokio::test]
async fn chat_first_message_title_and_note() {
    let Some(e) = env().await else { return };
    let chat = e
        .svc
        .start_chat(e.ws, e.user, ChatInput::default())
        .await
        .unwrap();
    assert_eq!(chat.title, "");
    e.post(chat.id, "Plan the refund flow\nwith details").await;
    let chat = e.chat(chat.id).await;
    assert_eq!(chat.title, "Plan the refund flow", "fallback title");
    let run = chat.current_run_id.unwrap();
    let turn_input = || async {
        sqlx::query_scalar::<_, String>(
            "SELECT input_message FROM run_turns WHERE run_id=$1 ORDER BY seq DESC LIMIT 1",
        )
        .bind(run)
        .fetch_one(&e.svc.pool)
        .await
        .unwrap()
    };
    let input = turn_input().await;
    assert!(
        input.contains("set_chat_title") && input.starts_with("Plan the refund flow\nwith details"),
        "first turn input {input:?}"
    );
    let msgs = qc::list_chat_messages(&e.svc.pool, chat.id, 0, 10)
        .await
        .unwrap();
    assert_eq!(msgs.len(), 1);
    assert!(
        !msgs[0].body_md.contains("set_chat_title"),
        "stored message {msgs:?}"
    );

    // The turn replies and is released; a second message gets no note.
    qc::append_chat_message(
        &e.svc.pool,
        &qc::AppendChatMessageParams {
            session_id: chat.id,
            role: "assistant".into(),
            body_md: "Here's the plan.".into(),
            run_id: Some(run),
            context_refs: serde_json::json!([]),
            citations: serde_json::json!([]),
            ..qc::AppendChatMessageParams::default()
        },
    )
    .await
    .unwrap()
    .unwrap();
    e.release(chat.id).await;
    e.post(chat.id, "And then?").await;
    assert_eq!(turn_input().await, "And then?");
}

/// Chats get custom apps scoped to chats, and a dock chat its own app. A
/// chat working in a repository gets only its dock's app (LAZYAGENTS-254).
#[tokio::test]
async fn custom_app_mcps_for_chat_by_scope() {
    let Some(e) = env().await else { return };
    let pool = &e.svc.pool;
    for (slug, scope) in [
        ("bestiary", "chats"),
        ("ledger", "app_only"),
        ("legacy", ""),
    ] {
        let id: Uuid = sqlx::query_scalar(
            "INSERT INTO custom_apps (workspace_id, user_id, slug, name, manifest) VALUES ($1, $2, $3, $3, jsonb_build_object('tool_scope', $4::text)) RETURNING id",
        )
        .bind(e.ws)
        .bind(e.user)
        .bind(slug)
        .bind(scope)
        .fetch_one(pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO custom_app_versions (app_id, seq, author_type, manifest, files, bundle_js, bundle_mcp_js) VALUES ($1, 1, 'user', '{}', '{}', 'x', 'export default {}')",
        )
        .bind(id)
        .execute(pool)
        .await
        .unwrap();
    }
    let dock: Uuid = sqlx::query_scalar(
        "INSERT INTO chat_spaces (workspace_id, user_id, name, color, app) VALUES ($1, $2, 'Ledger', 'teal', 'custom:ledger') RETURNING id",
    )
    .bind(e.ws)
    .bind(e.user)
    .fetch_one(pool)
    .await
    .unwrap();
    let base = e
        .svc
        .start_chat(e.ws, e.user, ChatInput::default())
        .await
        .unwrap();
    let cases: [(&str, Option<Uuid>, bool, &[&str]); 4] = [
        ("chat", None, false, &["bestiary", "legacy"]),
        (
            "dock chat",
            Some(dock),
            false,
            &["bestiary", "ledger", "legacy"],
        ),
        ("repository chat", None, true, &[]),
        ("repository chat in a dock", Some(dock), true, &["ledger"]),
    ];
    let mut conn = pool.acquire().await.unwrap();
    for (name, space, repo_coding, want) in cases {
        let chat = ChatSession {
            space_id: space,
            ..base.clone()
        };
        let mut got = custom_app_mcps_for_chat(&mut conn, &chat, repo_coding)
            .await
            .unwrap();
        got.sort();
        assert_eq!(got, want, "{name}");
    }
}

/// A firing is stored on the run, which the run_events type constraint
/// allows.
#[tokio::test]
async fn chat_classifier_logs_firing() {
    let Some(e) = env().await else { return };
    let chat = e
        .svc
        .start_chat(e.ws, e.user, ChatInput::default())
        .await
        .unwrap();
    e.post(chat.id, "see https://example.com/a").await;
    let run = e.chat(chat.id).await.current_run_id.unwrap();
    let events = q::list_run_events(&e.svc.pool, run, 0).await.unwrap();
    assert!(
        events.iter().any(|ev| {
            let p = ev.payload.to_string();
            ev.r#type == "lifecycle" && p.contains("chat_classified") && p.contains("has_link")
        }),
        "no firing logged: {events:?}"
    );
}

/// The ports degrade as documented when no domain is wired in: refs
/// beyond the limit are invalid, and any ref at all can't be resolved yet.
#[tokio::test]
async fn context_refs_need_a_resolver() {
    let Some(e) = env().await else { return };
    let chat = e
        .svc
        .start_chat(e.ws, e.user, ChatInput::default())
        .await
        .unwrap();
    let post = |n: usize| {
        e.svc.post_chat_message(
            e.ws,
            e.user,
            chat.id,
            ChatMessageInput {
                body: "hi".to_owned(),
                context_refs: vec![
                    ChatContextRef {
                        kind: "artifact".to_owned(),
                        id: Some(Uuid::new_v4()),
                        ..ChatContextRef::default()
                    };
                    n
                ],
                ..ChatMessageInput::default()
            },
        )
    };
    let err = post(MAX_CHAT_CONTEXT_REFS + 1).await.unwrap_err();
    assert!(err.to_string().contains("at most 20"), "{err}");
    assert!(post(1).await.is_err());
    // Nothing was written by either failed post.
    assert!(
        qc::list_chat_messages(&e.svc.pool, chat.id, 0, 10)
            .await
            .unwrap()
            .is_empty()
    );
}

/// A coding persona's chat outside every Space answers without code on
/// every harness; the same persona in a Space keeps its code (Decision "Chat
/// is for quick answers; Space work stays in Spaces").
#[test]
fn chat_spec_outside_a_space_drops_code_and_space_work() {
    let base = |h: &str| Resolved {
        harness: h.to_owned(),
        model: "m".to_owned(),
        scopes: vec![scope("repo:*", Mode::Allowed)],
        ..Resolved::default()
    };
    let in_space = ChatCaps {
        code: true,
        repo_url: "https://github.com/a/b".to_owned(),
        ..ChatCaps::default()
    };
    let in_chat = ChatCaps {
        outside_space: true,
        ..in_space.clone()
    };
    assert!(in_chat.code_needs_space() && !in_chat.coding() && !in_chat.repo_coding());
    assert!(!in_space.code_needs_space() && in_space.coding() && in_space.repo_coding());
    for h in vesper_harness::agentdef::HARNESSES {
        let chat = chat_spec(&base(h), &in_chat);
        for s in ["repo:read", "repo:write", "tests:run"] {
            assert_eq!(chat.mode(s), Mode::Denied, "{h}: {s}");
        }
        assert_eq!(chat.option("outside_space"), "true", "{h}");
        assert_eq!(chat.option("subagents"), "false", "{h}");
        assert_eq!(chat.option("readonly"), "true", "{h}");
        assert!(!chat.instructions.contains("## Working in code"), "{h}");

        let tools = chat_tools_for(&chat);
        for gone in ["run_subagents", "use_repository", "request_push"] {
            assert!(!tools.iter().any(|t| t == gone), "{h}: Chat lists {gone}");
        }
        for kept in [
            "propose_chat_move",
            "list_spaces",
            "save_memory",
            "generate_image",
            "list_calendar_events",
            "propose_goal",
        ] {
            assert!(tools.iter().any(|t| t == kept), "{h}: Chat lost {kept}");
        }

        let space = chat_spec(&base(h), &in_space);
        assert_eq!(space.mode("repo:write"), Mode::Allowed, "{h}");
        assert_eq!(space.option("outside_space"), "", "{h}");
        assert!(space.instructions.contains("## Working in code"), "{h}");
        let space_tools = chat_tools_for(&space);
        assert!(space_tools.iter().any(|t| t == "use_repository"), "{h}");
        assert!(!space_tools.iter().any(|t| t == "propose_chat_move"), "{h}");
        assert!(tools.len() < space_tools.len(), "{h}");
    }
}

#[test]
fn plan_mode_refreshes_a_coding_segment_in_place() {
    let base = Resolved {
        harness: HARNESS_CLAUDE_CODE.to_owned(),
        ..Resolved::default()
    };
    let caps = |plan: bool| ChatCaps {
        code: true,
        repo_url: "https://github.com/o/r".into(),
        plan,
        ..ChatCaps::default()
    };
    let build = chat_spec(&base, &caps(false));
    let plan = chat_spec(&base, &caps(true));
    assert_eq!(plan.option(OPTION_PLAN_MODE), "true");
    assert!(build.option(OPTION_PLAN_MODE).is_empty());
    // readonly and sandbox shape the workspace: changing them would end the
    // segment, and with it the chat's session and uncommitted work.
    assert_eq!(plan.option("sandbox"), "workspace-write");
    assert!(plan.option("readonly").is_empty());
    assert_eq!(plan.mode("repo:write"), Mode::Allowed);
    assert!(
        same_workspace(&build, &plan),
        "Plan mode must not end the segment"
    );
    assert!(
        !same_capabilities(&build, &plan),
        "switching Plan mode must refresh the segment's spec"
    );
    let on = refresh_chat_spec(&build, &plan);
    assert_eq!(on.option(OPTION_PLAN_MODE), "true");
    assert!(capability_notice(&build, &on).contains("Plan mode is on"));
    assert!(
        refresh_note(&capability_changes(&build, &on), &[], &[]).is_empty(),
        "the person switched it themselves; no note in the conversation"
    );
    let off = refresh_chat_spec(&on, &build);
    assert!(off.option(OPTION_PLAN_MODE).is_empty());
    assert!(capability_notice(&on, &off).contains("Plan mode is off"));
}

#[test]
fn chat_turn_run_state_queues_only_unassigned_runs() {
    let now = Utc::now();
    let base = crate::store::models::Run {
        id: Uuid::now_v7(),
        workspace_id: Uuid::now_v7(),
        agent_id: Uuid::now_v7(),
        mode: "managed".into(),
        state: "waiting".into(),
        wait_reason: None,
        resolved_spec: json!({}),
        definition_version_id: None,
        harness: HARNESS_CLAUDE_CODE.into(),
        model: "claude-sonnet-4-6".into(),
        harness_session_id: None,
        outcome: None,
        tool_calls: 0,
        input_tokens: 0,
        output_tokens: 0,
        cost_usd_micros: 0,
        cost_source: None,
        started_at: now,
        ended_at: None,
        created_at: now,
        updated_at: now,
        dispatched_by_user_id: None,
        runner_id: None,
        workspace_volume: None,
        idle_turns: 0,
        purpose: "chat".into(),
        setup_ms: None,
        harness_ms: None,
        hold_until: None,
        hold_started_at: None,
        hold_attempts: 0,
        hold_reset_known: false,
        checkpoint_branch: None,
        checkpoint_at: None,
        checkpoint_error: None,
        workspace_host_path: None,
        execution_token: None,
        execution_expires_at: None,
        context_tokens: 0,
        report: None,
        rollover_requested: false,
        chat_tool_names: None,
        assigned_node_id: None,
    };

    assert_eq!(chat_turn_run_state(&base), "queued");

    let node_link_run = crate::store::models::Run {
        assigned_node_id: Some("mac-host".into()),
        ..base.clone()
    };
    assert_eq!(chat_turn_run_state(&node_link_run), "running");

    let volume_run = crate::store::models::Run {
        workspace_volume: Some("vol-1".into()),
        ..base
    };
    assert_eq!(chat_turn_run_state(&volume_run), "running");
}

#[tokio::test]
async fn followup_turn_on_assigned_node_link_run_starts_running_not_queued() {
    let Some(e) = env().await else { return };
    let chat = e
        .svc
        .start_chat(e.ws, e.user, ChatInput::default())
        .await
        .unwrap()
        .id;

    // Turn 1 on a fresh unassigned run enters "queued".
    e.post(chat, "first message").await;
    let run_id = e.chat(chat).await.current_run_id.unwrap();
    let run1 = q::get_run(&e.svc.pool, run_id, e.ws)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(run1.state, "queued");
    assert!(run1.workspace_volume.is_none());
    assert!(run1.assigned_node_id.is_none());

    // Once Node Link accepts the lease (setting assigned_node_id, leaving
    // workspace_volume NULL) and the turn finishes, Turn 2 must start "running".
    sqlx::query("UPDATE runs SET assigned_node_id = 'node-a' WHERE id = $1")
        .bind(run_id)
        .execute(&e.svc.pool)
        .await
        .unwrap();
    e.release(chat).await;

    e.post(chat, "follow-up message").await;
    let run2 = q::get_run(&e.svc.pool, run_id, e.ws)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(run2.state, "running");
}
