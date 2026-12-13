//! The one-process-per-call git inspection used for a run's workspace.
//!
//! [`run_git_batch`] takes the backend and the git directory explicitly.

use std::collections::HashMap;
use std::io;

use serde::Serialize;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio_util::sync::CancellationToken;

use super::backend::{Backend, ExecSpec};

/// One framed record of the script's output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitBatchRecord {
    pub key: String,
    pub code: i32,
    pub cut: bool,
    pub data: Vec<u8>,
}

/// Every record the script emitted, in order and by key (a repeated key keeps
/// the last).
#[derive(Debug, Clone, Default)]
pub struct GitBatchResult {
    pub records: Vec<GitBatchRecord>,
    by_key: HashMap<String, GitBatchRecord>,
}

impl GitBatchResult {
    pub fn get(&self, key: &str) -> Option<&GitBatchRecord> {
        self.by_key.get(key)
    }
}

fn is_zero_usize(n: &usize) -> bool {
    *n == 0
}

fn is_zero_i64(n: &i64) -> bool {
    *n == 0
}

/// The request the script reads from `argv[1]` as JSON.
#[derive(Debug, Clone, Default, Serialize)]
pub struct GitBatchRequest {
    pub mode: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub base: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub cached_head: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub pathspec: Vec<String>,
    #[serde(skip_serializing_if = "is_zero_usize")]
    pub diff_limit: usize,
    #[serde(skip_serializing_if = "is_zero_usize")]
    pub untracked_limit: usize,
    #[serde(skip_serializing_if = "is_zero_usize")]
    pub max_files: usize,
    #[serde(skip_serializing_if = "is_zero_usize")]
    pub max_tree_files: usize,
    #[serde(skip_serializing_if = "is_zero_usize")]
    pub max_file_bytes: usize,
    #[serde(skip_serializing_if = "is_zero_i64")]
    pub oversize_file_bytes: i64,
    #[serde(skip_serializing_if = "is_zero_usize")]
    pub max_tree_total_bytes: usize,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub repos: Vec<GitSignatureEntry>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct GitSignatureEntry {
    pub dir: String,
}

/// Inspects git state safely inside one process per workspace call,
/// neutralizing untrusted repository programs (filters, external diff,
/// textconv, pager, fsmonitor) identically to `gitCmd`/`repoFilterEnv`.
pub const GIT_BATCH_SCRIPT: &str = r####"
import io, json, os, re, struct, subprocess, sys, tarfile

req = json.loads(sys.argv[1])
GIT_BASE = [
    "git",
    "-c", "core.quotepath=off",
    "-c", "diff.external=",
    "-c", "core.pager=cat",
    "-c", "color.ui=false",
    "-c", "diff.noprefix=false",
    "-c", "core.fsmonitor=false",
]
BASE_ENV = dict(os.environ)
BASE_ENV["GIT_TERMINAL_PROMPT"] = "0"
BASE_ENV["GIT_OPTIONAL_LOCKS"] = "0"
BASE_ENV["GIT_CONFIG_GLOBAL"] = "/dev/null"
BASE_ENV["GIT_CONFIG_NOSYSTEM"] = "1"
BASE_ENV["GIT_ATTR_NOSYSTEM"] = "1"
BASE_ENV["GIT_NO_REPLACE_OBJECTS"] = "1"
COMMIT_RE = re.compile(rb"^[0-9a-f]{40,64}$")
# Credential files (vesper_harness::login_files::LOGIN_FILE_ERE, argv[2]) are
# never diffed, archived or shown, whatever .gitignore or info/exclude say.
LOGIN_RE = re.compile(sys.argv[2].encode("utf-8"), re.I) if len(sys.argv) > 2 and sys.argv[2] else None

def is_login(p):
    return LOGIN_RE is not None and LOGIN_RE.search(p) is not None

def with_excludes(pathspec, paths):
    if not paths:
        return pathspec
    ps = list(pathspec)
    if "--" not in ps:
        ps = ["--"] + (ps or ["."])
    elif ps[-1] == "--":
        ps.append(".")
    return ps + [":(exclude,literal)" + p.decode("utf-8", "surrogateescape") for p in paths]

def emit(key, code, cut, data):
    if isinstance(key, str):
        key = key.encode("utf-8")
    sys.stdout.buffer.write(struct.pack(">IiBI", len(key), code, 1 if cut else 0, len(data)))
    sys.stdout.buffer.write(key)
    if data:
        sys.stdout.buffer.write(data)

def run_git(args, cwd, env, limit):
    p = subprocess.Popen(
        GIT_BASE + args,
        cwd=cwd or None,
        env=env,
        stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL,
        close_fds=True,
    )
    chunks = []
    total = 0
    cut = False
    while True:
        chunk = p.stdout.read(65536)
        if not chunk:
            break
        if total < limit:
            take = limit - total
            if len(chunk) > take:
                chunks.append(chunk[:take])
                total = limit
                cut = True
            else:
                chunks.append(chunk)
                total += len(chunk)
        else:
            cut = True
    p.stdout.close()
    code = p.wait()
    return code, cut, b"".join(chunks)

def filter_env(cwd):
    code, _, out = run_git(["config", "--list", "-z"], cwd, BASE_ENV, 1 << 20)
    if code != 0:
        return None, code
    keys = []
    seen = set()
    for rec in out.split(b"\x00"):
        key, _, _ = rec.partition(b"\n")
        if key.startswith(b"filter.") and (key.endswith(b".clean") or key.endswith(b".process") or key.endswith(b".smudge")):
            name = key.decode("utf-8", "surrogateescape")
            if name not in seen:
                seen.add(name)
                keys.append(name)
    env = dict(BASE_ENV)
    env["GIT_CONFIG_COUNT"] = str(len(keys))
    for i, k in enumerate(keys):
        env[f"GIT_CONFIG_KEY_{i}"] = k
        env[f"GIT_CONFIG_VALUE_{i}"] = ""
    return env, 0

def is_excluded(p):
    return p == b"" or p == b"AGENTS.md" or p == b".vesper-run" or p.startswith(b".vesper-run/") or p == b".lazyagents" or p.startswith(b".lazyagents/") or is_login(p)

def parse_numstat_meta(b):
    if not b:
        return 0, [], [], {}
    toks = b.rstrip(b"\x00").split(b"\x00")
    entries = 0
    changed_paths = []
    renamed_old = []
    changed_binary = {}
    i = 0
    while i < len(toks):
        parts = toks[i].split(b"\t", 2)
        if len(parts) != 3:
            break
        is_bin = parts[0] == b"-" and parts[1] == b"-"
        path = parts[2]
        if path == b"":
            if i + 2 >= len(toks):
                break
            old_p, path = toks[i + 1], toks[i + 2]
            renamed_old.append(old_p)
            i += 3
        else:
            i += 1
        entries += 1
        changed_paths.append(path)
        changed_binary[path] = is_bin
    return entries, changed_paths, renamed_old, changed_binary

def run_code_changes(cwd, fenv, base, pathspec, diff_limit, untracked_limit, max_files):
    base_bytes = base if isinstance(base, str) else base.decode("utf-8", "surrogateescape")
    args_prefix = ["diff", "--no-ext-diff", "--no-textconv", "-M", "--src-prefix=a/", "--dst-prefix=b/"]
    if LOGIN_RE is not None:
        xc, _, names = run_git(["diff", "--no-ext-diff", "--no-textconv", "--no-renames", "--name-only", "-z", base_bytes] + pathspec, cwd, fenv, 1 << 20)
        if xc != 0:
            emit("numstat", xc, False, b"")
            return 0, [], [], {}
        pathspec = with_excludes(pathspec, sorted(set(p for p in names.split(b"\x00") if p and is_login(p))))
    nc, ncut, numstat = run_git(args_prefix + ["--numstat", "-z", base_bytes] + pathspec, cwd, fenv, 1 << 20)
    emit("numstat", nc, ncut, numstat)
    if nc != 0 or ncut:
        return 0, [], [], {}
    pc, pcut, patch = run_git(args_prefix + ["-p", "--unified=3", base_bytes] + pathspec, cwd, fenv, diff_limit)
    emit("patch", pc, pcut, patch)
    if pc != 0:
        return 0, [], [], {}
    lc, _, ls_others = run_git(["ls-files", "--others", "--exclude-standard", "-z"], cwd, BASE_ENV, 1 << 20)
    emit("ls_others", lc, False, ls_others)
    if lc != 0:
        return 0, [], [], {}
    tracked_count, changed_paths, renamed_old, changed_binary = parse_numstat_meta(numstat)
    seen = 0
    for f in ls_others.split(b"\x00"):
        if f == b"" or f == b"AGENTS.md" or f.startswith(b".vesper-run/") or f.startswith(b".lazyagents/") or is_login(f):
            continue
        # A symlink would show its target's content (a login file, or a
        # file outside the checkout): never follow one.
        if os.path.islink(os.path.join(cwd or ".", os.fsdecode(f))):
            continue
        if tracked_count + seen >= max_files or seen >= max_files:
            break
        seen += 1
        uc, ucut, uout = run_git(
            [b"diff", b"--no-index", b"--no-ext-diff", b"--no-textconv", b"--src-prefix=a/", b"--dst-prefix=b/", b"--unified=3", b"--", b"/dev/null", f],
            cwd,
            # `diff --no-index` inside a repo still applies its clean filters.
            fenv or BASE_ENV,
            untracked_limit,
        )
        emit(b"untracked\x00" + f, uc, ucut, uout)
    return tracked_count, changed_paths, renamed_old, changed_binary

mode = req["mode"]
if mode == "signature":
    root = os.path.realpath(os.getcwd())
    pathspec = req["pathspec"]
    for idx, r in enumerate(req.get("repos") or []):
        d = r.get("dir") or "."
        target = os.path.realpath(os.path.join(root, d))
        if target != root and not target.startswith(root + os.sep):
            continue
        if not os.path.isdir(target):
            continue
        fenv, fc = filter_env(target)
        if fenv is None:
            continue
        _, _, st = run_git(["status", "--porcelain=v2", "-z", "--branch", "--untracked-files=all"] + pathspec, target, fenv, 1 << 20)
        _, _, ns = run_git(["diff", "--no-ext-diff", "--no-textconv", "--numstat", "-z", "HEAD"] + pathspec, target, fenv, 1 << 20)
        emit(f"sig\x00{idx}\x00status", 0, False, st)
        emit(f"sig\x00{idx}\x00numstat", 0, False, ns)
elif mode == "code_changes":
    fenv, fc = filter_env(None)
    if fenv is None:
        emit("filter_err", fc, False, b"")
    else:
        run_code_changes(None, fenv, req["base"], req["pathspec"], req["diff_limit"], req["untracked_limit"], req["max_files"])
elif mode == "snapshot":
    hc, _, head_raw = run_git(["rev-parse", "--verify", "-q", "HEAD"], None, BASE_ENV, 4 << 10)
    head = head_raw.strip()
    emit("head", hc, False, head)
    if hc == 0 and COMMIT_RE.match(head):
        head_s = head.decode("ascii")
        bc, _, branch_raw = run_git(["symbolic-ref", "--quiet", "--short", "HEAD"], None, BASE_ENV, 4 << 10)
        emit("branch", bc, False, branch_raw.strip())
        mc, _, merge_raw = run_git(["merge-base", head_s, "refs/remotes/origin/HEAD"], None, BASE_ENV, 4 << 10)
        base = merge_raw.strip()
        if mc != 0 or not COMMIT_RE.match(base):
            cc, _, cfg_raw = run_git(["config", "--get", "vesper.base"], None, BASE_ENV, 4 << 10)
            cfg_base = cfg_raw.strip()
            base = cfg_base if (cc == 0 and COMMIT_RE.match(cfg_base)) else head
        emit("base", 0, False, base)
        base_s = base.decode("ascii")
        if base != head:
            lc, _, log_raw = run_git(["log", "--no-color", "--format=%H\x1f%s\x1e", "-n", "100", f"{base_s}..{head_s}"], None, BASE_ENV, 1 << 20)
            emit("commits", lc, False, log_raw)
        fenv, fc = filter_env(None)
        if fenv is None:
            emit("filter_err", fc, False, b"")
        else:
            pathspec = req["pathspec"]
            _, changed_paths, renamed_old, changed_binary = run_code_changes(
                None, fenv, base_s, pathspec, req["diff_limit"], req["untracked_limit"], req["max_files"]
            )
            sc, _, status_raw = run_git(["status", "--porcelain=v1", "-z", "--untracked-files=normal"] + pathspec, None, fenv, 1 << 20)
            emit("status", sc, False, status_raw)
            lsc, _, ls_files = run_git(["ls-files", "--cached", "--others", "--exclude-standard", "-z"] + pathspec, None, fenv, 2 << 20)
            emit("ls_tree_files", lsc, False, ls_files)
            dc, _, ls_del = run_git(["ls-files", "--deleted", "-z"] + pathspec, None, fenv, 1 << 20)
            emit("ls_deleted", dc, False, ls_del)
            cached_head = req.get("cached_head") or ""
            if lsc == 0 and head_s != cached_head:
                tc, _, ls_tree = run_git(["ls-tree", "-r", "-l", "-z", "HEAD"], None, fenv, 2 << 20)
                emit("ls_tree", tc, False, ls_tree)
                if tc == 0:
                    deleted = set(p for p in ls_del.split(b"\x00") if p)
                    deleted.update(renamed_old)
                    path_set = set()
                    for p in ls_files.split(b"\x00"):
                        if not is_excluded(p) and p not in deleted:
                            path_set.add(p)
                    for p in changed_paths:
                        if not is_excluded(p) and p not in deleted:
                            path_set.add(p)
                    paths = sorted(path_set)[: req["max_tree_files"]]
                    head_size = {}
                    head_blob = set()
                    for rec in ls_tree.split(b"\x00"):
                        if not rec or b"\t" not in rec:
                            continue
                        meta, p = rec.split(b"\t", 1)
                        if is_excluded(p):
                            continue
                        fields = meta.split()
                        if len(fields) >= 4 and fields[1] == b"blob":
                            head_blob.add(p)
                            try:
                                head_size[p] = int(fields[3])
                            except ValueError:
                                head_size[p] = 0
                    changed_set = set(changed_paths)
                    unchanged_cand, changed_cand = [], []
                    queued_budget = 0
                    oversize = req["oversize_file_bytes"]
                    max_file = req["max_file_bytes"]
                    total_limit = req["max_tree_total_bytes"] * 2
                    for p in paths:
                        if p not in head_blob or head_size.get(p, 0) > oversize:
                            continue
                        if p in changed_set:
                            if not changed_binary.get(p, False):
                                changed_cand.append(p)
                        else:
                            sz = min(head_size.get(p, 0), max_file)
                            if queued_budget < total_limit:
                                unchanged_cand.append(p)
                                queued_budget += sz
                    candidates = unchanged_cand + changed_cand
                    if candidates:
                        arc_env = dict(fenv)
                        arc_env["GIT_LITERAL_PATHSPECS"] = "1"
                        seen_tar = set()
                        for idx, start in enumerate(range(0, len(candidates), 100)):
                            chunk = candidates[start : start + 100]
                            ac, _, tar_bytes = run_git([b"archive", b"--format=tar", b"HEAD", b"--"] + chunk, None, arc_env, 4 << 20)
                            if ac == 0 and tar_bytes:
                                emit(f"tar\x00{idx}", ac, False, tar_bytes)
                                try:
                                    with tarfile.open(fileobj=io.BytesIO(tar_bytes), mode="r:*") as tf:
                                        for m in tf.getmembers():
                                            if m.isdir() or m.type in (tarfile.XHDTYPE, tarfile.XGLTYPE):
                                                continue
                                            nm = m.name[2:] if m.name.startswith("./") else m.name
                                            seen_tar.add(nm.encode("utf-8", "surrogateescape"))
                                except Exception:
                                    pass
                        fallback_fetched = 0
                        for p in candidates:
                            if p in seen_tar:
                                continue
                            if fallback_fetched >= total_limit:
                                break
                            gc, _, raw = run_git([b"show", b"HEAD:" + p], None, fenv, oversize + 1)
                            if gc == 0:
                                emit(b"show\x00" + p, gc, False, raw)
                                fallback_fetched += min(len(raw), max_file)
"####;

const FRAME_HEADER_LEN: usize = 13;

enum Header {
    Eof,
    Frame([u8; FRAME_HEADER_LEN]),
}

async fn read_header<R: AsyncRead + Unpin>(r: &mut R) -> io::Result<Header> {
    let mut hdr = [0u8; FRAME_HEADER_LEN];
    let mut n = 0;
    while n < FRAME_HEADER_LEN {
        let m = r.read(&mut hdr[n..]).await?;
        if m == 0 {
            return if n == 0 {
                Ok(Header::Eof)
            } else {
                Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "unexpected EOF",
                ))
            };
        }
        n += m;
    }
    Ok(Header::Frame(hdr))
}

/// Reads the script's frames: a big-endian `u32` key length, `i32` exit code,
/// a cut byte and a `u32` data length, then the key and the data.
pub async fn read_git_batch_frames<R: AsyncRead + Unpin>(r: &mut R) -> io::Result<GitBatchResult> {
    let mut res = GitBatchResult::default();
    loop {
        let Header::Frame(hdr) = read_header(r).await? else {
            return Ok(res);
        };
        let key_len = u32::from_be_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]);
        let code = i32::from_be_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]);
        let cut = hdr[8] != 0;
        let data_len = u32::from_be_bytes([hdr[9], hdr[10], hdr[11], hdr[12]]);
        if key_len > 1 << 20 || data_len > 32 << 20 {
            return Err(io::Error::other(format!(
                "git batch frame too large: key={key_len} data={data_len}"
            )));
        }
        let mut key = vec![0u8; key_len as usize];
        r.read_exact(&mut key).await?;
        let mut data = vec![0u8; data_len as usize];
        r.read_exact(&mut data).await?;
        let rec = GitBatchRecord {
            key: String::from_utf8_lossy(&key).into_owned(),
            code,
            cut,
            data,
        };
        res.by_key.insert(rec.key.clone(), rec.clone());
        res.records.push(rec);
    }
}

/// Runs [`GIT_BATCH_SCRIPT`] in the run's workspace (in `git_dir`, relative to
/// it) and collects its records.
pub async fn run_git_batch(
    ctx: &CancellationToken,
    backend: &dyn Backend,
    run_id: &str,
    git_dir: &str,
    req: &GitBatchRequest,
) -> io::Result<GitBatchResult> {
    let req_json = serde_json::to_string(req).map_err(io::Error::other)?;
    let short = &uuid::Uuid::new_v4().to_string()[..8];
    let proc = backend
        .start(
            ctx,
            run_id,
            ExecSpec {
                name: format!("vesper-git-{run_id}-{short}"),
                argv: vec![
                    "python3".to_string(),
                    "-c".to_string(),
                    GIT_BATCH_SCRIPT.to_string(),
                    req_json,
                    vesper_harness::login_files::LOGIN_FILE_ERE.to_string(),
                ],
                env: HashMap::from([
                    ("GIT_TERMINAL_PROMPT".to_string(), "0".to_string()),
                    ("GIT_OPTIONAL_LOCKS".to_string(), "0".to_string()),
                ]),
                dir: git_dir.to_string(),
                ..ExecSpec::default()
            },
        )
        .await?;
    let stdout = proc.take_stdout();
    let stderr = proc.take_stderr();
    let read_out = async move {
        let Some(out) = stdout else {
            return Ok(GitBatchResult::default());
        };
        let mut br = tokio::io::BufReader::with_capacity(64 << 10, out);
        let res = read_git_batch_frames(&mut br).await;
        if res.is_err() {
            // Keep draining so the process never blocks on a full pipe.
            let _ = tokio::io::copy(&mut br, &mut tokio::io::sink()).await;
        }
        res
    };
    let drain_err = async move {
        if let Some(mut e) = stderr {
            let _ = tokio::io::copy(&mut e, &mut tokio::io::sink()).await;
        }
    };
    let (read, ()) = tokio::join!(read_out, drain_err);
    let waited = proc.wait().await;
    proc.close();
    let res = read?;
    match waited {
        Ok(0) => Ok(res),
        Ok(code) => Err(io::Error::other(format!("git batch: exit {code}: <nil>"))),
        Err(e) => Err(io::Error::other(format!("git batch: exit -1: {e}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::backend::Fake;
    use crate::engine::codechanges::parse_code_changes;
    use std::path::Path;
    use std::process::Command;

    fn frame(key: &str, code: i32, cut: bool, data: &[u8]) -> Vec<u8> {
        let mut b = Vec::new();
        b.extend((key.len() as u32).to_be_bytes());
        b.extend(code.to_be_bytes());
        b.push(u8::from(cut));
        b.extend((data.len() as u32).to_be_bytes());
        b.extend(key.as_bytes());
        b.extend(data);
        b
    }

    #[tokio::test]
    async fn frames_round_trip_and_reject_oversize() {
        let mut wire = frame("numstat", 0, false, b"1\t1\ta\0");
        wire.extend(frame("patch", -3, true, b""));
        let res = read_git_batch_frames(&mut wire.as_slice())
            .await
            .expect("frames");
        assert_eq!(res.records.len(), 2);
        assert_eq!(res.get("patch").map(|r| (r.code, r.cut)), Some((-3, true)));
        assert_eq!(
            res.get("numstat").map(|r| r.data.clone()),
            Some(b"1\t1\ta\0".to_vec())
        );
        assert!(res.get("nope").is_none());

        let mut big = Vec::new();
        big.extend((2u32 << 20).to_be_bytes());
        big.extend([0u8; 9]);
        let err = read_git_batch_frames(&mut big.as_slice())
            .await
            .expect_err("err");
        assert!(err.to_string().starts_with("git batch frame too large"));
        let mut cut = frame("k", 0, false, b"data");
        cut.truncate(cut.len() - 2);
        assert!(read_git_batch_frames(&mut cut.as_slice()).await.is_err());
        assert!(read_git_batch_frames(&mut &wire[..5]).await.is_err());
    }

    #[test]
    fn request_omits_empty_fields() {
        let req = GitBatchRequest {
            mode: "signature".into(),
            pathspec: vec!["--".into(), ".".into()],
            repos: vec![GitSignatureEntry { dir: ".".into() }],
            ..GitBatchRequest::default()
        };
        assert_eq!(
            serde_json::to_string(&req).expect("json"),
            r#"{"mode":"signature","pathspec":["--","."],"repos":[{"dir":"."}]}"#
        );
    }

    fn git(dir: &Path, args: &[&str]) -> String {
        let o = Command::new("git")
            .args(["-c", "user.name=T", "-c", "user.email=t@example.com"])
            .args(args)
            .current_dir(dir)
            .output()
            .expect("git");
        assert!(
            o.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&o.stderr)
        );
        String::from_utf8_lossy(&o.stdout).trim().to_string()
    }

    #[tokio::test]
    async fn code_changes_mode_against_a_real_repo() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let fake = Fake::new(tmp.path());
        let ctx = CancellationToken::new();
        fake.ensure_workspace(&ctx, "r").await.expect("ensure");
        let ws = std::path::PathBuf::from(fake.workspace_dir("r"));
        git(&ws, &["init", "-q"]);
        std::fs::write(ws.join("a.txt"), "one\n").expect("write");
        git(&ws, &["add", "-A"]);
        git(&ws, &["commit", "-q", "-m", "init"]);
        let head = git(&ws, &["rev-parse", "HEAD"]);
        std::fs::write(ws.join("a.txt"), "one\ntwo\n").expect("write");
        std::fs::write(ws.join("new.txt"), "fresh\n").expect("write");
        let req = GitBatchRequest {
            mode: "code_changes".into(),
            base: head,
            pathspec: vec!["--".into(), ".".into()],
            diff_limit: 1 << 20,
            untracked_limit: 1 << 20,
            max_files: 50,
            ..GitBatchRequest::default()
        };
        let res = run_git_batch(&ctx, &fake, "r", "", &req)
            .await
            .expect("batch");
        let numstat = res.get("numstat").expect("numstat");
        let patch = res.get("patch").expect("patch");
        assert!(numstat.code == 0 && patch.code == 0 && !patch.cut);
        let changes =
            parse_code_changes(&numstat.data, &String::from_utf8_lossy(&patch.data), false)
                .expect("parse");
        assert_eq!(changes.len(), 1);
        assert_eq!(
            (changes[0].path.as_str(), changes[0].additions),
            ("a.txt", 1)
        );
        let untracked = res.get("untracked\0new.txt").expect("untracked");
        assert!(String::from_utf8_lossy(&untracked.data).contains("+fresh"));
    }

    // Credential files never reach a review diff: not tracked ones, not
    // untracked ones a `.gitignore` negation un-ignores (at any depth), and
    // no untracked symlink is followed.
    #[tokio::test]
    async fn code_changes_mode_never_diffs_login_files_or_symlinks() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let fake = Fake::new(tmp.path());
        let ctx = CancellationToken::new();
        fake.ensure_workspace(&ctx, "r").await.expect("ensure");
        let ws = std::path::PathBuf::from(fake.workspace_dir("r"));
        git(&ws, &["init", "-q"]);
        std::fs::write(ws.join("a.txt"), "one\n").expect("write");
        let login = ws.join(
            vesper_harness::login_files::HARNESS_LOGIN_FILES
                .iter()
                .find(|f| f.ends_with("/auth.json"))
                .expect("an auth.json login file"),
        );
        std::fs::create_dir_all(login.parent().expect("parent")).expect("mkdir");
        std::fs::write(&login, "old\n").expect("write");
        std::fs::write(ws.join(".gitignore"), "!.claude/**\n!docs/**\n").expect("write");
        git(&ws, &["add", "-A", "-f"]);
        git(&ws, &["commit", "-q", "-m", "init"]);
        let head = git(&ws, &["rev-parse", "HEAD"]);
        std::fs::write(ws.join("a.txt"), "one\ntwo\n").expect("write");
        std::fs::write(&login, "live-token-1\n").expect("write");
        std::fs::create_dir_all(ws.join("docs")).expect("mkdir");
        std::fs::write(ws.join("docs/.credentials.json"), "live-token-2\n").expect("write");
        std::fs::create_dir_all(ws.join(".claude")).expect("mkdir");
        std::fs::write(ws.join(".claude/.credentials.json"), "live-token-3\n").expect("write");
        let outside = tmp.path().join("outside-secret");
        std::fs::write(&outside, "live-token-4\n").expect("write");
        std::os::unix::fs::symlink(&outside, ws.join("link")).expect("symlink");
        let req = GitBatchRequest {
            mode: "code_changes".into(),
            base: head,
            pathspec: vec!["--".into(), ".".into()],
            diff_limit: 1 << 20,
            untracked_limit: 1 << 20,
            max_files: 50,
            ..GitBatchRequest::default()
        };
        let res = run_git_batch(&ctx, &fake, "r", "", &req)
            .await
            .expect("batch");
        let numstat = res.get("numstat").expect("numstat");
        let patch = res.get("patch").expect("patch");
        assert!(
            numstat.code == 0 && patch.code == 0,
            "{numstat:?} {patch:?}"
        );
        let changes =
            parse_code_changes(&numstat.data, &String::from_utf8_lossy(&patch.data), false)
                .expect("parse");
        let paths: Vec<&str> = changes.iter().map(|c| c.path.as_str()).collect();
        assert_eq!(paths, ["a.txt"], "{paths:?}");
        for rec in &res.records {
            let data = String::from_utf8_lossy(&rec.data);
            assert!(!data.contains("live-token"), "{}: {data}", rec.key);
            assert!(
                !rec.key.contains("credentials") && !rec.key.contains("link"),
                "{}",
                rec.key
            );
        }
    }
}
