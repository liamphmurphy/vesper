//! Live progress of a running PR-gate command.
//!
//! Ported from `server/internal/runner/stream_progress.go`: a tracker that
//! observes redacted stdout/stderr lines, extracts deterministic progress
//! counts and active targets for common toolchains (Go, Swift, Xcode, Nix,
//! Cargo, JS) and keeps a bounded rolling tail. The Go test file's
//! `captureProcessStreaming` and `prGateEventPayload` tests belong to other
//! Go files and are not part of this port.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use chrono::{DateTime, Utc};
use regex::Regex;

use super::outbox::path_base;

pub const PR_GATE_LIVE_PROGRESS_INTERVAL: Duration = Duration::from_millis(1500);
pub const PR_GATE_STAGING_REPORT_INTERVAL: Duration = Duration::from_secs(3);
pub const PR_GATE_LIVE_TAIL_MAX_LINES: usize = 80;
pub const PR_GATE_STAGING_TAIL_MAX_LINES: usize = 8;
pub const PR_GATE_TAIL_LINE_MAX_RUNES: usize = 240;
pub const PR_GATE_TAIL_MAX_BYTES: usize = 8 * 1024;

// Go's `\s` and `\S` are ASCII-only; the patterns spell the classes out.
const WS: &str = r"[\t\n\x0c\r ]";
const NWS: &str = r"[^\t\n\x0c\r ]";

struct Patterns {
    ansi_csi: Regex,
    ansi_osc: Regex,
    bracket_step: Regex,
    go_pkg_result: Regex,
    go_run_test: Regex,
    swift_test_done: Regex,
    xctest_done: Regex,
    xcode_step: Regex,
    nix_progress: Regex,
    nix_path: Regex,
    cargo_compile: Regex,
    js_test_file: Regex,
}

#[allow(clippy::expect_used)]
fn re(pattern: &str) -> Regex {
    Regex::new(pattern).expect("static stream_progress regex")
}

static PATTERNS: LazyLock<Patterns> = LazyLock::new(|| Patterns {
    ansi_csi: re(r"\x1b\[[0-9;?]*[ -/]*[@-~]"),
    ansi_osc: re(r"\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)"),
    bracket_step: re(&format!(r"^\[([0-9]+){WS}*/{WS}*([0-9]+)\](?:{WS}+(.*))?$")),
    go_pkg_result: re(&format!(r"^(ok|\?|FAIL){WS}+({NWS}+)")),
    go_run_test: re(&format!(r"^=== RUN{WS}+({NWS}+)")),
    swift_test_done: re(&format!(r#"^(?:✔|✘|◇){WS}+(?:Test|Suite){WS}+"([^"]+)""#)),
    xctest_done: re(r"^Test Case '-\[([^\]]+)\]' (passed|failed)"),
    xcode_step: re(&format!(
        r"^(?:SwiftCompile|CompileSwift|CompileC|Ld|CodeSign|PhaseScriptExecution){WS}+(.+)$"
    )),
    nix_progress: re(&format!(r"\[([0-9]+)/([0-9]+){WS}+(?:built|copied)")),
    nix_path: re(&format!(
        r"^(?:copying path|building){WS}+'(/nix/store/[^']+)'"
    )),
    cargo_compile: re(&format!(r"^Compiling{WS}+({NWS}+{WS}+v{NWS}+)")),
    js_test_file: re(&format!(r"^(?:PASS|FAIL|✓|×){WS}+({NWS}+)")),
});

/// Removes ANSI escape sequences and control characters; any other whitespace
/// becomes a space (tabs stay).
pub fn strip_ansi(s: &str) -> String {
    let p = &*PATTERNS;
    let s = p.ansi_osc.replace_all(s, "");
    let s = p.ansi_csi.replace_all(&s, "");
    s.chars()
        .filter_map(|r| {
            if r == '\t' {
                Some(r)
            } else if r.is_whitespace() {
                Some(' ')
            } else if r >= ' ' && r != '\x7f' {
                Some(r)
            } else {
                None
            }
        })
        .collect()
}

/// Removes secret values from text shown to people (`redact` in
/// `runner_lifecycle.go`).
pub fn redact(s: &str, env: &HashMap<String, String>) -> String {
    let mut s = s.to_string();
    for v in env.values() {
        if v.len() >= 6 {
            s = s.replace(v.as_str(), "[redacted]");
        }
    }
    s
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandProgressSnapshot {
    pub started_at: DateTime<Utc>,
    pub last_output_at: DateTime<Utc>,
    pub progress_label: String,
    pub progress_done: i64,
    pub progress_total: i64,
    pub active_detail: String,
    pub tail_lines: Vec<String>,
    pub tail_total_lines: usize,
}

#[derive(Default)]
struct State {
    started_at: DateTime<Utc>,
    last_output_at: DateTime<Utc>,
    dirty: bool,

    tail: Vec<String>,
    total_lines: usize,

    reading_go_pkg_list: bool,
    go_remaining: Vec<String>,
    go_done: i64,
    go_total: i64,
    go_active_test: String,

    swift_building: bool,
    swift_build_done: i64,
    swift_build_total: i64,
    swift_build_action: String,
    swift_tests_done: i64,
    swift_last_test: String,

    xcode_steps: i64,
    xcode_last_target: String,

    nix_done: i64,
    nix_total: i64,
    nix_active: String,

    generic_done: i64,
    generic_total: i64,
    generic_active: String,
}

/// Observes redacted stdout/stderr lines from a running gate command.
pub struct LiveCommandTracker {
    env: HashMap<String, String>,
    now_fn: Box<dyn Fn() -> DateTime<Utc> + Send + Sync>,
    state: Mutex<State>,
}

impl LiveCommandTracker {
    pub fn new(env: HashMap<String, String>) -> Self {
        Self::with_clock(env, Utc::now)
    }

    pub fn with_clock(
        env: HashMap<String, String>,
        now_fn: impl Fn() -> DateTime<Utc> + Send + Sync + 'static,
    ) -> Self {
        let now = now_fn();
        Self {
            env,
            now_fn: Box::new(now_fn),
            state: Mutex::new(State {
                started_at: now,
                last_output_at: now,
                ..State::default()
            }),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn observe_line(&self, raw: &str) {
        let clean_raw = strip_ansi(&redact(raw, &self.env));
        let trimmed = clean_raw.trim();

        let mut t = self.lock();
        t.last_output_at = (self.now_fn)();
        t.dirty = true;
        if trimmed.is_empty() {
            return;
        }
        let mut line = trimmed.to_string();
        if line.chars().count() > PR_GATE_TAIL_LINE_MAX_RUNES {
            line = line
                .chars()
                .take(PR_GATE_TAIL_LINE_MAX_RUNES - 1)
                .collect::<String>()
                + "…";
        }
        t.tail.push(line);
        if t.tail.len() > PR_GATE_LIVE_TAIL_MAX_LINES {
            let cut = t.tail.len() - PR_GATE_LIVE_TAIL_MAX_LINES;
            t.tail.drain(..cut);
        }
        t.total_lines += 1;
        t.parse_progress(trimmed, &clean_raw);
    }

    /// Reports whether anything was observed since the last call.
    pub fn consume_dirty(&self) -> bool {
        let mut t = self.lock();
        std::mem::take(&mut t.dirty)
    }

    pub fn snapshot(&self, max_tail: usize) -> CommandProgressSnapshot {
        let t = self.lock();
        let (label, done, total, detail) = t.summary();
        CommandProgressSnapshot {
            started_at: t.started_at,
            last_output_at: t.last_output_at,
            progress_label: label,
            progress_done: done,
            progress_total: total,
            active_detail: detail,
            tail_lines: clip_tail_lines(&t.tail, max_tail, PR_GATE_TAIL_MAX_BYTES),
            tail_total_lines: t.total_lines,
        }
    }
}

fn atoi(s: &str) -> Option<i64> {
    s.parse::<i64>().ok()
}

impl State {
    fn parse_progress(&mut self, trimmed: &str, clean_raw: &str) {
        let p = &*PATTERNS;
        // 1. Go test package list printed by scripts/test-server-changed.sh:
        //    Testing Go packages:
        //      ./internal/runner
        if trimmed == "Testing Go packages:" {
            self.reading_go_pkg_list = true;
            return;
        }
        if self.reading_go_pkg_list {
            if clean_raw.starts_with("  ./") || clean_raw.starts_with("\t./") {
                let pkg = short_go_pkg(trimmed);
                if !pkg.is_empty() {
                    self.go_remaining.push(pkg);
                    self.go_total += 1;
                }
                return;
            }
            self.reading_go_pkg_list = false;
        }

        // 2. Standard `go test` package completion line: ok / ? / FAIL <importpath>
        if let Some(m) = p.go_pkg_result.captures(trimmed)
            && (m[2].contains('/') || m[2].starts_with('.'))
        {
            self.go_done += 1;
            let short = short_go_pkg(&m[2]);
            self.remove_go_remaining(&short);
            if self.go_total > 0 && self.go_done > self.go_total {
                self.go_total = self.go_done;
            }
            return;
        }
        if let Some(m) = p.go_run_test.captures(trimmed) {
            self.go_active_test = m[1].to_string();
            return;
        }

        // 3. Swift build / generic [n/m] progress lines (including Swift 6.2
        //    thin-space `[9 / 36] VesperCore`).
        if trimmed.starts_with("Building for ") && trimmed.ends_with("...") {
            self.swift_building = true;
            return;
        }
        if let Some(m) = p.bracket_step.captures(trimmed)
            && let (Some(done), Some(total)) = (atoi(&m[1]), atoi(&m[2]))
            && total > 0
            && done <= total
        {
            let action = m.get(3).map_or("", |a| a.as_str()).trim();
            let lower = action.to_lowercase();
            if self.swift_building
                || ["compiling", "linking", "swift", "emitting", "building"]
                    .iter()
                    .any(|k| lower.contains(k))
            {
                self.swift_building = true;
                self.swift_build_done = done;
                self.swift_build_total = total;
                if !action.is_empty() {
                    self.swift_build_action = clip_detail(action, 76);
                }
                return;
            }
            self.generic_done = done;
            self.generic_total = total;
            if !action.is_empty() {
                self.generic_active = clip_detail(action, 76);
            }
            return;
        }

        // 4. Swift Testing & XCTest progress lines.
        if let Some(m) = p.swift_test_done.captures(trimmed) {
            if trimmed.starts_with('✔') || trimmed.starts_with('✘') {
                self.swift_tests_done += 1;
            }
            self.swift_last_test = clip_detail(&m[1], 72);
            return;
        }
        if let Some(m) = p.xctest_done.captures(trimmed) {
            self.swift_tests_done += 1;
            self.swift_last_test = clip_detail(&m[1], 72);
            return;
        }

        // 5. Xcode / iOS Simulator compile & link lines.
        if let Some(m) = p.xcode_step.captures(trimmed) {
            self.xcode_steps += 1;
            let fields: Vec<&str> = m[1].split_whitespace().collect();
            let mut target = String::new();
            for f in fields.iter().rev() {
                if f.contains(".swift")
                    || f.contains(".m")
                    || f.contains(".c")
                    || f.starts_with('/')
                {
                    target = path_base(f);
                    break;
                }
            }
            if target.is_empty()
                && let Some(first) = fields.first()
            {
                target = (*first).to_string();
            }
            self.xcode_last_target = clip_detail(&target, 64);
            return;
        }

        // 6. Nix build / copy progress.
        if let Some(m) = p.nix_progress.captures(trimmed)
            && let (Some(done), Some(total)) = (atoi(&m[1]), atoi(&m[2]))
            && total > 0
        {
            self.nix_done = done;
            self.nix_total = total;
            return;
        }
        if let Some(m) = p.nix_path.captures(trimmed) {
            self.nix_done += 1;
            self.nix_active = short_nix_store_name(&m[1]);
            return;
        }

        // 7. Cargo / JS test files.
        if let Some(m) = p.cargo_compile.captures(trimmed) {
            self.generic_done += 1;
            self.generic_active = format!("Compiling {}", clip_detail(&m[1], 60));
            return;
        }
        if let Some(m) = p.js_test_file.captures(trimmed) {
            self.generic_done += 1;
            self.generic_active = clip_detail(&m[1], 64);
        }
    }

    fn summary(&self) -> (String, i64, i64, String) {
        if self.go_total > 0 || self.go_done > 0 {
            let label = if self.go_total > 0 {
                format!("{} / {} Go pkgs", self.go_done, self.go_total)
            } else {
                format!("{} Go pkgs", self.go_done)
            };
            let detail = if !self.go_remaining.is_empty() {
                let shown = &self.go_remaining[..self.go_remaining.len().min(2)];
                format!("In flight: {}", shown.join(" · "))
            } else if !self.go_active_test.is_empty() {
                format!("Running {}", self.go_active_test)
            } else {
                String::new()
            };
            return (label, self.go_done, self.go_total, detail);
        }
        if self.swift_tests_done > 0 {
            let label = format!("{} Swift tests", self.swift_tests_done);
            return (
                label,
                self.swift_tests_done,
                0,
                self.swift_last_test.clone(),
            );
        }
        if self.swift_build_total > 0 {
            let label = format!(
                "{} / {} Swift build",
                self.swift_build_done, self.swift_build_total
            );
            return (
                label,
                self.swift_build_done,
                self.swift_build_total,
                self.swift_build_action.clone(),
            );
        }
        if self.xcode_steps > 0 {
            let label = format!("{} iOS build steps", self.xcode_steps);
            let detail = if self.xcode_last_target.is_empty() {
                String::new()
            } else {
                format!("Compiling {}", self.xcode_last_target)
            };
            return (label, self.xcode_steps, 0, detail);
        }
        if self.nix_total > 0 || self.nix_done > 0 {
            let label = if self.nix_total > 0 {
                format!("{} / {} Nix paths", self.nix_done, self.nix_total)
            } else {
                format!("{} Nix paths", self.nix_done)
            };
            return (
                label,
                self.nix_done,
                self.nix_total,
                self.nix_active.clone(),
            );
        }
        if self.generic_total > 0 || self.generic_done > 0 {
            let label = if self.generic_total > 0 {
                format!("{} / {} steps", self.generic_done, self.generic_total)
            } else {
                format!("{} completed", self.generic_done)
            };
            return (
                label,
                self.generic_done,
                self.generic_total,
                self.generic_active.clone(),
            );
        }
        if !self.go_active_test.is_empty() {
            return (
                String::new(),
                0,
                0,
                format!("Running {}", self.go_active_test),
            );
        }
        (String::new(), 0, 0, String::new())
    }

    fn remove_go_remaining(&mut self, short: &str) {
        if short.is_empty() || self.go_remaining.is_empty() {
            return;
        }
        let pos = self.go_remaining.iter().position(|p| {
            p == short || short.ends_with(&format!("/{p}")) || p.ends_with(&format!("/{short}"))
        });
        if let Some(i) = pos {
            self.go_remaining.remove(i);
        }
    }
}

pub fn short_go_pkg(raw: &str) -> String {
    let p = raw.trim();
    let p = p.strip_prefix("./").unwrap_or(p);
    for marker in ["/internal/", "/cmd/", "/migrations"] {
        if let Some(idx) = p.find(marker) {
            return p[idx + 1..].to_string();
        }
    }
    let parts: Vec<&str> = p.split('/').collect();
    if parts.len() >= 3 && parts[0].contains('.') {
        return parts[parts.len() - 2..].join("/");
    }
    p.to_string()
}

pub fn short_nix_store_name(store_path: &str) -> String {
    let base = path_base(store_path);
    // Strip the 32-char Nix store hash prefix `<hash>-<name>`.
    if base.len() > 33
        && base.as_bytes()[32] == b'-'
        && let Some(rest) = base.get(33..)
    {
        return rest.to_string();
    }
    base
}

pub fn clip_detail(s: &str, max_runes: usize) -> String {
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.chars().count() <= max_runes {
        return s;
    }
    s.chars().take(max_runes - 1).collect::<String>() + "…"
}

/// The newest `max_lines` lines that fit within `max_bytes`.
pub fn clip_tail_lines(lines: &[String], max_lines: usize, max_bytes: usize) -> Vec<String> {
    if max_lines == 0 || lines.is_empty() {
        return Vec::new();
    }
    let start = lines.len().saturating_sub(max_lines);
    let slice = &lines[start..];
    // Keep the newest lines that fit within max_bytes.
    let mut used = 0;
    let mut keep_from = slice.len();
    for i in (0..slice.len()).rev() {
        let cost = slice[i].len() + 1;
        if used + cost > max_bytes && keep_from < slice.len() {
            break;
        }
        used += cost;
        keep_from = i;
    }
    slice[keep_from..].to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use std::sync::Arc;

    #[test]
    fn go_packages_and_in_flight() {
        let now = Arc::new(Mutex::new(
            Utc.with_ymd_and_hms(2026, 12, 5, 3, 0, 0).unwrap(),
        ));
        let clock = now.clone();
        let tracker = LiveCommandTracker::with_clock(
            HashMap::from([("GH_TOKEN".to_string(), "ghp_supersecret".to_string())]),
            move || *clock.lock().unwrap(),
        );
        let lines = [
            "Testing Go packages:",
            "  ./internal/prgates",
            "  ./internal/harness",
            "  ./internal/runner",
            "  ./internal/httpapi",
            "\x1b[32mok  \tgithub.com/liamphmurphy/vesper/server/internal/prgates\t0.812s\x1b[0m",
            "?   \tgithub.com/liamphmurphy/vesper/server/internal/harness\t[no test files]",
            "token=ghp_supersecret",
        ];
        for line in lines {
            let mut n = now.lock().unwrap();
            *n += chrono::Duration::seconds(2);
            drop(n);
            tracker.observe_line(line);
        }
        assert!(tracker.consume_dirty());
        assert!(
            !tracker.consume_dirty(),
            "consume_dirty must clear the flag"
        );
        let snap = tracker.snapshot(10);
        assert_eq!(snap.progress_label, "2 / 4 Go pkgs");
        assert_eq!((snap.progress_done, snap.progress_total), (2, 4));
        assert_eq!(
            snap.active_detail,
            "In flight: internal/runner · internal/httpapi"
        );
        assert_eq!(snap.tail_total_lines, lines.len());
        for tl in &snap.tail_lines {
            assert!(!tl.contains("ghp_supersecret"), "secret leaked: {tl:?}");
            assert!(!tl.contains("\x1b["), "ANSI leaked: {tl:?}");
        }
        assert_eq!(snap.last_output_at, *now.lock().unwrap());
    }

    #[test]
    fn swift_build_and_tests() {
        let tr = LiveCommandTracker::new(HashMap::new());
        tr.observe_line("[42/128] Compiling VesperCore ChatTurnActivity.swift");
        let snap = tr.snapshot(4);
        assert_eq!(snap.progress_label, "42 / 128 Swift build");
        assert_eq!((snap.progress_done, snap.progress_total), (42, 128));
        assert!(snap.active_detail.contains("Compiling VesperCore"));
        tr.observe_line(r#"✔ Test "folds live PR gate events" passed after 0.012 seconds."#);
        tr.observe_line("Test Case '-[VesperCoreTests.PRGatesLiveActivityTests testDecodesPushRequest]' passed (0.004 seconds).");
        let snap = tr.snapshot(4);
        assert_eq!(snap.progress_label, "2 Swift tests");
        assert_eq!(snap.progress_done, 2);
    }

    #[test]
    fn swift_62_thin_space_build_progress() {
        let tr = LiveCommandTracker::new(HashMap::new());
        tr.observe_line("Building for debugging...");
        tr.observe_line("[23\u{2009}/\u{2009}42] Vesper-product");
        let snap = tr.snapshot(4);
        assert_eq!(snap.progress_label, "23 / 42 Swift build");
        assert_eq!((snap.progress_done, snap.progress_total), (23, 42));
        assert_eq!(snap.active_detail, "Vesper-product");
    }

    #[test]
    fn xcodebuild_ios_compile() {
        let tr = LiveCommandTracker::new(HashMap::new());
        tr.observe_line("SwiftCompile normal arm64 /workspace/ios/VesperCompanion/ChatDetailView.swift (in target 'VesperCompanion')");
        tr.observe_line("SwiftCompile normal arm64 /workspace/ios/VesperCompanion/ChatActivityViews.swift (in target 'VesperCompanion')");
        let snap = tr.snapshot(4);
        assert_eq!(snap.progress_label, "2 iOS build steps");
        assert_eq!(snap.active_detail, "Compiling ChatActivityViews.swift");
    }

    #[test]
    fn nix_store_copying() {
        let tr = LiveCommandTracker::new(HashMap::new());
        tr.observe_line("[3/12 copied (14.2/52.0 MiB)]");
        tr.observe_line("copying path '/nix/store/0123456789abcdefghijklmnopqrstuv-rustc-1.85.0' from 'http://cache'");
        let snap = tr.snapshot(4);
        assert_eq!(snap.progress_label, "4 / 12 Nix paths");
        assert_eq!(snap.active_detail, "rustc-1.85.0");
    }

    #[test]
    fn cargo_js_and_tail_limits() {
        let tr = LiveCommandTracker::new(HashMap::new());
        tr.observe_line("Compiling serde v1.0.200");
        tr.observe_line("PASS web/a.test.ts");
        let snap = tr.snapshot(1);
        assert_eq!(snap.progress_label, "2 completed");
        assert_eq!(snap.active_detail, "web/a.test.ts");
        assert_eq!(snap.tail_lines, vec!["PASS web/a.test.ts".to_string()]);
        assert_eq!(clip_detail("a  b\tc", 10), "a b c");
        assert_eq!(clip_detail("abcdef", 4), "abc…");
        let long: Vec<String> = (0..10).map(|_| "x".repeat(1000)).collect();
        assert_eq!(clip_tail_lines(&long, 10, PR_GATE_TAIL_MAX_BYTES).len(), 8);
        assert_eq!(short_go_pkg("github.com/a/b/c"), "b/c");
    }
}
