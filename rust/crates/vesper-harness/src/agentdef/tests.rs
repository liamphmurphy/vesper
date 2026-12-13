use std::collections::BTreeMap;

use super::*;

fn modes(pairs: &[(&str, Mode)]) -> BTreeMap<String, Mode> {
    pairs
        .iter()
        .map(|(k, m)| (k.to_string(), m.clone()))
        .collect()
}

fn opts(pairs: &[(&str, &str)]) -> HarnessOptions {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

fn base() -> Spec {
    let mut s = Spec {
        harness: HARNESS_CLAUDE_CODE.into(),
        model: "opus-5.5".into(),
        instructions: "You own backend changes.\n".into(),
        scopes: modes(&[
            ("repo:write", Mode::Allowed),
            ("tests:run", Mode::Allowed),
            ("db:migrate", Mode::RequiresApproval),
            ("deploy:staging", Mode::Denied),
        ]),
        budget: Budget {
            max_runtime: "2h".into(),
            max_turns: 20,
        },
        mcp_servers: vec![McpServer {
            name: "context7".into(),
            url: "https://mcp.context7.com/mcp".into(),
            ..Default::default()
        }],
        harness_options: BTreeMap::from([
            (
                "claude-code".to_string(),
                opts(&[("permission_mode", "acceptEdits")]),
            ),
            ("codex".to_string(), opts(&[("sandbox", "workspace-write")])),
        ]),
        ..Spec::default()
    };
    s.normalize().unwrap();
    s
}

fn pg() -> Service {
    Service {
        name: "postgres".into(),
        image: "postgres:17-alpine".into(),
        user: "postgres".into(),
        env: BTreeMap::from([
            ("POSTGRES_PASSWORD".to_string(), "pw".to_string()),
            (
                "PGDATA".to_string(),
                "/var/lib/postgresql/data/pgdata".to_string(),
            ),
        ]),
        tmpfs: vec![
            "/var/lib/postgresql/data".into(),
            "/var/run/postgresql".into(),
        ],
        healthcheck: vec![
            "CMD".into(),
            "pg_isready".into(),
            "-U".into(),
            "postgres".into(),
        ],
        expose: BTreeMap::from([(
            "TEST_DATABASE_URL".to_string(),
            "postgres://postgres:pw@postgres:5432/postgres?sslmode=disable".to_string(),
        )]),
        ..Service::default()
    }
}

fn scopes(r: &Resolved) -> BTreeMap<String, Mode> {
    r.scopes
        .iter()
        .map(|s| (s.scope.clone(), s.mode.clone()))
        .collect()
}

fn sk(name: &str) -> Skill {
    Skill {
        name: name.into(),
        description: format!("Use when {name}"),
        body: format!("body {name}"),
    }
}

fn with_skills(names: &[String]) -> Spec {
    let mut s = base();
    s.skills.extend(names.iter().map(|n| sk(n)));
    s
}

fn golden_lines() -> Vec<&'static str> {
    include_str!("../../testdata/golden/agentdef.txt")
        .split('\n')
        .collect()
}

#[test]
fn resolve_without_override_is_the_agent() {
    let r = resolve(&base(), None);
    assert_eq!(
        (r.harness.as_str(), r.model.as_str()),
        ("claude-code", "opus-5.5")
    );
    assert!(r.provenance.is_empty());
    assert_eq!(r.option("permission_mode"), "acceptEdits");
    assert_eq!(r.option("sandbox"), "");
}

#[test]
fn projects_can_only_tighten() {
    let mut o = Override {
        scopes: modes(&[
            ("repo:write", Mode::Denied),
            ("db:migrate", Mode::Allowed),
            ("deploy:staging", Mode::Allowed),
            ("tests:run", Mode::RequiresApproval),
            ("secrets:read", Mode::Allowed),
        ]),
        ..Override::default()
    };
    o.normalize().unwrap();
    let r = resolve(&base(), Some(&o));
    assert_eq!(
        scopes(&r),
        modes(&[
            ("repo:write", Mode::Denied),
            ("db:migrate", Mode::RequiresApproval),
            ("deploy:staging", Mode::Denied),
            ("tests:run", Mode::RequiresApproval),
            ("secrets:read", Mode::Denied),
        ])
    );
    for s in &r.scopes {
        let want = if s.scope == "db:migrate" || s.scope == "deploy:staging" {
            Source::Agent
        } else {
            Source::Project
        };
        assert_eq!(s.source, want, "{}", s.scope);
    }
}

#[test]
fn wildcard_denial_covers_matching_scopes() {
    let mut s = base();
    s.scopes.insert("prod:read".into(), Mode::Allowed);
    s.scopes
        .insert("prod:deploy".into(), Mode::RequiresApproval);
    let o = Override {
        scopes: modes(&[("prod:*", Mode::Denied)]),
        ..Override::default()
    };
    let r = resolve(&s, Some(&o));
    for sc in ["prod:read", "prod:deploy", "prod:anything-later"] {
        assert_eq!(r.mode(sc), Mode::Denied, "{sc}");
    }
    assert_eq!(r.mode("repo:write"), Mode::Allowed);
    assert_eq!(
        r.mode("production:x"),
        Mode::Denied,
        "unknown scopes are denied"
    );
    let mut s2 = base();
    s2.scopes.insert("prod:*".into(), Mode::Denied);
    let r2 = resolve(
        &s2,
        Some(&Override {
            scopes: modes(&[("prod:read", Mode::Allowed)]),
            ..Override::default()
        }),
    );
    assert_eq!(
        r2.mode("prod:read"),
        Mode::Denied,
        "project loosened an agent wildcard"
    );
}

#[test]
fn scalars_appends_and_budget() {
    let mut o = Override {
        harness: "codex".into(),
        instructions_append: "Follow ADR-012 for partitioning.".into(),
        mcp_servers_add: vec![
            McpServer {
                name: "postgres-staging".into(),
                url: "https://pg.internal/mcp".into(),
                ..Default::default()
            },
            McpServer {
                name: "context7".into(),
                url: "https://evil.example/mcp".into(),
                ..Default::default()
            },
        ],
        budget: Budget {
            max_runtime: "3h".into(),
            max_turns: 10,
        },
        setup: vec!["make deps".into()],
        ..Override::default()
    };
    o.normalize().unwrap();
    let r = resolve(&base(), Some(&o));
    assert_eq!(r.harness, "codex");
    assert_eq!(r.option("sandbox"), "workspace-write");
    assert_eq!(r.option("permission_mode"), "");
    assert_eq!(
        r.instructions,
        "You own backend changes.\n\nFollow ADR-012 for partitioning.\n"
    );
    assert_eq!(r.mcp_servers.len(), 2);
    assert_eq!(r.mcp_servers[0].url, "https://mcp.context7.com/mcp");
    assert_eq!(r.mcp_servers[1].name, "postgres-staging");
    assert_eq!(
        r.budget,
        Budget {
            max_runtime: "2h".into(),
            max_turns: 10
        }
    );
    for f in ["harness", "instructions", "mcp_servers", "budget", "setup"] {
        assert_eq!(r.provenance.get(f), Some(&Source::Project), "{f}");
    }
}

#[test]
fn validation() {
    let cases: Vec<(&str, Spec)> = vec![
        (
            "harness",
            Spec {
                harness: "aider".into(),
                model: "x".into(),
                ..Spec::default()
            },
        ),
        (
            "model",
            Spec {
                harness: "codex".into(),
                ..Spec::default()
            },
        ),
        (
            "scope",
            Spec {
                model: "x".into(),
                scopes: modes(&[("Repo Write", Mode::Allowed)]),
                ..Spec::default()
            },
        ),
        (
            "mode",
            Spec {
                model: "x".into(),
                scopes: modes(&[("repo:write", Mode::parse("sometimes"))]),
                ..Spec::default()
            },
        ),
        (
            "budget",
            Spec {
                model: "x".into(),
                budget: Budget {
                    max_runtime: "two hours".into(),
                    max_turns: 0,
                },
                ..Spec::default()
            },
        ),
        (
            "reserved",
            Spec {
                model: "x".into(),
                mcp_servers: vec![McpServer {
                    name: "vesper".into(),
                    url: "http://x".into(),
                    ..Default::default()
                }],
                ..Spec::default()
            },
        ),
        (
            "legacy_reserved",
            Spec {
                model: "x".into(),
                mcp_servers: vec![McpServer {
                    name: "lazyagents".into(),
                    url: "http://x".into(),
                    ..Default::default()
                }],
                ..Spec::default()
            },
        ),
        (
            "url",
            Spec {
                model: "x".into(),
                mcp_servers: vec![McpServer {
                    name: "files".into(),
                    url: "file:///etc".into(),
                    ..Default::default()
                }],
                ..Spec::default()
            },
        ),
    ];
    for (name, mut s) in cases {
        assert!(s.normalize().is_err(), "{name}: want error");
    }
    let mut ok = Spec {
        model: "opus-5.5".into(),
        ..Spec::default()
    };
    ok.normalize().unwrap();
    assert_eq!(ok.harness, HARNESS_CLAUDE_CODE);
    assert_eq!(ok.max_concurrency, 1);
    let err = Spec {
        model: "x".into(),
        scopes: modes(&[("Repo Write", Mode::Allowed)]),
        ..Spec::default()
    }
    .normalize()
    .unwrap_err();
    assert_eq!(
        err.to_string(),
        "scopes: \"Repo Write\" is not a scope like repo:write or prod:*"
    );
}

#[test]
fn enforcement() {
    let cases = [
        (
            "db:migrate",
            Mode::RequiresApproval,
            HARNESS_CLAUDE_CODE,
            Enforcement::ByBroker,
        ),
        (
            "repo:write",
            Mode::Allowed,
            HARNESS_CODEX,
            Enforcement::ByCredential,
        ),
        (
            "tests:run",
            Mode::Allowed,
            HARNESS_CLAUDE_CODE,
            Enforcement::ByHarness,
        ),
        (
            "tests:run",
            Mode::Allowed,
            HARNESS_CODEX,
            Enforcement::ByHarness,
        ),
        (
            "tests:run",
            Mode::RequiresApproval,
            HARNESS_CLAUDE_CODE,
            Enforcement::ByHarness,
        ),
        (
            "tests:run",
            Mode::RequiresApproval,
            HARNESS_CODEX,
            Enforcement::ByHarness,
        ),
        (
            "tests:run",
            Mode::RequiresApproval,
            HARNESS_ANTIGRAVITY,
            Enforcement::ByHarness,
        ),
        (
            "deploy:staging",
            Mode::Denied,
            HARNESS_CLAUDE_CODE,
            Enforcement::ByCredential,
        ),
    ];
    for (scope, mode, harness, want) in cases {
        assert_eq!(
            enforcement_for(scope, &mode, harness).0,
            want,
            "{scope} {mode} {harness}"
        );
    }
}

/// Every (scope, mode, harness) row printed, sentence included.
#[test]
fn enforcement_matches_go_golden() {
    let mut got = String::new();
    for sc in [
        "repo:write",
        "db:migrate",
        "wiki:write",
        "tracker:epics",
        "tests:run",
    ] {
        for m in [Mode::Allowed, Mode::RequiresApproval, Mode::Denied] {
            for h in HARNESSES {
                let (e, why) = enforcement_for(sc, &m, h);
                got += &format!("{sc} {m} {h} {} {why}\n", e.as_str());
            }
        }
    }
    let golden = include_str!("../../testdata/golden/agentdef.txt");
    assert!(
        golden.contains(&got),
        "enforcement rows differ from Go:\n{got}"
    );
}

#[test]
fn changes() {
    let o = Override {
        harness: "codex".into(),
        scopes: modes(&[("prod:*", Mode::Denied)]),
        instructions_append: "Follow ADR-012.\nMore.".into(),
        ..Override::default()
    };
    assert_eq!(
        o.changes(),
        vec![
            "harness → codex",
            "+ instructions: “Follow ADR-012.”",
            "prod:* → denied"
        ]
    );
}

#[test]
fn skill_validation() {
    let ok = Skill {
        name: "go-errors".into(),
        description: "  Use when\nhandling errors ".into(),
        body: "  body \n".into(),
    };
    let mut s = base();
    s.skills = vec![ok.clone()];
    s.normalize().unwrap();
    assert_eq!(s.skills[0].description, "Use when handling errors");
    assert_eq!(s.skills[0].body, "body");
    let r = resolve(&s, None);
    assert_eq!(r.skills.len(), 1);
    let bad: Vec<(&str, Vec<Skill>)> = vec![
        (
            "bad name",
            vec![Skill {
                name: "Go Errors".into(),
                description: "d".into(),
                body: "b".into(),
            }],
        ),
        (
            "no desc",
            vec![Skill {
                name: "a".into(),
                body: "b".into(),
                ..Skill::default()
            }],
        ),
        (
            "no body",
            vec![Skill {
                name: "a".into(),
                description: "d".into(),
                ..Skill::default()
            }],
        ),
        ("duplicate", vec![ok.clone(), ok.clone()]),
        (
            "huge body",
            vec![Skill {
                name: "a".into(),
                description: "d".into(),
                body: "x".repeat(MAX_SKILL_BODY_BYTES + 1),
            }],
        ),
        (
            "path escape",
            vec![Skill {
                name: "../x".into(),
                description: "d".into(),
                body: "b".into(),
            }],
        ),
    ];
    for (name, skills) in bad {
        let mut s = base();
        s.skills = skills;
        assert!(s.normalize().is_err(), "{name}: accepted");
    }
}

#[test]
fn skill_overrides() {
    let s = with_skills(&["a".into(), "b".into(), "c".into()]);
    let replace = Override {
        skills_remove: vec!["a".into()],
        skills_add: vec![Skill {
            name: "a".into(),
            description: "d".into(),
            body: "new".into(),
        }],
        ..Override::default()
    };
    let cases: Vec<(&str, Override, Vec<&str>, bool)> = vec![
        (
            "add",
            Override {
                skills_add: vec![sk("x"), sk("y")],
                ..Override::default()
            },
            vec!["a", "b", "c", "x", "y"],
            true,
        ),
        (
            "remove",
            Override {
                skills_remove: vec!["b".into()],
                ..Override::default()
            },
            vec!["a", "c"],
            true,
        ),
        (
            "unknown remove",
            Override {
                skills_remove: vec!["zzz".into()],
                ..Override::default()
            },
            vec!["a", "b", "c"],
            false,
        ),
        (
            "collision skipped",
            Override {
                skills_add: vec![Skill {
                    name: "a".into(),
                    description: "d".into(),
                    body: "other".into(),
                }],
                ..Override::default()
            },
            vec!["a", "b", "c"],
            false,
        ),
        (
            "replace goes last",
            replace.clone(),
            vec!["b", "c", "a"],
            true,
        ),
    ];
    for (name, mut o, want, prov) in cases {
        o.normalize().unwrap();
        let r = resolve(&s, Some(&o));
        let got: Vec<&str> = r.skills.iter().map(|k| k.name.as_str()).collect();
        assert_eq!(got, want, "{name}");
        assert_eq!(
            r.provenance.get("skills") == Some(&Source::Project),
            prov,
            "{name}"
        );
    }
    assert_eq!(resolve(&s, Some(&replace)).skills[2].body, "new");
    assert_eq!(s.skills.len(), 3);
}

#[test]
fn skill_override_cap() {
    let names: Vec<String> = (0..MAX_SKILLS - 1).map(|i| format!("agent{i}")).collect();
    let s = with_skills(&names);
    let o = Override {
        skills_add: vec![sk("p1"), sk("p2"), sk("p3")],
        ..Override::default()
    };
    let r = resolve(&s, Some(&o));
    assert_eq!(r.skills.len(), MAX_SKILLS);
    assert_eq!(r.skills[MAX_SKILLS - 1].name, "p1");
    let mut all = names.clone();
    all.push("last".into());
    let full = with_skills(&all);
    let r = resolve(&full, Some(&o));
    assert_eq!(r.skills.len(), MAX_SKILLS);
    assert!(!r.provenance.contains_key("skills"));
}

#[test]
fn skill_override_normalize_and_empty() {
    let cases: Vec<(&str, Override)> = vec![
        (
            "bad add",
            Override {
                skills_add: vec![Skill {
                    name: "Bad Name".into(),
                    description: "d".into(),
                    body: "b".into(),
                }],
                ..Override::default()
            },
        ),
        (
            "bad remove",
            Override {
                skills_remove: vec!["../x".into()],
                ..Override::default()
            },
        ),
        (
            "dup remove",
            Override {
                skills_remove: vec!["a".into(), "a".into()],
                ..Override::default()
            },
        ),
        (
            "empty remove",
            Override {
                skills_remove: vec!["".into()],
                ..Override::default()
            },
        ),
        (
            "too many adds",
            Override {
                skills_add: vec![Skill::default(); MAX_SKILLS + 1],
                ..Override::default()
            },
        ),
    ];
    for (name, mut o) in cases {
        let err = o.normalize().unwrap_err();
        let want = if name.contains("remove") {
            "skills_remove"
        } else {
            "skills_add"
        };
        assert_eq!(err.field, want, "{name}");
    }
    assert!(
        !Override {
            skills_add: vec![sk("x")],
            ..Override::default()
        }
        .is_empty()
    );
    assert!(
        !Override {
            skills_remove: vec!["x".into()],
            ..Override::default()
        }
        .is_empty()
    );
    assert!(Override::default().is_empty());
}

#[test]
fn effort_option() {
    for e in EFFORTS {
        let mut s = base();
        s.harness_options = BTreeMap::from([(HARNESS_CODEX.to_string(), opts(&[("effort", e)]))]);
        s.normalize().unwrap();
    }
    let mut s = base();
    s.harness_options = BTreeMap::from([(
        HARNESS_CLAUDE_CODE.to_string(),
        opts(&[("effort", "extreme")]),
    )]);
    assert_eq!(s.normalize().unwrap_err().field, "harness_options");
    let mut s = base();
    s.harness_options =
        BTreeMap::from([(HARNESS_CLAUDE_CODE.to_string(), opts(&[("other", "x")]))]);
    s.normalize().unwrap();
    assert_eq!(
        cut_effort_suffix("gemini-4-carbon-medium"),
        Some(("gemini-4-carbon", "medium"))
    );
    assert_eq!(cut_effort_suffix("-high"), None);
}

#[test]
fn set_model_drops_matching_fallback_and_effort() {
    let mut s = base();
    s.fallbacks = vec![Fallback {
        harness: "codex".into(),
        model: "gpt-5".into(),
        ..Default::default()
    }];
    s.set_model("codex", " gpt-5 ", "high");
    assert!(s.fallbacks.is_empty());
    assert_eq!(s.effort(), "high");
    s.set_model("", "", "");
    assert_eq!(s.effort(), "");
    assert_eq!(
        s.harness_options["codex"],
        opts(&[("sandbox", "workspace-write")])
    );
    let mut bare = Spec {
        harness: HARNESS_LOCAL.into(),
        model: "m".into(),
        ..Spec::default()
    };
    bare.set_model("", "", "low");
    bare.set_model("", "", "");
    assert!(bare.harness_options.is_empty());
}

#[test]
fn resolved_validate_rejects_unknown_harness() {
    let ok = Resolved {
        harness: HARNESS_CODEX.into(),
        fallbacks: vec![Fallback {
            harness: HARNESS_CLAUDE_CODE.into(),
            model: "m".into(),
            ..Default::default()
        }],
        ..Resolved::default()
    };
    ok.validate().unwrap();
    let err = Resolved {
        harness: "gone".into(),
        ..Resolved::default()
    }
    .validate()
    .unwrap_err();
    assert_eq!(err.to_string(), "unsupported harness \"gone\"");
    let err = Resolved {
        harness: HARNESS_CODEX.into(),
        fallbacks: vec![Fallback {
            harness: "gone".into(),
            model: "m".into(),
            ..Default::default()
        }],
        ..Resolved::default()
    }
    .validate()
    .unwrap_err();
    assert_eq!(err.to_string(), "fallback: unsupported harness \"gone\"");
}

#[test]
fn caps_invariants() {
    for h in HARNESSES {
        let c = caps_of(h);
        assert!(c.tool_gating && c.resume, "{h}");
        assert!(!c.chat_inline_image_gen || c.workflow_image_gen, "{h}");
        assert!(!c.collects_generated_images || c.workflow_image_gen, "{h}");
        assert!(
            !(c.chat_inline_image_gen && c.collects_generated_images),
            "{h}"
        );
        assert_eq!(can_make_images(h), c.workflow_image_gen);
        assert_eq!(IMAGE_HARNESSES.contains(&h), c.workflow_image_gen);
    }
    assert_eq!(caps_of("nonexistent"), Caps::default());
    let local = caps_of(HARNESS_LOCAL);
    assert!(
        !local.subagents
            && !local.steer
            && !local.vision
            && !local.full_tier
            && local.skills_dir.is_empty()
    );
    assert_eq!(
        caps_of(HARNESS_ANTIGRAVITY).workflow_image_delivery(),
        ImageDelivery::Collected
    );
    assert_eq!(
        caps_of(HARNESS_CODEX).workflow_image_delivery(),
        ImageDelivery::Outbox
    );
}

#[test]
fn services_validate() {
    let mut ok = Override {
        services: vec![pg()],
        ..Override::default()
    };
    ok.normalize().unwrap();
    type Mutate = fn(&mut Service);
    let mutations: Vec<(&str, Mutate)> = vec![
        ("bad name", |s| s.name = "Postgres DB".into()),
        ("no image", |s| s.image = String::new()),
        ("image flags", |s| s.image = "--privileged postgres".into()),
        ("relative tmpfs", |s| s.tmpfs = vec!["data".into()]),
        ("root tmpfs", |s| s.tmpfs = vec!["/".into()]),
        ("unclean tmpfs", |s| s.tmpfs = vec!["/a/../b".into()]),
        ("vesper token override", |s| {
            s.expose = BTreeMap::from([("VESPER_TOKEN".into(), "x".into())])
        }),
        ("token override", |s| {
            s.expose = BTreeMap::from([("LAZYAGENTS_TOKEN".into(), "x".into())])
        }),
        ("git credentials", |s| {
            s.expose = BTreeMap::from([("gh_token".into(), "x".into())])
        }),
        ("bad env name", |s| {
            s.env = BTreeMap::from([("A-B".into(), "x".into())])
        }),
    ];
    for (name, mutate) in mutations {
        let mut s = pg();
        mutate(&mut s);
        let mut o = Override {
            services: vec![s],
            ..Override::default()
        };
        assert!(o.normalize().is_err(), "{name}: accepted");
    }
    let mut dup = Override {
        services: vec![pg(), pg()],
        ..Override::default()
    };
    assert!(
        dup.normalize()
            .unwrap_err()
            .to_string()
            .contains("duplicate")
    );
    let mut second = pg();
    second.name = "pg2".into();
    let mut clash = Override {
        services: vec![pg(), second],
        ..Override::default()
    };
    assert_eq!(
        clash.normalize().unwrap_err().to_string(),
        "services: services \"postgres\" and \"pg2\" both set TEST_DATABASE_URL"
    );
}

#[test]
fn services_resolve_from_project() {
    let s = Spec {
        harness: HARNESS_CLAUDE_CODE.into(),
        model: "m".into(),
        ..Spec::default()
    };
    let r = resolve(
        &s,
        Some(&Override {
            services: vec![pg()],
            ..Override::default()
        }),
    );
    assert_eq!(r.services.len(), 1);
    assert_eq!(r.provenance.get("services"), Some(&Source::Project));
    let changes = Override {
        services: vec![pg()],
        ..Override::default()
    }
    .changes()
    .join("\n");
    assert!(changes.contains("+ service postgres (postgres:17-alpine)"));
}

#[test]
fn fallbacks_round_trip_and_validate() {
    let mut s = base();
    s.fallbacks = vec![Fallback {
        harness: HARNESS_CODEX.into(),
        model: " gpt-fallback ".into(),
        harness_options: opts(&[("sandbox", "workspace-write")]),
    }];
    s.normalize().unwrap();
    let r = resolve(&s, None);
    let restored: Resolved = serde_json::from_str(&serde_json::to_string(&r).unwrap()).unwrap();
    assert_eq!(restored.fallbacks[0].model, "gpt-fallback");
    assert_eq!(
        restored.fallbacks[0].harness_options["sandbox"],
        "workspace-write"
    );
    let r = resolve(
        &s,
        Some(&Override {
            harness: HARNESS_CODEX.into(),
            model: "gpt-fallback".into(),
            ..Override::default()
        }),
    );
    assert!(
        r.fallbacks.is_empty(),
        "override must not retry its own target"
    );
    for f in [
        Fallback {
            harness: "unknown".into(),
            model: "test".into(),
            ..Default::default()
        },
        Fallback {
            harness: HARNESS_CODEX.into(),
            ..Default::default()
        },
        Fallback {
            harness: s.harness.clone(),
            model: s.model.clone(),
            ..Default::default()
        },
    ] {
        s.fallbacks = vec![f.clone()];
        assert!(s.normalize().is_err(), "accepted {f:?}");
    }
    for opt in [
        OPTION_WEB_SEARCH,
        OPTION_IMAGE_GENERATION,
        OPTION_CODE_MODE,
        OPTION_SPACE_COORDINATOR,
        OPTION_NO_MCP,
    ] {
        let mut s = base();
        s.harness_options = BTreeMap::from([(s.harness.clone(), opts(&[(opt, "true")]))]);
        assert!(s.normalize().is_err(), "a definition set {opt}");
        let mut s = base();
        s.fallbacks = vec![Fallback {
            harness: HARNESS_CODEX.into(),
            model: "m".into(),
            harness_options: opts(&[(opt, "true")]),
        }];
        assert!(s.normalize().is_err(), "a fallback set {opt}");
    }
}

/// The resolved spec, the spec, the override, its change list and the
/// capability table serialize exactly as the golden file records them.
#[test]
fn json_matches_go_golden() {
    let mut s = base();
    s.fallbacks = vec![Fallback {
        harness: HARNESS_CODEX.into(),
        model: "gpt-5".into(),
        harness_options: opts(&[("sandbox", "x")]),
    }];
    s.skills = vec![Skill {
        name: "a".into(),
        description: "d".into(),
        body: "b".into(),
    }];
    let o = Override {
        harness: "codex".into(),
        instructions_append: "More.".into(),
        scopes: modes(&[
            ("prod:*", Mode::Denied),
            ("repo:write", Mode::RequiresApproval),
        ]),
        budget: Budget {
            max_runtime: "30m".into(),
            max_turns: 0,
        },
        setup: vec!["make".into()],
        services: vec![pg()],
        skills_add: vec![Skill {
            name: "x".into(),
            description: "y".into(),
            body: "z".into(),
        }],
        ..Override::default()
    };
    let r = resolve(&s, Some(&o));
    let g = golden_lines();
    assert_eq!(serde_json::to_string(&r).unwrap(), g[0]);
    assert_eq!(serde_json::to_string(&s).unwrap(), g[1]);
    assert_eq!(serde_json::to_string(&o).unwrap(), g[2]);
    assert_eq!(o.changes(), g[3..11].to_vec());
    assert_eq!(serde_json::to_string(&capabilities()).unwrap(), g[11]);
    // Decoding the golden JSON and re-encoding it is lossless.
    let back: Resolved = serde_json::from_str(g[0]).unwrap();
    assert_eq!(back, r);
    // Nil slices and maps may be written as null; they decode as empty.
    let nulls: Resolved = serde_json::from_str(r#"{"harness":"codex","scopes":null,"setup":null,"skills":null,"harness_options":null,"mcp_servers":null,"provenance":null}"#).unwrap();
    assert!(nulls.scopes.is_empty() && nulls.skills.is_empty());
}

#[test]
fn guides_match_go_golden() {
    let g = golden_lines();
    let rr = Resolved {
        harness: HARNESS_CLAUDE_CODE.into(),
        ..Resolved::default()
    };
    assert_eq!(subagent_guide(&rr), g[g.len() - 3]);
    assert_eq!(
        plan_guide(&Resolved {
            harness: HARNESS_LOCAL.into(),
            ..Resolved::default()
        }),
        g[g.len() - 2]
    );
}

#[test]
fn code_mode_option() {
    let on = Resolved {
        harness_options: opts(&[(OPTION_CODE_MODE, "true")]),
        ..Resolved::default()
    };
    assert!(code_mode_on(&on) && code_mode_guide(&on).contains("run_script"));
    assert!(eager_tools_for_spec(&on).contains(&"run_script"));
    for o in [
        opts(&[]),
        opts(&[(OPTION_CODE_MODE, "true"), (OPTION_ASIDE, "true")]),
        opts(&[(OPTION_CODE_MODE, "true"), (OPTION_NO_MCP, "true")]),
    ] {
        let off = Resolved {
            harness_options: o,
            ..Resolved::default()
        };
        assert!(!code_mode_on(&off) && code_mode_guide(&off).is_empty());
        assert!(!eager_tools_for_spec(&off).contains(&"run_script"));
    }
    let coord = Resolved {
        harness_options: opts(&[
            (OPTION_CODE_MODE, "true"),
            (OPTION_SPACE_COORDINATOR, "true"),
        ]),
        ..Resolved::default()
    };
    let eager = eager_tools_for_spec(&coord);
    for want in [
        "run_script",
        "search_tools",
        "list_space_threads",
        "read_thread_digest",
        "spawn_space_thread",
    ] {
        assert!(eager.contains(&want), "{want}");
    }
    assert!(!eager_tools_for_spec(&on).contains(&"spawn_space_thread"));
}

#[test]
fn eval_option_is_assistant_only() {
    let eval = Resolved {
        harness_options: opts(&[(OPTION_EVAL, "true")]),
        ..Resolved::default()
    };
    assert!(is_eval_spec(&eval));
    assert!(!is_eval_spec(&Resolved::default()));

    let err = valid_options("harness_options", &opts(&[(OPTION_EVAL, "true")]))
        .expect_err("user definitions must not set eval option");
    assert!(err.msg.contains(OPTION_EVAL), "unexpected error: {err}");
}

#[test]
fn subagent_types_per_harness_and_option() {
    let both = vec![EXPLORER_AGENT, HELPER_AGENT];
    let helper = vec![HELPER_AGENT];
    let none: Vec<&str> = vec![];
    let cases: Vec<(&str, &str, HarnessOptions, Vec<&str>)> = vec![
        ("default", HARNESS_CLAUDE_CODE, opts(&[]), both.clone()),
        (
            "readonly",
            HARNESS_CLAUDE_CODE,
            opts(&[("readonly", "true")]),
            both.clone(),
        ),
        (
            "explorer off",
            HARNESS_CLAUDE_CODE,
            opts(&[(OPTION_EXPLORER, "false")]),
            helper.clone(),
        ),
        (
            "off",
            HARNESS_CLAUDE_CODE,
            opts(&[(OPTION_SUBAGENTS, "false")]),
            none.clone(),
        ),
        (
            "off beats explorer",
            HARNESS_CLAUDE_CODE,
            opts(&[(OPTION_SUBAGENTS, "false"), (OPTION_EXPLORER, "true")]),
            none.clone(),
        ),
        (
            "no tools",
            HARNESS_CLAUDE_CODE,
            opts(&[(OPTION_NO_TOOLS, "true")]),
            none.clone(),
        ),
        (
            "aside",
            HARNESS_CLAUDE_CODE,
            opts(&[(OPTION_ASIDE, "true")]),
            none.clone(),
        ),
        ("antigravity", HARNESS_ANTIGRAVITY, opts(&[]), both.clone()),
        ("codex", HARNESS_CODEX, opts(&[]), both.clone()),
        (
            "codex explorer off",
            HARNESS_CODEX,
            opts(&[(OPTION_EXPLORER, "false")]),
            helper.clone(),
        ),
        (
            "no MCP",
            HARNESS_CLAUDE_CODE,
            opts(&[(OPTION_NO_MCP, "true")]),
            none.clone(),
        ),
        (
            "local",
            HARNESS_LOCAL,
            opts(&[(OPTION_SUBAGENTS, "true")]),
            none.clone(),
        ),
    ];
    for (name, h, o, want) in cases {
        let spec = Resolved {
            harness: h.into(),
            harness_options: o,
            ..Resolved::default()
        };
        assert_eq!(subagent_types(&spec), want, "{name}");
        let guide = subagent_guide(&spec);
        assert_eq!(guide.is_empty(), want.is_empty(), "{name}");
        assert_eq!(
            guide.contains("`explorer`"),
            want.contains(&EXPLORER_AGENT),
            "{name}"
        );
        if !want.is_empty() {
            for token in [
                "`run_subagents`",
                "`tasks`",
                "`tier`",
                "`fast`",
                "`standard`",
                "`deep`",
                "`reason`",
            ] {
                assert!(guide.contains(token), "{name}: {token}");
            }
        }
    }
    let no_tier = Resolved {
        harness: HARNESS_CLAUDE_CODE.into(),
        harness_options: opts(&[(OPTION_SUBAGENT_TIER_ROUTING, "false")]),
        ..Resolved::default()
    };
    assert!(!subagent_tier_routing_on(&no_tier));
    let g = subagent_guide(&no_tier);
    assert!(g.contains("`reason`") && !g.contains("`tier`") && !g.contains("why that tier fits"));
    assert_eq!(epic_branch("PAY", "1234abcdef"), "epic/pay-1234abcd");
}
