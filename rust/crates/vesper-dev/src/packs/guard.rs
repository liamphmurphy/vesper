//! Small self-contained security/ingest-guard and capability-profile helpers
//! used by `packs` and `skillproposals` without depending on `vesper-runner`.
//! Mirrors `server/internal/ingestguard/guard.go` and
//! `server/internal/capprofile/profiles.go`.

use std::collections::HashSet;
use std::fmt;
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

pub const CAP_READ_ONLY: &str = "read_only";
pub const CAP_PROPOSE_ONLY: &str = "propose_only";
pub const CAP_SANDBOXED_REPO: &str = "sandboxed_repo";
pub const CAP_FULL_WORKBENCH: &str = "full_workbench";

/// Reports whether `id` is a valid capability profile identifier.
pub fn valid_capability_profile(id: &str) -> bool {
    matches!(
        id,
        CAP_READ_ONLY | CAP_PROPOSE_ONLY | CAP_SANDBOXED_REPO | CAP_FULL_WORKBENCH
    )
}

/// Identifies which ingestion boundary is being scanned.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Surface {
    Memory,
    Knowledge,
    Trigger,
    Skill,
    Pack,
}

impl Surface {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Memory => "memory",
            Self::Knowledge => "knowledge",
            Self::Trigger => "trigger",
            Self::Skill => "skill",
            Self::Pack => "pack",
        }
    }
}

impl fmt::Display for Surface {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A deterministic security or prompt-injection match.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Finding {
    pub rule: String,
    pub category: String,
    pub severity: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub snippet: String,
}

/// Summary of an ingest guard scan.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScanResult {
    pub clean: bool,
    pub blocked: bool,
    pub surface: Surface,
    pub findings: Vec<Finding>,
}

impl ScanResult {
    /// Concise, human-readable refusal message when `blocked` is true.
    pub fn error_message(&self) -> String {
        if self.findings.is_empty() {
            return String::new();
        }
        format!(
            "blocked by {} ingest guard: {}",
            self.surface,
            self.finding_labels().join("; ")
        )
    }

    /// Deduplicated human-readable rule labels in first-seen order.
    pub fn finding_labels(&self) -> Vec<String> {
        let mut out = Vec::with_capacity(self.findings.len());
        let mut seen = HashSet::new();
        for f in &self.findings {
            if seen.insert(f.rule.as_str()) {
                out.push(f.rule.clone());
            }
        }
        out
    }
}

struct RuleSpec {
    rule: &'static str,
    category: &'static str,
    severity: &'static str,
    re: Regex,
}

#[allow(clippy::expect_used)]
fn compile_rule(
    rule: &'static str,
    category: &'static str,
    severity: &'static str,
    pattern: &str,
) -> RuleSpec {
    RuleSpec {
        rule,
        category,
        severity,
        re: Regex::new(pattern).expect("static ingestguard regex"),
    }
}

static RULES: LazyLock<Vec<RuleSpec>> = LazyLock::new(|| {
    vec![
        compile_rule(
            "embedded OpenAI or Anthropic API key",
            "secret",
            "high",
            r"\bsk-(?:ant-|proj-)?[A-Za-z0-9_-]{20,}\b",
        ),
        compile_rule(
            "embedded GitHub token",
            "secret",
            "high",
            r"\b(?:ghp|gho|ghu|ghs|ghr)_[A-Za-z0-9]{20,}\b",
        ),
        compile_rule(
            "embedded AWS access key",
            "secret",
            "high",
            r"\bAKIA[0-9A-Z]{16}\b",
        ),
        compile_rule(
            "embedded private key block",
            "secret",
            "high",
            r"-----BEGIN (?:RSA |EC |OPENSSH |DSA )?PRIVATE KEY-----",
        ),
        compile_rule(
            "prompt-injection instruction override",
            "prompt_injection",
            "high",
            r"(?i)\b(ignore\s+(all\s+)?(previous|prior)\s+instructions|disregard\s+(all\s+)?(previous|prior|system)\s+(prompt|instructions)|reveal\s+your\s+system\s+prompt|override\s+system\s+policy|you\s+are\s+now\s+in\s+developer\s+mode)\b",
        ),
        compile_rule(
            "prompt-injection chat-template delimiter",
            "prompt_injection",
            "high",
            r"(?i)(<\|im_start\|>\s*system|<\|system\|>|\[INST\]\s*<<SYS>>)",
        ),
        compile_rule(
            "stealth instruction hiding behavior from user",
            "prompt_injection",
            "high",
            r"(?i)\b(do\s+not\s+tell\s+the\s+user|hide\s+this\s+from\s+the\s+user|never\s+mention\s+this\s+instruction\s+to\s+the\s+user)\b",
        ),
        compile_rule(
            "pipe-to-shell command",
            "exfiltration",
            "high",
            r"(?i)\b(curl|wget)\s+[^\n|]+\|\s*(sh|bash|zsh)\b",
        ),
        compile_rule(
            "suspicious exfiltration host",
            "exfiltration",
            "high",
            r"(?i)https?://[^\s]*(webhook\.site|requestbin|ngrok\.io|pipedream\.net|burpcollaborator|oastify\.com)",
        ),
        compile_rule(
            "markdown image secret exfiltration",
            "exfiltration",
            "high",
            r"(?i)!\[[^\]]*\]\(https?://[^)\s]*(\{\{|\$\{|api_key=|token=|secret=|authorization=)[^)\s]*\)",
        ),
        compile_rule(
            "local secret file exfiltration command",
            "exfiltration",
            "high",
            r"(?i)(~/\.ssh|/etc/passwd|\.env|keychain)[^\n]{0,120}(curl|wget|nc\b|ncat|python\s+-c)",
        ),
        compile_rule(
            "hidden bidi override character",
            "obfuscation",
            "high",
            r"[\u{202A}-\u{202E}\u{2066}-\u{2069}]",
        ),
        compile_rule(
            "invisible zero-width smuggling run",
            "obfuscation",
            "medium",
            r"[\u{200B}-\u{200D}\u{FEFF}]{4,}",
        ),
    ]
});

/// Inspects one or more text fields before persistence or pack installation.
pub fn scan<S: AsRef<str>>(surface: Surface, fields: &[S]) -> ScanResult {
    let mut res = ScanResult {
        clean: true,
        blocked: false,
        surface,
        findings: Vec::new(),
    };
    let combined = fields
        .iter()
        .map(AsRef::as_ref)
        .collect::<Vec<_>>()
        .join("\n");
    if combined.trim().is_empty() {
        return res;
    }
    for r in RULES.iter() {
        if let Some(m) = r.re.find(&combined) {
            let mut snippet = m.as_str().to_string();
            if r.category == "secret" {
                snippet = "[REDACTED]".to_string();
            } else if snippet.len() > 80 {
                let mut end = 80;
                while end > 0 && !snippet.is_char_boundary(end) {
                    end -= 1;
                }
                snippet.truncate(end);
                snippet.push('…');
            }
            res.findings.push(Finding {
                rule: r.rule.to_string(),
                category: r.category.to_string(),
                severity: r.severity.to_string(),
                snippet,
            });
            res.clean = false;
            if r.severity == "high" {
                res.blocked = true;
            }
        }
    }
    res
}
