//! Static/heuristic 4-angle parallel PR pre-review analyzers, ported from
//! `server/internal/githubpr/prereview.go`.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use vesper_db::models::PrPrereviewRun;

use super::review_requests::GitHubPrError;
use super::review_store::{
    AddCommentInput, DraftReviewInput, PRReviewCommentRecord, PRReviewRecord, PreReviewRunRecord,
    WorkbenchStore,
};
use super::workbench::{PRDetail, PRFile};

pub const DEFAULT_PRE_REVIEW_ANGLES: [&str; 4] =
    ["correctness", "security", "migrations_perf", "tests"];

/// One line-pinned finding produced by an angle analyzer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreReviewFinding {
    pub path: String,
    pub line: i32,
    pub side: String,
    pub angle: String,
    pub severity: String,
    pub title: String,
    pub body: String,
}

/// Returned by [`run_parallel_pre_review`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PreReviewResult {
    pub run: PreReviewRunRecord,
    pub review: PRReviewRecord,
    pub findings: Vec<PreReviewFinding>,
    pub comments: Vec<PRReviewCommentRecord>,
}

#[derive(Debug, Clone)]
pub(crate) struct DiffAddedLine {
    pub line: i32,
    pub content: String,
}

struct ParsedFileDiff<'a> {
    file: &'a PRFile,
    added_lines: Vec<DiffAddedLine>,
    first_line: i32,
}

pub(crate) static HUNK_HEADER_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"^@@ -\d+(?:,\d+)? \+(\d+)(?:,\d+)? @@").ok());

pub(crate) fn parse_added_lines(patch: &str) -> Vec<DiffAddedLine> {
    if patch.trim().is_empty() {
        return Vec::new();
    }
    let Some(re) = HUNK_HEADER_RE.as_ref() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut right_line = 0i32;
    let mut in_hunk = false;
    for raw in patch.split('\n') {
        if let Some(caps) = re.captures(raw) {
            if let Some(n) = caps.get(1).and_then(|m| m.as_str().parse::<i32>().ok()) {
                right_line = n;
                in_hunk = true;
            }
            continue;
        }
        if !in_hunk {
            continue;
        }
        if let Some(rest) = raw.strip_prefix('+') {
            if !raw.starts_with("+++") {
                out.push(DiffAddedLine {
                    line: right_line,
                    content: rest.to_owned(),
                });
                right_line += 1;
            }
        } else if raw.starts_with('-') || raw.starts_with('\\') {
            // Removed line or "\ No newline at end of file"
        } else {
            right_line += 1;
        }
    }
    out
}

fn normalize_pre_review_angles(angles: &[String]) -> Vec<String> {
    if angles.is_empty() {
        return DEFAULT_PRE_REVIEW_ANGLES
            .iter()
            .map(|s| (*s).to_owned())
            .collect();
    }
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for a in angles {
        let norm = a.trim().to_lowercase();
        if DEFAULT_PRE_REVIEW_ANGLES.contains(&norm.as_str()) && seen.insert(norm.clone()) {
            out.push(norm);
        }
    }
    if out.is_empty() {
        DEFAULT_PRE_REVIEW_ANGLES
            .iter()
            .map(|s| (*s).to_owned())
            .collect()
    } else {
        out
    }
}

/// Runs up to 4 static/heuristic analyzers against `detail`, persists the run
/// in `pr_prereview_runs`, and pins deduplicated findings onto the active draft
/// review as `ai_prereview` suggestions.
pub async fn run_parallel_pre_review(
    st: &WorkbenchStore,
    ws: Uuid,
    user: Uuid,
    detail: &PRDetail,
    angles: &[String],
) -> Result<PreReviewResult, GitHubPrError> {
    let selected = normalize_pre_review_angles(angles);

    let parsed: Vec<ParsedFileDiff<'_>> = detail
        .files
        .iter()
        .map(|f| {
            let added = parse_added_lines(&f.patch);
            let first_line = added.first().map_or(1, |l| l.line);
            ParsedFileDiff {
                file: f,
                added_lines: added,
                first_line,
            }
        })
        .collect();

    let mut seen = HashSet::new();
    let mut findings = Vec::new();
    for angle in &selected {
        let angle_findings = match angle.as_str() {
            "correctness" => analyze_correctness(&parsed),
            "security" => analyze_security(&parsed),
            "migrations_perf" => analyze_migrations_perf(&parsed),
            "tests" => analyze_tests(&parsed),
            _ => Vec::new(),
        };
        for mut f in angle_findings {
            if f.line < 1 {
                f.line = 1;
            }
            if f.side.is_empty() {
                f.side = "RIGHT".to_owned();
            }
            let key = format!("{}:{}:{}:{}", f.path, f.line, f.angle, f.title);
            if seen.insert(key) {
                findings.push(f);
            }
        }
    }

    let summary_md = format_pre_review_summary(detail, &selected, &findings);

    let draft = st
        .upsert_draft_review(
            ws,
            user,
            DraftReviewInput {
                repo_owner: detail.owner.clone(),
                repo_name: detail.repo.clone(),
                pr_number: detail.number,
                pr_url: detail.url.clone(),
                title: detail.title.clone(),
                head_sha: detail.head_sha.clone(),
                base_sha: detail.base_sha.clone(),
                draft_event: "COMMENT".to_owned(),
                draft_body: String::new(),
            },
        )
        .await?;

    let (_, existing_comments) = st.get_review(ws, user, draft.id).await?;
    let existing_keys: HashSet<String> = existing_comments
        .iter()
        .map(|c| format!("{}:{}:{}:{}", c.path, c.line, c.angle, c.body))
        .collect();

    let mut pinned = Vec::with_capacity(findings.len());
    for f in &findings {
        let body = format!(
            "**[{} · {}] {}**\n\n{}",
            f.angle, f.severity, f.title, f.body
        );
        let key = format!("{}:{}:{}:{}", f.path, f.line, f.angle, body);
        if existing_keys.contains(&key) {
            continue;
        }
        let rec = st
            .add_comment(
                ws,
                user,
                draft.id,
                AddCommentInput {
                    path: f.path.clone(),
                    line: f.line,
                    side: f.side.clone(),
                    start_line: None,
                    body,
                    source: "ai_prereview".to_owned(),
                    angle: f.angle.clone(),
                    severity: f.severity.clone(),
                    status: "suggested".to_owned(),
                },
            )
            .await?;
        pinned.push(rec);
    }

    let angles_json = serde_json::to_value(&selected).unwrap_or_else(|_| serde_json::json!([]));
    let run_row: PrPrereviewRun = sqlx::query_as(
        r#"
        INSERT INTO pr_prereview_runs (
            workspace_id, user_id, review_id, repo_owner, repo_name, pr_number,
            head_sha, status, angles_json, summary_md, findings_count, finished_at
        ) VALUES ($1, $2, $3, $4, $5, $6, $7, 'completed', $8, $9, $10, now())
        RETURNING *
        "#,
    )
    .bind(ws)
    .bind(user)
    .bind(draft.id)
    .bind(&detail.owner)
    .bind(&detail.repo)
    .bind(detail.number)
    .bind(&detail.head_sha)
    .bind(angles_json)
    .bind(&summary_md)
    .bind(i32::try_from(findings.len()).unwrap_or(i32::MAX))
    .fetch_one(&st.pool)
    .await?;

    Ok(PreReviewResult {
        run: PreReviewRunRecord::from(run_row),
        review: draft,
        findings,
        comments: pinned,
    })
}

// --- Angle 1: Correctness ---

static GO_IGNORED_ERR_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"^\s*(?:_\s*=\s*|[^=]+,\s*_\s*=\s*).*\(").ok());
static GO_SHADOW_ERR_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"^\s+if\s+.*,\s*err\s*:=\s*").ok());
static GO_BG_CTX_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"\bcontext\.(?:Background|TODO)\(\)").ok());
static SWIFT_FORCE_UNWRAP_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"\btry!\s|\bas!\s|[A-Za-z0-9_\)\]]!\s*(?:\.|,|\)|$|;)").ok());
static TODO_MARKER_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?i)\b(?:TODO|FIXME|XXX|HACK)\b").ok());

fn matches(re: &LazyLock<Option<Regex>>, s: &str) -> bool {
    re.as_ref().is_some_and(|r| r.is_match(s))
}

fn analyze_correctness(files: &[ParsedFileDiff<'_>]) -> Vec<PreReviewFinding> {
    let mut out = Vec::new();
    for pf in files {
        let path = &pf.file.filename;
        let ext = Path::new(path)
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| format!(".{}", e.to_lowercase()))
            .unwrap_or_default();
        let is_test = is_test_file(path);
        let has_ctx_param = pf
            .added_lines
            .iter()
            .any(|l| l.content.contains("ctx context.Context"));

        for l in &pf.added_lines {
            let trimmed = l.content.trim();
            if trimmed.is_empty() || trimmed.starts_with("//") || trimmed.starts_with('*') {
                if matches(&TODO_MARKER_RE, trimmed) {
                    out.push(PreReviewFinding {
                        path: path.clone(),
                        line: l.line,
                        side: "RIGHT".to_owned(),
                        angle: "correctness".to_owned(),
                        severity: "nit".to_owned(),
                        title: "Unresolved TODO/FIXME marker".to_owned(),
                        body: "This added line leaves a TODO/FIXME marker. Confirm whether this should be resolved before merge or tracked in a follow-up issue.".to_owned(),
                    });
                }
                continue;
            }

            if ext == ".go" && !is_test {
                if matches(&GO_IGNORED_ERR_RE, &l.content)
                    && !trimmed.contains("fmt.Fprint")
                    && !trimmed.contains("w.Write")
                {
                    out.push(PreReviewFinding {
                        path: path.clone(),
                        line: l.line,
                        side: "RIGHT".to_owned(),
                        angle: "correctness".to_owned(),
                        severity: "warning".to_owned(),
                        title: "Unchecked error return value".to_owned(),
                        body: "An error or return value is explicitly discarded with `_`. Verify whether failure here should be logged or propagated.".to_owned(),
                    });
                }
                if matches(&GO_SHADOW_ERR_RE, &l.content) {
                    out.push(PreReviewFinding {
                        path: path.clone(),
                        line: l.line,
                        side: "RIGHT".to_owned(),
                        angle: "correctness".to_owned(),
                        severity: "suggestion".to_owned(),
                        title: "Potential shadowed err variable".to_owned(),
                        body: "Short variable declaration inside an `if` header may shadow an outer `err` variable. Ensure the inner error is handled and not silently lost.".to_owned(),
                    });
                }
                if has_ctx_param && matches(&GO_BG_CTX_RE, &l.content) {
                    out.push(PreReviewFinding {
                        path: path.clone(),
                        line: l.line,
                        side: "RIGHT".to_owned(),
                        angle: "correctness".to_owned(),
                        severity: "warning".to_owned(),
                        title: "Request context bypassed with context.Background/TODO".to_owned(),
                        body: "This file accepts a `ctx context.Context`, but this call uses `context.Background()` or `context.TODO()`, ignoring caller cancellation and deadlines.".to_owned(),
                    });
                }
            }

            if ext == ".swift"
                && !is_test
                && matches(&SWIFT_FORCE_UNWRAP_RE, trimmed)
                && !trimmed.contains("!=")
            {
                out.push(PreReviewFinding {
                    path: path.clone(),
                    line: l.line,
                    side: "RIGHT".to_owned(),
                    angle: "correctness".to_owned(),
                    severity: "warning".to_owned(),
                    title: "Swift force unwrap / try!".to_owned(),
                    body: "Force unwrapping (`!`, `as!`, or `try!`) will crash at runtime if nil or throwing. Prefer `guard let`, `if let`, or typed error handling.".to_owned(),
                });
            }
        }
    }
    out
}

// --- Angle 2: Security ---

static SQL_SPRINTF_RE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"(?i)fmt\.Sprintf\s*\([^)]*\b(?:SELECT|INSERT|UPDATE|DELETE)\b").ok()
});
static SQL_CONCAT_RE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r#"(?i)["'`]\s*(?:SELECT|INSERT|UPDATE|DELETE)\b[^"'`]*["'`]\s*\+"#).ok()
});
static HARDCODED_SECRET_RE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r#"(?i)(?:password|passwd|secret|api_?key|access_?token|private_?key)\s*[:=]\s*["'][^"']{8,}["']|ghp_[A-Za-z0-9]{20,}|sk-[A-Za-z0-9]{20,}|AKIA[0-9A-Z]{16}|BEGIN (?:RSA |EC )?PRIVATE KEY"#).ok()
});
static SHELL_EXEC_RE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r#"exec\.Command(?:Context)?\s*\([^)]*["'](?:sh|bash|zsh)["']\s*,\s*["']-c["']"#)
        .ok()
});
static UNSAFE_HTML_RE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"template\.HTML\s*\(|dangerouslySetInnerHTML|\.innerHTML\s*=|\beval\s*\(").ok()
});
static INSECURE_TLS_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"InsecureSkipVerify\s*:\s*true").ok());
static UNVALIDATED_HTTP_GET_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"\bhttp\.(?:Get|Post|Head)\s*\(\s*[a-zA-Z_]").ok());

fn analyze_security(files: &[ParsedFileDiff<'_>]) -> Vec<PreReviewFinding> {
    let mut out = Vec::new();
    for pf in files {
        let path = &pf.file.filename;
        if is_test_file(path) {
            continue;
        }
        for l in &pf.added_lines {
            let trimmed = l.content.trim();
            if trimmed.is_empty() || trimmed.starts_with("//") || trimmed.starts_with('#') {
                continue;
            }
            if matches(&SQL_SPRINTF_RE, trimmed) || matches(&SQL_CONCAT_RE, trimmed) {
                out.push(PreReviewFinding {
                    path: path.clone(),
                    line: l.line,
                    side: "RIGHT".to_owned(),
                    angle: "security".to_owned(),
                    severity: "blocker".to_owned(),
                    title: "Potential SQL injection via string formatting".to_owned(),
                    body: "SQL appears to be constructed with string formatting or concatenation. Use parameterized placeholders (`$1`, `$2`, …) instead.".to_owned(),
                });
            }
            if matches(&HARDCODED_SECRET_RE, trimmed) {
                out.push(PreReviewFinding {
                    path: path.clone(),
                    line: l.line,
                    side: "RIGHT".to_owned(),
                    angle: "security".to_owned(),
                    severity: "blocker".to_owned(),
                    title: "Possible hardcoded credential or secret".to_owned(),
                    body: "This line looks like a hardcoded secret, password, or token. Load credentials from Vesper's secret store or environment instead.".to_owned(),
                });
            }
            if matches(&SHELL_EXEC_RE, trimmed) {
                out.push(PreReviewFinding {
                    path: path.clone(),
                    line: l.line,
                    side: "RIGHT".to_owned(),
                    angle: "security".to_owned(),
                    severity: "blocker".to_owned(),
                    title: "Shell command invocation (`sh -c`)".to_owned(),
                    body: "Invoking a shell with `-c` risks command injection if any interpolated input is untrusted. Pass the binary and argument slice directly to `exec.CommandContext`.".to_owned(),
                });
            }
            if matches(&UNSAFE_HTML_RE, trimmed) {
                out.push(PreReviewFinding {
                    path: path.clone(),
                    line: l.line,
                    side: "RIGHT".to_owned(),
                    angle: "security".to_owned(),
                    severity: "warning".to_owned(),
                    title: "Unsafe HTML or dynamic evaluation sink".to_owned(),
                    body: "Direct HTML injection or `eval` can lead to XSS. Ensure content is strictly sanitized or rendered through escaped templates.".to_owned(),
                });
            }
            if matches(&INSECURE_TLS_RE, trimmed) {
                out.push(PreReviewFinding {
                    path: path.clone(),
                    line: l.line,
                    side: "RIGHT".to_owned(),
                    angle: "security".to_owned(),
                    severity: "blocker".to_owned(),
                    title: "TLS certificate verification disabled".to_owned(),
                    body: "`InsecureSkipVerify: true` disables TLS verification and exposes traffic to MITM attacks.".to_owned(),
                });
            }
            if matches(&UNVALIDATED_HTTP_GET_RE, trimmed) {
                out.push(PreReviewFinding {
                    path: path.clone(),
                    line: l.line,
                    side: "RIGHT".to_owned(),
                    angle: "security".to_owned(),
                    severity: "warning".to_owned(),
                    title: "Outbound HTTP request using default client / dynamic URL".to_owned(),
                    body: "Ensure the URL is validated against SSRF (private/loopback IPs) and use an HTTP client with explicit timeouts.".to_owned(),
                });
            }
        }
    }
    out
}

// --- Angle 3: Migrations & Performance ---

static DESTRUCTIVE_SQL_RE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(?:DROP\s+TABLE|TRUNCATE\s+TABLE|ALTER\s+TABLE\s+\S+\s+DROP\s+COLUMN)\b")
        .ok()
});
static FK_REFERENCES_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?i)\bREFERENCES\s+[a-zA-Z0-9_]+\s*\(").ok());
static CREATE_INDEX_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?i)\bCREATE\s+(?:UNIQUE\s+)?INDEX\b").ok());
static SELECT_STAR_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?i)\bSELECT\s+\*\s+FROM\b").ok());
static LOOP_HEADER_RE: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"^\s*for\b").ok());
static DB_CALL_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"\.(?:Query|QueryRow|Exec)\s*\(").ok());

fn analyze_migrations_perf(files: &[ParsedFileDiff<'_>]) -> Vec<PreReviewFinding> {
    let mut out = Vec::new();
    for pf in files {
        let path = &pf.file.filename;
        let lower_path = path.to_lowercase();
        let is_migration = lower_path.contains("migration") && lower_path.ends_with(".sql");
        let is_sql = lower_path.ends_with(".sql");

        if is_migration {
            let mut has_index = false;
            let mut fk_line = 0i32;
            let mut in_down = false;
            for l in &pf.added_lines {
                let trimmed = l.content.trim();
                if trimmed.to_lowercase().starts_with("-- +goose down") {
                    in_down = true;
                }
                if in_down {
                    continue;
                }
                if matches(&CREATE_INDEX_RE, trimmed) {
                    has_index = true;
                }
                if matches(&DESTRUCTIVE_SQL_RE, trimmed) {
                    out.push(PreReviewFinding {
                        path: path.clone(),
                        line: l.line,
                        side: "RIGHT".to_owned(),
                        angle: "migrations_perf".to_owned(),
                        severity: "blocker".to_owned(),
                        title: "Destructive migration statement".to_owned(),
                        body: "Dropping a table/column or truncating data in an up-migration can cause irreversible data loss or break rolling upgrades.".to_owned(),
                    });
                }
                if fk_line == 0 && matches(&FK_REFERENCES_RE, trimmed) {
                    fk_line = l.line;
                }
            }
            if fk_line > 0 && !has_index {
                out.push(PreReviewFinding {
                    path: path.clone(),
                    line: fk_line,
                    side: "RIGHT".to_owned(),
                    angle: "migrations_perf".to_owned(),
                    severity: "suggestion".to_owned(),
                    title: "Foreign key added without a supporting index".to_owned(),
                    body: "Postgres does not automatically index foreign-key columns. Consider adding an index to avoid sequential scans on joins and cascading deletes.".to_owned(),
                });
            }
        }

        let mut last_loop_line = -100i32;
        for l in &pf.added_lines {
            let trimmed = l.content.trim();
            if trimmed.is_empty() || trimmed.starts_with("//") || trimmed.starts_with("--") {
                continue;
            }
            if matches(&SELECT_STAR_RE, trimmed) && !is_test_file(path) {
                out.push(PreReviewFinding {
                    path: path.clone(),
                    line: l.line,
                    side: "RIGHT".to_owned(),
                    angle: "migrations_perf".to_owned(),
                    severity: "suggestion".to_owned(),
                    title: "Avoid SELECT * in application queries".to_owned(),
                    body: "Selecting explicit columns avoids unnecessary I/O and prevents scan mismatches when schema columns change.".to_owned(),
                });
            }
            if !is_sql && !is_test_file(path) {
                if matches(&LOOP_HEADER_RE, &l.content) {
                    last_loop_line = l.line;
                } else if l.line - last_loop_line > 0
                    && l.line - last_loop_line <= 8
                    && matches(&DB_CALL_RE, trimmed)
                {
                    out.push(PreReviewFinding {
                        path: path.clone(),
                        line: l.line,
                        side: "RIGHT".to_owned(),
                        angle: "migrations_perf".to_owned(),
                        severity: "warning".to_owned(),
                        title: "Database query inside a loop (potential N+1)".to_owned(),
                        body: "Executing a query per iteration can degrade latency linearly with input size. Consider batching with `ANY($1)` or a single joined query.".to_owned(),
                    });
                    last_loop_line = -100;
                }
            }
        }
    }
    out
}

// --- Angle 4: Tests ---

static SKIP_TEST_RE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"\b(?:t\.Skip|t\.Skipf|XCTSkip|it\.skip|test\.skip|describe\.skip)\s*\(").ok()
});
static WEAK_ASSERT_RE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(
        r"assert\.True\s*\([^,]+,\s*true\s*\)|expect\s*\(\s*true\s*\)\.toBe\s*\(\s*true\s*\)",
    )
    .ok()
});

pub(crate) fn is_test_file(path: &str) -> bool {
    let lower = path.to_lowercase();
    lower.ends_with("_test.go")
        || lower.ends_with("tests.swift")
        || lower.ends_with("test.swift")
        || lower.ends_with(".test.ts")
        || lower.ends_with(".test.tsx")
        || lower.ends_with(".spec.ts")
        || lower.ends_with(".spec.tsx")
}

pub(crate) fn is_prod_code_file(path: &str) -> bool {
    if is_test_file(path) {
        return false;
    }
    let lower = path.to_lowercase();
    if lower.contains("generated") || lower.ends_with(".gen.go") {
        return false;
    }
    matches!(
        Path::new(path)
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_lowercase)
            .as_deref(),
        Some("go" | "swift" | "ts" | "tsx")
    )
}

fn analyze_tests(files: &[ParsedFileDiff<'_>]) -> Vec<PreReviewFinding> {
    let mut out = Vec::new();
    let mut has_any_test_change = false;
    let mut test_dirs = HashSet::new();
    for pf in files {
        if is_test_file(&pf.file.filename) && !pf.added_lines.is_empty() {
            has_any_test_change = true;
            let dir = Path::new(&pf.file.filename)
                .parent()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_else(|| ".".to_owned());
            test_dirs.insert(dir);
        }
    }

    for pf in files {
        let path = &pf.file.filename;
        if is_test_file(path) {
            for l in &pf.added_lines {
                let trimmed = l.content.trim();
                if matches(&SKIP_TEST_RE, trimmed) {
                    out.push(PreReviewFinding {
                        path: path.clone(),
                        line: l.line,
                        side: "RIGHT".to_owned(),
                        angle: "tests".to_owned(),
                        severity: "warning".to_owned(),
                        title: "Skipped test added".to_owned(),
                        body: "A newly added or modified test calls Skip. Confirm this skip is intentional and conditional rather than hiding a failure.".to_owned(),
                    });
                }
                if matches(&WEAK_ASSERT_RE, trimmed) {
                    out.push(PreReviewFinding {
                        path: path.clone(),
                        line: l.line,
                        side: "RIGHT".to_owned(),
                        angle: "tests".to_owned(),
                        severity: "suggestion".to_owned(),
                        title: "Trivial / tautological assertion".to_owned(),
                        body: "This assertion always passes regardless of behavior. Assert on the actual return value or side effect instead.".to_owned(),
                    });
                }
            }
            continue;
        }

        if is_prod_code_file(path) && pf.added_lines.len() >= 5 {
            let dir = Path::new(path)
                .parent()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_else(|| ".".to_owned());
            if !has_any_test_change || !test_dirs.contains(&dir) {
                out.push(PreReviewFinding {
                    path: path.clone(),
                    line: pf.first_line,
                    side: "RIGHT".to_owned(),
                    angle: "tests".to_owned(),
                    severity: "suggestion".to_owned(),
                    title: "Production code changed without accompanying unit tests".to_owned(),
                    body: format!(
                        "`{path}` has {} added lines, but no test file in `{dir}` was updated in this PR. Consider adding targeted unit tests covering the new behavior.",
                        pf.added_lines.len()
                    ),
                });
            }
        }
    }
    out
}

fn format_pre_review_summary(
    detail: &PRDetail,
    angles: &[String],
    findings: &[PreReviewFinding],
) -> String {
    let mut b = String::new();
    let _ = writeln!(
        b,
        "### AI Pre-Review for {}#{}\n",
        detail.repository, detail.number
    );
    let _ = writeln!(b, "**Angles:** {}  ", angles.join(", "));
    let _ = writeln!(b, "**Findings:** {}\n", findings.len());
    if findings.is_empty() {
        b.push_str("No automated findings across the selected angles.\n");
        return b;
    }
    let mut by_angle: HashMap<&str, Vec<&PreReviewFinding>> = HashMap::new();
    for f in findings {
        by_angle.entry(f.angle.as_str()).or_default().push(f);
    }
    for a in angles {
        let Some(fs) = by_angle.get(a.as_str()) else {
            continue;
        };
        let _ = writeln!(b, "#### {a} ({})", fs.len());
        for f in fs {
            let _ = writeln!(
                b,
                "- **[{}]** `{}:{}` — {}",
                f.severity, f.path, f.line, f.title
            );
        }
        b.push('\n');
    }
    b.trim().to_owned()
}
