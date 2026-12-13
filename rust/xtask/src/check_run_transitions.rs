//! Keeps every change to a run's `state` or a turn's `status` in the runner
//! store (`rust/crates/vesper-runner-base/src/store/`).
//!
//! Copies of a transition drift: the Node Link follow-up stall came from one
//! copy of "finish a turn" not clearing the lease another copy relied on.
//! This scans production Rust for `UPDATE runs` / `UPDATE run_turns`
//! statements whose `SET` assigns `state` or `status`, and fails on any
//! outside the store. Tests may set up rows however they like.

use std::path::Path;

use anyhow::Result;
use regex::Regex;

use crate::lint_macos::{rel_posix, walk_files};

/// The only place a run or turn state transition may be written.
const OWNER_PREFIX: &str = "rust/crates/vesper-runner-base/src/store/";

/// Source trees scanned.
const SCAN_ROOTS: &[&str] = &["rust/crates", "rust/bins"];

/// One transition written outside the store.
#[derive(Debug, PartialEq, Eq)]
pub struct Violation {
    pub path: String,
    pub line: usize,
    pub table: String,
}

/// Runs the check. Returns `Ok(false)` (and prints each violation) when a
/// transition is written outside the store.
pub fn run(root: &Path) -> Result<bool> {
    let mut violations = Vec::new();
    for scan_root in SCAN_ROOTS {
        let dir = root.join(scan_root);
        if !dir.is_dir() {
            continue;
        }
        for path in walk_files(&dir, &["target", "testdata", "tests"])? {
            if path.extension().and_then(|e| e.to_str()) != Some("rs") {
                continue;
            }
            let rel = rel_posix(root, &path);
            if rel.starts_with(OWNER_PREFIX) || is_test_file(&rel) {
                continue;
            }
            let src = std::fs::read_to_string(&path)?;
            // Cheap prefilter: most files never mention the tables.
            let lower = src.to_ascii_lowercase();
            if !lower.contains("update") || !(lower.contains("runs") || lower.contains("run_turns"))
            {
                continue;
            }
            violations.extend(scan_source(&rel, &src));
        }
    }
    if violations.is_empty() {
        println!("check-run-transitions: every run/turn state transition is in {OWNER_PREFIX}");
        return Ok(true);
    }
    eprintln!(
        "check-run-transitions: run/turn state transitions must live in {OWNER_PREFIX} \
         (add or reuse a function there, e.g. store::runner or store::node_scheduler):"
    );
    for v in &violations {
        eprintln!(
            "  {}:{}: UPDATE {} sets state/status",
            v.path, v.line, v.table
        );
    }
    Ok(false)
}

fn is_test_file(rel: &str) -> bool {
    let name = rel.rsplit('/').next().unwrap_or(rel);
    name == "tests.rs"
        || name.ends_with("_tests.rs")
        || name.ends_with("_test.rs")
        || name == "test_support.rs"
        || rel.contains("/tests/")
}

/// The transitions written in one file's production code.
pub fn scan_source(rel: &str, src: &str) -> Vec<Violation> {
    let code = strip_inline_test_modules(src);
    // A `\` line continuation inside a string literal: keep the newline so
    // line numbers still match, drop the backslash and the indentation.
    let continuation = Regex::new(r"\\(\n)[ \t]*").ok();
    let code = match &continuation {
        Some(re) => re.replace_all(&code, " $1").into_owned(),
        None => code,
    };
    let (Ok(update), Ok(assigns)) = (
        Regex::new(
            r##"(?is)\bUPDATE\s+(?:public\.)?(runs|run_turns)\b\s+(?:AS\s+)?(?:\w+\s+)?SET\b(.{0,800}?)(?:\bWHERE\b|\bFROM\b|\bRETURNING\b|"#|"\s*[,)])"##,
        ),
        // An assignment: first in the SET list or after a comma, so a
        // `CASE WHEN state = …` inside another column's value doesn't count.
        Regex::new(r"(?i)(?:^|,)\s*(?:\w+\.)?(?:status|state)\s*="),
    ) else {
        return Vec::new();
    };
    update
        .captures_iter(&code)
        .filter(|c| c.get(2).is_some_and(|set| assigns.is_match(set.as_str())))
        .filter_map(|c| {
            let whole = c.get(0)?;
            Some(Violation {
                path: rel.to_string(),
                line: code[..whole.start()].matches('\n').count() + 1,
                table: c.get(1)?.as_str().to_string(),
            })
        })
        .collect()
}

/// `src` with every inline `#[cfg(test)] mod … { … }` replaced by blank
/// lines (so line numbers are kept). Only brace-balanced modules are cut;
/// braces inside string literals are rare enough in test modules to ignore.
fn strip_inline_test_modules(src: &str) -> String {
    let lines: Vec<&str> = src.lines().collect();
    let mut out: Vec<String> = Vec::with_capacity(lines.len());
    let mut i = 0;
    while i < lines.len() {
        if lines[i].trim() == "#[cfg(test)]"
            && let Some(start) = test_mod_start(&lines, i + 1)
        {
            let mut depth = 0i64;
            let mut j = start;
            let mut opened = false;
            while j < lines.len() {
                for ch in lines[j].chars() {
                    match ch {
                        '{' => {
                            depth += 1;
                            opened = true;
                        }
                        '}' => depth -= 1,
                        _ => {}
                    }
                }
                if opened && depth <= 0 {
                    break;
                }
                j += 1;
            }
            out.extend(std::iter::repeat_n(
                String::new(),
                j.min(lines.len() - 1) + 1 - i,
            ));
            i = j + 1;
            continue;
        }
        out.push(lines[i].to_string());
        i += 1;
    }
    out.join("\n")
}

/// The line index of an inline `mod name {` that follows `#[cfg(test)]`
/// (other attributes and blank lines may sit in between), if there is one.
fn test_mod_start(lines: &[&str], mut i: usize) -> Option<usize> {
    while i < lines.len() {
        let t = lines[i].trim();
        if t.is_empty() || t.starts_with("#[") {
            i += 1;
            continue;
        }
        let item = t
            .strip_prefix("pub(crate) ")
            .or_else(|| t.strip_prefix("pub "))
            .unwrap_or(t);
        return (item.starts_with("mod ") && item.contains('{')).then_some(i);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flags_state_and_status_writes_with_aliases_and_continuations() {
        let src = r#"
fn a() {
    sqlx::query("UPDATE runs SET state = 'running' WHERE id = $1");
    sqlx::query(
        "UPDATE run_turns t \
         SET process_started_at = now(), \
             t.status = 'pending' \
         WHERE t.id = $1",
    );
}
"#;
        let v = scan_source("rust/bins/x/src/a.rs", src);
        assert_eq!(
            v,
            vec![
                Violation {
                    path: "rust/bins/x/src/a.rs".into(),
                    line: 3,
                    table: "runs".into()
                },
                Violation {
                    path: "rust/bins/x/src/a.rs".into(),
                    line: 5,
                    table: "run_turns".into()
                },
            ]
        );
    }

    #[test]
    fn ignores_other_columns_tables_and_where_clauses() {
        let src = r#"
fn a() {
    sqlx::query("UPDATE run_turns SET execution_expires_at = $2 WHERE id = $1 AND status = 'running'");
    sqlx::query("UPDATE runs_archive SET state = 'x'");
    sqlx::query("UPDATE runs SET runner_id = CASE WHEN state = 'queued' THEN $2 END WHERE id = $1");
    sqlx::query("UPDATE chat_runs SET status = 'done'");
}
"#;
        assert!(scan_source("rust/bins/x/src/a.rs", src).is_empty());
    }

    #[test]
    fn skips_inline_test_modules_but_keeps_line_numbers() {
        let src = r#"
#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    fn setup() {
        sqlx::query("UPDATE runs SET state = 'running' WHERE id = $1");
    }
}

fn after() {
    sqlx::query("UPDATE run_turns SET status = 'done' WHERE id = $1");
}
"#;
        let v = scan_source("rust/crates/x/src/a.rs", src);
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].line, 11);
    }

    #[test]
    fn test_files_are_not_scanned() {
        assert!(is_test_file("rust/crates/x/src/engine/chat_tests.rs"));
        assert!(is_test_file("rust/crates/x/tests/api.rs"));
        assert!(!is_test_file("rust/crates/x/src/engine/chat.rs"));
    }

    #[test]
    fn repository_has_no_transitions_outside_the_store() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(Path::parent)
            .map(Path::to_path_buf);
        let Some(root) = root else {
            return;
        };
        assert!(run(&root).unwrap_or(false));
    }
}
