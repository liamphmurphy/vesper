//! Diff-scoped vendor-agnostic tooling gate, replacing the embedded Python inside
//! `scripts/lint-vendor-agnostic.sh`.

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Read};
use std::path::Path;
use std::process::{Command, Stdio};

use anyhow::{Context, Result};
use regex::Regex;

use crate::glob::match_any_glob;

const FEATURE_RUST: &[&str] = &[
    "rust/crates/**/*.rs",
    "rust/bins/**/*.rs",
    "rust/vesper-gpui/src/**/*.rs",
];

const ADAPTER_PLUMBING_RUST: &[&str] = &[
    "**/*_test.rs",
    "**/*_tests.rs",
    "**/tests.rs",
    "**/tests/**",
    "rust/crates/vesper-harness/**",
    "rust/crates/vesper-runner-base/src/chatmodels/**",
    "rust/crates/vesper-runner-base/src/usage/**",
    "rust/crates/vesper-runner/src/engine/prepare.rs",
    "rust/crates/vesper-runner/src/engine/signin.rs",
    "rust/crates/vesper-runner/src/engine/sandbox_shared.rs",
    "rust/crates/vesper-runner/src/engine/microvm_utility.rs",
    "rust/crates/vesper-runner/src/engine/auth_sync.rs",
    "rust/bins/vesper/src/harness_creds.rs",
];

struct LineRule {
    id: &'static str,
    include: &'static [&'static str],
    exclude: Vec<&'static str>,
    pattern: Regex,
    strip_comments: bool,
    message: &'static str,
}

fn build_rules() -> Result<Vec<LineRule>> {
    let mut rust_branch_exc = ADAPTER_PLUMBING_RUST.to_vec();
    rust_branch_exc.extend_from_slice(&[
        "rust/crates/vesper-db/src/seed.rs",
        "rust/crates/vesper-runner/src/engine/model_listings.rs",
        "rust/crates/vesper-runner/src/engine/usage_checks.rs",
        "rust/bins/fake-harness/**",
    ]);

    let mut rust_native_exc = ADAPTER_PLUMBING_RUST.to_vec();
    rust_native_exc.extend_from_slice(&[
        "rust/crates/vesper-runner-runs/src/runs/toolpolicy.rs",
        "rust/crates/vesper-mcp/src/transport.rs",
        "rust/bins/fake-harness/**",
    ]);

    Ok(vec![
        LineRule {
            id: "no-vendor-harness-gate-in-swift",
            include: &["macos/Sources/**/*.swift", "ios/**/*.swift"],
            exclude: vec![
                "ios/VesperCompanion/HarnessCharacterView.swift",
                "macos/Sources/VesperCore/Native/CompanionActivityLogic.swift",
                "macos/Sources/VesperCore/Native/OnboardingLogic.swift",
                "macos/Sources/VesperCore/Settings/SettingsHelpers.swift",
                "macos/Sources/VesperCore/Settings/SubagentTierRulesLogic.swift",
                "macos/Sources/VesperCore/API/EvalsAPI.swift",
            ],
            pattern: Regex::new(
                r#"((?:==|!=|case\s+)\s*(?:\.(?:claudeCode|codex|antigravity)\b|"(?:claude-code|codex|antigravity)")|API\.Harness\.(?:claudeCode|codex|antigravity)\b)"#,
            )?,
            strip_comments: true,
            message: "Do not gate Vesper UI features on a specific vendor harness (.claudeCode, .codex, .antigravity)",
        },
        LineRule {
            id: "no-vendor-harness-branch-in-vesper-tooling-rust",
            include: FEATURE_RUST,
            exclude: rust_branch_exc,
            // "local" is also a file location and an execution mode. Only flag
            // that spelling when the comparison explicitly names a harness.
            pattern: Regex::new(concat!(
                r#"\bHARNESS_(?:CLAUDE_CODE|CODEX|ANTIGRAVITY|LOCAL)\b"#,
                r#"|(?:==|!=|=>|\|)\s*(?:Some\(\s*)?"(?:claude-code|codex|antigravity)""#,
                r#"|"(?:claude-code|codex|antigravity)"\s*\)?\s*(?:=>|==|!=|\|)"#,
                r#"|\bharness\b(?:\.as_(?:str|deref)\(\)|"\])?\s*(?:==|!=)\s*(?:Some\()?"local""#,
            ))?,
            strip_comments: true,
            message: "Use shared behavior or a capability check instead of branching on a harness name",
        },
        LineRule {
            id: "no-vendor-native-tool-reliance-rust",
            include: &[
                "rust/crates/**/*.rs",
                "rust/crates/**/*.md",
                "rust/bins/**/*.rs",
                "rust/vesper-gpui/src/**/*.rs",
            ],
            exclude: rust_native_exc,
            pattern: Regex::new(
                r"(\b(?:TodoWrite|ToolSearch|TaskCreate|TaskUpdate|TaskList|TaskGet|update_plan|invoke_subagent|define_subagent|manage_subagents|update_steps|ask_question)\b|mcp_(?:lazyagents|vesper)_|anthropic/alwaysLoad|\.claude/(?:skills|settings)|\.codex/|\.gemini/(?:antigravity|config)|\b(?:CLAUDE_CODE_[A-Z0-9_]+|CODEX_HOME|ANTIGRAVITY_[A-Z0-9_]+)\b)",
            )?,
            strip_comments: true,
            message: "Do not rely on vendor-specific built-in harness tools, private config dirs, or vendor env vars in Rust Vesper tooling/instructions",
        },
        LineRule {
            id: "no-single-harness-capability-coupling-rust",
            include: FEATURE_RUST,
            exclude: vec![
                "**/*_test.rs",
                "**/*_tests.rs",
                "**/tests.rs",
                "**/tests/**",
                "rust/crates/vesper-harness/src/agentdef/**",
            ],
            pattern: Regex::new(
                r"\b(?:chat_inline_image_gen|collects_generated_images|native_plan_harnesses)\b",
            )?,
            strip_comments: true,
            message: "Do not gate new Rust Vesper tooling or features on legacy single/partial-harness capabilities",
        },
    ])
}

pub fn run(repo_root: &Path, diff_file: Option<&Path>) -> Result<bool> {
    let added = match diff_file {
        Some(path) if path == Path::new("-") => {
            let mut buf = String::new();
            io::stdin()
                .read_to_string(&mut buf)
                .context("read diff from stdin")?;
            parse_diff(&buf)?
        }
        Some(path) => {
            let raw = fs::read_to_string(path)
                .with_context(|| format!("read diff file {}", path.display()))?;
            parse_diff(&raw)?
        }
        None => collect_git_diff(repo_root)?,
    };

    let violations = check_diff(&added)?;
    if violations.is_empty() {
        return Ok(true);
    }

    eprintln!("Vendor-agnostic tooling gate failed:");
    for v in &violations {
        eprintln!("  - {v}");
    }
    eprintln!(
        "\nVesper tooling and features must work vendor-agnostically across all harnesses (implement via Vesper MCP tools, runner services, or all-harness capabilities)."
    );
    Ok(false)
}

fn strip_comment(line: &str) -> &str {
    let trimmed = line.trim_start();
    if trimmed.starts_with("//") || trimmed.starts_with("/*") || trimmed.starts_with('*') {
        return "";
    }
    let bytes = line.as_bytes();
    let mut q: Option<u8> = None;
    let mut esc = false;
    let mut i = 0;
    while i < bytes.len() {
        let ch = bytes[i];
        if let Some(quote) = q {
            if quote == b'`' {
                if ch == b'`' {
                    q = None;
                }
            } else if esc {
                esc = false;
            } else if ch == b'\\' {
                esc = true;
            } else if ch == quote {
                q = None;
            }
            i += 1;
            continue;
        }
        if matches!(ch, b'"' | b'\'' | b'`') {
            q = Some(ch);
        } else if ch == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            return &line[..i];
        }
        i += 1;
    }
    line
}

fn parse_diff(raw: &str) -> Result<BTreeMap<String, Vec<(usize, String)>>> {
    let re_hunk = Regex::new(r"^@@ -\d+(?:,\d+)? \+(\d+)(?:,\d+)? @@")?;
    let mut added: BTreeMap<String, Vec<(usize, String)>> = BTreeMap::new();
    let mut cur: Option<String> = None;
    let mut ln: usize = 0;

    for line in raw.lines() {
        if line.starts_with("diff --git ") {
            let parts: Vec<&str> = line.split_whitespace().collect();
            cur = parts
                .get(3)
                .and_then(|p| p.strip_prefix("b/"))
                .map(str::to_string);
            ln = 0;
        } else if let Some(rest) = line.strip_prefix("rename to ") {
            cur = Some(rest.trim().to_string());
        } else if let Some(rest) = line.strip_prefix("+++ b/") {
            cur = Some(rest.trim().to_string());
        } else if line.starts_with("+++ /dev/null") {
            cur = None;
            ln = 0;
        } else if let Some(caps) = re_hunk.captures(line) {
            if let Some(m) = caps.get(1) {
                ln = m.as_str().parse::<usize>().unwrap_or(0);
            }
        } else if let Some(ref file) = cur
            && ln > 0
        {
            if let Some(rest) = line.strip_prefix('+')
                && !line.starts_with("+++")
            {
                added
                    .entry(file.clone())
                    .or_default()
                    .push((ln, rest.to_string()));
                ln += 1;
            } else if line.starts_with(' ') {
                ln += 1;
            }
        }
    }
    Ok(added)
}

fn git_stdout(root: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new("git")
        .args(args)
        .current_dir(root)
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if out.status.success() {
        Some(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        None
    }
}

fn valid_sha(root: &Path, rev: &str) -> Option<String> {
    let trimmed = rev.trim();
    if trimmed.is_empty() || trimmed.bytes().all(|b| b == b'0') {
        return None;
    }
    let spec = format!("{trimmed}^{{commit}}");
    let out = git_stdout(root, &["rev-parse", "--verify", "-q", &spec])?;
    let sha = out.trim().to_string();
    if sha.is_empty() { None } else { Some(sha) }
}

pub(crate) fn collect_git_diff(root: &Path) -> Result<BTreeMap<String, Vec<(usize, String)>>> {
    let base_env = std::env::var("VESPER_BASE_SHA")
        .ok()
        .and_then(|v| valid_sha(root, &v))
        .or_else(|| {
            std::env::var("GITHUB_BASE_SHA")
                .ok()
                .and_then(|v| valid_sha(root, &v))
        });
    let head = std::env::var("VESPER_HEAD_SHA")
        .ok()
        .and_then(|v| valid_sha(root, &v))
        .or_else(|| {
            std::env::var("GITHUB_HEAD_SHA")
                .ok()
                .and_then(|v| valid_sha(root, &v))
        });
    let cur_head = valid_sha(root, "HEAD");

    let mut base = base_env;
    if base.is_none() {
        for r in ["origin/HEAD", "origin/main", "main"] {
            if let Some(out) = git_stdout(root, &["merge-base", "HEAD", r]) {
                let s = out.trim();
                if !s.is_empty() {
                    base = Some(s.to_string());
                    break;
                }
            }
        }
    }
    if base.is_none() {
        base = valid_sha(root, "HEAD~1");
    }

    let diff_flags = [
        "diff",
        "--unified=0",
        "--no-ext-diff",
        "--no-textconv",
        "--src-prefix=a/",
        "--dst-prefix=b/",
    ];

    if let (Some(b), Some(h), Some(ch)) = (base.as_deref(), head.as_deref(), cur_head.as_deref())
        && h != ch
    {
        let mut args = diff_flags.to_vec();
        args.extend_from_slice(&[b, h, "--"]);
        let raw = git_stdout(root, &args).unwrap_or_default();
        return parse_diff(&raw);
    }

    let raw = if let Some(b) = base.as_deref() {
        let mut args = diff_flags.to_vec();
        args.extend_from_slice(&[b, "--"]);
        git_stdout(root, &args).unwrap_or_default()
    } else {
        let mut a1 = diff_flags.to_vec();
        a1.extend_from_slice(&["--cached", "--"]);
        let mut a2 = diff_flags.to_vec();
        a2.push("--");
        format!(
            "{}\n{}",
            git_stdout(root, &a1).unwrap_or_default(),
            git_stdout(root, &a2).unwrap_or_default()
        )
    };

    let mut added = parse_diff(&raw)?;
    if let Some(untracked) = git_stdout(root, &["ls-files", "--others", "--exclude-standard"]) {
        for rel in untracked.lines() {
            let rel = rel.trim();
            if rel.is_empty() || added.contains_key(rel) {
                continue;
            }
            let full = root.join(rel);
            if !full.is_file() {
                continue;
            }
            if let Ok(text) = fs::read_to_string(&full) {
                let lines: Vec<(usize, String)> = text
                    .lines()
                    .enumerate()
                    .map(|(i, l)| (i + 1, l.to_string()))
                    .collect();
                added.insert(rel.to_string(), lines);
            }
        }
    }

    Ok(added)
}

fn check_diff(added: &BTreeMap<String, Vec<(usize, String)>>) -> Result<Vec<String>> {
    let rules = build_rules()?;
    let mut violations = Vec::new();
    for (rel, lines) in added {
        if lines.is_empty() {
            continue;
        }
        let is_code = rel.ends_with(".swift") || rel.ends_with(".rs");
        for rule in &rules {
            if !match_any_glob(rule.include, rel) || match_any_glob(&rule.exclude, rel) {
                continue;
            }
            for (ln, raw) in lines {
                let target = if rule.strip_comments && is_code {
                    strip_comment(raw)
                } else {
                    raw.as_str()
                };
                if !target.trim().is_empty() && rule.pattern.is_match(target) {
                    let preview: String = raw.trim().chars().take(100).collect();
                    violations.push(format!(
                        "{rel}:{ln} [{}]: {} — `{preview}`",
                        rule.id, rule.message
                    ));
                    break;
                }
            }
        }
    }
    Ok(violations)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_features_use_capabilities_and_shared_tools() {
        let diff = r#"+++ b/rust/vesper-gpui/src/shell/chat.rs
@@ -1,0 +8,4 @@
+match harness { "codex" => show(), _ => hide() }
+fn run() { use_tool("TodoWrite"); }
+if caps.chat_inline_image_gen {}
+// if harness == "claude-code" {}
+++ b/rust/vesper-gpui/src/live.rs
@@ -0,0 +1,1 @@
+if options.harness.as_deref() == Some("local") {}
+++ b/rust/vesper-gpui/src/shell/delivery_tests.rs
@@ -0,0 +1,1 @@
+assert!(harness == "codex");
+++ b/rust/vesper-gpui/src/shell/view.rs
@@ -0,0 +1,3 @@
+if mode == "local" {}
+if caps.steer {}
+let title = "Claude Code";
"#;
        let violations = check_diff(&parse_diff(diff).unwrap()).unwrap();
        assert_eq!(violations.len(), 4, "{violations:?}");
        for location in ["chat.rs:8 ", "chat.rs:9 ", "chat.rs:10 ", "live.rs:1 "] {
            assert!(violations.iter().any(|v| v.contains(location)));
        }
    }

    #[test]
    fn flags_vendor_branch_in_diff_and_ignores_comments() {
        let diff = "\
diff --git a/rust/crates/vesper-http/src/foo.rs b/rust/crates/vesper-http/src/foo.rs
+++ b/rust/crates/vesper-http/src/foo.rs
@@ -1,0 +1,2 @@
+// comment about == \"codex\" is fine
+if harness == \"codex\" {}
";
        let added = parse_diff(diff).unwrap();
        let violations = check_diff(&added).unwrap();
        assert_eq!(violations.len(), 1);
        assert!(violations[0].contains("no-vendor-harness-branch-in-vesper-tooling-rust"));
        assert!(violations[0].contains(":2 "));
    }
}
