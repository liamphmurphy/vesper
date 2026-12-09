//! `CheckUnwiredExports` ported from `server/internal/prgates/eval.go` behind a
//! narrow [`CodeGraphIndex`] trait seam so `vesper-dev` stays decoupled from
//! `vesper-codegraph` / `vesper-runner`.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use regex::Regex;

use super::catalog::GATE_NO_UNWIRED_EXPORTS;
use super::yaml_preview::{
    DEFAULT_IGNORE_GLOBS, DEFAULT_TEST_GLOBS, DiffFile, GateResult, RepoConfig, STATUS_FAILED,
    STATUS_PASSED, STATUS_SKIPPED, match_any_glob, merge_unique_strings,
};

#[allow(clippy::expect_used)]
static HUNK_HEADER_NEW_START_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^@@ -\d+(?:,\d+)? \+(\d+)(?:,\d+)? @@").expect("static hunk header regex")
});

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SymbolKind {
    Func,
    Method,
    Type,
    Var,
    Const,
    Other,
}

impl SymbolKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Func => "func",
            Self::Method => "method",
            Self::Type => "type",
            Self::Var => "var",
            Self::Const => "const",
            Self::Other => "symbol",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Symbol {
    pub file: String,
    pub line: usize,
    pub name: String,
    pub container: String,
    pub kind: SymbolKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reference {
    pub file: String,
    pub line: usize,
}

#[derive(Clone, Debug, Default)]
pub struct SymbolsQuery {
    pub path_prefix: String,
    pub exported_only: bool,
    pub limit: usize,
}

#[derive(Clone, Debug, Default)]
pub struct CallersQuery {
    pub symbol: String,
    pub container: String,
    pub limit: usize,
}

/// Narrow code-graph index seam used by [`check_unwired_exports`].
/// Mirrors `codegraph.Index` (`SupportedFile`, `QuerySymbols`, `QueryCallers`).
pub trait CodeGraphIndex: Send + Sync {
    fn supported_file(&self, rel_path: &str) -> bool;
    fn query_symbols(&self, query: &SymbolsQuery) -> Vec<Symbol>;
    fn query_callers(&self, query: &CallersQuery) -> Vec<Reference>;
}

/// Inspects newly added or changed supported source files in `idx` (Go, Swift,
/// TS, JS) and flags exported functions/methods that have zero non-test
/// references anywhere in the repository (Go `prgates.CheckUnwiredExports`).
pub fn check_unwired_exports(
    idx: Option<&dyn CodeGraphIndex>,
    cfg: &RepoConfig,
    files: &[DiffFile],
) -> GateResult {
    let mut res = GateResult {
        id: GATE_NO_UNWIRED_EXPORTS.into(),
        name: "No dead / unwired exports".into(),
        tier: 2,
        category: "verification".into(),
        blocking: true,
        ..Default::default()
    };
    let Some(idx) = idx else {
        res.status = STATUS_SKIPPED.into();
        res.summary = "Code-graph index unavailable for this repository".into();
        return res;
    };

    let ignore = merge_unique_strings(DEFAULT_IGNORE_GLOBS, &cfg.ignore_globs);
    let test_globs = merge_unique_strings(DEFAULT_TEST_GLOBS, &cfg.test_globs);

    let mut candidate_paths: Vec<String> = Vec::new();
    // `None` value means brand-new file (check all exports).
    let mut added_by_path: HashMap<String, Option<HashSet<usize>>> = HashMap::new();

    for f in files {
        if f.status == "deleted"
            || match_any_glob(&ignore, &f.path)
            || match_any_glob(&test_globs, &f.path)
        {
            continue;
        }
        let norm = f.path.replace('\\', "/");
        let norm = norm.strip_prefix("./").unwrap_or(&norm).to_string();
        if !idx.supported_file(&norm) {
            continue;
        }
        if f.status == "added" {
            candidate_paths.push(norm.clone());
            added_by_path.insert(norm, None);
        } else {
            let added = extract_added_line_numbers(&f.patch);
            if !added.is_empty() {
                candidate_paths.push(norm.clone());
                added_by_path.insert(norm, Some(added));
            }
        }
    }

    if candidate_paths.is_empty() {
        res.status = STATUS_SKIPPED.into();
        res.summary = "No Go/Swift/TS/JS production files changed".into();
        return res;
    }

    let mut unwired = Vec::new();
    let mut checked = 0usize;

    for p in &candidate_paths {
        let added_lines = added_by_path.get(p).and_then(|v| v.as_ref());
        let syms = idx.query_symbols(&SymbolsQuery {
            path_prefix: p.clone(),
            exported_only: true,
            limit: 200,
        });
        for sym in syms {
            if sym.file != *p
                || !should_check_export_wired(&sym)
                || added_lines.is_some_and(|set| !set.contains(&sym.line))
            {
                continue;
            }
            checked += 1;
            let callers = idx.query_callers(&CallersQuery {
                symbol: sym.name.clone(),
                container: sym.container.clone(),
                limit: 60,
            });
            let has_prod_caller = callers.iter().any(|r| {
                !(r.file == sym.file && r.line == sym.line) && !match_any_glob(&test_globs, &r.file)
            });
            if !has_prod_caller {
                let qual = if sym.container.is_empty() {
                    sym.name.clone()
                } else {
                    format!("{}.{}", sym.container, sym.name)
                };
                unwired.push(format!(
                    "{}:{} ({} {})",
                    sym.file,
                    sym.line,
                    sym.kind.as_str(),
                    qual
                ));
            }
        }
    }

    if checked == 0 {
        res.status = STATUS_PASSED.into();
        res.summary = "No new exported functions/services to verify".into();
        return res;
    }
    if !unwired.is_empty() {
        res.status = STATUS_FAILED.into();
        res.summary = format!(
            "{} exported symbol(s) have 0 production callers",
            unwired.len()
        );
        if unwired.len() > 12 {
            let extra = unwired.len() - 12;
            unwired.truncate(12);
            unwired.push(format!("... and {extra} more"));
        }
        res.detail = format!(
            "Unwired exports (referenced only by tests or nowhere):\n- {}",
            unwired.join("\n- ")
        );
        return res;
    }
    res.status = STATUS_PASSED.into();
    res.summary =
        format!("All {checked} exported symbol(s) in changed files are wired in production code");
    res
}

fn extract_added_line_numbers(patch: &str) -> HashSet<usize> {
    let mut added = HashSet::new();
    let mut cur_line = 0usize;
    for line in patch.split('\n') {
        if let Some(caps) = HUNK_HEADER_NEW_START_RE.captures(line)
            && let Some(m) = caps.get(1)
        {
            cur_line = m.as_str().parse::<usize>().unwrap_or(0);
            continue;
        }
        if cur_line == 0 {
            continue;
        }
        if line.starts_with("+++") || line.starts_with("---") {
            cur_line = 0;
        } else if line.starts_with('+') {
            added.insert(cur_line);
            cur_line += 1;
        } else if line.starts_with(' ') {
            cur_line += 1;
        }
    }
    added
}

fn should_check_export_wired(sym: &Symbol) -> bool {
    if sym.kind != SymbolKind::Func && sym.kind != SymbolKind::Method {
        return false;
    }
    let name = sym.name.as_str();
    if matches!(
        name,
        "main"
            | "init"
            | "Error"
            | "String"
            | "MarshalJSON"
            | "UnmarshalJSON"
            | "ServeHTTP"
            | "body"
    ) {
        return false;
    }
    if name.starts_with("Test")
        || name.starts_with("Benchmark")
        || name.starts_with("Example")
        || name.starts_with("Fuzz")
    {
        return false;
    }
    if sym.kind == SymbolKind::Method
        && (sym.container == "Server" || sym.container.ends_with("View"))
    {
        return false;
    }
    true
}
