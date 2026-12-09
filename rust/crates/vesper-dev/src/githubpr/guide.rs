//! Deterministic PR review guide (risk ordering, mechanical file filtering,
//! evidence linking, and viewed-state tracking), ported from
//! `server/internal/githubpr/guide.go`.

use std::collections::HashMap;
use std::sync::LazyLock;

use chrono::{DateTime, Utc};
use regex::Regex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::prereview::{DiffAddedLine, HUNK_HEADER_RE, is_prod_code_file, is_test_file};
use super::review_store::PRReviewCommentRecord;
use super::workbench::{PRDetail, PRFile, PRReviewThreadItem};

pub const GUIDE_RISK_HIGH: &str = "high";
pub const GUIDE_RISK_MEDIUM: &str = "medium";
pub const GUIDE_RISK_LOW: &str = "low";

pub const GUIDE_CATEGORY_CODE: &str = "code";
pub const GUIDE_CATEGORY_TEST: &str = "test";
pub const GUIDE_CATEGORY_DOCS: &str = "docs";
pub const GUIDE_CATEGORY_CONFIG: &str = "config";
pub const GUIDE_CATEGORY_MECHANICAL: &str = "mechanical";

pub const GUIDE_VIEW_UNVIEWED: &str = "unviewed";
pub const GUIDE_VIEW_VIEWED: &str = "viewed";
pub const GUIDE_VIEW_CHANGED: &str = "changed";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewGuide {
    pub head_sha: String,
    pub stops: Vec<GuideStop>,
    pub files: Vec<GuideFile>,
    pub summary: GuideSummary,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuideStop {
    pub id: String,
    pub path: String,
    pub hunk: usize,
    pub line: i32,
    pub end_line: i32,
    pub additions: usize,
    pub deletions: usize,
    pub risk: i32,
    pub level: String,
    pub reasons: Vec<String>,
    pub evidence: Vec<GuideEvidence>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuideEvidence {
    pub kind: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuideFile {
    pub path: String,
    pub category: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub mechanical_reason: String,
    pub risk: i32,
    pub level: String,
    pub stops: usize,
    pub patch_hash: String,
    pub view: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub viewed_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuideSummary {
    pub files: usize,
    pub viewed: usize,
    pub changed_since_viewed: usize,
    pub mechanical: usize,
    pub stops: usize,
    pub high_risk_stops: usize,
    pub failing_checks: Vec<String>,
    pub passing_checks: usize,
    pub pending_checks: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileView {
    pub path: String,
    pub patch_hash: String,
    pub viewed_at: DateTime<Utc>,
}

/// Builds the reading order and review progress guide for `detail`.
pub fn build_review_guide(
    detail: &PRDetail,
    comments: &[PRReviewCommentRecord],
    views: &HashMap<String, FileView>,
) -> ReviewGuide {
    let mut guide = ReviewGuide {
        head_sha: detail.head_sha.clone(),
        stops: Vec::new(),
        files: Vec::new(),
        summary: GuideSummary::default(),
    };

    for f in &detail.files {
        let ph = patch_hash(f);
        let mut view = GUIDE_VIEW_UNVIEWED.to_owned();
        let mut viewed_at = None;
        if let Some(v) = views.get(&f.filename) {
            viewed_at = Some(v.viewed_at);
            view = if v.patch_hash == ph {
                GUIDE_VIEW_VIEWED.to_owned()
            } else {
                GUIDE_VIEW_CHANGED.to_owned()
            };
        }
        let (category, mechanical_reason) = categorize(f);
        let mut file_risk = 0i32;
        let mut stop_count = 0usize;
        if category != GUIDE_CATEGORY_MECHANICAL {
            let stops = file_stops(f, category, &detail.files, comments, &detail.threads);
            for s in &stops {
                file_risk = file_risk.max(s.risk);
            }
            stop_count = stops.len();
            guide.stops.extend(stops);
        }
        guide.files.push(GuideFile {
            path: f.filename.clone(),
            category: category.to_owned(),
            mechanical_reason: mechanical_reason.to_owned(),
            risk: file_risk,
            level: risk_level(file_risk).to_owned(),
            stops: stop_count,
            patch_hash: ph,
            view,
            viewed_at,
        });
    }

    guide.stops.sort_by(|a, b| {
        b.risk
            .cmp(&a.risk)
            .then_with(|| a.path.cmp(&b.path))
            .then_with(|| a.hunk.cmp(&b.hunk))
    });

    guide.summary.files = guide.files.len();
    guide.summary.stops = guide.stops.len();
    for f in &guide.files {
        match f.view.as_str() {
            GUIDE_VIEW_VIEWED => guide.summary.viewed += 1,
            GUIDE_VIEW_CHANGED => guide.summary.changed_since_viewed += 1,
            _ => {}
        }
        if f.category == GUIDE_CATEGORY_MECHANICAL {
            guide.summary.mechanical += 1;
        }
    }
    for s in &guide.stops {
        if s.level == GUIDE_RISK_HIGH {
            guide.summary.high_risk_stops += 1;
        }
    }
    for c in &detail.check_runs {
        if !c.status.eq_ignore_ascii_case("completed") {
            guide.summary.pending_checks += 1;
        } else if is_failed_conclusion(&c.conclusion) {
            guide.summary.failing_checks.push(c.name.clone());
        } else if c.conclusion.eq_ignore_ascii_case("success") {
            guide.summary.passing_checks += 1;
        }
    }
    guide
}

fn is_failed_conclusion(conclusion: &str) -> bool {
    matches!(
        conclusion.trim().to_lowercase().as_str(),
        "failure" | "timed_out" | "action_required" | "startup_failure"
    )
}

/// Identifies a file's diff so a viewed mark stops holding when the diff changes.
pub fn patch_hash(f: &PRFile) -> String {
    let mut h = Sha256::new();
    let body = if f.patch.trim().is_empty() {
        format!("no-patch:{}:{}:{}", f.blob_url, f.additions, f.deletions)
    } else {
        f.patch.clone()
    };
    h.update(f.status.as_bytes());
    h.update([0]);
    h.update(f.previous_filename.as_bytes());
    h.update([0]);
    h.update(body.as_bytes());
    hex::encode(h.finalize()).chars().take(32).collect()
}

fn risk_level(risk: i32) -> &'static str {
    if risk >= 50 {
        GUIDE_RISK_HIGH
    } else if risk >= 25 {
        GUIDE_RISK_MEDIUM
    } else {
        GUIDE_RISK_LOW
    }
}

const LOCKFILES: [&str; 9] = [
    "go.sum",
    "package-lock.json",
    "yarn.lock",
    "pnpm-lock.yaml",
    "package.resolved",
    "cargo.lock",
    "flake.lock",
    "gemfile.lock",
    "poetry.lock",
];

const BINARY_EXTS: [&str; 16] = [
    ".png", ".jpg", ".jpeg", ".gif", ".webp", ".ico", ".pdf", ".zip", ".gz", ".woff", ".woff2",
    ".ttf", ".otf", ".mp4", ".mov", ".svgz",
];

fn posix_base(p: &str) -> &str {
    p.rsplit('/').next().unwrap_or(p)
}

fn posix_ext(p: &str) -> String {
    let base = posix_base(p);
    match base.rfind('.') {
        Some(idx) => base[idx..].to_owned(),
        None => String::new(),
    }
}

fn posix_split(p: &str) -> (&str, &str) {
    match p.rfind('/') {
        Some(idx) => (&p[..=idx], &p[idx + 1..]),
        None => ("", p),
    }
}

fn categorize(f: &PRFile) -> (&'static str, &'static str) {
    let lower = f.filename.to_lowercase();
    let base = posix_base(&lower);
    let ext = posix_ext(&lower);
    if LOCKFILES.contains(&base) {
        return (GUIDE_CATEGORY_MECHANICAL, "Lockfile");
    }
    if f.status.eq_ignore_ascii_case("renamed") && f.additions + f.deletions == 0 {
        return (GUIDE_CATEGORY_MECHANICAL, "Renamed without changes");
    }
    if is_generated_file(f) {
        return (GUIDE_CATEGORY_MECHANICAL, "Generated code");
    }
    if lower.starts_with("vendor/") || lower.contains("/vendor/") || lower.contains("node_modules/")
    {
        return (GUIDE_CATEGORY_MECHANICAL, "Vendored dependency");
    }
    if BINARY_EXTS.contains(&ext.as_str()) {
        return (GUIDE_CATEGORY_MECHANICAL, "Binary file");
    }
    if is_formatting_only(&f.patch) {
        return (GUIDE_CATEGORY_MECHANICAL, "Formatting only");
    }
    if is_test_file(&f.filename) || lower.contains("/testdata/") || lower.contains("/fixtures/") {
        return (GUIDE_CATEGORY_TEST, "");
    }
    if matches!(ext.as_str(), ".md" | ".mdx" | ".txt" | ".rst") {
        return (GUIDE_CATEGORY_DOCS, "");
    }
    if is_prod_code_file(&f.filename)
        || matches!(
            ext.as_str(),
            ".sql" | ".sh" | ".py" | ".js" | ".jsx" | ".rs" | ".kt" | ".java" | ".c" | ".h" | ".m"
        )
    {
        return (GUIDE_CATEGORY_CODE, "");
    }
    (GUIDE_CATEGORY_CONFIG, "")
}

fn is_generated_file(f: &PRFile) -> bool {
    let lower = f.filename.to_lowercase();
    if lower.contains("/generated/")
        || lower.ends_with(".gen.go")
        || lower.ends_with(".pb.go")
        || lower.ends_with(".sql.go")
        || lower.ends_with(".min.js")
    {
        return true;
    }
    let head: String = f.patch.chars().take(600).collect();
    head.contains("Code generated") && head.contains("DO NOT EDIT")
}

fn squeeze_space(s: &str) -> String {
    s.split_whitespace().collect()
}

fn is_formatting_only(patch: &str) -> bool {
    let mut removed = Vec::new();
    let mut added = Vec::new();
    for h in parse_hunks(patch) {
        for l in h.removed {
            let s = squeeze_space(&l);
            if !s.is_empty() {
                removed.push(s);
            }
        }
        for l in h.added {
            let s = squeeze_space(&l.content);
            if !s.is_empty() {
                added.push(s);
            }
        }
    }
    !removed.is_empty() && removed == added
}

struct GuideHunk {
    index: usize,
    new_start: i32,
    added: Vec<DiffAddedLine>,
    removed: Vec<String>,
}

fn parse_hunks(patch: &str) -> Vec<GuideHunk> {
    if patch.trim().is_empty() {
        return Vec::new();
    }
    let Some(re) = HUNK_HEADER_RE.as_ref() else {
        return Vec::new();
    };
    let mut hunks: Vec<GuideHunk> = Vec::new();
    let mut right = 0i32;
    for raw in patch.split('\n') {
        if let Some(caps) = re.captures(raw) {
            if let Some(n) = caps.get(1).and_then(|m| m.as_str().parse::<i32>().ok()) {
                right = n;
                hunks.push(GuideHunk {
                    index: hunks.len(),
                    new_start: n,
                    added: Vec::new(),
                    removed: Vec::new(),
                });
            }
            continue;
        }
        let Some(h) = hunks.last_mut() else {
            continue;
        };
        if let Some(rest) = raw.strip_prefix('+') {
            if !raw.starts_with("+++") {
                h.added.push(DiffAddedLine {
                    line: right,
                    content: rest.to_owned(),
                });
                right += 1;
            }
        } else if let Some(rest) = raw.strip_prefix('-') {
            if !raw.starts_with("---") {
                h.removed.push(rest.to_owned());
            }
        } else if raw.starts_with('\\') {
            // "\ No newline at end of file"
        } else {
            right += 1;
        }
    }
    hunks
}

struct SignalSpec {
    re: Option<Regex>,
    points: i32,
    reason: &'static str,
}

static PATH_SIGNALS: LazyLock<Vec<SignalSpec>> = LazyLock::new(|| {
    vec![
        SignalSpec {
            re: Regex::new(r"(?i)(^|/)migrations?/|\.sql$").ok(),
            points: 35,
            reason: "Database migration or SQL",
        },
        SignalSpec {
            re: Regex::new(r"(^|[/_.-])(auth|authn|authz|oauth|secrets?|token|crypto|passwords?|permissions?|sessions?|credentials?|capprofile|ingestguard|sandbox)([/_.-]|$)|\.entitlements$").ok(),
            points: 30,
            reason: "Touches auth, secrets or sandboxing",
        },
        SignalSpec {
            re: Regex::new(r"(?i)(^|/)\.github/workflows/|(^|/)\.vesper/gates\.yaml$|(^|/)dockerfile$|\.dockerfile$|(^|/)makefile$").ok(),
            points: 20,
            reason: "Changes build, CI or gate configuration",
        },
        SignalSpec {
            re: Regex::new(r"(?i)openapi\.ya?ml$|\.proto$|(^|/)guestproto/").ok(),
            points: 20,
            reason: "Changes an API contract",
        },
    ]
});

static CONTENT_SIGNALS: LazyLock<Vec<SignalSpec>> = LazyLock::new(|| {
    vec![
        SignalSpec {
            re: Regex::new(
                r"(?i)\b(drop\s+(table|column|index)|delete\s+from|truncate\s+|alter\s+table)\b",
            )
            .ok(),
            points: 25,
            reason: "Destructive or schema-changing SQL",
        },
        SignalSpec {
            re: Regex::new(r"\bgo func\b|\bsync\.|\bchan\b|\batomic\.|\bselect \{|\bTask(\.detached)? \{|DispatchQueue|\bactor \w|\bPromise\.all\b").ok(),
            points: 20,
            reason: "Concurrency",
        },
        SignalSpec {
            re: Regex::new(
                r"exec\.Command|os\.RemoveAll|os\.Remove\(|\bProcess\(\)|rm -rf|\bsudo\b|child_process",
            )
            .ok(),
            points: 15,
            reason: "Runs commands or deletes files",
        },
        SignalSpec {
            re: Regex::new(
                r"\bunsafe\.|\btry!|\bas!|fatalError\(|//\s*nolint|@ts-ignore|eslint-disable",
            )
            .ok(),
            points: 10,
            reason: "Bypasses a safety check",
        },
    ]
});

static CAMEL_BOUNDARY_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"([a-z0-9])([A-Z])").ok());
static ERROR_HANDLING_RE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"if err != nil|return .*\berr\b|\bcatch\b|\bthrow\b|\brecover\(\)").ok()
});

fn path_words(p: &str) -> String {
    match CAMEL_BOUNDARY_RE.as_ref() {
        Some(re) => re.replace_all(p, "$1-$2").to_lowercase(),
        None => p.to_lowercase(),
    }
}

fn file_stops(
    f: &PRFile,
    category: &str,
    all: &[PRFile],
    comments: &[PRReviewCommentRecord],
    threads: &[PRReviewThreadItem],
) -> Vec<GuideStop> {
    let mut base = match category {
        GUIDE_CATEGORY_TEST | GUIDE_CATEGORY_CONFIG => 5,
        GUIDE_CATEGORY_DOCS => 0,
        _ => 10,
    };
    let mut base_reasons: Vec<String> = Vec::new();
    let words = path_words(&f.filename);
    for sig in PATH_SIGNALS.iter() {
        if sig.re.as_ref().is_some_and(|r| r.is_match(&words)) {
            base += sig.points;
            base_reasons.push(sig.reason.to_owned());
        }
    }
    let mut tests = Vec::new();
    if category == GUIDE_CATEGORY_CODE && is_prod_code_file(&f.filename) {
        tests = covering_tests(&f.filename, all);
        if tests.is_empty() {
            base += 15;
            base_reasons.push("No test changed alongside it".to_owned());
        }
    }

    let mut stops = Vec::new();
    for h in parse_hunks(&f.patch) {
        let mut line = h.new_start;
        let mut end_line = h.new_start;
        if let (Some(first), Some(last)) = (h.added.first(), h.added.last()) {
            line = first.line;
            end_line = last.line;
        }
        let mut risk = base;
        let mut reasons = base_reasons.clone();
        let mut evidence = Vec::new();

        let added_text: String = h
            .added
            .iter()
            .map(|l| l.content.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let removed_text = h.removed.join("\n");

        for sig in CONTENT_SIGNALS.iter() {
            if sig
                .re
                .as_ref()
                .is_some_and(|r| r.is_match(&added_text) || r.is_match(&removed_text))
            {
                risk += sig.points;
                reasons.push(sig.reason.to_owned());
            }
        }
        if let Some(re) = ERROR_HANDLING_RE.as_ref() {
            let rem_count = re.find_iter(&removed_text).count();
            let add_count = re.find_iter(&added_text).count();
            if rem_count > add_count {
                risk += 15;
                reasons.push("Removes error handling".to_owned());
            }
        }
        let size = h.added.len() + h.removed.len();
        if size >= 80 {
            risk += 15;
            reasons.push(format!("Large hunk ({size} changed lines)"));
        } else if size >= 30 {
            risk += 8;
            reasons.push(format!("Sizeable hunk ({size} changed lines)"));
        }

        for t in &tests {
            evidence.push(GuideEvidence {
                kind: "test".to_owned(),
                label: posix_base(t).to_owned(),
                path: t.clone(),
            });
        }
        if category == GUIDE_CATEGORY_CODE && is_prod_code_file(&f.filename) && tests.is_empty() {
            evidence.push(GuideEvidence {
                kind: "no_test".to_owned(),
                label: "No test changed alongside it".to_owned(),
                path: String::new(),
            });
        }

        let (n_find, worst, pts) = findings_in(comments, &f.filename, line, end_line);
        if n_find > 0 {
            let mut label = plural(n_find, "review finding");
            if !worst.is_empty() {
                label.push_str(&format!(" (worst: {worst})"));
            }
            risk += pts;
            reasons.push(format!("Flagged in review: {label}"));
            evidence.push(GuideEvidence {
                kind: "finding".to_owned(),
                label,
                path: String::new(),
            });
        }

        let n_threads = open_threads_in(threads, &f.filename, line, end_line);
        if n_threads > 0 {
            risk += 10;
            reasons.push("Open review thread".to_owned());
            evidence.push(GuideEvidence {
                kind: "thread".to_owned(),
                label: plural(n_threads, "open thread"),
                path: String::new(),
            });
        }

        if risk > 100 {
            risk = 100;
        }
        stops.push(GuideStop {
            id: format!("{}#{}", f.filename, h.index),
            path: f.filename.clone(),
            hunk: h.index,
            line,
            end_line,
            additions: h.added.len(),
            deletions: h.removed.len(),
            risk,
            level: risk_level(risk).to_owned(),
            reasons,
            evidence,
        });
    }
    stops
}

fn plural(n: usize, noun: &str) -> String {
    if n == 1 {
        format!("1 {noun}")
    } else {
        format!("{n} {noun}s")
    }
}

fn findings_in(
    comments: &[PRReviewCommentRecord],
    file: &str,
    from: i32,
    to: i32,
) -> (usize, String, i32) {
    let mut n = 0usize;
    let mut best = -1i32;
    let mut worst = String::new();
    let mut points = 0i32;
    for c in comments {
        if c.path != file || c.line < from || c.line > to {
            continue;
        }
        if matches!(c.status.to_lowercase().as_str(), "dismissed" | "submitted") {
            continue;
        }
        n += 1;
        let sev = c.severity.to_lowercase();
        let (r, w) = match sev.as_str() {
            "blocker" => (3, 30),
            "warning" => (2, 15),
            "suggestion" => (1, 5),
            "nit" => (0, 0),
            _ => (-1, 0),
        };
        points += w;
        if r > best {
            best = r;
            worst = sev;
        }
    }
    (n, worst, points.min(30))
}

fn open_threads_in(threads: &[PRReviewThreadItem], file: &str, from: i32, to: i32) -> usize {
    threads
        .iter()
        .filter(|t| t.path == file && !t.resolved && !t.outdated && t.line >= from && t.line <= to)
        .count()
}

fn covering_tests(source: &str, all: &[PRFile]) -> Vec<String> {
    let (dir, file) = posix_split(source);
    let ext = posix_ext(file);
    let stem = file.strip_suffix(&ext).unwrap_or(file);
    let mut named = Vec::new();
    let mut same_dir = Vec::new();
    for f in all {
        if f.filename == source
            || !is_test_file(&f.filename)
            || f.status.eq_ignore_ascii_case("removed")
        {
            continue;
        }
        let (tdir, tfile) = posix_split(&f.filename);
        let text = posix_ext(tfile);
        let mut tstem = tfile.strip_suffix(&text).unwrap_or(tfile);
        for suffix in ["_test", "Tests", "Test", ".test", ".spec"] {
            if let Some(stripped) = tstem.strip_suffix(suffix) {
                tstem = stripped;
            }
        }
        if tstem.eq_ignore_ascii_case(stem) {
            named.push(f.filename.clone());
        } else if tdir == dir {
            same_dir.push(f.filename.clone());
        }
    }
    named.extend(same_dir);
    named.truncate(3);
    named
}
