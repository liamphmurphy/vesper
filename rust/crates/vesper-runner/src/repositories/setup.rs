//! Port of `server/internal/repositories/setup.go`: the shell that prepares a
//! chat's checkout and its branch guard.

use crate::personas::repos::WORK_BRANCH_PATTERN;

/// The git config key listing the branches a chat made.
pub const BRANCH_CONFIG: &str = "vesper.branch";

/// Where Vesper pushes checkpoints on its own behalf (Go
/// `pushreq.CheckpointRefPrefix`).
pub const CHECKPOINT_REF_PREFIX: &str = "refs/vesper/checkpoints/";

/// The branch namespace checkpoints were pushed to before hidden refs (Go
/// `pushreq.LegacyCheckpointPrefix`).
pub const LEGACY_CHECKPOINT_PREFIX: &str = "vesper-checkpoint/";

fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// Go `pushreq.CheckpointRefs`: the refs a stored checkpoint name may be on
/// the remote, most likely first.
fn checkpoint_refs(name: &str) -> Vec<String> {
    if name.starts_with("refs/") {
        return vec![name.to_owned()];
    }
    let mut refs = vec![format!("refs/heads/{name}")];
    if let Some(rest) = name.strip_prefix(LEGACY_CHECKPOINT_PREFIX) {
        refs.push(format!("{CHECKPOINT_REF_PREFIX}{rest}"));
    }
    refs
}

/// A git `pre-push` hook (as a quoted shell argument list for `printf`) that
/// lets a chat push only the branches it made.
pub fn pre_push_hook(known: &[String]) -> String {
    let refs: Vec<String> = known.iter().map(|k| format!("refs/heads/{k}")).collect();
    let hook = [
        "#!/bin/sh".to_owned(),
        "# Vesper: this chat may push only branches it made (not a hard boundary).".to_owned(),
        format!("known={}", quote(&refs.join(" "))),
        format!("pattern={}", quote(&WORK_BRANCH_PATTERN)),
        format!(
            "made=$(git config --get-all {BRANCH_CONFIG} 2>/dev/null | sed 's|^|refs/heads/|' | tr '\\n' ' ')"
        ),
        "while read -r local_ref local_sha remote_ref remote_sha; do".to_owned(),
        r#"  case "$local_sha" in *[!0]*) ;; *) echo "vesper: this chat may not delete $remote_ref" >&2; exit 1 ;; esac"#.to_owned(),
        r#"  case " $known $made " in *" $remote_ref "*) continue ;; esac"#.to_owned(),
        "  name=${remote_ref#refs/heads/}".to_owned(),
        r#"  if [ "$name" = "$remote_ref" ] || ! printf '%s\n' "$name" | grep -Eq "$pattern"; then"#.to_owned(),
        r#"    echo "vesper: name a new branch TYPE/short-description (feat/..., fix/..., chore/...); $remote_ref isn't one" >&2; exit 1"#.to_owned(),
        "  fi".to_owned(),
        r#"  case "$remote_sha" in *[!0]*) echo "vesper: $remote_ref already exists and wasn't made in this chat; pick another name" >&2; exit 1 ;; esac"#.to_owned(),
        format!("  git config --add {BRANCH_CONFIG} \"$name\""),
        r#"  made="$made $remote_ref""#.to_owned(),
        "done".to_owned(),
        "exit 0".to_owned(),
    ];
    hook.iter().map(|l| quote(l)).collect::<Vec<_>>().join(" ")
}

/// A shell condition that fetches a stored checkpoint (a hidden ref, a branch
/// saved before those, or a commit) from origin into `FETCH_HEAD`. A branch
/// saved before hidden refs may since have moved to the matching hidden ref,
/// which it tries next.
pub fn fetch_checkpoint(name: &str) -> String {
    let mut tries = vec![format!(
        "git fetch --quiet origin {} 2>/dev/null",
        quote(name)
    )];
    for r in &checkpoint_refs(name)[1..] {
        tries.push(format!("git fetch --quiet origin {} 2>/dev/null", quote(r)));
    }
    tries.join(" || ")
}

/// The script that prepares a checkout; also returned by `use_repository`, so
/// a newly attached checkout is prepared during the same agent turn,
/// including the branch guard. Inputs are validated identities or
/// server-owned paths, still shell quoted.
pub fn setup_script(
    url: &str,
    dir: &str,
    branches: &[String],
    checkpoint: Option<&str>,
    name: &str,
    email: &str,
) -> String {
    setup_script_with_fork(url, dir, branches, checkpoint, None, name, email)
}

/// [`setup_script`] that, when `fork_branch` is non-empty, creates and checks
/// out `fork_branch` seeded from `checkpoint` (branch or commit SHA) and
/// registers it with `vesper.branch` and the pre-push hook.
pub fn setup_script_with_fork(
    url: &str,
    dir: &str,
    branches: &[String],
    checkpoint: Option<&str>,
    fork_branch: Option<&str>,
    name: &str,
    email: &str,
) -> String {
    let mut all_branches = branches.to_vec();
    let fork = fork_branch.filter(|f| !f.is_empty());
    let checkpoint = checkpoint.filter(|c| !c.is_empty());
    if let Some(f) = fork
        && !all_branches.iter().any(|b| b == f)
    {
        all_branches.push(f.to_owned());
    }
    let mut b = String::new();
    b.push_str(&format!(
        "(set -eu\nmkdir -p {}\ncd {}\n",
        quote(dir),
        quote(dir)
    ));
    b.push_str("helper='!f() { echo username=x-access-token; echo \"password=$GH_TOKEN\"; }; f'\n");
    b.push_str("if [ ! -d .git ]; then\nmkdir -p .vesper-run\nrm -rf .vesper-run/clone\n");
    b.push_str(&format!(
        "git -c credential.helper= -c \"credential.https://github.com.helper=$helper\" clone --quiet --no-checkout -- {} .vesper-run/clone\n",
        quote(url)
    ));
    b.push_str("mv .vesper-run/clone/.git .git\nrm -rf .vesper-run/clone\nif git rev-parse -q --verify HEAD >/dev/null; then git reset -q --hard; fi\n");
    if let Some(f) = fork {
        if let Some(cp) = checkpoint {
            let clean_ref = cp.replace('\'', "");
            let clean_fork = f.replace('\'', "");
            b.push_str(&format!(
                "if {fetch}; then git checkout --quiet -B {qf} FETCH_HEAD; echo '→ branched {clean_fork} from {clean_ref}'; elif git rev-parse -q --verify {qc} >/dev/null 2>&1; then git checkout --quiet -B {qf} {qcp}; echo '→ branched {clean_fork} from {clean_ref}'; else git checkout --quiet -B {qf}; echo '→ ref {clean_ref} unavailable: branched {clean_fork} from HEAD'; fi\n",
                fetch = fetch_checkpoint(cp),
                qf = quote(f),
                qc = quote(&format!("{cp}^{{commit}}")),
                qcp = quote(cp),
            ));
        } else {
            b.push_str(&format!("git checkout --quiet -B {}\n", quote(f)));
        }
        b.push_str(&format!("git config --add {BRANCH_CONFIG} {}\n", quote(f)));
    } else if let Some(cp) = checkpoint {
        // Recovery restores the exact unsaved snapshot before accepting new work.
        let clean = cp.replace('\'', "");
        b.push_str(&format!(
            "if {}; then git checkout --quiet --detach FETCH_HEAD; echo '→ recovered checkpoint {clean}'; else echo '→ checkpoint {clean} is no longer on origin: starting without it'; fi\n",
            fetch_checkpoint(cp)
        ));
    }
    b.push_str("git config vesper.base \"$(git rev-parse HEAD 2>/dev/null || true)\"\nfi\n");
    b.push_str(&format!(
        "git config user.name {}\ngit config user.email {}\n",
        quote(name),
        quote(email)
    ));
    b.push_str("git config credential.https://github.com.helper \"$helper\"\n");
    b.push_str("if [ -n \"${GIT_SSH_COMMAND:-}\" ]; then git config core.sshCommand \"$GIT_SSH_COMMAND\"; fi\n");
    b.push_str(&format!(
        "mkdir -p .git/hooks\nprintf '%s\\n' {} > .git/hooks/pre-push\nchmod +x .git/hooks/pre-push\n",
        pre_push_hook(&all_branches)
    ));
    b.push_str("mkdir -p .git/info\nprintf '%s\\n' '/.vesper-run/' '/.lazyagents/' >> .git/info/exclude\n)\n");
    b
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::process::Command;

    use super::*;

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_AUTHOR_NAME", "Tester")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "Tester")
            .env("GIT_COMMITTER_EMAIL", "test@example.com")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?} in {dir:?} failed:\n{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    }

    #[test]
    fn setup_script_with_fork_branches_from_the_fork_point() {
        let tmp = tempfile::tempdir().unwrap();
        let tmp = tmp.path();
        let bare = tmp.join("origin.git");
        let work = tmp.join("seed");
        git(tmp, &["init", "--bare", bare.to_str().unwrap()]);
        git(
            tmp,
            &["clone", bare.to_str().unwrap(), work.to_str().unwrap()],
        );
        git(&work, &["checkout", "-B", "main"]);
        git(&work, &["commit", "--allow-empty", "-m", "first"]);
        let sha1 = git(&work, &["rev-parse", "HEAD"]);
        git(&work, &["commit", "--allow-empty", "-m", "second"]);
        let sha2 = git(&work, &["rev-parse", "HEAD"]);
        assert_ne!(sha1, sha2, "expected distinct commits");
        git(&work, &["push", "-u", "origin", "main"]);

        let fork = "feat/fork-point";
        let script = setup_script_with_fork(
            &format!("file://{}", bare.display()),
            "checkout",
            &["feat/existing".to_owned()],
            Some(&sha1),
            Some(fork),
            "Tester",
            "test@example.com",
        );
        assert!(
            script.contains(fork),
            "expected fork branch in script:\n{script}"
        );
        assert!(pre_push_hook(&[fork.to_owned()]).contains(fork));

        let ws = tmp.join("ws");
        std::fs::create_dir(&ws).unwrap();
        let out = Command::new("sh")
            .args(["-c", &script])
            .current_dir(&ws)
            .env("GH_TOKEN", "dummy")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "setup script failed: {}{}\nscript:\n{script}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        let repo = ws.join("checkout");
        assert_eq!(git(&repo, &["rev-parse", "--abbrev-ref", "HEAD"]), fork);
        assert_eq!(git(&repo, &["rev-parse", "HEAD"]), sha1, "not {sha2}");
        let cfg = git(&repo, &["config", "--get-all", BRANCH_CONFIG]);
        assert!(cfg.contains(fork), "{cfg}");
    }

    /// A chat recovers its checkpoint wherever it is on origin: a hidden ref,
    /// a branch saved before those, or such a branch since moved to a hidden
    /// ref.
    #[test]
    fn setup_script_recovers_checkpoint() {
        let tmp = tempfile::tempdir().unwrap();
        let tmp = tmp.path();
        let bare = tmp.join("origin.git");
        let work = tmp.join("seed");
        git(tmp, &["init", "-q", "--bare", bare.to_str().unwrap()]);
        git(
            tmp,
            &[
                "clone",
                "-q",
                bare.to_str().unwrap(),
                work.to_str().unwrap(),
            ],
        );
        git(&work, &["checkout", "-q", "-B", "main"]);
        git(&work, &["commit", "-q", "--allow-empty", "-m", "base"]);
        git(&work, &["push", "-q", "origin", "main"]);

        let refs = [
            ("hidden", "refs/vesper/checkpoints/chat/abc/new"),
            ("legacy", "refs/heads/vesper-checkpoint/chat/abc/legacy"),
            ("moved", "refs/vesper/checkpoints/chat/abc/moved"),
        ];
        let mut want = std::collections::HashMap::new();
        for (name, r) in refs {
            git(&work, &["commit", "-q", "--allow-empty", "-m", name]);
            want.insert(name, git(&work, &["rev-parse", "HEAD"]));
            git(&work, &["push", "-q", "origin", &format!("HEAD:{r}")]);
        }
        for (name, stored) in [
            ("hidden", "refs/vesper/checkpoints/chat/abc/new"),
            ("legacy", "vesper-checkpoint/chat/abc/legacy"),
            ("moved", "vesper-checkpoint/chat/abc/moved"),
        ] {
            let ws = tmp.join(format!("ws-{name}"));
            let script = setup_script(
                &format!("file://{}", bare.display()),
                ws.to_str().unwrap(),
                &[],
                Some(stored),
                "Tester",
                "test@example.com",
            );
            let out = Command::new("sh")
                .args(["-c", &script])
                .current_dir(tmp)
                .output()
                .unwrap();
            let text = format!(
                "{}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            assert!(out.status.success(), "{name}: setup failed:\n{text}");
            assert!(
                text.contains(&format!("recovered checkpoint {stored}")),
                "{name}: not recovered:\n{text}"
            );
            assert_eq!(git(&ws, &["rev-parse", "HEAD"]), want[name], "{name}");
        }
    }

    #[test]
    fn checkpoint_refs_try_the_hidden_ref_for_legacy_names() {
        assert_eq!(checkpoint_refs("refs/x/y"), ["refs/x/y"]);
        assert_eq!(
            checkpoint_refs("vesper-checkpoint/chat/a"),
            [
                "refs/heads/vesper-checkpoint/chat/a",
                "refs/vesper/checkpoints/chat/a"
            ]
        );
        assert_eq!(checkpoint_refs("main"), ["refs/heads/main"]);
    }
}
