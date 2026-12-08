//! Repository URLs a coding persona may clone, persona slugs and work branch
//! names, ported from `server/internal/personas/repos.go`.

use std::sync::LazyLock;

use regex::Regex;
use vesper_core::error::AppError;
use vesper_core::secretscan::detect_secret;
use vesper_harness::gocompat::go_quote;

/// How many repositories one persona may list.
pub const MAX_REPOS: usize = 10;

const MAX_REPO_URL_LEN: usize = 500;

// The patterns are literals; a failure to compile is a programming error that
// every test would catch.
#[allow(clippy::expect_used)]
fn re(p: &str) -> Regex {
    Regex::new(p).expect("static personas regex")
}

static REPO_HOST_RE: LazyLock<Regex> =
    LazyLock::new(|| re(r"^[A-Za-z0-9]([A-Za-z0-9.-]*[A-Za-z0-9])?$"));
static REPO_PORT_RE: LazyLock<Regex> = LazyLock::new(|| re(r"^[0-9]{1,5}$"));
static REPO_USER_RE: LazyLock<Regex> = LazyLock::new(|| re(r"^[A-Za-z0-9_][A-Za-z0-9._-]*$"));
static REPO_PATH_RE: LazyLock<Regex> = LazyLock::new(|| re(r"^[A-Za-z0-9._~/-]+$"));
static URL_SCHEME_RE: LazyLock<Regex> = LazyLock::new(|| re(r"^[A-Za-z][A-Za-z0-9+.-]*:"));
static NON_SLUG: LazyLock<Regex> = LazyLock::new(|| re(r"[^a-z0-9]+"));

fn bad(msg: impl Into<String>) -> AppError {
    AppError::invalid("repos", msg)
}

const USE_SUPPORTED: &str = "use an https://, ssh:// or git@host:owner/repo repository URL";

/// Validates a repository URL a coding persona may clone and returns its
/// canonical form (trimmed, no trailing slash, lower-case scheme and host).
/// The URL ends up in a `git clone` command line and, for a coding chat, is
/// cloned with the workspace's git credentials, so only plain https, ssh and
/// scp-style remotes are accepted: nothing git would read as an option
/// (leading `-`), a remote helper (`ext::`), a local path or `file:` URL, and
/// no credentials in the URL (those belong in Settings secrets).
pub fn normalize_repo_url(raw: &str) -> Result<String, AppError> {
    let s = raw.trim();
    if s.is_empty() {
        return Err(bad("a repository URL can't be empty"));
    }
    if s.len() > MAX_REPO_URL_LEN {
        return Err(bad(format!(
            "a repository URL must be at most {MAX_REPO_URL_LEN} characters"
        )));
    }
    if s.starts_with('-') {
        return Err(bad(format!("{} isn't a repository URL", go_quote(s))));
    }
    if s.chars().any(|r| r.is_whitespace() || r.is_control()) {
        return Err(bad(
            "a repository URL can't contain spaces or control characters",
        ));
    }
    if s.contains("::") {
        return Err(bad(format!(
            "{} isn't a supported repository URL",
            go_quote(s)
        )));
    }
    if s.contains(['?', '#']) {
        return Err(bad("a repository URL can't have a query or fragment"));
    }
    let s = s.trim_end_matches('/');

    let (scheme, user, host, port, path): (String, &str, &str, &str, &str);
    if let Some((sch, rest)) = s.split_once("://") {
        scheme = sch.to_lowercase();
        if scheme != "https" && scheme != "ssh" {
            return Err(bad(USE_SUPPORTED));
        }
        let Some((mut authority, p)) = rest.split_once('/') else {
            return Err(bad("a repository URL needs an owner and repository name"));
        };
        path = p;
        let mut u = "";
        if let Some((name, h)) = authority.split_once('@') {
            if scheme == "https" {
                return Err(bad(
                    "don't put credentials in the URL: store a git token under Settings secrets instead",
                ));
            }
            u = name;
            authority = h;
        } else if scheme == "ssh" {
            return Err(bad(
                "an ssh:// URL needs a user, like ssh://git@host/owner/repo",
            ));
        }
        user = u;
        let (h, pt) = authority.split_once(':').unwrap_or((authority, ""));
        host = h;
        port = pt;
        if authority.contains(':') && !REPO_PORT_RE.is_match(port) {
            return Err(bad(format!("{} isn't a valid port", go_quote(port))));
        }
    } else if URL_SCHEME_RE.is_match(s) {
        // host:path, mailto:, … (an scp remote has user@ first)
        return Err(bad(USE_SUPPORTED));
    } else {
        // scp form user@host:path
        let (Some(at), Some(colon)) = (s.find('@'), s.find(':')) else {
            return Err(bad(USE_SUPPORTED));
        };
        if at < 1 || colon < at {
            return Err(bad(USE_SUPPORTED));
        }
        scheme = "scp".to_owned();
        user = &s[..at];
        host = &s[at + 1..colon];
        port = "";
        path = &s[colon + 1..];
    }
    if scheme != "https" && !REPO_USER_RE.is_match(user) {
        return Err(bad(format!("{} isn't a valid ssh user", go_quote(user))));
    }
    if !REPO_HOST_RE.is_match(host) {
        return Err(bad(format!("{} isn't a valid host", go_quote(host))));
    }
    if !REPO_PATH_RE.is_match(path) {
        return Err(bad(
            "the repository path may only use letters, digits and . _ ~ / -",
        ));
    }
    let segs: Vec<&str> = path.split('/').collect();
    if segs.len() < 2 {
        return Err(bad("a repository URL needs an owner and repository name"));
    }
    if let Some(seg) = segs
        .iter()
        .find(|seg| seg.is_empty() || **seg == "." || **seg == ".." || seg.starts_with('-'))
    {
        return Err(bad(format!(
            "the repository path has an invalid segment {}",
            go_quote(seg)
        )));
    }
    if segs
        .last()
        .is_some_and(|last| last.strip_suffix(".git").unwrap_or(last).is_empty())
    {
        return Err(bad("a repository URL needs a repository name"));
    }
    if scheme != "https"
        && (host.to_lowercase() != "github.com" || (!port.is_empty() && port != "22"))
    {
        return Err(bad(
            "SSH repositories are supported on github.com only; use an https URL for other hosts (public repositories only)",
        ));
    }
    let kind = detect_secret(&[s]);
    if !kind.is_empty() {
        return Err(bad(format!("looks like it contains a {kind}; remove it")));
    }
    let mut host = host.to_lowercase();
    match scheme.as_str() {
        "https" | "ssh" => {
            if !port.is_empty() {
                host = format!("{host}:{port}");
            }
            if scheme == "https" {
                Ok(format!("https://{host}/{path}"))
            } else {
                Ok(format!("ssh://{user}@{host}/{path}"))
            }
        }
        _ => Ok(format!("{user}@{host}:{path}")),
    }
}

/// Normalizes a persona's repository list, dropping duplicates (after
/// normalization) and keeping the first-given order, which makes the first
/// the default for new chats.
pub fn normalize_repos<S: AsRef<str>>(input: &[S]) -> Result<Vec<String>, AppError> {
    let mut out: Vec<String> = Vec::with_capacity(input.len());
    for raw in input {
        let u = normalize_repo_url(raw.as_ref())?;
        if !out.contains(&u) {
            out.push(u);
        }
    }
    if out.len() > MAX_REPOS {
        return Err(bad(format!(
            "a persona can list at most {MAX_REPOS} repositories"
        )));
    }
    Ok(out)
}

/// Lower-cases a persona's name to `[a-z0-9-]` for branch names and git
/// author emails: runs of other characters collapse to one dash, at most 30
/// characters, "persona" when nothing is left.
pub fn slug(name: &str) -> String {
    let lowered = name.to_lowercase();
    let replaced = NON_SLUG.replace_all(&lowered, "-");
    let mut s = replaced.trim_matches('-');
    // Only ASCII is left, so byte slicing is safe.
    if s.len() > 30 {
        s = s[..30].trim_matches('-');
    }
    if s.is_empty() {
        "persona".to_owned()
    } else {
        s.to_owned()
    }
}

/// The kinds of change a coding chat's branch may be named for, as its first
/// path segment: `feat/add-search`, `fix/login-redirect`.
pub const BRANCH_TYPES: [&str; 10] = [
    "feat", "fix", "chore", "docs", "refactor", "test", "perf", "build", "ci", "style",
];

/// How many branches one coding chat keeps track of.
pub const MAX_WORK_BRANCHES: usize = 50;

const MAX_WORK_BRANCH_LEN: usize = 80;

/// Matches a branch a coding chat may create: a branch type, a slash and a
/// lower-case kebab-case description. It is a POSIX extended regular
/// expression too, so the workspace's pre-push hook checks the same.
pub static WORK_BRANCH_PATTERN: LazyLock<String> =
    LazyLock::new(|| format!("^({})/[a-z0-9]+([-._][a-z0-9]+)*$", BRANCH_TYPES.join("|")));

static WORK_BRANCH_RE: LazyLock<Regex> = LazyLock::new(|| re(&WORK_BRANCH_PATTERN));

/// Whether `name` is a branch a coding chat may create.
pub fn valid_work_branch(name: &str) -> bool {
    name.len() <= MAX_WORK_BRANCH_LEN && WORK_BRANCH_RE.is_match(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn personas_normalize_repo_url() {
        let ok = [
            ("https://github.com/a/b", "https://github.com/a/b"),
            (
                "  HTTPS://GitHub.com/A/B.git/ ",
                "https://github.com/A/B.git",
            ),
            (
                "https://github.com:8443/a/b.git",
                "https://github.com:8443/a/b.git",
            ),
            (
                "https://gitlab.example.com/g/sub/r",
                "https://gitlab.example.com/g/sub/r",
            ),
            ("git@github.com:a/b.git", "git@github.com:a/b.git"),
            ("git@GitHub.com:a/b", "git@github.com:a/b"),
            ("ssh://git@github.com:22/a/b", "ssh://git@github.com:22/a/b"),
            (
                "SSH://git@github.com/a/b.git",
                "ssh://git@github.com/a/b.git",
            ),
            (
                "https://github.com/a/b..c/d_e~f.g",
                "https://github.com/a/b..c/d_e~f.g",
            ),
        ];
        for (input, want) in ok {
            assert_eq!(normalize_repo_url(input).unwrap(), want, "{input:?}");
        }
        let long = format!("https://github.com/{}/b", "a".repeat(500));
        let bad_urls = [
            "",
            "   ",
            "-uhttps://x",
            "--upload-pack=touch",
            "-oProxyCommand=x@y:a/b",
            "ext::sh -c touch",
            "ext::sh",
            "fd::3/a",
            "https://github.com/a::b",
            "file:///etc",
            "file:///etc/passwd/x",
            "git://github.com/a/b",
            "http://github.com/a/b",
            "/tmp/repo",
            "./repo",
            "../repo",
            "~/repo",
            "repo",
            "a/b",
            "github.com:a/b",
            "ftp://github.com/a/b",
            "https://u:t@github.com/a/b",
            "https://user@github.com/a/b",
            "https://github.com/a/b?x=1",
            "https://github.com/a/b#frag",
            "https://github.com/a",
            "https://github.com",
            "https://github.com/",
            "https://github.com//b",
            "https://github.com/a/../b",
            "https://github.com/./b",
            "https://github.com/a/.git",
            "https://github.com/-a/b",
            "https://github.com/a/b c",
            "https://github.com/a\n/b",
            "https://github.com/a/\tb",
            "https://github.com/a/b%2e",
            "https://github.com/a/b;rm",
            "https://github.com/a/$(x)",
            "https://-evil.com/a/b",
            "https://exa mple.com/a/b",
            "https://host:abc/a/b",
            "https://host:/a/b",
            "ssh://github.com/a/b",
            "ssh://-oProxy@github.com/a/b",
            "ssh://git@/a/b",
            "git@gitlab.com:a/b",
            "ssh://git@example.com/a/b",
            "git@github.com.evil.io:a/b",
            "ssh://git@github.com:2222/a/b",
            "git@github.com:a",
            "git@github.com:/a/b",
            "git@github.com:a/../b",
            "@github.com:a/b",
            "git@:a/b",
            long.as_str(),
            // Split so the repository secret scanner doesn't flag this fake token.
            concat!(
                "https://github.com/a/ghp",
                "_abcdefghijklmnopqrstuvwxyz0123456789"
            ),
        ];
        for input in bad_urls {
            match normalize_repo_url(input) {
                Err(AppError::Invalid { field, .. }) if field == "repos" => {}
                other => panic!(
                    "normalize_repo_url({input:?}) = {other:?}; want a repos validation error"
                ),
            }
        }
        let err = normalize_repo_url("git@gitlab.com:a/b")
            .unwrap_err()
            .to_string();
        assert!(err.contains("SSH repositories are supported on github.com only; use an https URL for other hosts (public repositories only)"), "{err}");
        let err = normalize_repo_url("https://u:t@github.com/a/b")
            .unwrap_err()
            .to_string();
        assert!(err.contains("Settings secrets"), "{err}");
    }

    #[test]
    fn personas_normalize_repos() {
        let got = normalize_repos(&[
            "https://GitHub.com/a/b",
            "https://github.com/a/b/",
            "git@github.com:a/c",
        ])
        .unwrap();
        assert_eq!(got, ["https://github.com/a/b", "git@github.com:a/c"]);
        assert!(normalize_repos::<&str>(&[]).unwrap().is_empty());
        let many: Vec<String> = (0..11u8)
            .map(|i| format!("https://github.com/a/r{}", char::from(b'a' + i)))
            .collect();
        assert!(normalize_repos(&many).is_err(), "11 repos accepted");
        assert_eq!(normalize_repos(&many[..10]).unwrap().len(), 10);
    }

    #[test]
    fn personas_valid_work_branch() {
        for ok in [
            "feat/add-search",
            "fix/login-redirect",
            "chore/bump-go-1.25",
            "docs/readme",
            "refactor/chat_caps",
        ] {
            assert!(valid_work_branch(ok), "{ok:?} rejected");
        }
        let long = format!("feat/{}", "a".repeat(80));
        for bad in [
            "",
            "main",
            "feat",
            "feat/",
            "feature/x",
            "Feat/x",
            "feat/Add",
            "feat/a..b",
            "feat/a/b",
            "feat/-x",
            "feat/x-",
            "feat/x.lock.",
            "vesper/pair-1234",
            long.as_str(),
        ] {
            assert!(!valid_work_branch(bad), "{bad:?} accepted");
        }
    }

    #[test]
    fn personas_slug() {
        assert_eq!(slug("Maya's Helper!"), "maya-s-helper");
        assert_eq!(slug("¡¡!!"), "persona");
        assert_eq!(slug(&"ab ".repeat(20)), "ab-ab-ab-ab-ab-ab-ab-ab-ab-ab");
    }
}
