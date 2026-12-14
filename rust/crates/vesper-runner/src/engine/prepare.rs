//! A run's secrets, setup script and turn context.
//!
//! Ported: branch names, the setup scripts, the turn wrapper, harness keys,
//! the secret plan and the env it reveals, the commit author, and the
//! `Runner` side of a turn's inputs (context files, attachments, AGENTS.md
//! section, space sources), which `turn_inputs` builds for it and for Node
//! Link's `TurnCompiler` alike.

use std::collections::HashMap;
use std::sync::LazyLock;

use futures_util::future::BoxFuture;
use regex::Regex;
use serde_json::Value;
use uuid::Uuid;
use vesper_core::auth::UserEmails;
use vesper_core::error::AppError;
use vesper_harness::agentdef::{
    HARNESS_ANTIGRAVITY, HARNESS_CLAUDE_CODE, HARNESS_CODEX, HARNESS_LOCAL, Mode, Resolved, Skill,
    mode_for,
};
use vesper_harness::login_files::HARNESS_LOGIN_FILES;

use super::backend::shell_quote;
use super::dependencies::{chat_dependency_setup_script, dependency_setup_script};
use super::execution::{Ctx, db, one};
use super::runner_lifecycle::{RunCtx, Runner};
use super::sandbox_shared::{CLAUDE_AUTH_PATH, CODEX_AUTH_PATH};
use super::turn_inputs::{TurnInputBuilder, TurnRef};
use crate::chatmodels::{
    claude_oauth_token, key_secret, parse_antigravity_auth, parse_claude_auth, parse_codex_auth,
};
use crate::repositories::{fetch_checkpoint, pre_push_hook};
use crate::runs::attachments::{MAX_CHAT_ATTACHMENT_BYTES, MAX_CHAT_ATTACHMENTS};
use crate::runs::chatrefs::ChatRefs;
use crate::runs::is_chat_purpose;
use crate::store::models::{Run, RunTurn};
use crate::store::{chat as qc, runner as qr};

/// Carries a git SSH private key into setup. It is not `GIT_SSH`, which git
/// itself reads as the path of an ssh program.
pub const SSH_KEY_ENV: &str = "VESPER_SSH_KEY";

/// Overrides where [`SSH_SETUP`] keeps the key and `known_hosts`. The microVM
/// backend points it at the run's home directory, so a key never lands in a
/// checkout that may be a folder on the person's machine; the fake backend
/// leaves it unset.
pub const SSH_DIR_ENV: &str = "VESPER_SSH_DIR";

/// A harness's Claude plan login only travels from [`Runner::secret_env`] to
/// the backend, which turns it into `~/.claude/.credentials.json`.
pub const CLAUDE_AUTH_ENV: &str = "VESPER_CLAUDE_AUTH";
pub const CLAUDE_AUTH_SCOPE_ENV: &str = "VESPER_CLAUDE_AUTH_SCOPE";
/// Likewise for `~/.codex/auth.json`.
pub const CODEX_AUTH_ENV: &str = "VESPER_CODEX_AUTH";
pub const CODEX_AUTH_SCOPE_ENV: &str = "VESPER_CODEX_AUTH_SCOPE";
/// Likewise for the credential files unpacked into `$HOME`.
pub const ANTIGRAVITY_AUTH_ENV: &str = "VESPER_ANTIGRAVITY_AUTH";
pub const ANTIGRAVITY_AUTH_SCOPE_ENV: &str = "VESPER_ANTIGRAVITY_AUTH_SCOPE";
/// A Claude OAuth token goes straight to the CLI under this name.
pub const CLAUDE_OAUTH_ENV: &str = "CLAUDE_CODE_OAUTH_TOKEN";

/// What setup prints once it has restored a checkpoint.
pub const CHECKPOINT_RECOVERED: &str = "→ recovered checkpoint";

/// The git config key the pre-push hook records each branch it lets the chat
/// create under; the runner reads it after each turn.
pub use crate::repositories::BRANCH_CONFIG as CHAT_BRANCH_CONFIG;

/// GitHub's published SSH host keys, pinned so clones never trust on first
/// use (docs.github.com: GitHub's SSH key fingerprints).
const GITHUB_HOST_KEYS: &str = "github.com ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl
github.com ecdsa-sha2-nistp256 AAAAE2VjZHNhLXNoYTItbmlzdHAyNTYAAAAIbmlzdHAyNTYAAABBBEmKSENjQEezOmxkZMy7opKgwFB9nkt5YRrYMjNuG5N87uRgg6CLrbo5wAdT/y6v0mKV0U2w0WZ2YB/++Tpockg=
";

/// Writes the pinned `known_hosts` (and the key when injected) under
/// `$VESPER_SSH_DIR`, or `.vesper-run/ssh`, which stays out of git, and points
/// git at them. Without an injected key ssh falls back to its default keys or
/// agent.
pub(crate) fn ssh_setup() -> String {
    format!(
        r#"sshdir="${{{SSH_DIR_ENV}:-$PWD/.vesper-run/ssh}}"
mkdir -p "$sshdir"
chmod 700 "$sshdir"
cat > "$sshdir/known_hosts" <<'VESPER_KNOWN_HOSTS'
{GITHUB_HOST_KEYS}VESPER_KNOWN_HOSTS
sshopts="-o UserKnownHostsFile=$sshdir/known_hosts -o StrictHostKeyChecking=yes -o HostKeyAlgorithms=ssh-ed25519,ecdsa-sha2-nistp256 -o BatchMode=yes"
if [ -n "${{{SSH_KEY_ENV}:-}}" ]; then
  (umask 077; printf '%s\n' "${SSH_KEY_ENV}" > "$sshdir/id")
  sshopts="$sshopts -i $sshdir/id -o IdentitiesOnly=yes"
fi
export GIT_SSH_COMMAND="ssh $sshopts"
"#
    )
}

/// Our files never get committed: `.vesper-run/` (and legacy `.lazyagents/`)
/// are excluded and a tracked AGENTS.md is marked skip-worktree while we write
/// our section into it.
pub(crate) const KEEP_OUR_FILES_OUT_OF_GIT: &str = r#"mkdir -p .vesper-run/context
grep -qx '.vesper-run/' .git/info/exclude 2>/dev/null || echo '.vesper-run/' >> .git/info/exclude
grep -qx '.lazyagents/' .git/info/exclude 2>/dev/null || echo '.lazyagents/' >> .git/info/exclude
if [ -f AGENTS.md ] && ! grep -qE '(vesper|lazyagents):start' AGENTS.md; then cp AGENTS.md .vesper-run/AGENTS.repo.md; fi
if git ls-files --error-unmatch AGENTS.md >/dev/null 2>&1; then git update-index --skip-worktree AGENTS.md; else grep -qx 'AGENTS.md' .git/info/exclude || echo 'AGENTS.md' >> .git/info/exclude; fi
"#;

/// Deletes harness login files an earlier build wrote at the checkout root,
/// where they sat as live tokens and failed the clean-worktree gate. One the
/// repository tracks is left alone.
pub(crate) fn remove_stray_login_files_script() -> String {
    let paths: Vec<String> = HARNESS_LOGIN_FILES.iter().map(|p| shell_quote(p)).collect();
    format!(
        "for f in {}; do if [ -f \"$f\" ] && ! git ls-files --error-unmatch -- \"$f\" >/dev/null 2>&1; then rm -f -- \"$f\"; fi; done\n",
        paths.join(" ")
    )
}

/// Points a chat's git at its credentials. The token helper is scoped to
/// github.com so it never answers for another host (a submodule, a second
/// remote the agent adds); an empty `$token` leaves it unset.
const CHAT_GIT_AUTH: &str = "if [ -n \"$token\" ]; then git config credential.https://github.com.helper \"$helper\"; fi; git config core.sshCommand \"$GIT_SSH_COMMAND\"\n";

/// Git-excludes skill files (in the repository's shared exclude file, which a
/// delegated run's worktree uses too), writes AGENTS.md (our section above the
/// repo's own) and then execs the harness, so every harness reads the same
/// instructions file.
const TURN_WRAPPER_SCRIPT: &str = r#"if [ -f .vesper-run/skills-exclude.txt ] && [ -e .git ]; then ex=$(git rev-parse --git-path info/exclude); mkdir -p "$(dirname "$ex")"; while read -r p; do grep -qxF "$p" "$ex" 2>/dev/null || echo "$p" >> "$ex"; done < .vesper-run/skills-exclude.txt; fi; cat .vesper-run/agents-section.md > AGENTS.md && if [ -f .vesper-run/AGENTS.repo.md ]; then printf '\n' >> AGENTS.md && cat .vesper-run/AGENTS.repo.md >> AGENTS.md; elif [ -f .lazyagents/AGENTS.repo.md ]; then printf '\n' >> AGENTS.md && cat .lazyagents/AGENTS.repo.md >> AGENTS.md; fi && exec "$@""#;

static NON_SLUG: LazyLock<Regex> = LazyLock::new(|| {
    // The pattern is a constant, so compiling it cannot fail.
    #[allow(clippy::unwrap_used, clippy::expect_used)]
    Regex::new("[^a-z0-9]+").expect("valid regex")
});

/// Lowercases `title` into a slug of at most 40 bytes.
fn slug(title: &str, limit: usize) -> String {
    let lower = title.to_lowercase();
    let dashed = NON_SLUG.replace_all(&lower, "-");
    let s = dashed.trim_matches('-');
    // The slug is ASCII, so cutting at a byte is always a char boundary.
    let cut = &s[..s.len().min(limit)];
    cut.trim_end_matches('-').to_string()
}

/// `<handle>/<ticket-key>-<slug>` (§6.5), at most ~60 characters.
pub fn branch_name(handle: &str, key: &str, title: &str) -> String {
    let slug = slug(title, 40);
    let mut b = format!("{handle}/{}", key.to_lowercase());
    if !slug.is_empty() {
        b.push('-');
        b.push_str(&slug);
    }
    b
}

/// The name of a delivered context file: `.vesper-run/context/<type>-<slug>`.
pub fn context_name(typ: &str, title: &str) -> String {
    let ext = if typ == "mockup" { ".svg" } else { ".md" };
    format!(".vesper-run/context/{typ}-{}{ext}", slug(title, 60))
}

/// Strips quotes so a value can sit inside a single-quoted `echo`.
fn unquoted(s: &str) -> String {
    s.replace('\'', "")
}

/// Prepares a fresh workspace (§6.5): clone the project's repo (or start an
/// empty one), create the run's branch, keep Vesper's files out of git, and
/// run the project's setup commands. The working directory is the workspace;
/// `GH_TOKEN`, when present, authenticates git and gh. A ticket in an epic is
/// cut from the epic's shared branch once it exists on origin, and from the
/// base branch before the first ticket has pushed it; a ticket whose earlier
/// run left a checkpoint starts from it while it is still on origin.
#[allow(clippy::too_many_arguments)]
pub fn setup_script_with_checkpoint(
    repo_url: &str,
    base_branch: &str,
    epic_branch: &str,
    checkpoint: &str,
    branch: &str,
    author_name: &str,
    author_email: &str,
    setup: &[String],
) -> String {
    let mut b = String::from("set -eu\n");
    // Everything is repo-local: on the fake backend this is the host, whose
    // global git config must not change.
    b.push_str("helper='!f() { echo username=x-access-token; echo \"password=$GH_TOKEN\"; }; f'\n");
    b.push_str(&ssh_setup());
    b.push_str("if [ ! -d .git ]; then\n");
    if repo_url.is_empty() {
        b.push_str("  echo '→ no repository configured for this project: starting an empty one'\n");
        b.push_str("  git init --quiet -b main .\n");
    } else {
        b.push_str(&format!("  echo '→ cloning {}'\n", unquoted(repo_url)));
        let clone_branch = if base_branch.is_empty() {
            String::new()
        } else {
            format!("--branch {} -- ", shell_quote(base_branch))
        };
        // .vesper-run/ may already exist (ssh setup on the fake backend,
        // context files), so clone beside it and move .git in.
        let dest = ".vesper-run/clone";
        let q = shell_quote(repo_url);
        b.push_str(&format!("  rm -rf {dest}\n"));
        b.push_str(&format!(
            "  if [ -n \"${{GH_TOKEN:-}}\" ]; then git -c credential.helper= -c \"credential.helper=$helper\" clone --quiet --no-checkout {clone_branch}{q} {dest}; else git clone --quiet --no-checkout {clone_branch}{q} {dest}; fi\n"
        ));
        b.push_str(&format!("  mv {dest}/.git .git\n"));
        b.push_str(&format!("  rm -rf {dest}\n"));
        b.push_str(
            "  if git rev-parse -q --verify HEAD >/dev/null 2>&1; then git reset -q --hard; fi\n",
        );
        if !epic_branch.is_empty() {
            let refspec = format!("+refs/heads/{epic_branch}:refs/remotes/origin/{epic_branch}");
            b.push_str(&format!(
                "  if git fetch --quiet origin {} 2>/dev/null; then echo '→ stacking on epic branch {e}'; git checkout -q --detach {}; else echo '→ epic branch {e} not on origin yet: starting from the base branch'; fi\n",
                shell_quote(&refspec),
                shell_quote(&format!("origin/{epic_branch}")),
                e = unquoted(epic_branch),
            ));
        }
        if !checkpoint.is_empty() {
            b.push_str(&format!(
                "  if {}; then git checkout -q --detach FETCH_HEAD; echo '{CHECKPOINT_RECOVERED} {c}'; else echo '→ checkpoint {c} is no longer on origin: starting without it'; fi\n",
                fetch_checkpoint(checkpoint),
                c = unquoted(checkpoint),
            ));
        }
    }
    b.push_str(&format!(
        "  git config user.name {}\n",
        shell_quote(author_name)
    ));
    b.push_str(&format!(
        "  git config user.email {}\n",
        shell_quote(author_email)
    ));
    b.push_str(&format!(
        "  git checkout --quiet -B {}\n",
        shell_quote(branch)
    ));
    b.push_str("fi\n");
    // Every turn, not just the first: a token or key added after the
    // workspace was created must still reach git (gh reads GH_TOKEN on its
    // own).
    b.push_str("if [ -n \"${GH_TOKEN:-}\" ]; then git config credential.helper \"$helper\"; fi\n");
    b.push_str("git config core.sshCommand \"$GIT_SSH_COMMAND\"\n");
    b.push_str(KEEP_OUR_FILES_OUT_OF_GIT);
    b.push_str(&dependency_setup_script());
    for c in setup {
        b.push_str(&format!("echo {}\n", shell_quote(&format!("→ {c}"))));
        b.push_str(c);
        b.push('\n');
    }
    b.push_str(&format!(
        "echo '→ workspace ready on branch {}'\n",
        unquoted(branch)
    ));
    b
}

/// Prepares a coding chat's workspace: the persona's repo cloned into the
/// workspace root on the remote's default branch. The persona makes its own
/// branches as changes are asked for; `branches` lists the ones the chat
/// already pushed (a plain clone fetches them, so it can check them out). Only
/// github.com over https gets the workspace's git token: the repo URL is the
/// persona owner's choice, and the token must not go to a host they picked.
pub fn chat_repo_setup_script(
    repo_url: &str,
    branches: &[String],
    author_name: &str,
    author_email: &str,
) -> String {
    let mut b = String::from("set -eu\n");
    b.push_str("helper='!f() { echo username=x-access-token; echo \"password=$GH_TOKEN\"; }; f'\n");
    b.push_str(&ssh_setup());
    // An empty value never matches the credential helper's GH_TOKEN test.
    b.push_str("token=\"${GH_TOKEN:-}\"\n");
    if !github_https(repo_url) {
        b.push_str("token=\"\"\n");
    }
    let q = shell_quote(repo_url);
    b.push_str("if [ ! -d .git ]; then\n");
    b.push_str(&format!("  echo '→ cloning {}'\n", unquoted(repo_url)));
    let dest = ".vesper-run/clone";
    b.push_str(&format!("  rm -rf {dest}\n"));
    b.push_str(&format!(
        "  if [ -n \"$token\" ]; then git -c credential.helper= -c \"credential.helper=$helper\" clone --quiet --no-checkout -- {q} {dest}; else git clone --quiet --no-checkout -- {q} {dest}; fi\n"
    ));
    b.push_str(&format!("  mv {dest}/.git .git\n"));
    b.push_str(&format!("  rm -rf {dest}\n"));
    b.push_str(
        "  if git rev-parse -q --verify HEAD >/dev/null 2>&1; then git reset -q --hard; fi\n",
    );
    b.push_str("fi\n");
    // Every turn, so a token or key added after the workspace was created
    // reaches git too, and a workspace cloned under an earlier author identity
    // commits as the current one.
    b.push_str(&format!(
        "git config user.name {}\n",
        shell_quote(author_name)
    ));
    b.push_str(&format!(
        "git config user.email {}\n",
        shell_quote(author_email)
    ));
    b.push_str(CHAT_GIT_AUTH);
    b.push_str("mkdir -p .git/hooks\n");
    b.push_str(&format!(
        "printf '%s\\n' {} > .git/hooks/pre-push\n",
        pre_push_hook(branches)
    ));
    b.push_str("chmod +x .git/hooks/pre-push\n");
    b.push_str(KEEP_OUR_FILES_OUT_OF_GIT);
    b.push_str(&remove_stray_login_files_script());
    b.push_str("mkdir -p .vesper-run/outbox\n");
    // A failed dependency check (a missing required tool) must not stop the
    // chat: the agent can still read and edit the repository. The
    // `VESPER_ENVIRONMENT=` report line is printed before the failure exit.
    b.push_str(chat_dependency_setup_script().trim_end());
    b.push_str(" || echo '→ dependency setup failed; continuing' >&2\n");
    b.push_str("echo \"→ workspace ready on branch $(git symbolic-ref --quiet --short HEAD 2>/dev/null || echo '(none)')\"\n");
    b
}

/// The wrapper every turn's harness argv starts with.
pub fn turn_wrapper() -> Vec<String> {
    vec![
        "sh".into(),
        "-c".into(),
        TURN_WRAPPER_SCRIPT.into(),
        "vesper-turn".into(),
    ]
}

/// A file delivered with a turn and listed in its ## Context.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ContextFile {
    pub path: String,
    pub body: Vec<u8>,
    /// The artifact a reference came from; nil otherwise.
    pub artifact_id: Uuid,
    /// An uploaded attachment's type; "" for generated files.
    pub content_type: String,
}

/// Turns a secret name into an env var: `db:staging` → `DB_STAGING`.
pub fn env_name(secret: &str) -> String {
    static NON_ALNUM: LazyLock<Regex> = LazyLock::new(|| {
        #[allow(clippy::unwrap_used, clippy::expect_used)]
        Regex::new("[^A-Za-z0-9]+").expect("valid regex")
    });
    NON_ALNUM
        .replace_all(secret, "_")
        .to_uppercase()
        .trim_matches('_')
        .to_string()
}

/// The API-key secret and env vars a harness authenticates with headless.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HarnessKey {
    pub secret: String,
    pub env: Vec<String>,
}

/// The API-key secret and env vars a resolved spec authenticates with. A
/// harness with no mapping is an error: there is no fallback to another
/// harness's key. The local harness has none.
pub fn harness_key(spec: &Resolved) -> Result<HarnessKey, AppError> {
    let env: &[&str] = match spec.harness.as_str() {
        HARNESS_LOCAL => return Ok(HarnessKey::default()),
        HARNESS_CLAUDE_CODE => &["ANTHROPIC_API_KEY"],
        HARNESS_CODEX => &["CODEX_API_KEY", "OPENAI_API_KEY"],
        HARNESS_ANTIGRAVITY => &[],
        other => {
            return Err(AppError::internal(format!(
                "runner: no credential mapping for harness {other:?}"
            )));
        }
    };
    Ok(HarnessKey {
        secret: key_secret(&spec.harness).to_string(),
        env: env.iter().map(ToString::to_string).collect(),
    })
}

/// Whether one secret reaches a run, and why.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SecretDecision {
    pub name: String,
    /// The scope it grants; "" for harness keys.
    pub scope: String,
    pub injected: bool,
    pub env: Vec<String>,
    pub reason: String,
}

/// Reports a repository URL the workspace's git token may be used for.
pub fn github_https(repo_url: &str) -> bool {
    repo_url.starts_with("https://github.com/")
}

/// Reports a github.com SSH repository URL (scp or ssh:// form). The SSH key
/// is only for these: only GitHub's host keys are pinned.
pub fn github_ssh(repo_url: &str) -> bool {
    repo_url.starts_with("git@github.com:")
        || repo_url.starts_with("ssh://git@github.com/")
        || repo_url.starts_with("ssh://git@github.com:22/")
}

/// Where a refreshed Codex login is stored.
pub fn codex_auth_scope(ws: Uuid, project: Option<Uuid>) -> String {
    match project {
        None => ws.to_string(),
        Some(p) => format!("{ws}/{p}"),
    }
}

/// Reverses [`codex_auth_scope`].
pub fn parse_codex_auth_scope(scope: &str) -> Result<(Uuid, Option<Uuid>), uuid::Error> {
    match scope.split_once('/') {
        None => Ok((Uuid::parse_str(scope)?, None)),
        Some((ws, project)) => Ok((Uuid::parse_str(ws)?, Some(Uuid::parse_str(project)?))),
    }
}

/// Decides which secrets a run gets (§6.3 credential layer): a secret is
/// injected only when the scope it grants is allowed; the harness key is
/// always injected. `git:pat` also becomes `GH_TOKEN`/`GITHUB_TOKEN`.
pub fn decide_secrets(
    rows: &[qr::SecretsForRunRow],
    spec: &Resolved,
) -> Result<Vec<SecretDecision>, AppError> {
    let modes: HashMap<String, Mode> = spec
        .scopes
        .iter()
        .map(|s| (s.scope.clone(), s.mode.clone()))
        .collect();
    let key = harness_key(spec)?;
    let mut out = Vec::new();
    for r in rows {
        let mut d = SecretDecision {
            name: r.name.clone(),
            ..SecretDecision::default()
        };
        if r.name == key.secret {
            d.injected = true;
            d.env.clone_from(&key.env);
            d.reason = format!("Authenticates {}", spec.harness);
        } else if r.name.starts_with("harness:") {
            continue; // another harness's key
        } else if let Some(scope) = &r.grants_scope {
            d.scope.clone_from(scope);
            match mode_for(&modes, scope) {
                (Mode::Allowed, true) => {
                    d.injected = true;
                    d.env = vec![env_name(&r.name)];
                    if r.name == "git:ssh" {
                        d.env = vec![SSH_KEY_ENV.to_string()];
                    }
                    if r.name == "git:pat" {
                        d.env.push("GH_TOKEN".into());
                        d.env.push("GITHUB_TOKEN".into());
                    }
                    d.reason = format!("{scope} is allowed");
                }
                (Mode::RequiresApproval, true) => {
                    d.reason = format!(
                        "{scope} requires approval: Vesper uses it server-side after a person approves"
                    );
                }
                _ => d.reason = format!("{scope} is denied"),
            }
        } else {
            d.reason = "Grants no scope, so it's never injected".into();
        }
        out.push(d);
    }
    Ok(out)
}

/// Narrows a chat's secret plan to the harness key and the git credentials:
/// no other `repo:*` or `tests:run`-scoped secret ever reaches a chat, whose
/// repository (and so the host its git credentials go to) is a persona
/// owner's choice.
pub fn narrow_chat_secrets(plan: Vec<SecretDecision>, spec: &Resolved) -> Vec<SecretDecision> {
    let key = harness_key(spec).unwrap_or_default();
    plan.into_iter()
        .filter(|d| d.name == key.secret || d.name == "git:pat" || d.name == "git:ssh")
        .collect()
}

/// Removes the git credentials a chat's repository can't use: the token
/// unless it is a github.com https repo, the SSH key unless it is a github.com
/// ssh repo. A chat without a repository gets neither.
pub fn scrub_git_env(env: &mut HashMap<String, String>, repo_url: &str) {
    if !github_https(repo_url) {
        for k in ["GH_TOKEN", "GITHUB_TOKEN", &env_name("git:pat")] {
            env.remove(k);
        }
    }
    if !github_ssh(repo_url) {
        env.remove(SSH_KEY_ENV);
    }
}

/// What gets scrubbed from events: the env values, plus each token inside a
/// plan login, since an agent would print those on their own.
pub fn sensitive_values(env: &HashMap<String, String>) -> HashMap<String, String> {
    let mut out = env.clone();
    let get = |k: &str| env.get(k).map_or("", String::as_str);
    if let Some(auth) = parse_claude_auth(get(CLAUDE_AUTH_ENV)) {
        out.insert("claude_access".into(), auth.claude_ai_oauth.access_token);
        out.insert("claude_refresh".into(), auth.claude_ai_oauth.refresh_token);
    }
    if let Some(auth) = parse_codex_auth(get(CODEX_AUTH_ENV)) {
        out.insert("codex_access".into(), auth.tokens.access_token);
        out.insert("codex_refresh".into(), auth.tokens.refresh_token);
        out.insert("codex_id".into(), auth.tokens.id_token);
    }
    if let Some(files) =
        parse_antigravity_auth(get(ANTIGRAVITY_AUTH_ENV)).and_then(|a| a.decode_files())
    {
        for (rel, content) in files {
            if content.len() >= 16 {
                out.insert(
                    format!("agy:{rel}"),
                    String::from_utf8_lossy(&content).into_owned(),
                );
            }
        }
    }
    out
}

/// Who a coding chat's commits are authored as: the chat's creator, with the
/// address they picked for it, so the forge attributes the work to that
/// person's account.
pub async fn chat_commit_author(
    pool: &sqlx::PgPool,
    chat: &crate::store::models::ChatSession,
) -> Result<(String, String), AppError> {
    let author = vesper_db::identity::get_user(pool, chat.created_by, chat.workspace_id)
        .await
        .map_err(db)?
        .ok_or_else(|| AppError::internal("chat commit author: no such user"))?;
    let emails = UserEmails {
        email: &author.email,
        extra_emails: &author.extra_emails,
    };
    let email = emails
        .commit_email(chat.commit_email.as_deref())
        .to_string();
    Ok((author.name, email))
}

/// The commit author's env: git prefers these over the `user.email` the
/// segment's setup configured, so an address picked mid-segment applies from
/// the next turn rather than the next segment.
fn author_env(name: &str, email: &str) -> HashMap<String, String> {
    HashMap::from([
        ("GIT_AUTHOR_NAME".to_string(), name.to_string()),
        ("GIT_AUTHOR_EMAIL".to_string(), email.to_string()),
        ("GIT_COMMITTER_NAME".to_string(), name.to_string()),
        ("GIT_COMMITTER_EMAIL".to_string(), email.to_string()),
    ])
}

/// Writes a revealed harness secret `v` into `env` using the same rules as
/// [`Runner::secret_env`], replacing any stale turn-start snapshot.
pub(crate) fn apply_harness_auth_secret(
    ws: Uuid,
    harness: &str,
    v: String,
    env: &mut HashMap<String, String>,
) {
    match harness {
        HARNESS_CLAUDE_CODE => {
            if claude_oauth_token(&v) {
                env.remove(CLAUDE_AUTH_ENV);
                env.remove(CLAUDE_AUTH_SCOPE_ENV);
                env.insert(CLAUDE_OAUTH_ENV.to_string(), v);
            } else if parse_claude_auth(&v).is_some() {
                env.remove(CLAUDE_OAUTH_ENV);
                env.insert(CLAUDE_AUTH_ENV.to_string(), v);
                env.insert(
                    CLAUDE_AUTH_SCOPE_ENV.to_string(),
                    codex_auth_scope(ws, None),
                );
            } else {
                env.insert("ANTHROPIC_API_KEY".to_string(), v);
            }
        }
        HARNESS_CODEX => {
            if parse_codex_auth(&v).is_some() {
                env.insert(CODEX_AUTH_ENV.to_string(), v);
                env.insert(CODEX_AUTH_SCOPE_ENV.to_string(), codex_auth_scope(ws, None));
            } else {
                env.insert("CODEX_API_KEY".to_string(), v.clone());
                env.insert("OPENAI_API_KEY".to_string(), v);
            }
        }
        HARNESS_ANTIGRAVITY if parse_antigravity_auth(&v).is_some() => {
            env.insert(ANTIGRAVITY_AUTH_ENV.to_string(), v);
            env.insert(
                ANTIGRAVITY_AUTH_SCOPE_ENV.to_string(),
                codex_auth_scope(ws, None),
            );
        }
        _ => {}
    }
}

impl Runner {
    /// Decides which secrets a run gets (see [`decide_secrets`]).
    pub async fn plan_secrets(
        &self,
        _ctx: &Ctx,
        ws: Uuid,
        spec: &Resolved,
    ) -> Result<Vec<SecretDecision>, AppError> {
        let rows = qr::secrets_for_run(&self.pool, ws).await.map_err(db)?;
        decide_secrets(&rows, spec)
    }

    /// See [`narrow_chat_secrets`]. Fails for a spec whose harness has no
    /// credential mapping.
    pub fn chat_secret_plan(
        &self,
        plan: Vec<SecretDecision>,
        spec: &Resolved,
    ) -> Result<Vec<SecretDecision>, AppError> {
        Ok(narrow_chat_secrets(plan, spec))
    }

    /// The secret holding the spec's harness API key; `None` for a harness
    /// that has none.
    pub fn harness_key_secret(&self, spec: &Resolved) -> Option<String> {
        harness_key(spec)
            .ok()
            .map(|k| k.secret)
            .filter(|s| !s.is_empty())
    }

    /// Reveals the injected secrets into env vars. Plan logins keep their
    /// whole bundle for the backend to unpack.
    pub async fn secret_env(
        &self,
        ctx: &Ctx,
        ws: Uuid,
        plan: &[SecretDecision],
    ) -> Result<HashMap<String, String>, AppError> {
        let _ = ctx;
        let mut env = HashMap::new();
        for d in plan.iter().filter(|d| d.injected) {
            let Some(secrets) = &self.secrets else {
                // No SECRETS_KEY: nothing can be revealed.
                continue;
            };
            let v = match secrets.reveal(ws, &d.name).await {
                Ok(v) => v,
                Err(AppError::NotFound | AppError::NoSecretsKey(_)) => continue,
                Err(err) => return Err(err),
            };
            if d.name == key_secret(HARNESS_CLAUDE_CODE) {
                if claude_oauth_token(&v) {
                    env.insert(CLAUDE_OAUTH_ENV.to_string(), v);
                    continue;
                }
                if parse_claude_auth(&v).is_some() {
                    env.insert(CLAUDE_AUTH_ENV.to_string(), v);
                    env.insert(
                        CLAUDE_AUTH_SCOPE_ENV.to_string(),
                        codex_auth_scope(ws, None),
                    );
                    continue;
                }
            } else if d.name == key_secret(HARNESS_CODEX) {
                if parse_codex_auth(&v).is_some() {
                    env.insert(CODEX_AUTH_ENV.to_string(), v);
                    env.insert(CODEX_AUTH_SCOPE_ENV.to_string(), codex_auth_scope(ws, None));
                    continue;
                }
            } else if d.name == key_secret(HARNESS_ANTIGRAVITY) {
                if parse_antigravity_auth(&v).is_some() {
                    env.insert(ANTIGRAVITY_AUTH_ENV.to_string(), v);
                    env.insert(
                        ANTIGRAVITY_AUTH_SCOPE_ENV.to_string(),
                        codex_auth_scope(ws, None),
                    );
                }
                continue;
            }
            for e in &d.env {
                env.insert(e.clone(), v.clone());
            }
        }
        Ok(env)
    }

    /// Re-reads the workspace's current harness credential from `self.secrets`
    /// and updates the corresponding auth keys in `env`. Used by in-turn
    /// subagents so a long-running parent's stale turn-start snapshot isn't
    /// reused after a token refresh. Leaves `env` untouched when no secret
    /// store is configured or the secret isn't present.
    pub async fn refresh_harness_auth_env(
        &self,
        ws: Uuid,
        harness: &str,
        env: &mut HashMap<String, String>,
    ) {
        let Some(secrets) = &self.secrets else {
            return;
        };
        let secret_name = key_secret(harness);
        if secret_name.is_empty() {
            return;
        }
        let v = match secrets.reveal(ws, secret_name).await {
            Ok(v) => v,
            Err(AppError::NotFound | AppError::NoSecretsKey(_)) => return,
            Err(err) => {
                tracing::warn!(workspace = %ws, harness, %err, "refresh harness auth env");
                return;
            }
        };
        match harness {
            HARNESS_CLAUDE_CODE | HARNESS_CODEX | HARNESS_ANTIGRAVITY => {
                apply_harness_auth_secret(ws, harness, v, env);
            }
            _ => {}
        }
    }

    /// See [`scrub_git_env`].
    pub fn scrub_chat_git_env(
        &self,
        env: &mut HashMap<String, String>,
        repo_url: &str,
    ) -> Result<(), AppError> {
        scrub_git_env(env, repo_url);
        Ok(())
    }

    /// See [`branch_name`].
    pub fn branch_name(&self, handle: &str, key: &str, title: &str) -> Result<String, AppError> {
        Ok(branch_name(handle, key, title))
    }

    /// The commit author of a run's work. Ticket and delegated work belongs to
    /// the person who dispatched it; older runs without a dispatcher use the
    /// installation's local user. A chat's is its creator, with the address
    /// they picked for it.
    pub async fn run_commit_env(
        &self,
        _ctx: &Ctx,
        c: &RunCtx,
    ) -> Result<HashMap<String, String>, AppError> {
        if is_chat_purpose(&c.run.purpose) {
            let chat = one(qc::chat_session_for_run(&self.pool, Some(c.run.id)).await)?;
            let (name, email) = chat_commit_author(&self.pool, &chat).await?;
            return Ok(author_env(&name, &email));
        }
        let user = match c.run.dispatched_by_user_id {
            Some(id) => vesper_db::identity::get_user(&self.pool, id, c.run.workspace_id).await,
            None => vesper_db::identity::get_local_user(&self.pool).await,
        }
        .map_err(db)?
        .ok_or_else(|| AppError::internal("run commit author: no such user"))?;
        if user.workspace_id != c.run.workspace_id {
            return Err(AppError::internal(
                "run commit author belongs to another workspace",
            ));
        }
        Ok(author_env(&user.name, &user.email))
    }

    /// See [`setup_script_with_checkpoint`].
    #[allow(clippy::too_many_arguments)]
    pub fn setup_script_with_checkpoint(
        &self,
        repo_url: &str,
        base_branch: &str,
        epic_branch: &str,
        checkpoint: &str,
        branch: &str,
        author_name: &str,
        author_email: &str,
        setup: &[String],
    ) -> Result<String, AppError> {
        Ok(setup_script_with_checkpoint(
            repo_url,
            base_branch,
            epic_branch,
            checkpoint,
            branch,
            author_name,
            author_email,
            setup,
        ))
    }

    /// See [`sensitive_values`].
    pub fn sensitive_env(
        &self,
        env: &HashMap<String, String>,
    ) -> Result<HashMap<String, String>, AppError> {
        Ok(sensitive_values(env))
    }

    /// See [`turn_wrapper`].
    pub fn turn_wrapper(&self) -> Result<Vec<String>, AppError> {
        Ok(turn_wrapper())
    }
}

/// The prompt parts of domains that aren't ported yet: the person's memory, skills learned from
/// proposals, and the PR gate policy prompt. A chat turn without one leaves that part out of its
/// instructions.
pub trait ChatContextSources: Send + Sync {
    /// The always-loaded index of the memory of the person the chat belongs to: titles and
    /// summaries only.
    fn memory_index<'a>(
        &'a self,
        ws: Uuid,
        user: Uuid,
        space: Option<Uuid>,
    ) -> BoxFuture<'a, Result<String, AppError>>;

    /// A persona's own memory, loaded in full within a budget.
    fn persona_memory<'a>(
        &'a self,
        ws: Uuid,
        user: Uuid,
        persona: Uuid,
    ) -> BoxFuture<'a, Result<String, AppError>>;

    /// The skills the person approved for this chat; `targets` are the speaker's id and name.
    fn learned_skills<'a>(
        &'a self,
        ws: Uuid,
        space: Option<Uuid>,
        targets: &'a [String],
    ) -> BoxFuture<'a, Result<Vec<Skill>, AppError>>;

    /// The PR gate section of a coding persona's instructions; empty when nothing applies.
    fn pr_gates_prompt<'a>(
        &'a self,
        persona_name: &'a str,
        pr_gates: &'a Value,
        repo_url: Option<&'a str>,
        user: Uuid,
    ) -> BoxFuture<'a, Result<String, AppError>>;
}

/// Bounds what one turn loads into memory to deliver its attachments.
pub(crate) const MAX_CHAT_ATTACHMENT_TURN_BYTES: i64 =
    MAX_CHAT_ATTACHMENTS as i64 * MAX_CHAT_ATTACHMENT_BYTES;

impl Runner {
    /// The shared turn-input builder over this runner's collaborators, with
    /// `chat_refs` resolving `[[refs]]` (`Runner::runs_service`'s).
    pub fn turn_inputs<'a>(&'a self, chat_refs: &'a ChatRefs) -> TurnInputBuilder<'a> {
        TurnInputBuilder {
            pool: &self.pool,
            chat_sources: self.chat_sources.as_deref(),
            attachments: self.attachments.as_deref(),
            attachment_bucket: &self.cfg.attachment_bucket,
            chat_refs,
            recall: self.recall.as_deref(),
        }
    }

    /// See [`TurnInputBuilder::chat_turn_context`].
    pub async fn chat_turn_context(
        &self,
        _ctx: &Ctx,
        run: &Run,
        turn: &RunTurn,
    ) -> Result<(Vec<ContextFile>, String), AppError> {
        let refs = self.runs_service().chat_refs;
        self.turn_inputs(&refs)
            .chat_turn_context(run, turn_ref(turn))
            .await
    }

    /// See [`TurnInputBuilder::chat_turn_attachments`].
    pub async fn chat_turn_attachments(
        &self,
        _ctx: &Ctx,
        turn: &RunTurn,
    ) -> Result<(Vec<ContextFile>, HashMap<String, Vec<u8>>, String), AppError> {
        let refs = ChatRefs::default();
        self.turn_inputs(&refs)
            .chat_turn_attachments(turn_ref(turn))
            .await
    }

    /// See [`TurnInputBuilder::agents_section`].
    pub async fn agents_section_with_pool(
        &self,
        _ctx: &Ctx,
        c: &RunCtx,
        paths: &[String],
    ) -> Result<(Vec<u8>, Vec<Skill>), (String, AppError)> {
        let refs = ChatRefs::default();
        let (md, skills) = self
            .turn_inputs(&refs)
            .agents_section(&c.run, &c.spec, &c.label, paths)
            .await?;
        Ok((md.into_bytes(), skills))
    }

    /// See [`TurnInputBuilder::space_source_files`].
    pub async fn space_source_files(
        &self,
        _ctx: &Ctx,
        run: &Run,
    ) -> Result<HashMap<String, Vec<u8>>, AppError> {
        let refs = ChatRefs::default();
        self.turn_inputs(&refs).space_source_files(run).await
    }
}

/// The parts of `turn` the turn-input builder reads.
pub fn turn_ref(turn: &RunTurn) -> TurnRef<'_> {
    TurnRef {
        id: turn.id,
        seq: turn.seq,
        trigger: &turn.trigger,
    }
}

/// Populates harness-specific API key or OAuth credentials for `canonical_harness`
/// into a Plane 1 [`vesper_proto::runner_node::PreparedCredentialBundle`].
pub(super) async fn populate_harness_credentials_into(
    reader: Option<&std::sync::Arc<dyn crate::chatmodels::SecretReader>>,
    workspace_id: Uuid,
    canonical_harness: &str,
    bundle: &mut vesper_proto::runner_node::PreparedCredentialBundle,
) -> Result<(), AppError> {
    let Some(reader) = reader else {
        return Ok(());
    };
    let reveal_opt = |name: &'static str| async move {
        match reader.reveal(workspace_id, name).await {
            Ok(v) if !v.is_empty() => Ok(Some(v)),
            Ok(_) | Err(AppError::NotFound | AppError::NoSecretsKey(_)) => Ok(None),
            Err(err) => Err(err),
        }
    };
    match canonical_harness {
        HARNESS_CLAUDE_CODE => {
            if let Some(secret) = reveal_opt(key_secret(HARNESS_CLAUDE_CODE)).await? {
                if claude_oauth_token(&secret) {
                    bundle.env.insert(CLAUDE_OAUTH_ENV.to_owned(), secret);
                } else if parse_claude_auth(&secret).is_some() {
                    bundle
                        .files
                        .insert(CLAUDE_AUTH_PATH.to_owned(), secret.clone());
                    bundle.env.insert(CLAUDE_AUTH_ENV.to_owned(), secret);
                    bundle.env.insert(
                        CLAUDE_AUTH_SCOPE_ENV.to_owned(),
                        codex_auth_scope(workspace_id, None),
                    );
                } else {
                    bundle.env.insert("ANTHROPIC_API_KEY".to_owned(), secret);
                }
            }
        }
        HARNESS_CODEX => {
            if let Some(secret) = reveal_opt(key_secret(HARNESS_CODEX)).await? {
                if parse_codex_auth(&secret).is_some() {
                    bundle
                        .files
                        .insert(CODEX_AUTH_PATH.to_owned(), secret.clone());
                    bundle.env.insert(CODEX_AUTH_ENV.to_owned(), secret);
                    bundle.env.insert(
                        CODEX_AUTH_SCOPE_ENV.to_owned(),
                        codex_auth_scope(workspace_id, None),
                    );
                } else {
                    bundle.env.insert("OPENAI_API_KEY".to_owned(), secret);
                }
            }
        }
        HARNESS_ANTIGRAVITY => {
            let google_secret = match reveal_opt(key_secret(HARNESS_ANTIGRAVITY)).await? {
                Some(v) => Some(v),
                None => reveal_opt("gemini:api-key").await?,
            };
            if let Some(secret) = google_secret {
                if parse_antigravity_auth(&secret).is_some() {
                    bundle.env.insert(ANTIGRAVITY_AUTH_ENV.to_owned(), secret);
                    bundle.env.insert(
                        ANTIGRAVITY_AUTH_SCOPE_ENV.to_owned(),
                        codex_auth_scope(workspace_id, None),
                    );
                } else {
                    bundle.env.insert("GEMINI_API_KEY".to_owned(), secret);
                }
            }
        }
        _ => {}
    }
    Ok(())
}

#[cfg(test)]
#[path = "prepare_tests.rs"]
mod tests;
