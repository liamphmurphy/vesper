//! Changed/read file extraction, unified diff hunk parsing, edit diff synthesis,
//! and Shiki language detection (`RunFilesLogic.swift`).

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct EnTlDiffRow {
    pub id: i64,
    pub kind: String,
    pub text: String,
    pub old_line: Option<i64>,
    pub new_line: Option<i64>,
}

pub type DiffRow = EnTlDiffRow;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct EnTlDiffHunk {
    pub id: i64,
    pub header: String,
    pub old_start: i64,
    pub new_start: i64,
    pub rows: Vec<EnTlDiffRow>,
}

pub type DiffHunk = EnTlDiffHunk;

pub fn language_for_path(path: &str) -> Option<&'static str> {
    let name = path
        .split('/')
        .rfind(|s| !s.is_empty())
        .unwrap_or(path)
        .to_ascii_lowercase();
    match name.as_str() {
        "dockerfile" => return Some("docker"),
        "makefile" | "gnumakefile" => return Some("make"),
        _ => {}
    }
    let dot = name.rfind('.')?;
    let ext = name.get(dot + 1..)?;
    match ext {
        "ts" | "mts" | "cts" => Some("typescript"),
        "tsx" => Some("tsx"),
        "js" | "mjs" | "cjs" => Some("javascript"),
        "jsx" => Some("jsx"),
        "json" => Some("json"),
        "go" => Some("go"),
        "py" => Some("python"),
        "rb" => Some("ruby"),
        "rs" => Some("rust"),
        "java" => Some("java"),
        "kt" | "kts" => Some("kotlin"),
        "swift" => Some("swift"),
        "c" | "h" => Some("c"),
        "cc" | "cpp" | "hpp" => Some("cpp"),
        "cs" => Some("csharp"),
        "php" => Some("php"),
        "sh" | "bash" | "zsh" => Some("shellscript"),
        "yaml" | "yml" => Some("yaml"),
        "toml" => Some("toml"),
        "md" => Some("markdown"),
        "html" => Some("html"),
        "css" => Some("css"),
        "scss" => Some("scss"),
        "sql" => Some("sql"),
        "mk" => Some("make"),
        _ => None,
    }
}

pub fn split_path(path: &str) -> (String, String) {
    let parts: Vec<&str> = path.split('/').collect();
    let file_name = parts.last().copied().unwrap_or(path).to_string();
    let directory = if parts.len() > 1 {
        parts
            .get(..parts.len() - 1)
            .map(|slice| slice.join("/"))
            .unwrap_or_default()
    } else {
        String::new()
    };
    (file_name, directory)
}

/// Parses `@@ -a[,b] +c[,d] @@...` returning `(old_start, new_start)`.
pub fn parse_hunk_header(line: &str) -> Option<(i64, i64)> {
    let rest = line.strip_prefix("@@ -")?;
    let space1 = rest.find(' ')?;
    let old_part = rest.get(..space1)?;
    let old_num_str = match old_part.split_once(',') {
        Some((a, b)) => {
            if b.is_empty() || !b.bytes().all(|c| c.is_ascii_digit()) {
                return None;
            }
            a
        }
        None => old_part,
    };
    if old_num_str.is_empty() || !old_num_str.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let old_start: i64 = old_num_str.parse().ok()?;

    let after_space1 = rest.get(space1 + 1..)?;
    let after_plus = after_space1.strip_prefix('+')?;
    let space2 = after_plus.find(" @@")?;
    let new_part = after_plus.get(..space2)?;
    let new_num_str = match new_part.split_once(',') {
        Some((c, d)) => {
            if d.is_empty() || !d.bytes().all(|ch| ch.is_ascii_digit()) {
                return None;
            }
            c
        }
        None => new_part,
    };
    if new_num_str.is_empty() || !new_num_str.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let new_start: i64 = new_num_str.parse().ok()?;
    Some((old_start, new_start))
}

pub fn parse_patch(patch: &str) -> Vec<DiffRow> {
    let mut lines: Vec<&str> = patch.split('\n').collect();
    if lines.last() == Some(&"") {
        lines.pop();
    }
    let mut rows = Vec::with_capacity(lines.len());
    let mut old_line: i64 = 0;
    let mut new_line: i64 = 0;

    for (id, line) in lines.into_iter().enumerate() {
        let id = id as i64;
        if let Some((os, ns)) = parse_hunk_header(line) {
            old_line = os;
            new_line = ns;
            rows.push(DiffRow {
                id,
                kind: "hunk".to_string(),
                text: line.to_string(),
                old_line: None,
                new_line: None,
            });
        } else if line.starts_with('\\') {
            rows.push(DiffRow {
                id,
                kind: "meta".to_string(),
                text: line.to_string(),
                old_line: None,
                new_line: None,
            });
        } else if let Some(rest) = line.strip_prefix('+') {
            rows.push(DiffRow {
                id,
                kind: "addition".to_string(),
                text: rest.to_string(),
                old_line: None,
                new_line: Some(new_line),
            });
            new_line += 1;
        } else if let Some(rest) = line.strip_prefix('-') {
            rows.push(DiffRow {
                id,
                kind: "deletion".to_string(),
                text: rest.to_string(),
                old_line: Some(old_line),
                new_line: None,
            });
            old_line += 1;
        } else {
            let text = line.strip_prefix(' ').unwrap_or(line);
            rows.push(DiffRow {
                id,
                kind: "context".to_string(),
                text: text.to_string(),
                old_line: Some(old_line),
                new_line: Some(new_line),
            });
            old_line += 1;
            new_line += 1;
        }
    }
    rows
}

pub fn parse_hunks(patch: &str) -> Vec<DiffHunk> {
    let rows = parse_patch(patch);
    let mut hunks = Vec::new();
    let mut current_rows: Vec<DiffRow> = Vec::new();
    let mut current_header = String::new();
    let mut current_old_start: i64 = 1;
    let mut current_new_start: i64 = 1;
    let mut hunk_id: i64 = 0;

    let flush = |hunks: &mut Vec<DiffHunk>,
                 current_rows: &mut Vec<DiffRow>,
                 current_header: &str,
                 current_old_start: i64,
                 current_new_start: i64,
                 hunk_id: &mut i64| {
        if current_rows.is_empty() && current_header.is_empty() {
            return;
        }
        let header = if current_header.is_empty() {
            format!("@@ -{current_old_start} +{current_new_start} @@")
        } else {
            current_header.to_string()
        };
        hunks.push(DiffHunk {
            id: *hunk_id,
            header,
            old_start: current_old_start,
            new_start: current_new_start,
            rows: std::mem::take(current_rows),
        });
        *hunk_id += 1;
    };

    for row in rows {
        if row.kind == "hunk" {
            flush(
                &mut hunks,
                &mut current_rows,
                &current_header,
                current_old_start,
                current_new_start,
                &mut hunk_id,
            );
            current_header = row.text.clone();
            if let Some((os, ns)) = parse_hunk_header(&row.text) {
                current_old_start = os;
                current_new_start = ns;
            }
        } else {
            current_rows.push(row);
        }
    }
    flush(
        &mut hunks,
        &mut current_rows,
        &current_header,
        current_old_start,
        current_new_start,
        &mut hunk_id,
    );
    hunks
}

fn split_lines(s: &str) -> Vec<&str> {
    let mut lines: Vec<&str> = s.split('\n').collect();
    if lines.len() > 1 && lines.last() == Some(&"") {
        lines.pop();
    }
    lines
}

pub fn synthesize_edit_diff(old_string: &str, new_string: &str, start_line: i64) -> DiffHunk {
    let old_lines = split_lines(old_string);
    let new_lines = split_lines(new_string);

    let mut prefix = 0usize;
    while prefix < old_lines.len()
        && prefix < new_lines.len()
        && old_lines.get(prefix) == new_lines.get(prefix)
    {
        prefix += 1;
    }

    let mut suffix = 0usize;
    while suffix < old_lines.len().saturating_sub(prefix)
        && suffix < new_lines.len().saturating_sub(prefix)
        && old_lines.get(old_lines.len() - 1 - suffix)
            == new_lines.get(new_lines.len() - 1 - suffix)
    {
        suffix += 1;
    }

    let lead_start = prefix.saturating_sub(3);
    let context_lead = old_lines.get(lead_start..prefix).unwrap_or(&[]);
    let lead_skipped = prefix.saturating_sub(context_lead.len()) as i64;
    let old_mid = old_lines
        .get(prefix..old_lines.len().saturating_sub(suffix))
        .unwrap_or(&[]);
    let new_mid = new_lines
        .get(prefix..new_lines.len().saturating_sub(suffix))
        .unwrap_or(&[]);
    let trail_start = old_lines.len().saturating_sub(suffix);
    let trail_end = (trail_start + 3).min(old_lines.len());
    let context_trail = old_lines.get(trail_start..trail_end).unwrap_or(&[]);

    let old_start = start_line + lead_skipped;
    let new_start = start_line + lead_skipped;
    let mut old_no = old_start;
    let mut new_no = new_start;
    let mut row_id: i64 = 0;
    let mut rows = Vec::new();

    for &line in context_lead {
        rows.push(DiffRow {
            id: row_id,
            kind: "context".to_string(),
            text: line.to_string(),
            old_line: Some(old_no),
            new_line: Some(new_no),
        });
        old_no += 1;
        new_no += 1;
        row_id += 1;
    }
    for &line in old_mid {
        rows.push(DiffRow {
            id: row_id,
            kind: "deletion".to_string(),
            text: line.to_string(),
            old_line: Some(old_no),
            new_line: None,
        });
        old_no += 1;
        row_id += 1;
    }
    for &line in new_mid {
        rows.push(DiffRow {
            id: row_id,
            kind: "addition".to_string(),
            text: line.to_string(),
            old_line: None,
            new_line: Some(new_no),
        });
        new_no += 1;
        row_id += 1;
    }
    for &line in context_trail {
        rows.push(DiffRow {
            id: row_id,
            kind: "context".to_string(),
            text: line.to_string(),
            old_line: Some(old_no),
            new_line: Some(new_no),
        });
        old_no += 1;
        new_no += 1;
        row_id += 1;
    }

    let old_count = context_lead.len() + old_mid.len() + context_trail.len();
    let new_count = context_lead.len() + new_mid.len() + context_trail.len();
    let header = format!("@@ -{old_start},{old_count} +{new_start},{new_count} @@");

    DiffHunk {
        id: 0,
        header,
        old_start,
        new_start,
        rows,
    }
}

// --- Typed UniFFI exports ---

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum EnTlDiffRowKind {
    Hunk,
    Meta,
    Addition,
    Deletion,
    Context,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct EnTlSplitPath {
    pub file_name: String,
    pub directory: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct EnTlHunkHeader {
    pub old_start: i64,
    pub new_start: i64,
}

#[uniffi::export]
pub fn en_tl_rf_language_for_path(path: String) -> Option<String> {
    language_for_path(&path).map(str::to_string)
}

#[uniffi::export]
pub fn en_tl_rf_split_path(path: String) -> EnTlSplitPath {
    let (file_name, directory) = split_path(&path);
    EnTlSplitPath {
        file_name,
        directory,
    }
}

#[uniffi::export]
pub fn en_tl_rf_parse_hunk_header(line: String) -> Option<EnTlHunkHeader> {
    parse_hunk_header(&line).map(|(old_start, new_start)| EnTlHunkHeader {
        old_start,
        new_start,
    })
}

#[uniffi::export]
pub fn en_tl_rf_parse_patch(patch: String) -> Vec<EnTlDiffRow> {
    parse_patch(&patch)
}

#[uniffi::export]
pub fn en_tl_rf_parse_hunks(patch: String) -> Vec<EnTlDiffHunk> {
    parse_hunks(&patch)
}

#[uniffi::export]
pub fn en_tl_rf_synthesize_edit_diff(
    old_string: String,
    new_string: String,
    start_line: i64,
) -> EnTlDiffHunk {
    synthesize_edit_diff(&old_string, &new_string, start_line)
}

// MARK: - Wire DTOs & Dispatch

#[derive(Deserialize)]
struct PathReq {
    path: String,
}

#[derive(Serialize)]
struct OptStringResp {
    value: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SplitPathResp {
    file_name: String,
    directory: String,
}

#[derive(Deserialize)]
struct LineReq {
    line: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct HunkHeaderResp {
    old_start: i64,
    new_start: i64,
}

#[derive(Serialize)]
struct OptHunkHeaderResp {
    header: Option<HunkHeaderResp>,
}

#[derive(Deserialize)]
struct PatchReq {
    patch: String,
}

#[derive(Serialize)]
struct RowsResp {
    rows: Vec<DiffRow>,
}

#[derive(Serialize)]
struct HunksResp {
    hunks: Vec<DiffHunk>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SynthesizeReq {
    old_string: String,
    new_string: String,
    start_line: i64,
}

pub fn dispatch(op: &str, input_json: &str) -> Result<String, String> {
    match op {
        "run_files.language_for_path" => {
            let req: PathReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&OptStringResp {
                value: language_for_path(&req.path).map(str::to_string),
            })
            .map_err(|e| e.to_string())
        }
        "run_files.split_path" => {
            let req: PathReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            let (file_name, directory) = split_path(&req.path);
            serde_json::to_string(&SplitPathResp {
                file_name,
                directory,
            })
            .map_err(|e| e.to_string())
        }
        "run_files.parse_hunk_header" => {
            let req: LineReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            let header =
                parse_hunk_header(&req.line).map(|(old_start, new_start)| HunkHeaderResp {
                    old_start,
                    new_start,
                });
            serde_json::to_string(&OptHunkHeaderResp { header }).map_err(|e| e.to_string())
        }
        "run_files.parse_patch" => {
            let req: PatchReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&RowsResp {
                rows: parse_patch(&req.patch),
            })
            .map_err(|e| e.to_string())
        }
        "run_files.parse_hunks" => {
            let req: PatchReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&HunksResp {
                hunks: parse_hunks(&req.patch),
            })
            .map_err(|e| e.to_string())
        }
        "run_files.synthesize_edit_diff" => {
            let req: SynthesizeReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            let hunk = synthesize_edit_diff(&req.old_string, &req.new_string, req.start_line);
            serde_json::to_string(&hunk).map_err(|e| e.to_string())
        }
        _ => Err(format!("unknown run_files op: {op}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn language_detection_covers_names_and_extensions() {
        assert_eq!(language_for_path("server/Dockerfile"), Some("docker"));
        assert_eq!(language_for_path("Makefile"), Some("make"));
        assert_eq!(language_for_path("src/main.rs"), Some("rust"));
        assert_eq!(language_for_path("app/View.swift"), Some("swift"));
        assert_eq!(language_for_path("README.txt"), None);
    }

    #[test]
    fn parses_hunk_headers_and_patches() {
        assert_eq!(
            parse_hunk_header("@@ -10,4 +12,6 @@ fn foo"),
            Some((10, 12))
        );
        assert_eq!(parse_hunk_header("@@ -1 +1 @@"), Some((1, 1)));
        assert_eq!(parse_hunk_header("not a hunk"), None);

        let patch = "@@ -1,3 +1,3 @@\n a\n-b\n+B\n c\n\\ No newline\n";
        let hunks = parse_hunks(patch);
        assert_eq!(hunks.len(), 1);
        assert_eq!(hunks[0].rows.len(), 5);
        assert_eq!(hunks[0].rows[1].kind, "deletion");
        assert_eq!(hunks[0].rows[1].old_line, Some(2));
        assert_eq!(hunks[0].rows[2].kind, "addition");
        assert_eq!(hunks[0].rows[2].new_line, Some(2));
        assert_eq!(hunks[0].rows[4].kind, "meta");
    }

    #[test]
    fn synthesizes_edit_diff_with_context() {
        let old = "1\n2\n3\n4\nold\n6\n7\n8\n9";
        let new = "1\n2\n3\n4\nnew\n6\n7\n8\n9";
        let hunk = synthesize_edit_diff(old, new, 10);
        assert_eq!(hunk.old_start, 11);
        assert_eq!(hunk.header, "@@ -11,7 +11,7 @@");
        assert_eq!(hunk.rows.len(), 8);
    }
}
