//! The repository map a ticket run's agents read. Port of
//! `server/internal/runner/repomap.go`.
//!
//! A repo map is a short, generated overview of a ticket run's repository at
//! its base commit (the default branch, or the epic branch for a stacked
//! ticket), delivered as a context file so the agent can go straight to the
//! right files instead of re-exploring the tree (`RUNNER_REPO_MAP`).
//!
//! It is deterministic: the tree, Makefile targets, package.json scripts,
//! READMEs and Go package comments, all read from the commit itself, not the
//! working tree. Maps are cached per repository and commit, so runs on the
//! same base reuse one, and a moved base is a different commit and so a
//! different map. Every map names its commit and when it was generated.
//!
//! Go's `repoMapFile` has no caller (setup records the base commit, but
//! nothing delivers the map); [`Runner::repo_map_file`] is ported for when
//! one does. Where Go cuts a long description inside a UTF-8 character, this
//! cuts at the character before.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::{LazyLock, Mutex};

use chrono::{DateTime, Utc};
use regex::Regex;
use serde_json::{Value, json};
use vesper_core::error::AppError;

use super::backend::shell_quote;
use super::execution::{Ctx, cancellable, db};
use super::prepare::ContextFile;
use super::runner_lifecycle::{RunCtx, Runner};
use crate::chatmodels::subscription::go_path_clean;
use crate::store::runs as qs;
use crate::testenv::repo_key;

/// Where the map is delivered in the workspace.
pub const REPO_MAP_PATH: &str = ".vesper-run/context/repo-map.md";

/// The setup line that reports the run's base commit.
const BASE_COMMIT_PREFIX: &str = "VESPER_BASE_COMMIT=";

/// Caps the map's size, about 3.5k tokens.
const REPO_MAP_BUDGET: usize = 14000;

/// The lifecycle state recording a run's base commit.
pub const REPO_MAP_EVENT: &str = "repo_map";

#[allow(clippy::expect_used)] // static patterns, checked by the tests
fn re(p: &str) -> Regex {
    Regex::new(p).expect("static repomap regex")
}

static SHA_PATTERN: LazyLock<Regex> = LazyLock::new(|| re(r"^[0-9a-f]{40,64}$"));
static MAKE_TARGET: LazyLock<Regex> =
    LazyLock::new(|| re(r"^([A-Za-z0-9][A-Za-z0-9_.-]*)[\t\n\x0C\r ]*:([^=]|$)"));

// Section markers of the map script's output. Every content line is prefixed
// with "|", so a file can't forge a marker.
const MAP_TREE: &str = "@@@ tree";
const MAP_DOC: &str = "@@@ godoc";
const MAP_FILE: &str = "@@@ file ";

/// Go's `path.Dir`.
fn go_dir(p: &str) -> String {
    let i = p.rfind('/').map_or(0, |i| i + 1);
    go_path_clean(&p[..i])
}

/// Go's `path.Base`.
fn go_base(p: &str) -> &str {
    if p.is_empty() {
        return ".";
    }
    let t = p.trim_end_matches('/');
    if t.is_empty() {
        return "/";
    }
    t.rsplit('/').next().unwrap_or(t)
}

/// Prints the commit the run's branch was cut from: the epic branch when the
/// ticket stacks on it, else the base branch, else the remote's HEAD. It runs
/// after the clone, so the refs are those of the clone.
fn base_commit_script(base_branch: &str, epic_branch: &str) -> String {
    let mut refs = Vec::new();
    if !epic_branch.is_empty() {
        refs.push(format!("origin/{epic_branch}"));
    }
    if !base_branch.is_empty() {
        refs.push(format!("origin/{base_branch}"));
    }
    refs.push("origin/HEAD".into());
    let quoted: Vec<String> = refs.iter().map(|r| shell_quote(r)).collect();
    format!(
        "for ref in {}; do if sha=$(git rev-parse -q --verify \"refs/remotes/$ref^{{commit}}\" 2>/dev/null); then echo \"{BASE_COMMIT_PREFIX}$sha $ref\"; break; fi; done\n",
        quoted.join(" ")
    )
}

/// Removes the base commit line from setup output: the log, the commit and
/// its ref ("" when there was none).
fn take_base_commit(output: &str) -> (String, String, String) {
    let (mut commit, mut r#ref) = (String::new(), String::new());
    let mut lines = Vec::new();
    for line in output.split('\n') {
        let Some(raw) = line.strip_prefix(BASE_COMMIT_PREFIX) else {
            lines.push(line);
            continue;
        };
        let raw = raw.trim();
        let (sha, name) = raw.split_once(' ').unwrap_or((raw, ""));
        if SHA_PATTERN.is_match(sha) {
            commit = sha.to_string();
            r#ref = name.strip_prefix("origin/").unwrap_or(name).to_string();
        }
    }
    (lines.join("\n"), commit, r#ref)
}

/// Prints what the map is built from, read at `commit`: the file list, the
/// first Go package comment line of each file that has one, and the heads of
/// the root build files and of READMEs and package.json files a few levels
/// down. Vendored and generated trees are skipped.
pub(crate) fn repo_map_script(commit: &str) -> String {
    let c = shell_quote(commit);
    let skip = r"(^|/)(node_modules|vendor|third_party|dist|build)/";
    format!(
        r#"c={c}
echo '{MAP_TREE}'
git ls-tree -r --name-only "$c" | grep -vE '{skip}' | head -n 20000 | sed 's/^/|/'
echo '{MAP_DOC}'
git grep -I -m1 -e '^// Package ' "$c" -- '*.go' 2>/dev/null | sed "s|^$c:||" | grep -vE '{skip}' | head -n 3000 | sed 's/^/|/'
git ls-tree -r --name-only "$c" | grep -vE '{skip}' | grep -E '^(Makefile|makefile|GNUmakefile|go\.mod|package\.json|README(\.md)?|readme\.md)$|^([^/]+/){{1,3}}(README\.md|readme\.md|package\.json)$' | head -n 60 | while IFS= read -r f; do
  echo "{MAP_FILE}$f"
  git show "$c:$f" 2>/dev/null | head -c 6000 | sed 's/^/|/'
  echo
done
true
"#
    )
}

/// What the map script printed.
#[derive(Debug, Default)]
pub(crate) struct RepoMapInput {
    tree: Vec<String>,
    /// directory → first package comment line
    docs: HashMap<String, String>,
    files: HashMap<String, String>,
}

pub(crate) fn parse_repo_map_output(out: &str) -> RepoMapInput {
    let mut input = RepoMapInput::default();
    let (mut section, mut file) = ("", String::new());
    let mut body = String::new();
    let flush = |input: &mut RepoMapInput, file: &mut String, body: &mut String| {
        if !file.is_empty() {
            input
                .files
                .insert(std::mem::take(file), std::mem::take(body));
        }
        file.clear();
        body.clear();
    };
    for line in out.split('\n') {
        if line == MAP_TREE || line == MAP_DOC {
            flush(&mut input, &mut file, &mut body);
            section = if line == MAP_TREE { MAP_TREE } else { MAP_DOC };
        } else if let Some(name) = line.strip_prefix(MAP_FILE) {
            flush(&mut input, &mut file, &mut body);
            section = MAP_FILE;
            file = name.to_string();
        } else if let Some(text) = line.strip_prefix('|') {
            match section {
                MAP_TREE => input.tree.push(text.to_string()),
                MAP_DOC => {
                    let Some((p, doc)) = text.split_once(':') else {
                        continue;
                    };
                    let dir = go_dir(p);
                    input.docs.entry(dir).or_insert_with(|| {
                        doc.strip_prefix("//").unwrap_or(doc).trim().to_string()
                    });
                }
                MAP_FILE => {
                    body.push_str(text);
                    body.push('\n');
                }
                _ => {}
            }
        }
    }
    flush(&mut input, &mut file, &mut body);
    input
}

/// The longest prefix of `s` at most `n` bytes that ends on a character.
fn prefix(s: &str, n: usize) -> &str {
    let mut n = n.min(s.len());
    while !s.is_char_boundary(n) {
        n -= 1;
    }
    &s[..n]
}

/// A JSON object's field as Go's `encoding/json` finds it: the exact key,
/// else one that matches without case.
fn go_field<'a>(obj: &'a Value, name: &str) -> Option<&'a Value> {
    let m = obj.as_object()?;
    m.get(name).or_else(|| {
        m.iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v)
    })
}

/// A package.json's description, when it decodes as Go's struct would.
fn package_description(body: &str) -> Option<String> {
    let v: Value = serde_json::from_str(body).ok()?;
    match go_field(&v, "Description") {
        None | Some(Value::Null) => Some(String::new()),
        Some(Value::String(s)) => Some(s.clone()),
        Some(_) => None,
    }
}

/// A package.json's scripts, when it decodes as Go's struct would.
fn package_scripts(body: &str) -> Option<Vec<String>> {
    let v: Value = serde_json::from_str(body).ok()?;
    match go_field(&v, "Scripts") {
        None | Some(Value::Null) => Some(Vec::new()),
        Some(Value::Object(m)) => {
            if m.values().all(|v| v.is_string() || v.is_null()) {
                Some(m.keys().cloned().collect())
            } else {
                None
            }
        }
        Some(_) => None,
    }
}

/// Writes the map, labelled with its commit and generation time.
pub(crate) fn build_repo_map(
    repo: &str,
    r#ref: &str,
    commit: &str,
    at: DateTime<Utc>,
    input: &RepoMapInput,
) -> String {
    let mut b = format!("# Repo map: {repo}\n\n");
    let (mut on, mut moved) = (String::new(), String::new());
    if !r#ref.is_empty() {
        on = format!(" (`{ref}`)", ref = r#ref);
        moved = format!(
            " If `git fetch` moves `origin/{ref}` past this commit, the base has changed since: `git diff --stat {} origin/{ref}` shows what.",
            prefix(commit, 12),
            ref = r#ref
        );
    }
    b.push_str(&format!(
        "Generated from commit `{commit}`{on} on {}, the base this run's branch was cut from. It is a starting point, not documentation.{moved}\n\n",
        at.format("%Y-%m-%d %H:%M UTC")
    ));

    if input.tree.is_empty() {
        b.push_str("The repository has no files at this commit.\n");
        return b;
    }

    // Layout: every top-level entry, then the directories below it that say
    // what they are, then plain directories with many files.
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for f in &input.tree {
        let mut d = go_dir(f);
        while d != "." && d != "/" {
            *counts.entry(d.clone()).or_default() += 1;
            d = go_dir(&d);
        }
    }
    let count = |d: &str| counts.get(d).copied().unwrap_or(0);
    let describe = |dir: &str| -> String {
        if let Some(d) = input.docs.get(dir) {
            return first_sentence(d);
        }
        if let Some(f) = input.files.get(&format!("{dir}/README.md")) {
            return readme_summary(f);
        }
        if let Some(f) = input.files.get(&format!("{dir}/package.json"))
            && let Some(d) = package_description(f)
        {
            return d;
        }
        String::new()
    };
    b.push_str("## Layout\n\n");
    let (mut top, mut root_files) = (Vec::new(), Vec::new());
    let mut seen_top = HashSet::new();
    for f in &input.tree {
        match f.split_once('/') {
            None => root_files.push(f.clone()),
            Some((first, _)) => {
                if seen_top.insert(first.to_string()) {
                    top.push(first.to_string());
                }
            }
        }
    }
    for t in &top {
        let mut line = format!("- `{t}/` ({} files)", count(t));
        let d = describe(t);
        if !d.is_empty() {
            line.push_str(&format!(": {d}"));
        }
        b.push_str(&format!("{line}\n"));
        let mut n = 0;
        for (d, c) in &counts {
            let depth = d.matches('/').count();
            if !d.starts_with(&format!("{t}/")) || depth > 3 {
                continue;
            }
            let desc = describe(d);
            if desc.is_empty() && (depth > 1 || *c < 10) {
                continue;
            }
            n += 1;
            if n > 80 {
                b.push_str("  - …\n");
                break;
            }
            let mut line = format!("  - `{d}/` ({c})");
            if !desc.is_empty() {
                line.push_str(&format!(": {desc}"));
            }
            b.push_str(&format!("{line}\n"));
        }
    }
    if !root_files.is_empty() {
        if root_files.len() > 30 {
            root_files.truncate(30);
            root_files.push("…".into());
        }
        b.push_str(&format!("- Root files: {}\n", root_files.join(", ")));
    }
    let s = readme_summary(input.files.get("README.md").map_or("", String::as_str));
    if !s.is_empty() {
        b.push_str(&format!("\nREADME: {s}\n"));
    }

    // Entry points: main packages under cmd/ and package.json scripts.
    let mut mains: Vec<String> = input
        .tree
        .iter()
        .filter(|f| go_base(f) == "main.go" && (f.contains("cmd/") || !f.contains('/')))
        .map(|f| format!("`{}`", go_dir(f)))
        .collect();
    mains.dedup();
    if !mains.is_empty() {
        if mains.len() > 20 {
            mains.truncate(20);
            mains.push("…".into());
        }
        b.push_str(&format!(
            "\n## Entry points\n\n- Go commands: {}\n",
            mains.join(", ")
        ));
    }

    // Build and test.
    let mut build = Vec::new();
    for mk in ["Makefile", "makefile", "GNUmakefile"] {
        if let Some(f) = input.files.get(mk) {
            let t = make_targets(f);
            if !t.is_empty() {
                build.push(format!("- `make` targets ({mk}): {}", t.join(", ")));
            }
        }
    }
    let mut pkgs: Vec<&String> = input
        .files
        .keys()
        .filter(|p| go_base(p) == "package.json")
        .collect();
    pkgs.sort();
    for p in pkgs {
        let Some(scripts) = input.files.get(p).and_then(|f| package_scripts(f)) else {
            continue;
        };
        if scripts.is_empty() {
            continue;
        }
        let mut names: Vec<String> = scripts.iter().map(|n| format!("`{n}`")).collect();
        names.sort();
        if names.len() > 20 {
            names.truncate(20);
            names.push("…".into());
        }
        build.push(format!("- npm scripts ({p}): {}", names.join(", ")));
    }
    if let Some(f) = input.files.get("go.mod") {
        let first = f.split('\n').next().unwrap_or("");
        if let Some(module) = first.strip_prefix("module ") {
            build.push(format!("- Go module `{module}` at the root"));
        }
    }
    for f in &input.tree {
        if go_base(f) == "go.mod" && f != "go.mod" {
            build.push(format!("- Go module in `{}/`", go_dir(f)));
        }
    }
    if !build.is_empty() {
        b.push_str(&format!("\n## Build and test\n\n{}\n", build.join("\n")));
    }

    // Conventions: where the repository writes them down.
    let conv: Vec<String> = ["AGENTS.md", "CLAUDE.md", "CONTRIBUTING.md", "docs", "doc"]
        .iter()
        .filter(|f| input.tree.iter().any(|t| t == *f) || count(f) > 0)
        .map(|f| format!("`{f}`"))
        .collect();
    if !conv.is_empty() {
        b.push_str(&format!(
            "\n## Conventions\n\nWritten down in {} (AGENTS.md's repository part is already in your instructions).\n",
            conv.join(", ")
        ));
    }

    if b.len() > REPO_MAP_BUDGET {
        let cut = b
            .as_bytes()
            .get(..REPO_MAP_BUDGET)
            .and_then(|h| h.iter().rposition(|&c| c == b'\n'))
            .map_or(0, |i| i + 1);
        b.truncate(cut);
        b.push_str("\n…(map truncated)\n");
    }
    b
}

fn first_sentence(s: &str) -> String {
    let mut s = s.trim();
    if let Some(i) = s.find(". ") {
        s = &s[..=i];
    }
    let mut s = if s.len() > 160 {
        format!("{}…", prefix(s, 157).trim())
    } else {
        s.to_string()
    };
    if !s.is_empty() && !s.ends_with('.') && !s.ends_with('…') {
        // a sentence that carries on
        s = format!("{}…", s.trim_end_matches([',', ':', ';']));
    }
    s
}

/// A README's first line of prose.
fn readme_summary(md: &str) -> String {
    let mut in_fence = false;
    for line in md.split('\n') {
        let t = line.trim();
        if t.starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence
            || t.is_empty()
            || ["#", "<", "[!", "![", "|", "---"]
                .iter()
                .any(|p| t.starts_with(p))
        {
            continue;
        }
        return first_sentence(t);
    }
    String::new()
}

fn make_targets(makefile: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for line in makefile.split('\n') {
        let Some(m) = MAKE_TARGET.captures(line).and_then(|c| c.get(1)) else {
            continue;
        };
        let t = format!("`{}`", m.as_str());
        if !out.contains(&t) {
            out.push(t);
        }
    }
    if out.len() > 30 {
        out.truncate(30);
        out.push("…".into());
    }
    out
}

/// How many maps [`RepoMapCache`] keeps.
const REPO_MAP_CACHE_SIZE: usize = 64;

/// Keeps maps per repository and commit for this runner process. A map is
/// cheap to rebuild from the workspace, so losing it on restart only costs
/// one git read.
#[derive(Default)]
pub struct RepoMapCache(Mutex<(HashMap<String, String>, VecDeque<String>)>);

impl RepoMapCache {
    fn get(&self, key: &str) -> Option<String> {
        let g = self.0.lock().unwrap_or_else(|e| e.into_inner());
        g.0.get(key).cloned()
    }

    fn put(&self, key: &str, m: &str) {
        let mut g = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let (maps, order) = &mut *g;
        if !maps.contains_key(key) {
            order.push_back(key.to_string());
            if order.len() > REPO_MAP_CACHE_SIZE
                && let Some(old) = order.pop_front()
            {
                maps.remove(&old);
            }
        }
        maps.insert(key.to_string(), m.to_string());
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).0.len()
    }
}

impl Runner {
    /// Runs with a repository, with the setting on.
    pub fn wants_repo_map(&self, c: &RunCtx) -> bool {
        self.cfg.repo_map && c.repo_url.as_deref().is_some_and(|u| !u.is_empty())
    }

    /// Prints the commit the run's branch was cut from (see
    /// `base_commit_script`).
    pub fn base_commit_script(
        &self,
        base_branch: &str,
        epic_branch: &str,
    ) -> Result<String, AppError> {
        Ok(base_commit_script(base_branch, epic_branch))
    }

    /// The log without the base-commit line, the commit and its ref (both ""
    /// when setup reported none).
    pub fn take_base_commit(&self, output: &str) -> Option<(String, String, String)> {
        Some(take_base_commit(output))
    }

    /// The run's map as a context file, or `None` when it has none. The base
    /// commit is the one setup recorded; the map comes from the cache, or is
    /// built from the workspace's git, which has that commit, and cached.
    pub async fn repo_map_file(
        &self,
        ctx: &Ctx,
        c: &RunCtx,
        env: &HashMap<String, String>,
    ) -> Result<Option<ContextFile>, AppError> {
        if !self.wants_repo_map(c) {
            return Ok(None);
        }
        let (commit, r#ref) = self.run_base_commit(ctx, c).await?;
        if commit.is_empty() {
            return Ok(None);
        }
        let repo = repo_key(c.repo_url.as_deref().unwrap_or_default());
        let key = format!("{repo}@{commit}");
        let file = |m: String| ContextFile {
            path: REPO_MAP_PATH.into(),
            body: m.into_bytes(),
            artifact_id: uuid::Uuid::nil(),
        };
        if let Some(m) = self.repo_maps.get(&key) {
            return Ok(Some(file(m)));
        }
        let out = self
            .run_script(
                ctx,
                c.run.id,
                "vesper-repo-map",
                &repo_map_script(&commit),
                env,
            )
            .await?;
        let m = build_repo_map(
            &repo,
            &r#ref,
            &commit,
            Utc::now(),
            &parse_repo_map_output(&out),
        );
        self.repo_maps.put(&key, &m);
        self.event(
            ctx,
            c.run.id,
            "lifecycle",
            json!({"state": "repo_map_generated", "commit": commit, "bytes": m.len()}),
        )
        .await;
        Ok(Some(file(m)))
    }

    /// The base commit setup recorded for the run. Setup records it before
    /// the first turn, so it is among the run's first events.
    async fn run_base_commit(&self, ctx: &Ctx, c: &RunCtx) -> Result<(String, String), AppError> {
        let events = cancellable(ctx, async {
            qs::list_run_events(&self.pool, c.run.id, 0)
                .await
                .map_err(db)
        })
        .await?;
        let (mut commit, mut r#ref) = (String::new(), String::new());
        for e in events {
            if e.r#type != "lifecycle" {
                continue;
            }
            let s = |k: &str| match go_field(&e.payload, k) {
                Some(Value::String(v)) => Some(v.clone()),
                None | Some(Value::Null) => Some(String::new()),
                Some(_) => None,
            };
            // A payload that doesn't decode as Go's struct is skipped.
            let (Some(state), Some(c), Some(r)) = (s("State"), s("Commit"), s("Ref")) else {
                continue;
            };
            if state == REPO_MAP_EVENT && SHA_PATTERN.is_match(&c) {
                // the latest: a restarted setup records it again
                (commit, r#ref) = (c, r);
            }
        }
        Ok((commit, r#ref))
    }
}

#[cfg(test)]
#[path = "repomap_tests.rs"]
mod tests;
