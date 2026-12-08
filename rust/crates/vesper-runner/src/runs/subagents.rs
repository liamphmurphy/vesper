//! Isolated harness specs for in-turn Vesper MCP subagents.
//! Port of `server/internal/runs/subagents.go`.

use vesper_harness::agentdef::{
    self, DEFAULT_EXPLORER_MODEL, EXPLORER_AGENT, HARNESS_ANTIGRAVITY, HARNESS_CODEX, HELPER_AGENT,
    Mode, OPTION_EXPLORER_MODEL, OPTION_NO_MCP, OPTION_SUBAGENTS, OPTION_WEB_SEARCH, Resolved,
    ResolvedScope, Source,
};

pub const DEFAULT_MAX_CONCURRENT_SUBAGENTS: i64 = 3;
pub const MIN_CONCURRENT_SUBAGENTS: i64 = 1;
pub const MAX_CONCURRENT_SUBAGENTS_CAP: i64 = 16;

/// Normalizes a stored limit into
/// [`MIN_CONCURRENT_SUBAGENTS`]..=[`MAX_CONCURRENT_SUBAGENTS_CAP`], defaulting
/// non-positive values to [`DEFAULT_MAX_CONCURRENT_SUBAGENTS`].
pub fn clamp_concurrent_subagents(n: i64) -> i64 {
    if n < MIN_CONCURRENT_SUBAGENTS {
        DEFAULT_MAX_CONCURRENT_SUBAGENTS
    } else if n > MAX_CONCURRENT_SUBAGENTS_CAP {
        MAX_CONCURRENT_SUBAGENTS_CAP
    } else {
        n
    }
}

/// Builds the isolated harness spec for an in-turn Vesper MCP subagent
/// (`explorer` or `helper`). Every subagent runs with `no_mcp` and
/// `subagents=false` so state and orchestration stay with the parent turn.
pub fn subagent_spec(parent: &Resolved, agent_type: &str) -> Result<Resolved, String> {
    subagent_spec_for_job(parent, agent_type, "", "")
}

/// Builds the isolated harness spec for an in-turn Vesper MCP subagent job,
/// applying resolved model and effort overrides when non-empty.
pub fn subagent_spec_for_job(
    parent: &Resolved,
    agent_type: &str,
    model: &str,
    effort: &str,
) -> Result<Resolved, String> {
    let mut opts = agentdef::HarnessOptions::new();
    opts.insert(OPTION_NO_MCP.into(), "true".into());
    opts.insert(OPTION_SUBAGENTS.into(), "false".into());
    let mut spec = match agent_type {
        EXPLORER_AGENT => {
            opts.insert("readonly".into(), "true".into());
            opts.insert("sandbox".into(), "read-only".into());
            let mut ex_model = parent.option(OPTION_EXPLORER_MODEL).to_string();
            if ex_model.is_empty() {
                ex_model = match parent.harness.as_str() {
                    HARNESS_CODEX => "gpt-5-mini",
                    HARNESS_ANTIGRAVITY => "gemini-3.8-flash",
                    _ => DEFAULT_EXPLORER_MODEL,
                }
                .to_string();
            }
            Resolved {
                harness: parent.harness.clone(),
                model: ex_model,
                scopes: vec![ResolvedScope {
                    scope: "repo:read".into(),
                    mode: parent.mode("repo:read"),
                    source: Source::Agent,
                }],
                harness_options: opts,
                ..Resolved::default()
            }
        }
        HELPER_AGENT => {
            for k in [
                "readonly",
                "sandbox",
                "effort",
                "permission_mode",
                OPTION_WEB_SEARCH,
            ] {
                let v = parent.option(k);
                if !v.is_empty() {
                    opts.insert(k.into(), v.into());
                }
            }
            let scopes = ["repo:read", "repo:write", "tests:run", "web:read"]
                .into_iter()
                .filter_map(|sc| {
                    let mode = parent.mode(sc);
                    (mode != Mode::Denied).then(|| ResolvedScope {
                        scope: sc.into(),
                        mode,
                        source: Source::Agent,
                    })
                })
                .collect();
            Resolved {
                harness: parent.harness.clone(),
                model: parent.model.clone(),
                scopes,
                harness_options: opts,
                ..Resolved::default()
            }
        }
        other => return Err(format!("unknown subagent type {other:?}")),
    };

    if !model.is_empty() {
        spec.model = model.to_string();
        if effort.is_empty() {
            // Clear inherited parent effort when routing onto another model whose
            // effort support may differ (e.g. a haiku model without effort levels).
            spec.harness_options.remove("effort");
        } else {
            spec.harness_options.insert("effort".into(), effort.into());
        }
    } else if !effort.is_empty() {
        spec.harness_options.insert("effort".into(), effort.into());
    }
    Ok(spec)
}

#[cfg(test)]
mod tests {
    use super::*;
    use agentdef::HARNESS_CLAUDE_CODE;

    fn parent(harness: &str) -> Resolved {
        let mut p = Resolved {
            harness: harness.into(),
            model: "parent-model".into(),
            scopes: vec![
                ResolvedScope {
                    scope: "repo:read".into(),
                    mode: Mode::Allowed,
                    source: Source::Agent,
                },
                ResolvedScope {
                    scope: "repo:write".into(),
                    mode: Mode::RequiresApproval,
                    source: Source::Agent,
                },
                ResolvedScope {
                    scope: "web:read".into(),
                    mode: Mode::Denied,
                    source: Source::Agent,
                },
            ],
            ..Resolved::default()
        };
        p.harness_options.insert("effort".into(), "xhigh".into());
        p
    }

    #[test]
    fn clamp_bounds_the_limit() {
        assert_eq!(clamp_concurrent_subagents(-1), 3);
        assert_eq!(clamp_concurrent_subagents(0), 3);
        assert_eq!(clamp_concurrent_subagents(1), 1);
        assert_eq!(clamp_concurrent_subagents(16), 16);
        assert_eq!(clamp_concurrent_subagents(99), 16);
    }

    #[test]
    fn explorer_is_isolated_and_read_only() {
        let ex = subagent_spec(&parent(HARNESS_CLAUDE_CODE), EXPLORER_AGENT).unwrap();
        assert_eq!(ex.model, DEFAULT_EXPLORER_MODEL);
        assert_eq!(ex.option(OPTION_NO_MCP), "true");
        assert_eq!(ex.option(OPTION_SUBAGENTS), "false");
        assert_eq!(ex.option("readonly"), "true");
        assert_eq!(ex.option("sandbox"), "read-only");
        assert_eq!(ex.option("effort"), "");
        assert_eq!(ex.scopes.len(), 1);
    }

    #[test]
    fn explorer_model_follows_harness_and_override() {
        for (h, want) in [
            (HARNESS_CLAUDE_CODE, DEFAULT_EXPLORER_MODEL),
            (HARNESS_CODEX, "gpt-5-mini"),
            (HARNESS_ANTIGRAVITY, "gemini-3.8-flash"),
        ] {
            let sub = subagent_spec(&parent(h), EXPLORER_AGENT).unwrap();
            assert_eq!(sub.model, want, "{h}");
        }
        let mut p = parent(HARNESS_CLAUDE_CODE);
        p.harness_options
            .insert(OPTION_EXPLORER_MODEL.into(), "custom-fast".into());
        assert_eq!(
            subagent_spec(&p, EXPLORER_AGENT).unwrap().model,
            "custom-fast"
        );
    }

    #[test]
    fn helper_keeps_parent_scopes_model_and_effort() {
        let h = subagent_spec(&parent(HARNESS_CLAUDE_CODE), HELPER_AGENT).unwrap();
        assert_eq!(h.model, "parent-model");
        assert_eq!(h.option(OPTION_NO_MCP), "true");
        assert_eq!(h.option(OPTION_SUBAGENTS), "false");
        assert_eq!(h.option("effort"), "xhigh");
        let scopes: Vec<_> = h.scopes.iter().map(|s| s.scope.as_str()).collect();
        assert_eq!(scopes, ["repo:read", "repo:write"]);
    }

    #[test]
    fn job_overrides_model_and_effort() {
        let p = parent(HARNESS_CLAUDE_CODE);
        let fast = subagent_spec_for_job(&p, HELPER_AGENT, "haiku-5.5", "").unwrap();
        assert_eq!(fast.model, "haiku-5.5");
        assert_eq!(fast.option("effort"), "");
        assert_eq!(fast.option(OPTION_NO_MCP), "true");
        let deep = subagent_spec_for_job(&p, HELPER_AGENT, "fable-5.2", "high").unwrap();
        assert_eq!(
            (deep.model.as_str(), deep.option("effort")),
            ("fable-5.2", "high")
        );
        let ex = subagent_spec_for_job(&p, EXPLORER_AGENT, "gemini-3.8-flash", "low").unwrap();
        assert_eq!(ex.model, "gemini-3.8-flash");
        assert_eq!(ex.option("effort"), "low");
        assert_eq!(ex.option("readonly"), "true");
        assert_eq!(ex.option("sandbox"), "read-only");
    }

    #[test]
    fn unknown_type_is_an_error() {
        let err = subagent_spec(&parent(HARNESS_CODEX), "nope").unwrap_err();
        assert_eq!(err, "unknown subagent type \"nope\"");
    }
}
