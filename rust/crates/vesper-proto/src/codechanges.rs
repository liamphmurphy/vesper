//! What a coding chat turn reports about its changes.
//!
//! `git diff` parsing and the contract's size budgets. Raw git bytes are converted lossily: each
//! maximal invalid UTF-8 sequence becomes one U+FFFD.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

/// Limits on what a coding chat turn reports about its changes (the
/// contract's `ChatCodeChange`). Over budget, a file's patch is left out and
/// marked truncated.
pub const CODE_CHANGE_MAX_FILES: usize = 50;
pub const CODE_CHANGE_MAX_PATCH_BYTES: usize = 40 << 10;
pub const CODE_CHANGE_MAX_TOTAL_BYTES: usize = 200 << 10;

/// Limits on the reviewed branch file tree snapshot (`CodeReviewFile`).
pub const CODE_REVIEW_MAX_TREE_FILES: usize = 1000;
pub const CODE_REVIEW_MAX_FILE_BYTES: usize = 40 << 10;
pub const CODE_REVIEW_OVERSIZE_FILE_BYTES: i64 = 128 << 10;
pub const CODE_REVIEW_MAX_TREE_TOTAL_BYTES: usize = 256 << 10;

/// One file in the reviewed branch tree snapshot.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodeReviewFile {
    pub path: String,
    pub size: i64,
    pub binary: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    pub truncated: bool,
}

/// Structured Git LFS metadata extracted from a pointer diff so code reviews
/// and PR gates display asset sizes and digests instead of raw pointer lines.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LfsChangeInfo {
    /// New object's 64-hex SHA-256 OID (empty when deleted).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub oid: String,
    /// New object's payload size in bytes (0 when deleted).
    #[serde(default)]
    pub size: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_oid: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_size: Option<u64>,
    /// Concise human-readable summary (e.g.
    /// `+ assets/hero.png [Git LFS · 4.2 MiB · sha256:9f3a1b2c…]`).
    pub summary: String,
}

/// One file a coding chat turn changed. Its JSON is the contract's
/// `ChatCodeChange`, stored on the assistant message as is.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodeChange {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub repository: String,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_path: Option<String>,
    /// `added` | `modified` | `deleted` | `renamed`.
    pub status: String,
    pub additions: i64,
    pub deletions: i64,
    pub binary: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub patch: Option<String>,
    pub truncated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lfs: Option<LfsChangeInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size_bytes: Option<u64>,
}

/// One record of `git diff --numstat -z`.
#[derive(Debug, Default)]
struct NumstatEntry {
    path: String,
    old_path: String,
    additions: i64,
    deletions: i64,
    binary: bool,
}

fn lossy(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

/// Reads `git diff --numstat -z` output: "add<TAB>del<TAB>path NUL", and for a
/// rename "add<TAB>del<TAB> NUL old NUL new NUL". Binary files count "-".
fn parse_numstat(b: &[u8]) -> Result<Vec<NumstatEntry>, String> {
    if b.is_empty() {
        return Ok(Vec::new());
    }
    let trimmed = b.strip_suffix(&[0]).unwrap_or(b);
    let toks: Vec<&[u8]> = trimmed.split(|c| *c == 0).collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < toks.len() {
        let tok = lossy(toks[i]);
        let f: Vec<&str> = tok.splitn(3, '\t').collect();
        if f.len() != 3 {
            return Err(format!("unexpected numstat record {tok:?}"));
        }
        let mut e = NumstatEntry {
            path: f[2].to_string(),
            ..NumstatEntry::default()
        };
        if f[0] == "-" && f[1] == "-" {
            e.binary = true;
        } else {
            match (f[0].parse::<i64>(), f[1].parse::<i64>()) {
                (Ok(a), Ok(d)) => {
                    e.additions = a;
                    e.deletions = d;
                }
                _ => return Err(format!("unexpected numstat counts in {tok:?}")),
            }
        }
        if f[2].is_empty() {
            // rename: the next two records are the old and new path
            if i + 2 > toks.len() - 1 {
                return Err("truncated numstat rename record".to_string());
            }
            e.old_path = lossy(toks[i + 1]);
            e.path = lossy(toks[i + 2]);
            i += 2;
        }
        out.push(e);
        i += 1;
    }
    Ok(out)
}

/// One file of `git diff -p`: its metadata flags and hunks.
#[derive(Debug, Default, Clone)]
struct PatchSection {
    /// The "diff --git a/x b/y" line.
    header: String,
    added: bool,
    deleted: bool,
    binary: bool,
    /// From the first @@ line.
    hunks: String,
}

/// Cuts `git diff -p` output into its per-file sections. A hunk line always
/// starts with a space, +, - or \, so "diff --git " only starts a section.
fn split_patch(patch: &str) -> Vec<PatchSection> {
    let mut out = Vec::new();
    let mut cur: Option<PatchSection> = None;
    let mut hunks = String::new();
    let mut in_hunks = false;
    for line in patch.split_inclusive('\n') {
        if line.starts_with("diff --git ") {
            if let Some(mut c) = cur.take() {
                c.hunks = std::mem::take(&mut hunks);
                out.push(c);
            }
            hunks.clear();
            cur = Some(PatchSection {
                header: line.trim_end_matches('\n').to_string(),
                ..PatchSection::default()
            });
            in_hunks = false;
            continue;
        }
        let Some(c) = cur.as_mut() else { continue };
        if in_hunks {
            hunks.push_str(line);
            continue;
        }
        if line.starts_with("@@") {
            in_hunks = true;
            hunks.push_str(line);
        } else if line.starts_with("new file mode") {
            c.added = true;
        } else if line.starts_with("deleted file mode") {
            c.deleted = true;
        } else if line.starts_with("Binary files ") || line.starts_with("GIT binary patch") {
            c.binary = true;
        }
    }
    if let Some(mut c) = cur.take() {
        c.hunks = hunks;
        out.push(c);
    }
    out
}

/// Counts the added and removed lines of a section's hunks.
fn count_hunk_lines(hunks: &str) -> (i64, i64) {
    let (mut add, mut del) = (0, 0);
    for line in hunks.split('\n') {
        if line.starts_with('+') {
            add += 1;
        } else if line.starts_with('-') {
            del += 1;
        }
    }
    (add, del)
}

/// Reports a path git writes in a diff header unquoted, so the header can be
/// checked against the numstat's path.
fn plain_path(p: &str) -> bool {
    !p.contains(['"', '\\']) && !p.chars().any(|r| (r as u32) < 0x20 || r == '\x7f')
}

/// Combines `git diff --numstat -z` and `git diff -p` of the same comparison
/// (same flags and pathspecs, so the files line up in order). `patch_cut`
/// means the patch output was cut by a read limit: its last section is dropped
/// as incomplete and files without a section keep no patch.
pub fn parse_code_changes(
    numstat: &[u8],
    patch: &str,
    patch_cut: bool,
) -> Result<Vec<CodeChange>, String> {
    let entries = parse_numstat(numstat)?;
    let mut secs = split_patch(patch);
    if patch_cut && !secs.is_empty() {
        secs.pop();
    }
    if secs.len() > entries.len() || (!patch_cut && secs.len() != entries.len()) {
        return Err(format!(
            "diff has {} files but numstat has {}",
            secs.len(),
            entries.len()
        ));
    }
    let mut out = Vec::with_capacity(entries.len());
    for (i, e) in entries.iter().enumerate() {
        let mut ch = CodeChange {
            path: e.path.clone(),
            additions: e.additions,
            deletions: e.deletions,
            binary: e.binary,
            status: "modified".to_string(),
            ..CodeChange::default()
        };
        if !e.old_path.is_empty() {
            ch.old_path = Some(e.old_path.clone());
            ch.status = "renamed".to_string();
        }
        if let Some(s) = secs.get(i) {
            if plain_path(&e.path)
                && !s.header.is_empty()
                && !s.header.ends_with(&format!(" b/{}", e.path))
            {
                return Err(format!(
                    "diff section {:?} doesn't match {:?}",
                    s.header, e.path
                ));
            }
            if s.added {
                ch.status = "added".to_string();
            } else if s.deleted {
                ch.status = "deleted".to_string();
            }
            ch.binary = ch.binary || s.binary;
            if !ch.binary && !s.hunks.is_empty() {
                if let Some(lfs) = detect_lfs_change(&ch.path, &s.hunks) {
                    ch.patch = Some(lfs.summary.clone());
                    ch.lfs = Some(lfs);
                } else {
                    ch.patch = Some(s.hunks.clone());
                }
            }
        } else if !ch.binary {
            ch.truncated = true; // the patch output ran out before this file
        }
        out.push(ch);
    }
    Ok(out)
}

/// Renders a new, untracked file from `git diff --no-index` against
/// /dev/null. `cut` means the output hit a read limit.
pub fn untracked_change(path: &str, patch: &str, cut: bool) -> CodeChange {
    let mut ch = CodeChange {
        path: path.to_string(),
        status: "added".to_string(),
        ..CodeChange::default()
    };
    let secs = split_patch(patch);
    let Some(s) = secs.first() else {
        return ch; // an empty file has no hunks
    };
    if s.binary {
        ch.binary = true;
        return ch;
    }
    (ch.additions, ch.deletions) = count_hunk_lines(&s.hunks);
    if !s.hunks.is_empty() {
        if let Some(lfs) = detect_lfs_change(&ch.path, &s.hunks) {
            ch.patch = Some(lfs.summary.clone());
            ch.lfs = Some(lfs);
        } else {
            ch.patch = Some(s.hunks.clone());
        }
    }
    ch.truncated = cut;
    ch
}

const LFS_VERSION_LINE: &str = "version https://git-lfs.github.com/spec/v1";

fn is_lfs_hex_oid(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn parse_lfs_side(lines: &[&str]) -> Option<(String, u64)> {
    let first = lines.first()?.trim_end_matches('\r');
    if first != LFS_VERSION_LINE {
        return None;
    }
    let mut oid = None;
    let mut size = None;
    for raw in &lines[1..] {
        let line = raw.trim_end_matches('\r');
        if let Some(rest) = line.strip_prefix("oid sha256:") {
            if !is_lfs_hex_oid(rest) {
                return None;
            }
            oid = Some(rest.to_string());
        } else if let Some(rest) = line.strip_prefix("size ") {
            size = Some(rest.parse::<u64>().ok()?);
        }
    }
    Some((oid?, size?))
}

fn fmt_iec_bytes(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GIB {
        format!("{:.1} GiB", b / GIB)
    } else if b >= MIB {
        format!("{:.1} MiB", b / MIB)
    } else if b >= KIB {
        format!("{:.1} KiB", b / KIB)
    } else {
        format!("{bytes} B")
    }
}

/// Extracts structured Git LFS metadata from unified diff hunks when the old
/// and/or new file content is a Git LFS v1 pointer.
pub fn detect_lfs_change(path: &str, hunks: &str) -> Option<LfsChangeInfo> {
    let mut old_lines: Vec<&str> = Vec::new();
    let mut new_lines: Vec<&str> = Vec::new();
    for line in hunks.lines() {
        if line.starts_with("@@") || line.starts_with("+++") || line.starts_with("---") {
            continue;
        }
        if let Some(rest) = line.strip_prefix('+') {
            new_lines.push(rest);
        } else if let Some(rest) = line.strip_prefix('-') {
            old_lines.push(rest);
        } else if let Some(rest) = line.strip_prefix(' ') {
            old_lines.push(rest);
            new_lines.push(rest);
        }
    }
    let new_ptr = parse_lfs_side(&new_lines);
    let old_ptr = parse_lfs_side(&old_lines);
    match (old_ptr, new_ptr) {
        (None, Some((oid, size))) => {
            let short = oid.get(..8).unwrap_or(&oid);
            Some(LfsChangeInfo {
                summary: format!(
                    "+ {path} [Git LFS · {} · sha256:{short}…]",
                    fmt_iec_bytes(size)
                ),
                oid,
                size,
                old_oid: None,
                old_size: None,
            })
        }
        (Some((old_oid, old_size)), Some((oid, size))) => {
            let short = oid.get(..8).unwrap_or(&oid);
            Some(LfsChangeInfo {
                summary: format!(
                    "~ {path} [Git LFS · {} -> {} · sha256:{short}…]",
                    fmt_iec_bytes(old_size),
                    fmt_iec_bytes(size)
                ),
                oid,
                size,
                old_oid: Some(old_oid),
                old_size: Some(old_size),
            })
        }
        (Some((old_oid, old_size)), None) => {
            let short = old_oid.get(..8).unwrap_or(&old_oid);
            Some(LfsChangeInfo {
                summary: format!(
                    "- {path} [Git LFS · {} · sha256:{short}…]",
                    fmt_iec_bytes(old_size)
                ),
                oid: String::new(),
                size: 0,
                old_oid: Some(old_oid),
                old_size: Some(old_size),
            })
        }
        (None, None) => None,
    }
}

/// Enforces the contract's limits: at most [`CODE_CHANGE_MAX_FILES`] files,
/// and a patch over [`CODE_CHANGE_MAX_PATCH_BYTES`], or one that would take the
/// turn past [`CODE_CHANGE_MAX_TOTAL_BYTES`], is left out and the file marked
/// truncated.
pub fn apply_code_change_budget(mut input: Vec<CodeChange>) -> Vec<CodeChange> {
    input.truncate(CODE_CHANGE_MAX_FILES);
    let mut total = 0;
    for c in input.iter_mut() {
        let Some(p) = c.patch.take() else { continue };
        if p.len() > CODE_CHANGE_MAX_PATCH_BYTES
            || total + p.len() > CODE_CHANGE_MAX_TOTAL_BYTES
            || c.truncated
        {
            c.truncated = true;
            continue;
        }
        total += p.len();
        c.patch = Some(p);
    }
    input
}

/// Enforces tree count, per-file, oversize, binary and total text-content
/// limits, prioritizing unchanged files in the budget since changed files
/// already carry their diffs.
pub fn apply_code_tree_budget_with_changed(
    mut input: Vec<CodeReviewFile>,
    changed_paths: &HashSet<String>,
) -> (Vec<CodeReviewFile>, bool) {
    let mut tree_truncated = false;
    if input.len() > CODE_REVIEW_MAX_TREE_FILES {
        input.truncate(CODE_REVIEW_MAX_TREE_FILES);
        tree_truncated = true;
    }
    let mut out = input;
    let mut total = 0usize;
    let mut apply_one = |f: &mut CodeReviewFile| {
        if f.binary || f.content.as_ref().is_some_and(|c| c.contains('\0')) {
            f.binary = true;
            f.content = None;
            f.truncated = false;
            return;
        }
        if f.size > CODE_REVIEW_OVERSIZE_FILE_BYTES {
            f.binary = false;
            f.content = None;
            f.truncated = true;
            return;
        }
        let Some(mut s) = f.content.take() else {
            return;
        };
        if f.size == 0 && !s.is_empty() {
            f.size = s.len() as i64;
        }
        if s.len() > CODE_REVIEW_MAX_FILE_BYTES {
            let mut n = CODE_REVIEW_MAX_FILE_BYTES;
            while !s.is_char_boundary(n) {
                n -= 1;
            }
            s.truncate(n);
            f.truncated = true;
        }
        if total + s.len() > CODE_REVIEW_MAX_TREE_TOTAL_BYTES {
            f.content = None;
            f.truncated = true;
            return;
        }
        total += s.len();
        f.content = Some(s);
    };
    for f in out.iter_mut().filter(|f| !changed_paths.contains(&f.path)) {
        apply_one(f);
    }
    for f in out.iter_mut().filter(|f| changed_paths.contains(&f.path)) {
        apply_one(f);
    }
    (out, tree_truncated)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn str_of(p: &Option<String>) -> String {
        p.clone().unwrap_or_else(|| "<nil>".to_string())
    }

    #[test]
    fn parse_code_changes_all_statuses() {
        const HUNK_A: &str = "@@ -1,2 +1,3 @@\n a\n+b\n c\n";
        const HUNK_B: &str = "@@ -1 +1 @@\n-x\n+y\n@@ -10 +10,2 @@\n z\n+w\n";
        let patch = format!(
            "diff --git a/mod.go b/mod.go\nindex 1..2 100644\n--- a/mod.go\n+++ b/mod.go\n{HUNK_B}\
diff --git a/new.txt b/new.txt\nnew file mode 100644\nindex 0..3\n--- /dev/null\n+++ b/new.txt\n{HUNK_A}\
diff --git a/gone.txt b/gone.txt\ndeleted file mode 100644\nindex 4..0\n--- a/gone.txt\n+++ /dev/null\n@@ -1 +0,0 @@\n-bye\n\
diff --git a/old name.txt b/new name.txt\nsimilarity index 80%\nrename from old name.txt\nrename to new name.txt\nindex 5..6 100644\n--- a/old name.txt\n+++ b/new name.txt\n@@ -1 +1 @@\n-o\n+n\n\
diff --git a/img.png b/img.png\nindex 7..8 100644\nBinary files a/img.png and b/img.png differ\n\
diff --git a/pure.txt b/moved.txt\nsimilarity index 100%\nrename from pure.txt\nrename to moved.txt\n\
diff --git a/mode.sh b/mode.sh\nold mode 100644\nnew mode 100755\n"
        );
        let numstat = "2\t2\tmod.go\0\
1\t0\tnew.txt\0\
0\t1\tgone.txt\0\
1\t1\t\0old name.txt\0new name.txt\0\
-\t-\timg.png\0\
0\t0\t\0pure.txt\0moved.txt\0\
0\t0\tmode.sh\0";
        let got = parse_code_changes(numstat.as_bytes(), &patch, false).expect("parse");
        // path, old, status, add, del, binary, has_patch
        let wants = [
            ("mod.go", "", "modified", 2, 2, false, true),
            ("new.txt", "", "added", 1, 0, false, true),
            ("gone.txt", "", "deleted", 0, 1, false, true),
            ("new name.txt", "old name.txt", "renamed", 1, 1, false, true),
            ("img.png", "", "modified", 0, 0, true, false),
            ("moved.txt", "pure.txt", "renamed", 0, 0, false, false),
            ("mode.sh", "", "modified", 0, 0, false, false),
        ];
        assert_eq!(got.len(), wants.len(), "{got:?}");
        for (i, w) in wants.iter().enumerate() {
            let g = &got[i];
            let old = g.old_path.clone().unwrap_or_default();
            assert!(
                g.path == w.0
                    && old == w.1
                    && g.status == w.2
                    && g.additions == w.3
                    && g.deletions == w.4
                    && g.binary == w.5
                    && g.patch.is_some() == w.6
                    && !g.truncated,
                "change {i} = {g:?}"
            );
        }
        assert_eq!(str_of(&got[0].patch), HUNK_B);
        assert_eq!(str_of(&got[1].patch), HUNK_A);
    }

    #[test]
    fn parse_code_changes_errors_and_cut() {
        assert!(
            parse_code_changes(b"", "", false)
                .expect("empty")
                .is_empty()
        );
        assert!(parse_code_changes(b"garbage\0", "", false).is_err());
        assert!(
            parse_code_changes(
                b"1\t1\ta\0",
                "diff --git a/zzz b/zzz\n@@ -1 +1 @@\n-a\n+b\n",
                false
            )
            .is_err()
        );
        assert!(parse_code_changes(b"1\t1\ta\0", "", false).is_err());
        // A cut patch drops its partial last section; later files keep no patch.
        let numstat = "1\t1\ta\0\
1\t1\tb\0\
1\t1\tc\0";
        let patch =
            "diff --git a/a b/a\n@@ -1 +1 @@\n-1\n+2\ndiff --git a/b b/b\n@@ -1 +1 @@\n-par";
        let got = parse_code_changes(numstat.as_bytes(), patch, true).expect("parse");
        assert!(got[0].patch.is_some() && !got[0].truncated);
        assert!(got[1].patch.is_none() && got[1].truncated);
        assert!(got[2].patch.is_none() && got[2].truncated);
    }

    #[test]
    fn untracked_change_cases() {
        let text = "diff --git a/n.txt b/n.txt\nnew file mode 100644\nindex 0..1\n--- /dev/null\n+++ b/n.txt\n@@ -0,0 +1,2 @@\n+one\n+two\n";
        let ch = untracked_change("n.txt", text, false);
        assert!(
            ch.status == "added"
                && ch.additions == 2
                && ch.deletions == 0
                && !ch.binary
                && !ch.truncated,
            "{ch:?}"
        );
        assert_eq!(str_of(&ch.patch), "@@ -0,0 +1,2 @@\n+one\n+two\n");
        let bin = untracked_change(
            "b.bin",
            "diff --git a/b.bin b/b.bin\nnew file mode 100644\nBinary files /dev/null and b/b.bin differ\n",
            false,
        );
        assert!(bin.binary && bin.patch.is_none() && bin.status == "added");
        let empty = untracked_change(
            "e",
            "diff --git a/e b/e\nnew file mode 100644\nindex 0..0\n",
            false,
        );
        assert!(empty.patch.is_none() && empty.additions == 0);
    }

    #[test]
    fn code_change_budget() {
        let mk = |n: usize| Some("x".repeat(n));
        let mut input = vec![
            CodeChange {
                path: "ok".into(),
                patch: mk(100),
                ..CodeChange::default()
            },
            CodeChange {
                path: "big".into(),
                patch: mk(CODE_CHANGE_MAX_PATCH_BYTES + 1),
                ..CodeChange::default()
            },
            CodeChange {
                path: "edge".into(),
                patch: mk(CODE_CHANGE_MAX_PATCH_BYTES),
                ..CodeChange::default()
            },
        ];
        for i in 0..4 {
            // 40 KB each: the total budget runs out
            input.push(CodeChange {
                path: format!("f{i}"),
                patch: mk(CODE_CHANGE_MAX_PATCH_BYTES),
                ..CodeChange::default()
            });
        }
        let got = apply_code_change_budget(input);
        assert!(got[0].patch.is_some() && !got[0].truncated);
        assert!(got[1].patch.is_none() && got[1].truncated);
        assert!(
            got[2].patch.is_some(),
            "a patch of exactly the limit is allowed"
        );
        let (mut kept, mut total) = (0, 0);
        for c in &got {
            if let Some(p) = &c.patch {
                kept += 1;
                total += p.len();
            } else {
                assert!(
                    c.truncated,
                    "{} lost its patch without being marked truncated",
                    c.path
                );
            }
        }
        assert!(
            total <= CODE_CHANGE_MAX_TOTAL_BYTES && kept != got.len() - 1,
            "total {total} bytes in {kept} patches"
        );
        let many = vec![CodeChange::default(); CODE_CHANGE_MAX_FILES + 5];
        assert_eq!(apply_code_change_budget(many).len(), CODE_CHANGE_MAX_FILES);
    }

    #[test]
    fn code_tree_budget_with_changed() {
        let mk = |s: &str| Some(s.to_string());
        let mut files = vec![
            CodeReviewFile {
                path: "ok.txt".into(),
                size: 5,
                content: mk("hello"),
                ..Default::default()
            },
            CodeReviewFile {
                path: "bin.dat".into(),
                size: 4,
                content: mk("a\0bc"),
                ..Default::default()
            },
            CodeReviewFile {
                path: "huge.bin".into(),
                size: CODE_REVIEW_OVERSIZE_FILE_BYTES + 1,
                content: mk("big"),
                ..Default::default()
            },
            CodeReviewFile {
                path: "slice.txt".into(),
                size: CODE_REVIEW_MAX_FILE_BYTES as i64 + 10,
                content: Some("a".repeat(CODE_REVIEW_MAX_FILE_BYTES + 10)),
                ..Default::default()
            },
            CodeReviewFile {
                path: "changed.txt".into(),
                size: 20 << 10,
                content: Some("c".repeat(20 << 10)),
                ..Default::default()
            },
        ];
        for i in 0..6 {
            let body = "b".repeat(CODE_REVIEW_MAX_FILE_BYTES);
            files.push(CodeReviewFile {
                path: format!("pad{i}.txt"),
                size: body.len() as i64,
                content: Some(body),
                ..Default::default()
            });
        }
        let changed: HashSet<String> = HashSet::from(["changed.txt".to_string()]);
        let (got, tree_trunc) = apply_code_tree_budget_with_changed(files, &changed);
        assert!(!tree_trunc);
        let by = |p: &str| got.iter().find(|f| f.path == p).expect("file").clone();
        let bin = by("bin.dat");
        assert!(bin.binary && bin.content.is_none() && !bin.truncated);
        let huge = by("huge.bin");
        assert!(!huge.binary && huge.content.is_none() && huge.truncated);
        let slice = by("slice.txt");
        assert!(
            slice
                .content
                .as_ref()
                .is_some_and(|c| c.len() == CODE_REVIEW_MAX_FILE_BYTES)
                && slice.truncated
        );
        let ok = by("ok.txt");
        assert!(ok.content.as_deref() == Some("hello") && !ok.truncated);
        let ch = by("changed.txt");
        assert!(
            ch.content.is_none() && ch.truncated,
            "changed.txt should yield to unchanged budget"
        );
        let many = vec![
            CodeReviewFile {
                path: "f".into(),
                ..Default::default()
            };
            CODE_REVIEW_MAX_TREE_FILES + 5
        ];
        let (trimmed, trunc) = apply_code_tree_budget_with_changed(many, &HashSet::new());
        assert!(trimmed.len() == CODE_REVIEW_MAX_TREE_FILES && trunc);
    }

    #[test]
    fn parse_code_changes_formats_lfs_pointer_add_modify_and_delete() {
        let oid1 = "9f3a1b2c00000000000000000000000000000000000000000000000000001111";
        let oid2 = "abcdef1200000000000000000000000000000000000000000000000000002222";
        let numstat = "3\t0\tassets/hero.png\x002\t2\tassets/theme.ogg\x000\t3\tassets/old.glb\x00";
        let patch = format!(
            "diff --git a/assets/hero.png b/assets/hero.png\n\
             new file mode 100644\n\
             --- /dev/null\n\
             +++ b/assets/hero.png\n\
             @@ -0,0 +1,3 @@\n\
             +version https://git-lfs.github.com/spec/v1\n\
             +oid sha256:{oid1}\n\
             +size 4404019\n\
             diff --git a/assets/theme.ogg b/assets/theme.ogg\n\
             --- a/assets/theme.ogg\n\
             +++ b/assets/theme.ogg\n\
             @@ -1,3 +1,3 @@\n\
             \x20version https://git-lfs.github.com/spec/v1\n\
             -oid sha256:{oid1}\n\
             -size 1048576\n\
             +oid sha256:{oid2}\n\
             +size 2097152\n\
             diff --git a/assets/old.glb b/assets/old.glb\n\
             deleted file mode 100644\n\
             --- a/assets/old.glb\n\
             +++ /dev/null\n\
             @@ -1,3 +0,0 @@\n\
             -version https://git-lfs.github.com/spec/v1\n\
             -oid sha256:{oid1}\n\
             -size 524288\n"
        );
        let got = parse_code_changes(numstat.as_bytes(), &patch, false).expect("parse lfs");
        assert_eq!(got.len(), 3);

        let hero_lfs = got[0].lfs.as_ref().expect("added lfs");
        assert_eq!(hero_lfs.oid, oid1);
        assert_eq!(hero_lfs.size, 4_404_019);
        assert_eq!(
            hero_lfs.summary,
            "+ assets/hero.png [Git LFS · 4.2 MiB · sha256:9f3a1b2c…]"
        );
        assert_eq!(got[0].patch.as_deref(), Some(hero_lfs.summary.as_str()));

        let theme_lfs = got[1].lfs.as_ref().expect("modified lfs");
        assert_eq!(theme_lfs.old_oid.as_deref(), Some(oid1));
        assert_eq!(theme_lfs.old_size, Some(1_048_576));
        assert_eq!(theme_lfs.oid, oid2);
        assert_eq!(theme_lfs.size, 2_097_152);
        assert!(theme_lfs.summary.contains("1.0 MiB -> 2.0 MiB"));

        let old_lfs = got[2].lfs.as_ref().expect("deleted lfs");
        assert_eq!(old_lfs.old_oid.as_deref(), Some(oid1));
        assert!(
            old_lfs
                .summary
                .starts_with("- assets/old.glb [Git LFS · 512.0 KiB")
        );
    }
}
