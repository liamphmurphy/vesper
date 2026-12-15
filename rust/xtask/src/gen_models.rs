//! Regenerates `rust/crates/vesper-db/src/models.rs` and
//! `rust/crates/vesper-runner-base/src/store/models.rs` from a migrated Postgres catalog.
//!
//! Replaces `scripts/gen-db-models.py` and `scripts/gen-runner-store-models.py`.

use std::collections::HashSet;
use std::fs;
use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result, anyhow};
use regex::Regex;

const SKIP_TABLES: &[&str] = &["goose_db_version"];
const SKIP_PREFIXES: &[&str] = &["river_"];
const KEYWORDS: &[&str] = &[
    "type", "ref", "match", "use", "move", "box", "self", "where", "loop",
];

const RUNNER_STORE_TABLES: &[&str] = &[
    "approval_requests",
    "artifact_sections",
    "artifact_versions",
    "artifacts",
    "automation_events",
    "calendar_events",
    "chat_attachments",
    "chat_audio_jobs",
    "chat_canvas_versions",
    "chat_code_reviews",
    "chat_dev_sessions",
    "chat_image_jobs",
    "chat_messages",
    "chat_participants",
    "chat_repositories",
    "chat_sessions",
    "chat_space_knowledge_links",
    "chat_space_repositories",
    "chat_space_sources",
    "chat_space_tasks",
    "chat_spaces",
    "chat_steers",
    "chat_video_jobs",
    "connector_approvals",
    "connectors",
    "goal_chat_settings",
    "goal_iterations",
    "goal_proposals",
    "goal_runs",
    "goal_wake_events",
    "goal_wake_sources",
    "learning_attempts",
    "learning_checks",
    "learning_courses",
    "learning_lessons",
    "learning_runs",
    "learning_sources",
    "library_items",
    "persona_character_proposals",
    "persona_proposals",
    "playground_specs",
    "playgrounds",
    "pr_feedback",
    "pr_gate_jobs",
    "pr_gate_proposals",
    "push_requests",
    "repository_push_policies",
    "research_jobs",
    "research_tasks",
    "run_events",
    "run_turns",
    "runners",
    "runs",
    "scheduled_task_runs",
    "scheduled_tasks",
    "space_memory_proposals",
    "subagent_jobs",
    "test_environments",
    "user_secret_approvals",
    "vm_dependency_requests",
    "workflow_proposals",
    "workflow_runs",
    "workflow_steps",
    "workflow_triggers",
    "workflows",
];

fn rust_type(udt: &str, tsvector_path: &str) -> Option<&'static str> {
    match udt {
        "uuid" => Some("Uuid"),
        "text" | "varchar" | "bpchar" | "citext" | "numeric" => Some("String"),
        "timestamptz" => Some("DateTime<Utc>"),
        "timestamp" => Some("chrono::NaiveDateTime"),
        "int4" => Some("i32"),
        "int8" => Some("i64"),
        "int2" => Some("i16"),
        "bool" => Some("bool"),
        "float8" => Some("f64"),
        "float4" => Some("f32"),
        "jsonb" | "json" => Some("serde_json::Value"),
        "bytea" => Some("Vec<u8>"),
        "_text" => Some("Vec<String>"),
        "_uuid" => Some("Vec<Uuid>"),
        "_int4" => Some("Vec<i32>"),
        "_int8" => Some("Vec<i64>"),
        "_float4" => Some("Vec<f32>"),
        "_float8" => Some("Vec<f64>"),
        "date" => Some("chrono::NaiveDate"),
        "tsvector" => {
            if tsvector_path == "super::TsVector" {
                Some("super::TsVector")
            } else {
                Some("crate::TsVector")
            }
        }
        _ => None,
    }
}

fn singular(word: &str) -> String {
    if let Some(stem) = word.strip_suffix("ies") {
        format!("{stem}y")
    } else if word.ends_with("sses")
        || word.ends_with("ches")
        || word.ends_with("shes")
        || word.ends_with("xes")
    {
        word[..word.len() - 2].to_string()
    } else if word.ends_with('s') && !word.ends_with("ss") {
        word[..word.len() - 1].to_string()
    } else {
        word.to_string()
    }
}

fn capitalize(part: &str) -> String {
    let mut chars = part.chars();
    match chars.next() {
        None => String::new(),
        Some(first) => {
            let mut s = first.to_uppercase().to_string();
            s.push_str(&chars.as_str().to_lowercase());
            s
        }
    }
}

fn struct_name(table: &str, existing_models: &[String]) -> String {
    let mut parts: Vec<String> = table.split('_').map(str::to_string).collect();
    if let Some(last) = parts.last_mut() {
        *last = singular(last);
    }
    let cand: String = parts.iter().map(|p| capitalize(p)).collect();
    existing_models
        .iter()
        .find(|m| m.eq_ignore_ascii_case(&cand))
        .cloned()
        .unwrap_or(cand)
}

fn psql_query(url: &str, flags: &[&str], sql: &str) -> Result<String> {
    let psql = std::env::var("PSQL").unwrap_or_else(|_| "psql".to_string());
    let out = Command::new(&psql)
        .arg(url)
        .args(flags)
        .args(["-c", sql])
        .output()
        .with_context(|| format!("run {psql}"))?;
    if !out.status.success() {
        return Err(anyhow!(
            "{psql} failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn all_tables(url: &str) -> Result<Vec<String>> {
    let sql = "select table_name from information_schema.tables where table_schema = 'public' and table_type = 'BASE TABLE' order by table_name";
    let out = psql_query(url, &["-At"], sql)?;
    Ok(out
        .split_whitespace()
        .filter(|t| !SKIP_TABLES.contains(t) && !SKIP_PREFIXES.iter().any(|p| t.starts_with(p)))
        .map(str::to_string)
        .collect())
}

fn columns(url: &str, table: &str) -> Result<Vec<(String, String, String)>> {
    let sql = format!(
        "select column_name, udt_name, is_nullable from information_schema.columns where table_schema = 'public' and table_name = '{table}' order by ordinal_position"
    );
    let out = psql_query(url, &["-AtF", "|"], &sql)?;
    let mut cols = Vec::new();
    for line in out.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let parts: Vec<&str> = line.split('|').collect();
        if parts.len() != 3 {
            return Err(anyhow!("unexpected psql column row for {table}: {line}"));
        }
        cols.push((
            parts[0].to_string(),
            parts[1].to_string(),
            parts[2].to_string(),
        ));
    }
    if cols.is_empty() {
        return Err(anyhow!("no such table: {table}"));
    }
    Ok(cols)
}

fn parse_existing_models(path: &Path) -> Result<Vec<String>> {
    if !path.is_file() {
        return Ok(Vec::new());
    }
    let text = fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
    let re = Regex::new(r"(?m)^pub struct (\w+)\b")?;
    Ok(re
        .captures_iter(&text)
        .filter_map(|c| c.get(1).map(|m| m.as_str().to_string()))
        .collect())
}

pub fn gen_db_models(repo_root: &Path, database_url: &str) -> Result<()> {
    let out_path = repo_root.join("rust/crates/vesper-db/src/models.rs");
    let existing = parse_existing_models(&out_path)?;
    let mut structs = Vec::new();
    let mut schema = Vec::new();
    let mut used_names = HashSet::new();

    for table in all_tables(database_url)? {
        let cols = columns(database_url, &table)?;
        let mut fields = Vec::new();
        for (col, udt, nullable) in &cols {
            let base = rust_type(udt, "crate::TsVector")
                .ok_or_else(|| anyhow!("{table}.{col}: no Rust type for {udt}"))?;
            let ty = if nullable == "NO" {
                base.to_string()
            } else {
                format!("Option<{base}>")
            };
            let field = if KEYWORDS.contains(&col.as_str()) {
                format!("r#{col}")
            } else {
                col.clone()
            };
            fields.push(format!("    pub {field}: {ty},"));
        }
        let mut name = struct_name(&table, &existing);
        if !used_names.insert(name.clone()) {
            name = format!(
                "{}Row",
                table.split('_').map(capitalize).collect::<String>()
            );
            used_names.insert(name.clone());
        }
        structs.push(format!(
            "/// A `{table}` row.\n#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]\npub struct {name} {{\n{}\n}}\n",
            fields.join("\n")
        ));
        let cols_lit = cols
            .iter()
            .map(|(c, u, n)| {
                format!(
                    "(\"{c}\", \"{u}\", {})",
                    if n == "YES" { "true" } else { "false" }
                )
            })
            .collect::<Vec<_>>()
            .join(", ");
        schema.push(format!("    (\"{table}\", &[{cols_lit}]),"));
    }

    let content = format!(
        "//! Row structs for every public table in the migrated Vesper schema.\n\
         //!\n\
         //! Generated by `cargo run --manifest-path rust/Cargo.toml -p xtask -- gen-db-models` from a migrated database's\n\
         //! catalog; do not edit by hand. Rerun it after any migration change\n\
         //! (the drift test `models_match_the_migrated_schema` fails on drift).\n\n\
         use chrono::{{DateTime, Utc}};\n\
         use uuid::Uuid;\n\n\
         {}\n\
         /// A column as generated: (name, Postgres type, nullable).\n\
         #[cfg(test)]\n\
         pub(crate) type GeneratedColumn = (&'static str, &'static str, bool);\n\n\
         /// Each table's columns as generated.\n\
         #[cfg(test)]\n\
         #[rustfmt::skip]\n\
         pub(crate) const GENERATED_SCHEMA: &[(&str, &[GeneratedColumn])] = &[\n\
         {}\n\
         ];\n",
        structs.join("\n"),
        schema.join("\n")
    );
    fs::write(&out_path, content).with_context(|| format!("write {}", out_path.display()))?;
    println!("wrote {} structs to {}", structs.len(), out_path.display());
    Ok(())
}

pub fn gen_runner_store_models(repo_root: &Path, database_url: &str) -> Result<()> {
    let out_path = repo_root.join("rust/crates/vesper-runner-base/src/store/models.rs");
    let existing = parse_existing_models(&out_path)?;
    let mut structs = Vec::new();
    let mut schema = Vec::new();

    for &table in RUNNER_STORE_TABLES {
        let cols = columns(database_url, table)?;
        let mut fields = Vec::new();
        for (col, udt, nullable) in &cols {
            let base = rust_type(udt, "super::TsVector")
                .ok_or_else(|| anyhow!("{table}.{col}: no Rust type for {udt}"))?;
            let ty = if nullable == "NO" {
                base.to_string()
            } else {
                format!("Option<{base}>")
            };
            let field = if KEYWORDS.contains(&col.as_str()) {
                format!("r#{col}")
            } else {
                col.clone()
            };
            fields.push(format!("    pub {field}: {ty},"));
        }
        let name = struct_name(table, &existing);
        structs.push(format!(
            "/// A `{table}` row.\n#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]\npub struct {name} {{\n{}\n}}\n",
            fields.join("\n")
        ));
        let cols_lit = cols
            .iter()
            .map(|(c, u, n)| {
                format!(
                    "(\"{c}\", \"{u}\", {})",
                    if n == "YES" { "true" } else { "false" }
                )
            })
            .collect::<Vec<_>>()
            .join(", ");
        schema.push(format!("    (\"{table}\", &[{cols_lit}]),"));
    }

    let content = format!(
        "//! Row structs for the tables the runs/runner store queries return.\n\
         //!\n\
         //! Generated by `cargo run --manifest-path rust/Cargo.toml -p xtask -- gen-runner-store-models` from a migrated\n\
         //! database's catalog; don't edit by hand. Rerun it after a migration\n\
         //! changes one of these tables (the drift test below says when).\n\n\
         use chrono::{{DateTime, Utc}};\n\
         use uuid::Uuid;\n\n\
         {}\n\
         /// A column as generated: (name, Postgres type, nullable).\n\
         #[cfg(test)]\n\
         pub(crate) type GeneratedColumn = (&'static str, &'static str, bool);\n\n\
         /// Each table's columns as generated.\n\
         #[cfg(test)]\n\
         #[rustfmt::skip]\n\
         pub(crate) const GENERATED_SCHEMA: &[(&str, &[GeneratedColumn])] = &[\n\
         {}\n\
         ];\n",
        structs.join("\n"),
        schema.join("\n")
    );
    fs::write(&out_path, content).with_context(|| format!("write {}", out_path.display()))?;
    println!("wrote {} structs to {}", structs.len(), out_path.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn singularizes_and_preserves_existing_struct_names() {
        assert_eq!(singular("entries"), "entry");
        assert_eq!(singular("boxes"), "box");
        assert_eq!(singular("runs"), "run");
        assert_eq!(singular("address"), "address");
        assert_eq!(
            struct_name("pr_gate_jobs", &["PRGateJob".to_string()]),
            "PRGateJob"
        );
        assert_eq!(struct_name("chat_sessions", &[]), "ChatSession");
    }
}
