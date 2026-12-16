//! Credential files that must never be committed, checkpointed, pushed or
//! shown in a review diff.
//!
//! A turn's harness logins are written at fixed paths under the checkout
//! ([`HARNESS_LOGIN_FILES`]), but a symlinked directory (`.claude -> docs`)
//! or a copy made by the agent can put the same credential anywhere. So
//! every check matches with [`is_login_file`], which accepts a credential
//! file at any depth, case-insensitively, including backup copies
//! (`.bak`, `.orig`, `~`, …). One pattern ([`LOGIN_FILE_ERE`]) serves Rust,
//! shell (`grep -iE`) and Python (`re.I`) so all checks agree.

use std::sync::LazyLock;

use regex::Regex;

/// Harness login files a turn may write at the checkout root, relative to it.
/// They hold live credentials, so they are never committed or checkpointed.
/// [`is_login_file`] matches each of them (and much more).
pub const HARNESS_LOGIN_FILES: &[&str] = &[
    ".claude/.credentials.json",
    ".codex/auth.json",
    ".gemini/oauth_creds.json",
    ".gemini/antigravity-cli/oauth_creds.bin",
    ".config/gcloud/application_default_credentials.json",
];

/// Harness login files under `$HOME` that a contained (sandboxed host) run
/// gets a copy of in its own home, and that are synced back after the turn.
/// Only the logins themselves: never harness config (hooks, MCP servers,
/// settings), which unsandboxed runs read. On macOS, Claude Code and
/// Antigravity keep their logins in the Keychain instead (see the node's
/// `contained::KEYCHAIN_LOGINS`).
pub const HOME_LOGIN_FILES: &[&str] = &[
    ".claude/.credentials.json",
    ".codex/auth.json",
    ".gemini/oauth_creds.json",
    ".gemini/google_accounts.json",
    ".gemini/antigravity-cli/oauth_creds.bin",
];

/// A POSIX extended regular expression matching a repository-relative path
/// (`/`-separated, no leading `/`) of a credential file. Match it
/// case-insensitively: Rust prefixes `(?i)`, shell uses `grep -iE`, Python
/// `re.I`. It only uses syntax all three agree on.
///
/// Covered, at any depth: Claude (`.claude/.credentials.json`,
/// `.credentials.json`, `.claude.json`), Codex (`.codex/auth.json`), Gemini
/// and Antigravity login state (credential-named files in `.gemini/` and
/// `.antigravity/`, and everything in the home-only `.gemini/antigravity-cli/`,
/// `.config/antigravity/` and `.local/share/antigravity/` directories the
/// Antigravity login bundle reads), gcloud, `.netrc`/`_netrc`,
/// `.git-credentials`, the GitHub CLI's `.config/gh/hosts.yml` and SSH keys
/// (`.ssh/id_*`). A trailing `.bak`, `.backup`, `.orig`, `.old`, `.tmp`
/// (optionally numbered) or `~` is ignored.
pub const LOGIN_FILE_ERE: &str = concat!(
    "(^|/)(",
    r"\.credentials\.json",
    r"|\.claude\.json",
    r"|\.codex/auth\.json",
    r"|\.gemini/(antigravity-cli/.+|[^/]*(oauth|cred|token|secret|account)[^/]*)",
    r"|\.antigravity/[^/]*(oauth|cred|token|secret|account)[^/]*",
    r"|\.config/antigravity/.+",
    r"|\.local/share/antigravity/.+",
    r"|\.config/gcloud/(credentials\.db|access_tokens\.db|legacy_credentials/.+)",
    r"|application_default_credentials\.json",
    r"|\.netrc",
    r"|_netrc",
    r"|\.git-credentials",
    r"|\.config/gh/hosts\.yml",
    r"|\.ssh/id_[^/]*",
    r")(\.(bak|backup|orig|old|tmp)(\.[0-9]+)?|~)*$",
);

/// `.git/info/exclude` patterns for the credential files, so the agent's own
/// `git add -A` skips them. Advisory only (a repository `.gitignore`
/// negation overrides it): every host-side check uses [`is_login_file`].
pub const LOGIN_EXCLUDE_PATTERNS: &[&str] = &[
    "**/.credentials.json*",
    "**/.claude.json*",
    "**/.codex/auth.json*",
    "**/.gemini/antigravity-cli/",
    "**/.gemini/*oauth*",
    "**/.gemini/*cred*",
    "**/.gemini/*token*",
    "**/.gemini/*secret*",
    "**/.gemini/*account*",
    "**/.antigravity/*oauth*",
    "**/.antigravity/*cred*",
    "**/.antigravity/*token*",
    "**/.antigravity/*secret*",
    "**/.config/antigravity/",
    "**/.local/share/antigravity/",
    "**/.config/gcloud/credentials.db*",
    "**/.config/gcloud/access_tokens.db*",
    "**/.config/gcloud/legacy_credentials/",
    "**/application_default_credentials.json*",
    "**/.netrc*",
    "**/_netrc*",
    "**/.git-credentials*",
    "**/.config/gh/hosts.yml*",
    "**/.ssh/id_*",
];

// The pattern is a compile-time constant and every test below compiles it, so
// a bad edit fails `cargo test` long before it could panic in production.
#[allow(clippy::expect_used)]
static LOGIN_FILE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!("(?i){LOGIN_FILE_ERE}")).expect("LOGIN_FILE_ERE compiles")
});

/// Whether `path` (relative to a checkout, `/`- or `\`-separated, leading
/// `./` or `/` allowed) names a credential file. See [`LOGIN_FILE_ERE`].
#[must_use]
pub fn is_login_file(path: &str) -> bool {
    let normalized = path.replace('\\', "/");
    let trimmed = normalized.trim_start_matches("./").trim_start_matches('/');
    LOGIN_FILE_RE.is_match(trimmed)
}

/// The paths among `paths` that [`is_login_file`] matches, in order.
pub fn login_files_in<'a, I>(paths: I) -> Vec<&'a str>
where
    I: IntoIterator<Item = &'a str>,
{
    paths.into_iter().filter(|p| is_login_file(p)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOGINS: &[&str] = &[
        ".claude/.credentials.json",
        "docs/.credentials.json",
        "a/b/c/.Claude/.CREDENTIALS.JSON",
        ".credentials.json.bak",
        ".credentials.json~",
        ".credentials.json.orig",
        ".claude.json",
        "home/.claude.json.backup.1712",
        ".codex/auth.json",
        "nested/.codex/auth.json.old",
        ".gemini/oauth_creds.json",
        ".gemini/google_accounts.json",
        ".gemini/mcp-oauth-tokens.json",
        ".gemini/antigravity-cli/oauth_creds.bin",
        ".gemini/antigravity-cli/anything",
        ".antigravity/token.json",
        ".config/antigravity/oauth_creds.json",
        ".config/antigravity/plugin-secrets.json",
        ".config/antigravity/bin",
        ".local/share/antigravity/token.bin",
        ".config/gcloud/application_default_credentials.json",
        "x/application_default_credentials.json",
        ".config/gcloud/credentials.db",
        ".config/gcloud/legacy_credentials/me@x/adc.json",
        ".netrc",
        "sub/_netrc",
        ".git-credentials",
        ".config/gh/hosts.yml",
        ".ssh/id_rsa",
        "deep/.ssh/id_ed25519",
        "./.codex/auth.json",
        "/docs/.credentials.json",
    ];

    const NOT_LOGINS: &[&str] = &[
        "README.md",
        ".claude/settings.json",
        ".claude/commands/review.md",
        ".codex/config.toml",
        "auth.json",
        "codex/auth.json",
        ".gemini/settings.json",
        ".gemini/commands/tokenize/run.toml",
        "GEMINI.md",
        ".antigravity/settings.json",
        ".config/gcloud/configurations/config_default",
        ".ssh/known_hosts",
        ".ssh/config",
        "src/credentials.json",
        "src/netrc.rs",
        "docs/.credentials.json.md",
        ".github/workflows/ci.yml",
    ];

    #[test]
    fn matches_credentials_at_any_depth_and_case() {
        for path in LOGINS {
            assert!(is_login_file(path), "{path} should match");
        }
        for path in NOT_LOGINS {
            assert!(!is_login_file(path), "{path} should not match");
        }
    }

    #[test]
    fn every_harness_login_file_matches() {
        for path in HARNESS_LOGIN_FILES {
            assert!(is_login_file(path), "{path}");
        }
    }

    /// A contained run on a host gets each harness's own login file, or
    /// that harness has no login there (Antigravity on Linux once did).
    #[test]
    fn home_logins_cover_every_harness_login_file() {
        for path in HOME_LOGIN_FILES {
            assert!(is_login_file(path), "{path}");
        }
        for path in HARNESS_LOGIN_FILES.iter().filter(|p| {
            [".claude/", ".codex/", ".gemini/"]
                .iter()
                .any(|d| p.starts_with(d))
        }) {
            assert!(HOME_LOGIN_FILES.contains(path), "{path} is not seeded");
        }
    }

    #[test]
    fn exclude_patterns_cover_the_harness_files() {
        for pattern in LOGIN_EXCLUDE_PATTERNS {
            assert!(pattern.starts_with("**/"), "{pattern}");
        }
    }

    #[test]
    fn login_files_in_keeps_only_matches() {
        assert_eq!(
            login_files_in(["a.rs", ".codex/auth.json", "x/.netrc"]),
            vec![".codex/auth.json", "x/.netrc"]
        );
    }

    // The same pattern, run through `grep -iE` as the push scripts do,
    // agrees with the Rust matcher.
    #[test]
    fn grep_agrees_with_the_rust_matcher() {
        use std::io::Write;
        use std::process::{Command, Stdio};
        let mut child = match Command::new("grep")
            .args(["-aiE", LOGIN_FILE_ERE])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
        {
            Ok(c) => c,
            Err(_) => return,
        };
        let input: String = LOGINS
            .iter()
            .chain(NOT_LOGINS)
            .filter(|p| !p.starts_with("./") && !p.starts_with('/'))
            .map(|p| format!("{p}\n"))
            .collect();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        let out = child.wait_with_output().unwrap();
        let matched: Vec<&str> = std::str::from_utf8(&out.stdout).unwrap().lines().collect();
        for line in input.lines() {
            assert_eq!(matched.contains(&line), is_login_file(line), "{line}");
        }
    }
}
