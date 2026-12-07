//! `changeset`: the files a change touched. JSON, or `git status --short`, `git diff --stat` and
//! `git diff --numstat` output.

use std::collections::HashMap;

use super::json::{self, Obj};
use super::text::{self, clamped, clamped_count};
use crate::rich_blocks::RbError;

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbChangeset {
    pub title: Option<String>,
    pub files: Vec<RbChangesetFile>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbChangesetFile {
    pub path: String,
    pub status: RbChangeStatus,
    /// A renamed file's old path.
    pub from: Option<String>,
    pub additions: Option<i64>,
    pub deletions: Option<i64>,
    /// Whether git reported the file as binary (no line counts).
    pub binary: bool,
    pub note: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum RbChangeStatus {
    Added,
    Modified,
    Deleted,
    Renamed,
}

impl RbChangeStatus {
    /// From a status word or git's letter.
    fn from_word(word: &str) -> Option<Self> {
        Some(match word.to_lowercase().as_str() {
            "a" | "added" | "add" | "new" | "created" | "untracked" | "??" | "c" | "copied" => {
                Self::Added
            }
            "m" | "modified" | "changed" | "updated" | "u" | "t" => Self::Modified,
            "d" | "deleted" | "removed" | "delete" => Self::Deleted,
            "r" | "renamed" | "moved" | "rename" => Self::Renamed,
            _ => return None,
        })
    }
}

impl RbChangesetFile {
    fn new(path: String, status: RbChangeStatus, from: Option<String>) -> Self {
        RbChangesetFile {
            path,
            status,
            from,
            additions: None,
            deletions: None,
            binary: false,
            note: None,
        }
    }
}

/// Parses a `changeset` fence body.
#[uniffi::export]
pub fn parse_rb_changeset(source: String) -> Result<RbChangeset, RbError> {
    if !json::looks_like_json(&source) {
        return parse_raw(&source);
    }
    let obj = json::object(&source, "changeset")?;
    let files: Vec<RbChangesetFile> = json::objects(&obj, &["files"])
        .into_iter()
        .filter_map(file_from)
        .collect();
    if files.is_empty() {
        return Err(RbError::invalid(
            "A changeset block needs files, each with a path.",
        ));
    }
    Ok(RbChangeset {
        title: json::string(&obj, &["title"]),
        files,
    })
}

fn file_from(f: &Obj) -> Option<RbChangesetFile> {
    let path = json::string(f, &["path", "file"])?;
    let from = json::string(f, &["from", "oldPath"]);
    let status = json::string(f, &["status"])
        .and_then(|s| RbChangeStatus::from_word(&s))
        .unwrap_or(if from.is_none() {
            RbChangeStatus::Modified
        } else {
            RbChangeStatus::Renamed
        });
    Some(RbChangesetFile {
        path,
        status,
        from,
        additions: json::int(f, &["additions", "added", "insertions"]).map(clamped),
        deletions: json::int(f, &["deletions", "removed"]).map(clamped),
        binary: json::boolean(f, &["binary"]).unwrap_or(false),
        note: json::string(f, &["note"]),
    })
}

/// Files a paste lists, merged by path.
#[derive(Default)]
struct Files {
    files: Vec<RbChangesetFile>,
    index_by_path: HashMap<String, usize>,
}

impl Files {
    /// A file a paste lists twice (`git status` and `--stat`) is one row: the counts from the
    /// format that has them, the status from whichever says more than "modified".
    fn add(&mut self, file: RbChangesetFile) {
        let Some(&i) = self.index_by_path.get(&file.path) else {
            self.index_by_path
                .insert(file.path.clone(), self.files.len());
            self.files.push(file);
            return;
        };
        let existing = &mut self.files[i];
        if file.additions.is_some() || file.deletions.is_some() || file.binary {
            existing.additions = file.additions;
            existing.deletions = file.deletions;
            existing.binary = file.binary;
        }
        if file.status != RbChangeStatus::Modified {
            existing.status = file.status;
        }
        if file.from.is_some() {
            existing.from = file.from;
        }
    }
}

fn renamed_or_modified(from: &Option<String>) -> RbChangeStatus {
    if from.is_none() {
        RbChangeStatus::Modified
    } else {
        RbChangeStatus::Renamed
    }
}

/// `git status --short`, `git diff --stat` and `git diff --numstat`, line by line, so a paste of
/// more than one still reads. `--stat --summary`'s create/delete mode lines set the status of a
/// file already listed.
fn parse_raw(code: &str) -> Result<RbChangeset, RbError> {
    let mut files = Files::default();
    for line in text::lines(code) {
        if text::is_blank(&line) {
            continue;
        }
        if let Some(m) = regex!(r"^(\d+|-)\t(\d+|-)\t(.+)$").captures(&line) {
            let (path, from) = split_rename(&m[3], "=>");
            let binary = &m[1] == "-";
            let mut file = RbChangesetFile::new(path, renamed_or_modified(&from), from);
            if !binary {
                file.additions = clamped_count(&m[1]);
                file.deletions = clamped_count(&m[2]);
            }
            file.binary = binary;
            files.add(file);
        } else if regex!(r"^\s*\d+ files? changed.*$").is_match(&line) {
            continue;
        } else if let Some(m) = regex!(r"^\s*(create|delete) mode \d+ (.+)$").captures(&line) {
            let path = unquote(&m[2]);
            if let Some(&i) = files.index_by_path.get(&path) {
                files.files[i].status = if &m[1] == "create" {
                    RbChangeStatus::Added
                } else {
                    RbChangeStatus::Deleted
                };
            }
        } else if let Some(m) = regex!(r"^\s*(.+?)\s+\|\s+(.*)$").captures(&line) {
            let (path, from) = split_rename(&text::trimmed(&m[1]), "=>");
            let mut file = RbChangesetFile::new(path, renamed_or_modified(&from), from);
            let rhs = text::trimmed(&m[2]);
            if let Some(bin) = regex!(r"^Bin(?: (\d+) -> (\d+) bytes)?$").captures(&rhs) {
                file.binary = true;
                let is = |i: usize| bin.get(i).is_some_and(|g| g.as_str() == "0");
                if is(1) && file.status == RbChangeStatus::Modified {
                    file.status = RbChangeStatus::Added;
                }
                if is(2) && file.status == RbChangeStatus::Modified {
                    file.status = RbChangeStatus::Deleted;
                }
            } else if let Some(counts) = regex!(r"^(\d+)\s*([+-]*)$").captures(&rhs)
                && let Some(total) = clamped_count(&counts[1])
            {
                // The bar is scaled when the change is big, so split the total in its ratio.
                let plus = counts[2].chars().filter(|&c| c == '+').count();
                let minus = counts[2].chars().count() - plus;
                let additions = if plus + minus == 0 {
                    0
                } else {
                    (total as f64 * plus as f64 / (plus + minus) as f64).round() as i64
                };
                file.additions = Some(additions);
                file.deletions = Some(total - additions);
            } else {
                continue;
            }
            files.add(file);
        } else if let Some(m) = regex!(r"^([ MADRCUT?!])([ MADRCUT?!]) (.+)$").captures(&line) {
            let xy = format!("{}{}", &m[1], &m[2]);
            if xy == "!!" || xy == "  " {
                continue;
            }
            let letter = if xy == "??" {
                "??".to_string()
            } else {
                xy.chars().find(|&c| c != ' ').unwrap_or('M').to_string()
            };
            let status = RbChangeStatus::from_word(&letter).unwrap_or(RbChangeStatus::Modified);
            let (path, from) = if status == RbChangeStatus::Renamed || letter == "C" {
                split_rename(&m[3], "->")
            } else {
                (unquote(&m[3]), None)
            };
            let from = if letter == "C" { None } else { from };
            files.add(RbChangesetFile::new(path, status, from));
        }
    }
    if files.files.is_empty() {
        return Err(RbError::invalid(
            "A changeset block needs files: paste git status --short, git diff --stat or --numstat output.",
        ));
    }
    Ok(RbChangeset {
        title: None,
        files: files.files,
    })
}

/// `old -> new`, `old => new` and `dir/{old => new}/file` into (new, old); a plain path into
/// (path, None).
fn split_rename(raw: &str, arrow: &str) -> (String, Option<String>) {
    let text = text::trimmed(raw);
    let sep = format!(" {arrow} ");
    if let Some(open) = text.find('{')
        && let Some(close) = text[open..].find('}').map(|c| open + c)
    {
        let inner = &text[open + 1..close];
        if let Some(r) = inner.find(&sep) {
            let prefix = &text[..open];
            let suffix = &text[close + 1..];
            let join = |middle: &str| format!("{prefix}{middle}{suffix}").replace("//", "/");
            return (join(&inner[r + sep.len()..]), Some(join(&inner[..r])));
        }
    }
    if let Some(r) = text.find(&sep) {
        return (unquote(&text[r + sep.len()..]), Some(unquote(&text[..r])));
    }
    (unquote(&text), None)
}

/// Git quotes paths with spaces or unusual characters.
fn unquote(s: &str) -> String {
    let t = text::trimmed(s);
    if t.chars().count() >= 2 && t.starts_with('"') && t.ends_with('"') {
        return t[1..t.len() - 1].replace("\\\"", "\"");
    }
    t
}

#[cfg(test)]
mod tests {
    use super::*;
    use RbChangeStatus::*;

    fn parse(source: &str) -> RbChangeset {
        parse_rb_changeset(source.into()).unwrap()
    }

    fn statuses(spec: &RbChangeset) -> Vec<RbChangeStatus> {
        spec.files.iter().map(|f| f.status).collect()
    }

    fn total_additions(spec: &RbChangeset) -> i64 {
        spec.files.iter().map(|f| f.additions.unwrap_or(0)).sum()
    }

    #[test]
    fn parses_the_playbook_example() {
        let spec = parse(
            r#"{"title":"Rich block contract","files":[{"path":"macos/Sources/VesperCore/Native/Chat/RichBlocks/ChatRichBlock.swift","status":"added","additions":320,"note":"kinds and parse dispatch"},{"path":"macos/Sources/VesperCore/Native/Chat/ChatTranscriptLogic.swift","status":"modified","additions":14,"deletions":1},{"path":"docs/old-visuals.md","status":"deleted","deletions":40},{"path":"server/internal/harness/blocks.go","status":"renamed","from":"server/internal/harness/reply.go"}]}"#,
        );
        assert_eq!(spec.title.as_deref(), Some("Rich block contract"));
        assert_eq!(statuses(&spec), [Added, Modified, Deleted, Renamed]);
        assert_eq!(
            spec.files[0].note.as_deref(),
            Some("kinds and parse dispatch")
        );
        assert_eq!(
            spec.files[3].from.as_deref(),
            Some("server/internal/harness/reply.go")
        );
        assert_eq!(total_additions(&spec), 334);
        assert_eq!(spec.files[2].deletions, Some(40));
    }

    #[test]
    fn accepts_status_letters() {
        let spec = parse(
            r#"{"files":[{"path":"a","status":"A"},{"path":"b","status":"D"},{"path":"c","status":"R","from":"z"},{"path":"d"},{"path":"e","from":"f"}]}"#,
        );
        assert_eq!(
            statuses(&spec),
            [Added, Deleted, Renamed, Modified, Renamed]
        );
        assert!(
            spec.files
                .iter()
                .all(|f| f.additions.is_none() && f.deletions.is_none())
        );
    }

    #[test]
    fn reads_git_status_short() {
        let spec = parse(
            " M macos/Sources/A.swift\nM  server/b.go\nA  docs/new.md\nD  old.txt\nR  src/old.ts -> src/new.ts\n?? scratch.txt\n!! ignored.log",
        );
        let paths: Vec<_> = spec.files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(
            paths,
            [
                "macos/Sources/A.swift",
                "server/b.go",
                "docs/new.md",
                "old.txt",
                "src/new.ts",
                "scratch.txt"
            ]
        );
        assert_eq!(
            statuses(&spec),
            [Modified, Modified, Added, Deleted, Renamed, Added]
        );
        assert_eq!(spec.files[4].from.as_deref(), Some("src/old.ts"));
        assert!(
            spec.files
                .iter()
                .all(|f| f.additions.is_none() && f.deletions.is_none())
        );
    }

    #[test]
    fn reads_git_diff_stat() {
        let spec = parse(
            " macos/Sources/VesperCore/ChatRichBlock.swift       | 320 ++++++++++++++++++\n docs/{old-visuals.md => visuals.md}                |   4 +++-\n server/harness/reply.go => server/harness/blocks.go |   0\n assets/logo.png                                    | Bin 0 -> 1234 bytes\n assets/old.png                                     | Bin 999 -> 0 bytes\n 5 files changed, 323 insertions(+), 1 deletion(-)",
        );
        assert_eq!(spec.files.len(), 5);
        assert_eq!(spec.files[0].additions, Some(320));
        assert_eq!(spec.files[0].deletions, Some(0));
        assert_eq!(spec.files[1].path, "docs/visuals.md");
        assert_eq!(spec.files[1].from.as_deref(), Some("docs/old-visuals.md"));
        assert_eq!(spec.files[1].status, Renamed);
        assert_eq!(spec.files[1].additions, Some(3));
        assert_eq!(spec.files[1].deletions, Some(1));
        assert_eq!(spec.files[2].path, "server/harness/blocks.go");
        assert_eq!(
            spec.files[2].from.as_deref(),
            Some("server/harness/reply.go")
        );
        assert_eq!(spec.files[3].status, Added);
        assert!(spec.files[3].binary);
        assert_eq!(spec.files[4].status, Deleted);
        assert_eq!(total_additions(&spec), 323);
    }

    #[test]
    fn reads_git_diff_numstat() {
        let spec = parse(
            "320\t0\tmacos/Sources/VesperCore/ChatRichBlock.swift\n14\t1\tChatTranscriptLogic.swift\n-\t-\tassets/logo.png\n0\t0\tserver/{reply.go => blocks.go}\n",
        );
        assert_eq!(spec.files.len(), 4);
        assert_eq!(spec.files[1].additions, Some(14));
        assert_eq!(spec.files[1].deletions, Some(1));
        assert_eq!(spec.files[1].path, "ChatTranscriptLogic.swift");
        assert!(spec.files[2].binary);
        assert_eq!(spec.files[2].additions, None);
        assert_eq!(spec.files[3].path, "server/blocks.go");
        assert_eq!(spec.files[3].from.as_deref(), Some("server/reply.go"));
        assert_eq!(spec.files[3].status, Renamed);
    }

    #[test]
    fn merges_a_file_listed_by_two_formats() {
        let spec = parse(" M a.go\n?? new.go\n a.go | 3 ++-\n5\t0\tnew.go");
        let mut a = RbChangesetFile::new("a.go".into(), Modified, None);
        a.additions = Some(2);
        a.deletions = Some(1);
        let mut new = RbChangesetFile::new("new.go".into(), Added, None);
        new.additions = Some(5);
        new.deletions = Some(0);
        assert_eq!(spec.files, vec![a, new]);
    }

    #[test]
    fn create_and_delete_mode_lines_set_the_status() {
        let spec = parse(
            " a.go | 3 +++\n b.go | 2 --\n create mode 100644 a.go\n delete mode 100644 b.go",
        );
        assert_eq!(statuses(&spec), [Added, Deleted]);
    }

    #[test]
    fn clamps_huge_line_counts() {
        let json =
            parse(r#"{"files":[{"path":"a","additions":9223372036854775807,"deletions":1}]}"#);
        assert_eq!(json.files[0].additions, Some(1_000_000_000));
        let raw = parse("9223372036854775807\t9223372036854775807\ta\n1\t1\tb");
        assert_eq!(total_additions(&raw), 1_000_000_001);
    }

    #[test]
    fn rename_splitting() {
        assert_eq!(
            split_rename("src/{ => sub}/a.go", "=>"),
            ("src/sub/a.go".into(), Some("src/a.go".into()))
        );
        assert_eq!(
            split_rename("{a => b}/x.md", "=>"),
            ("b/x.md".into(), Some("a/x.md".into()))
        );
        assert_eq!(split_rename("plain.txt", "->"), ("plain.txt".into(), None));
        assert_eq!(unquote(r#""a \"b\".txt""#), r#"a "b".txt"#);
    }

    #[test]
    fn errors() {
        let err = |s: &str| parse_rb_changeset(s.into()).unwrap_err().to_string();
        assert_eq!(
            err(r#"{"files":[{"status":"added"}]}"#),
            "A changeset block needs files, each with a path."
        );
        assert_eq!(
            err("nothing to see"),
            "A changeset block needs files: paste git status --short, git diff --stat or --numstat output."
        );
    }
}
