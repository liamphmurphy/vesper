use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use super::{
    Budget, Fallback, HARNESSES, HarnessOptions, MAX_SKILLS, McpServer, Memory, Mode, Override,
    Service, Skill, Spec, stricter,
};
use crate::gocompat::{go_parse_duration, go_quote, is_false, null_default};

/// Where a resolved value came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    Agent,
    Project,
    /// Scopes a persona's structured capabilities grant a chat.
    Persona,
    /// The repo:write denial of a read-only delegated copy.
    Delegation,
}

/// One scope after merging, with where its mode came from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedScope {
    pub scope: String,
    pub mode: Mode,
    pub source: Source,
}

/// Project configuration frozen at approval, including an empty repository
/// URL (`null`). `epic_branch` is set for a ticket in an epic: the epic's
/// shared branch, whose one pull request into `default_branch` carries all of
/// the epic's work.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Repository {
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default, deserialize_with = "null_default")]
    pub default_branch: String,
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "null_default"
    )]
    pub epic_branch: String,
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "null_default"
    )]
    pub epic_name: String,
    /// Marks the epic's final review ticket.
    #[serde(
        default,
        skip_serializing_if = "is_false",
        deserialize_with = "null_default"
    )]
    pub epic_review: bool,
    /// The epic's regular tickets as of dispatch.
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "null_default"
    )]
    pub epic_tickets: Vec<EpicTicket>,
}

/// One regular ticket of the epic under final review.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EpicTicket {
    #[serde(default, deserialize_with = "null_default")]
    pub key: String,
    #[serde(default, deserialize_with = "null_default")]
    pub title: String,
    #[serde(default, deserialize_with = "null_default")]
    pub status: String,
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "null_default"
    )]
    pub branch: String,
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "null_default"
    )]
    pub pr_url: String,
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "null_default"
    )]
    pub pr_state: String,
}

/// Names an epic's shared branch. It uses the epic's id, not its name, so
/// renaming the epic doesn't strand work on an old branch.
pub fn epic_branch(project_key: &str, epic_id: &str) -> String {
    let id = epic_id.get(..8).unwrap_or(epic_id);
    format!("epic/{}-{id}", project_key.to_lowercase())
}

/// The fully merged definition a run snapshots (§6.4).
///
/// Go keeps an unexported copy of every harness's options "for
/// re-resolution" that nothing reads; it isn't serialized, so it's dropped.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Resolved {
    #[serde(
        default,
        skip_serializing_if = "is_false",
        deserialize_with = "null_default"
    )]
    pub review_required: bool,
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "null_default"
    )]
    pub fallbacks: Vec<Fallback>,
    /// The run's full preference order, primary first. Only the runner sets
    /// it (runs created before it existed derive it from `fallbacks`).
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "null_default"
    )]
    pub chain: Vec<Fallback>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository: Option<Repository>,
    #[serde(default, deserialize_with = "null_default")]
    pub harness: String,
    #[serde(default, deserialize_with = "null_default")]
    pub model: String,
    #[serde(default, deserialize_with = "null_default")]
    pub instructions: String,
    #[serde(default, deserialize_with = "null_default")]
    pub scopes: Vec<ResolvedScope>,
    #[serde(default, deserialize_with = "null_default")]
    pub budget: Budget,
    #[serde(default, deserialize_with = "null_default")]
    pub max_concurrency: i64,
    #[serde(default, deserialize_with = "null_default")]
    pub mcp_servers: Vec<McpServer>,
    /// Options for the resolved harness only.
    #[serde(default, deserialize_with = "null_default")]
    pub harness_options: HarnessOptions,
    #[serde(default, deserialize_with = "null_default")]
    pub setup: Vec<String>,
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "null_default"
    )]
    pub services: Vec<Service>,
    #[serde(default, deserialize_with = "null_default")]
    pub memory: Memory,
    #[serde(default, deserialize_with = "null_default")]
    pub skills: Vec<Skill>,
    /// field → source, for fields a project changed.
    #[serde(default, deserialize_with = "null_default")]
    pub provenance: BTreeMap<String, Source>,
}

/// Whether a wildcard scope ("prod:*") covers scope.
fn matches(pattern: &str, scope: &str) -> bool {
    if pattern == scope {
        return true;
    }
    match pattern.strip_suffix(":*") {
        Some(p) => scope
            .strip_prefix(p)
            .is_some_and(|rest| rest.starts_with(':')),
        None => false,
    }
}

/// Applies a scope map to one concrete scope: the strictest of the exact
/// entry and every matching wildcard. Unknown scopes are denied (`found` is
/// false).
pub fn mode_for<'a>(
    scopes: impl IntoIterator<Item = (&'a String, &'a Mode)>,
    scope: &str,
) -> (Mode, bool) {
    let mut mode: Option<Mode> = None;
    for (pattern, m) in scopes {
        if matches(pattern, scope) {
            mode = Some(match mode {
                None => m.clone(),
                Some(cur) => stricter(cur, m.clone()),
            });
        }
    }
    match mode {
        Some(m) => (m, true),
        None => (Mode::Denied, false),
    }
}

fn min_duration(a: &str, b: &str) -> String {
    if a.is_empty() {
        return b.to_string();
    }
    if b.is_empty() {
        return a.to_string();
    }
    // Go ignores parse errors here (normalized inputs parse); 0 stands in.
    let da = go_parse_duration(a).unwrap_or(0);
    let db = go_parse_duration(b).unwrap_or(0);
    if db < da {
        b.to_string()
    } else {
        a.to_string()
    }
}

fn min_positive(a: i64, b: i64) -> i64 {
    if a == 0 {
        return b;
    }
    if b == 0 || a < b { a } else { b }
}

/// Merges a project override over an agent spec (docs/dev/plan.md §6.1):
///   - scalars replace (harness, model);
///   - instructions_append and mcp_servers_add append;
///   - scopes merge key by key and can only tighten; wildcard denials apply
///     to every matching scope;
///   - budget takes the lower of each limit;
///   - skills_remove drops agent skills by name, then skills_add appends in
///     override order (an added name still among the agent's skills is
///     skipped); the result is capped at `MAX_SKILLS`, agent skills first.
///
/// Both inputs must be normalized.
pub fn resolve(s: &Spec, o: Option<&Override>) -> Resolved {
    let empty = Override::default();
    let o = o.unwrap_or(&empty);
    let mut r = Resolved {
        harness: s.harness.clone(),
        model: s.model.clone(),
        instructions: s.instructions.clone(),
        review_required: s.review_required,
        fallbacks: s.fallbacks.clone(),
        budget: s.budget.clone(),
        max_concurrency: s.max_concurrency,
        memory: s.memory_or_default(),
        mcp_servers: s.mcp_servers.clone(),
        skills: s.skills.clone(),
        ..Resolved::default()
    };
    if !o.harness.is_empty() && o.harness != s.harness {
        r.harness = o.harness.clone();
        r.provenance.insert("harness".into(), Source::Project);
    }
    if !o.model.is_empty() && o.model != s.model {
        r.model = o.model.clone();
        r.provenance.insert("model".into(), Source::Project);
    }
    let add = o.instructions_append.trim();
    if !add.is_empty() {
        r.instructions = format!("{}\n\n{add}\n", r.instructions.trim_end_matches('\n'));
        r.provenance.insert("instructions".into(), Source::Project);
    }
    if !o.mcp_servers_add.is_empty() {
        let have: BTreeSet<String> = r.mcp_servers.iter().map(|m| m.name.clone()).collect();
        // A project can add servers, not redefine the agent's.
        r.mcp_servers.extend(
            o.mcp_servers_add
                .iter()
                .filter(|m| !have.contains(&m.name))
                .cloned(),
        );
        r.provenance.insert("mcp_servers".into(), Source::Project);
    }
    if !o.skills_remove.is_empty() || !o.skills_add.is_empty() {
        r.skills = resolve_skills(&s.skills, o);
        if r.skills != s.skills {
            r.provenance.insert("skills".into(), Source::Project);
        }
    }
    let b = Budget {
        max_runtime: min_duration(&s.budget.max_runtime, &o.budget.max_runtime),
        max_turns: min_positive(s.budget.max_turns, o.budget.max_turns),
    };
    if b != s.budget {
        r.budget = b;
        r.provenance.insert("budget".into(), Source::Project);
    }
    if !o.setup.is_empty() {
        r.setup.extend(o.setup.iter().cloned());
        r.provenance.insert("setup".into(), Source::Project);
    }
    if !o.services.is_empty() {
        r.services = o.services.clone();
        r.provenance.insert("services".into(), Source::Project);
    }

    // Scopes: every key named by either side, plus wildcards kept as-is so a
    // project's "prod:*: denied" also covers scopes added later.
    let keys: BTreeSet<&String> = s.scopes.keys().chain(o.scopes.keys()).collect();
    for k in keys {
        // A scope the agent doesn't grant is denied, and a project can't grant
        // it: overrides only tighten. Naming it just records the denial.
        let (base, in_base) = mode_for(&s.scopes, k);
        let (mut mode, mut source) = (base.clone(), Source::Agent);
        let (pm, ok) = mode_for(&o.scopes, k);
        if ok {
            let t = stricter(base.clone(), pm);
            if t != base || !in_base {
                (mode, source) = (t, Source::Project);
            }
        }
        r.scopes.push(ResolvedScope {
            scope: k.clone(),
            mode,
            source,
        });
    }
    if r.scopes.iter().any(|sc| sc.source == Source::Project) {
        r.provenance.insert("scopes".into(), Source::Project);
    }

    let (h, m) = (r.harness.clone(), r.model.clone());
    r.fallbacks.retain(|f| !(f.harness == h && f.model == m));
    r.harness_options = s
        .harness_options
        .get(&r.harness)
        .cloned()
        .unwrap_or_default();
    r
}

fn resolve_skills(agent: &[Skill], o: &Override) -> Vec<Skill> {
    let drop: BTreeSet<&str> = o.skills_remove.iter().map(String::as_str).collect();
    let mut out: Vec<Skill> = Vec::with_capacity(agent.len() + o.skills_add.len());
    let mut have: BTreeSet<String> = BTreeSet::new();
    for k in agent.iter().filter(|k| !drop.contains(k.name.as_str())) {
        have.insert(k.name.clone());
        out.push(k.clone());
    }
    for k in &o.skills_add {
        if have.insert(k.name.clone()) {
            out.push(k.clone());
        }
    }
    out.truncate(MAX_SKILLS);
    out
}

impl Resolved {
    /// The resolved mode for a concrete scope (wildcards applied).
    pub fn mode(&self, scope: &str) -> Mode {
        let m: BTreeMap<String, Mode> = self
            .scopes
            .iter()
            .map(|s| (s.scope.clone(), s.mode.clone()))
            .collect();
        mode_for(&m, scope).0
    }

    /// A harness option's value, or "" when unset (Go's map zero value).
    pub fn option(&self, key: &str) -> &str {
        self.harness_options.get(key).map_or("", String::as_str)
    }

    /// Checks that a run could execute the primary and fallback targets. A
    /// frozen spec can name a harness this build no longer has.
    pub fn validate(&self) -> Result<(), UnsupportedHarness> {
        if !HARNESSES.contains(&self.harness.as_str()) {
            return Err(UnsupportedHarness {
                fallback: false,
                harness: self.harness.clone(),
            });
        }
        if let Some(f) = self
            .fallbacks
            .iter()
            .find(|f| !HARNESSES.contains(&f.harness.as_str()))
        {
            return Err(UnsupportedHarness {
                fallback: true,
                harness: f.harness.clone(),
            });
        }
        Ok(())
    }
}

/// A resolved definition names a harness this build doesn't have.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{}unsupported harness {}", if *.fallback { "fallback: " } else { "" }, go_quote(.harness))]
pub struct UnsupportedHarness {
    pub fallback: bool,
    pub harness: String,
}

impl Override {
    /// Summarizes an override for the overrides list ("harness → codex").
    pub fn changes(&self) -> Vec<String> {
        let mut out = Vec::new();
        if !self.harness.is_empty() {
            out.push(format!("harness → {}", self.harness));
        }
        if !self.model.is_empty() {
            out.push(format!("model → {}", self.model));
        }
        let a = self.instructions_append.trim();
        if !a.is_empty() {
            let first = a.split('\n').next().unwrap_or(a);
            out.push(format!("+ instructions: “{first}”"));
        }
        for (s, m) in &self.scopes {
            out.push(format!("{s} → {m}"));
        }
        for m in &self.mcp_servers_add {
            out.push(format!("+ MCP server {}", m.name));
        }
        for n in &self.skills_remove {
            out.push(format!("− skill {n}"));
        }
        for k in &self.skills_add {
            out.push(format!("+ skill {}", k.name));
        }
        if !self.budget.max_runtime.is_empty() {
            out.push(format!("max runtime ≤ {}", self.budget.max_runtime));
        }
        if self.budget.max_turns > 0 {
            out.push(format!("max turns ≤ {}", self.budget.max_turns));
        }
        for c in &self.setup {
            out.push(format!("setup: {c}"));
        }
        for s in &self.services {
            out.push(format!("+ service {} ({})", s.name, s.image));
        }
        out
    }
}
