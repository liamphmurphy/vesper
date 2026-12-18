//! Checks that every SQL string literal in `rust/crates` and `rust/bins` (outside tests)
//! `PREPARE`s cleanly against a migrated Postgres schema.
//!
//! Replaces `scripts/check-rust-sql.py` and the inline Python URL rewrite in `Makefile`.

use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result, anyhow};
use regex::Regex;
use url::Url;

use crate::lint_macos::{rel_posix, walk_files};

/// SQL here runs against other databases, not Vesper's Postgres.
const NOT_POSTGRES: &[&str] = &[
    "rust/crates/vesper-customapps/src/customapps/sqlite.rs",
    "rust/crates/vesper-customapps/src/customapps/sqlite_guard.rs",
    "rust/crates/vesper-customapps/src/customapps/service.rs",
    "rust/crates/vesper-customapps/src/dbstudio/service.rs",
    "rust/crates/vesper-comms/src/msgbridge/bridge.rs",
    "rust/crates/vesper-comms/src/mail/imap.rs",
];

/// Whether `rel` (repo-relative POSIX path) is a Rust source file that
/// `check-sql` scans for Postgres SQL literals.
pub(crate) fn is_checked_sql_source(rel: &str) -> bool {
    (rel.starts_with("rust/crates/") || rel.starts_with("rust/bins/"))
        && rel.ends_with(".rs")
        && !rel.starts_with("rust/crates/client/")
        && !rel.contains("/tests/")
        && !rel.ends_with("_tests.rs")
        && !rel.ends_with("/tests.rs")
        && !NOT_POSTGRES.contains(&rel)
}

pub fn run(repo_root: &Path, explicit_db_url: Option<&str>) -> Result<bool> {
    let psql = std::env::var("PSQL").unwrap_or_else(|_| "psql".to_string());

    if let Some(db_url) = explicit_db_url {
        return check_against_db(repo_root, db_url, &psql);
    }

    let test_db_url = std::env::var("TEST_DATABASE_URL")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| anyhow!("TEST_DATABASE_URL is not set"))?;

    let scratch_url = with_database_name(&test_db_url, "vesper_sqlcheck")?;

    run_psql_ddl(
        &psql,
        &test_db_url,
        &[
            "DROP DATABASE IF EXISTS vesper_sqlcheck",
            "CREATE DATABASE vesper_sqlcheck",
        ],
    )?;

    let check_res = (|| -> Result<bool> {
        let mut migrate_cmd = Command::new("cargo");
        migrate_cmd
            .current_dir(repo_root)
            .args([
                "run",
                "-q",
                "--manifest-path",
                "rust/Cargo.toml",
                "-p",
                "vesper",
                "--",
                "migrate",
            ])
            .env("DATABASE_URL", &scratch_url)
            .env("PGOPTIONS", "-c client_min_messages=warning");
        let out = migrate_cmd.output().context("run vesper migrate")?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr);
            let stdout = String::from_utf8_lossy(&out.stdout);
            return Err(anyhow!("vesper migrate failed:\n{stdout}\n{stderr}"));
        }
        check_against_db(repo_root, &scratch_url, &psql)
    })();

    let _ = run_psql_ddl(
        &psql,
        &test_db_url,
        &["DROP DATABASE IF EXISTS vesper_sqlcheck"],
    );

    check_res
}

fn with_database_name(raw_url: &str, db_name: &str) -> Result<String> {
    let mut parsed =
        Url::parse(raw_url).with_context(|| format!("parse database URL {raw_url}"))?;
    parsed.set_path(&format!("/{db_name}"));
    Ok(parsed.into())
}

fn run_psql_ddl(psql: &str, db_url: &str, statements: &[&str]) -> Result<()> {
    let mut cmd = Command::new(psql);
    cmd.arg(db_url)
        .arg("-qX")
        .env("PGOPTIONS", "-c client_min_messages=warning");
    for stmt in statements {
        cmd.arg("-c").arg(stmt);
    }
    let out = cmd.output().with_context(|| format!("run {psql}"))?;
    if !out.status.success() {
        return Err(anyhow!(
            "{psql} DDL failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(())
}

fn check_against_db(repo_root: &Path, db_url: &str, psql: &str) -> Result<bool> {
    let undefined_re = Regex::new(r"does not exist|is ambiguous")?;
    let stmts = collect_statements(repo_root)?;
    let mut bad = Vec::new();
    for (k, (rel, line, sql)) in stmts.iter().enumerate() {
        let trimmed = sql.trim_end().trim_end_matches(';');
        let stmt = format!("PREPARE vesper_check_{k} AS {trimmed};");
        let out = Command::new(psql)
            .args([db_url, "-X", "-q", "-v", "ON_ERROR_STOP=1", "-c", &stmt])
            .env("PGOPTIONS", "-c client_min_messages=warning")
            .output()
            .with_context(|| format!("run {psql} for {rel}:{line}"))?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            if undefined_re.is_match(&err) {
                let first_line = err.trim().lines().next().unwrap_or("");
                bad.push(format!("{rel}:{line}: {first_line}"));
            }
        }
    }
    for b in &bad {
        println!("{b}");
    }
    println!(
        "checked {} SQL literals, {} reference something the schema lacks",
        stmts.len(),
        bad.len()
    );
    Ok(bad.is_empty())
}

fn collect_statements(repo_root: &Path) -> Result<Vec<(String, usize, String)>> {
    let sql_start_re = Regex::new(r"(?is)^\s*(WITH|SELECT|INSERT|UPDATE|DELETE)\b")?;
    let const_def_re =
        Regex::new(r"\bconst\s+([A-Z][A-Z0-9_]*)\s*:\s*&(?:'static\s+)?str\s*=\s*$")?;
    let placeholder_re = Regex::new(r"\{([^{}]*)\}")?;

    let mut out = Vec::new();
    for base in ["rust/crates", "rust/bins"] {
        let dir = repo_root.join(base);
        if !dir.is_dir() {
            continue;
        }
        for path in walk_files(&dir, &["target"])? {
            if path.extension().and_then(|e| e.to_str()) != Some("rs") {
                continue;
            }
            let rel = rel_posix(repo_root, &path);
            if !is_checked_sql_source(&rel) {
                continue;
            }
            let bytes = fs::read(&path).with_context(|| format!("read {}", path.display()))?;
            let src = String::from_utf8_lossy(&bytes);
            let lits = extract_literals(&src);

            let mut consts: HashMap<String, String> = HashMap::new();
            for (text, at) in &lits {
                let win_start = floor_char_boundary(&src, at.saturating_sub(200));
                if let Some(caps) = const_def_re.captures(&src[win_start..*at])
                    && !text.contains('{')
                    && let Some(name) = caps.get(1)
                {
                    consts.insert(name.as_str().to_string(), text.clone());
                }
            }

            for (text, at) in lits {
                if !sql_start_re.is_match(&text) {
                    continue;
                }
                let final_sql = if text.contains('{') {
                    let Some(expanded) = expand_template(&text, &consts, &placeholder_re) else {
                        continue;
                    };
                    expanded
                } else {
                    text
                };
                let line = src[..at].bytes().filter(|&b| b == b'\n').count() + 1;
                out.push((rel.clone(), line, final_sql));
            }
        }
    }
    Ok(out)
}

fn floor_char_boundary(s: &str, mut idx: usize) -> usize {
    if idx >= s.len() {
        return s.len();
    }
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

fn expand_template(
    text: &str,
    consts: &HashMap<String, String>,
    placeholder_re: &Regex,
) -> Option<String> {
    let sentinel = text.replace("{{", "\x00").replace("}}", "\x01");
    let mut missing = false;
    let replaced = placeholder_re.replace_all(&sentinel, |caps: &regex::Captures<'_>| {
        let key = caps.get(1).map_or("", |m| m.as_str());
        if let Some(val) = consts.get(key) {
            val.clone()
        } else {
            missing = true;
            String::new()
        }
    });
    if missing {
        None
    } else {
        Some(replaced.replace('\x00', "{").replace('\x01', "}"))
    }
}

fn extract_literals(src: &str) -> Vec<(String, usize)> {
    let src = match src.find("#[cfg(test)]") {
        Some(cut) => &src[..cut],
        None => src,
    };
    let bytes = src.as_bytes();
    let n = bytes.len();
    let mut out = Vec::new();
    let mut i = 0;

    while i < n {
        if bytes[i] == b'/' && i + 1 < n && bytes[i + 1] == b'/' {
            i = src[i..].find('\n').map_or(n, |off| i + off);
            continue;
        }
        if bytes[i] == b'\'' {
            if let Some(next_i) = match_char_literal(bytes, i) {
                i = next_i;
                continue;
            }
            i += 1;
            continue;
        }
        if bytes[i] == b'r' {
            let prev_ident =
                i > 0 && (bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_');
            if !prev_ident {
                let mut h = i + 1;
                while h < n && bytes[h] == b'#' {
                    h += 1;
                }
                if h < n && bytes[h] == b'"' {
                    let hashes = h - (i + 1);
                    let start = h + 1;
                    let mut delim = String::with_capacity(1 + hashes);
                    delim.push('"');
                    for _ in 0..hashes {
                        delim.push('#');
                    }
                    let Some(rel_end) = src[start..].find(&delim) else {
                        break;
                    };
                    let end = start + rel_end;
                    out.push((src[start..end].to_string(), i));
                    i = end + delim.len();
                    continue;
                }
            }
        }
        if bytes[i] == b'"' {
            let start_pos = i;
            let mut j = i + 1;
            let mut decoded = String::new();
            while j < n && bytes[j] != b'"' {
                if bytes[j] == b'\\' && j + 1 < n {
                    let nx = bytes[j + 1];
                    if nx == b'\n' {
                        j += 2;
                        while j < n && matches!(bytes[j], b' ' | b'\t' | b'\n') {
                            j += 1;
                        }
                        continue;
                    }
                    let ch = match nx {
                        b'n' => '\n',
                        b't' => '\t',
                        b'r' => '\r',
                        b'"' => '"',
                        b'\\' => '\\',
                        b'\'' => '\'',
                        b'0' => '\0',
                        other => other as char,
                    };
                    decoded.push(ch);
                    j += 2;
                    continue;
                }
                if let Some(ch) = src[j..].chars().next() {
                    decoded.push(ch);
                    j += ch.len_utf8();
                } else {
                    break;
                }
            }
            out.push((decoded, start_pos));
            i = (j + 1).min(n);
            continue;
        }
        i += 1;
    }

    out
}

fn match_char_literal(bytes: &[u8], i: usize) -> Option<usize> {
    let n = bytes.len();
    if i + 2 >= n {
        return None;
    }
    if bytes[i + 1] == b'\\' {
        if i + 3 < n && bytes[i + 3] == b'\'' {
            return Some(i + 4);
        }
        return None;
    }
    if bytes[i + 1] != b'\'' && bytes[i + 2] == b'\'' {
        return Some(i + 3);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_raw_and_escaped_sql_literals_and_expands_consts() {
        let src = r##"
const COLS: &str = "id, name";
fn q() {
    let _ = format!("SELECT {COLS} FROM users WHERE id = $1");
    let _ = r#"UPDATE runs SET state = 'running'"#;
}
#[cfg(test)]
fn ignored() {
    let _ = "SELECT nonexistent FROM nope";
}
"##;
        let lits = extract_literals(src);
        assert_eq!(lits.len(), 3);
        assert_eq!(lits[0].0, "id, name");
        assert_eq!(lits[1].0, "SELECT {COLS} FROM users WHERE id = $1");
        assert_eq!(lits[2].0, "UPDATE runs SET state = 'running'");

        let re = Regex::new(r"\{([^{}]*)\}").unwrap();
        let mut consts = HashMap::new();
        consts.insert("COLS".to_string(), "id, name".to_string());
        assert_eq!(
            expand_template(&lits[1].0, &consts, &re).as_deref(),
            Some("SELECT id, name FROM users WHERE id = $1")
        );
    }

    #[test]
    fn rewrites_database_name_in_url() {
        let out = with_database_name(
            "postgres://vesper:vesper@localhost:5432/vesper?sslmode=disable",
            "vesper_sqlcheck",
        )
        .unwrap();
        assert_eq!(
            out,
            "postgres://vesper:vesper@localhost:5432/vesper_sqlcheck?sslmode=disable"
        );
    }
}
