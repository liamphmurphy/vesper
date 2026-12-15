//! `diff`: parses either a JSON `{before, after, ...}` / `{diff|patch, ...}` spec or a raw
//! unified diff (`---`/`+++`/`@@` or `+`/`-` lines), computing LCS line diffs and word-level
//! spans on paired removed/added lines.

use super::json;
use crate::RbError;

/// Guard against O(m*n) memory blowup in LCS DP (matches Swift's 250_000 limit).
const LCS_CELL_LIMIT: usize = 250_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum RbDiffMode {
    Code,
    Prose,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum RbDiffLineKind {
    Context,
    Added,
    Removed,
    HunkHeader,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RbDiffWordSpan {
    pub text: String,
    pub changed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RbDiffLine {
    pub id: u32,
    pub kind: RbDiffLineKind,
    pub old_line: Option<i64>,
    pub new_line: Option<i64>,
    pub text: String,
    pub word_spans: Vec<RbDiffWordSpan>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RbDiffSpec {
    pub title: Option<String>,
    pub filename: Option<String>,
    pub language: Option<String>,
    pub mode: RbDiffMode,
    pub lines: Vec<RbDiffLine>,
    pub additions: u32,
    pub deletions: u32,
}

#[uniffi::export]
pub fn parse_rb_diff(source: String, info: Option<String>) -> Result<RbDiffSpec, RbError> {
    let trimmed = json::trim(&source);
    if trimmed.is_empty() {
        return Err(RbError::invalid("Diff block is empty."));
    }

    // Optional language hint in fence meta: ```diff go
    let meta_lang: Option<String> = info.as_deref().and_then(|raw| {
        let mut parts = json::trim(raw).split_whitespace();
        let _first = parts.next()?;
        let second = parts.next()?;
        Some(
            json::language_from_fence(second)
                .map(str::to_string)
                .unwrap_or_else(|| second.to_lowercase()),
        )
    });

    if trimmed.starts_with('{') {
        let obj = json::object(trimmed, "Diff JSON spec isn't valid JSON.")?;

        let title = json::trimmed_string(obj.get("title"));
        let filename = json::string_trimmed(obj.get("filename"));
        let raw_lang = json::trimmed_string(obj.get("language"));
        let language = raw_lang
            .map(|l| {
                json::language_from_fence(&l)
                    .map(str::to_string)
                    .unwrap_or_else(|| l.to_lowercase())
            })
            .or(meta_lang);
        let mode = match obj.get("mode").and_then(|v| v.as_str()) {
            Some(m) if m.to_lowercase() == "prose" => RbDiffMode::Prose,
            _ => RbDiffMode::Code,
        };

        if let Some(unified) = obj
            .get("diff")
            .and_then(|v| v.as_str())
            .or_else(|| obj.get("patch").and_then(|v| v.as_str()))
        {
            return parse_unified(unified, title, filename, language, mode);
        }

        let (Some(before), Some(after)) = (
            obj.get("before").and_then(|v| v.as_str()),
            obj.get("after").and_then(|v| v.as_str()),
        ) else {
            return Err(RbError::invalid(
                "Diff JSON spec needs either before/after strings or a diff string.",
            ));
        };

        let clean_filename = filename.filter(|s| !s.is_empty());
        return Ok(build_from_pair(
            before,
            after,
            title,
            clean_filename,
            language,
            mode,
        ));
    }

    parse_unified(&source, None, None, meta_lang, RbDiffMode::Code)
}

fn build_from_pair(
    before: &str,
    after: &str,
    title: Option<String>,
    filename: Option<String>,
    language: Option<String>,
    mode: RbDiffMode,
) -> RbDiffSpec {
    let old_lines: Vec<String> = if before.is_empty() {
        Vec::new()
    } else {
        before.split('\n').map(String::from).collect()
    };
    let new_lines: Vec<String> = if after.is_empty() {
        Vec::new()
    } else {
        after.split('\n').map(String::from).collect()
    };
    let raw = diff_line_sequences(&old_lines, &new_lines);
    let enriched = enrich_word_diffs(raw);
    let additions = enriched
        .iter()
        .filter(|l| l.kind == RbDiffLineKind::Added)
        .count() as u32;
    let deletions = enriched
        .iter()
        .filter(|l| l.kind == RbDiffLineKind::Removed)
        .count() as u32;
    RbDiffSpec {
        title: title.filter(|s| !s.is_empty()),
        filename: filename.filter(|s| !s.is_empty()),
        language,
        mode,
        lines: enriched,
        additions,
        deletions,
    }
}

fn parse_unified(
    text: &str,
    title: Option<String>,
    filename: Option<String>,
    language: Option<String>,
    mode: RbDiffMode,
) -> Result<RbDiffSpec, RbError> {
    let mut out: Vec<RbDiffLine> = Vec::new();
    let mut detected_file = filename;
    let mut old_num: i64 = 1;
    let mut new_num: i64 = 1;
    let mut next_id: u32 = 0;
    let mut has_diff_signal = false;

    for line in text.split('\n') {
        if line.starts_with("diff --git ") || line.starts_with("index ") {
            has_diff_signal = true;
            continue;
        }
        if line.starts_with("--- ") {
            has_diff_signal = true;
            continue;
        }
        if let Some(rest) = line.strip_prefix("+++ ") {
            has_diff_signal = true;
            let candidate = rest.trim_matches(|c: char| c.is_whitespace() && c != '\n');
            if detected_file.is_none() && candidate != "/dev/null" {
                let stripped = candidate.strip_prefix("b/").unwrap_or(candidate);
                detected_file = Some(stripped.to_string());
            }
            continue;
        }
        if line.starts_with("@@") {
            has_diff_signal = true;
            if let Some((o, n)) = parse_hunk_header(line) {
                old_num = o;
                new_num = n;
            }
            out.push(RbDiffLine {
                id: next_id,
                kind: RbDiffLineKind::HunkHeader,
                old_line: None,
                new_line: None,
                text: line.to_string(),
                word_spans: Vec::new(),
            });
            next_id += 1;
            continue;
        }
        if let Some(rest) = line.strip_prefix('+') {
            has_diff_signal = true;
            out.push(RbDiffLine {
                id: next_id,
                kind: RbDiffLineKind::Added,
                old_line: None,
                new_line: Some(new_num),
                text: rest.to_string(),
                word_spans: Vec::new(),
            });
            new_num += 1;
            next_id += 1;
        } else if let Some(rest) = line.strip_prefix('-') {
            has_diff_signal = true;
            out.push(RbDiffLine {
                id: next_id,
                kind: RbDiffLineKind::Removed,
                old_line: Some(old_num),
                new_line: None,
                text: rest.to_string(),
                word_spans: Vec::new(),
            });
            old_num += 1;
            next_id += 1;
        } else if let Some(rest) = line.strip_prefix(' ') {
            out.push(RbDiffLine {
                id: next_id,
                kind: RbDiffLineKind::Context,
                old_line: Some(old_num),
                new_line: Some(new_num),
                text: rest.to_string(),
                word_spans: Vec::new(),
            });
            old_num += 1;
            new_num += 1;
            next_id += 1;
        } else if !line.is_empty() {
            out.push(RbDiffLine {
                id: next_id,
                kind: RbDiffLineKind::Context,
                old_line: Some(old_num),
                new_line: Some(new_num),
                text: line.to_string(),
                word_spans: Vec::new(),
            });
            old_num += 1;
            new_num += 1;
            next_id += 1;
        }
    }

    if !has_diff_signal || out.is_empty() {
        return Err(RbError::invalid(
            "Diff block must contain unified diff lines (+/-, @@) or a JSON before/after spec.",
        ));
    }

    let enriched = enrich_word_diffs(out);
    let additions = enriched
        .iter()
        .filter(|l| l.kind == RbDiffLineKind::Added)
        .count() as u32;
    let deletions = enriched
        .iter()
        .filter(|l| l.kind == RbDiffLineKind::Removed)
        .count() as u32;

    Ok(RbDiffSpec {
        title: title.filter(|s| !s.is_empty()),
        filename: detected_file,
        language,
        mode,
        lines: enriched,
        additions,
        deletions,
    })
}

/// A unified-view row: one line, or a run of unchanged lines folded behind an Expand banner.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum RbDiffChunk {
    Line { line: RbDiffLine },
    Collapsed { id: u32, lines: Vec<RbDiffLine> },
}

/// One side-by-side row: removed lines on the left, added lines on the right, aligned row for row.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RbDiffSidePair {
    pub id: u32,
    pub left: Option<RbDiffLine>,
    pub right: Option<RbDiffLine>,
}

#[uniffi::export]
impl RbDiffSpec {
    /// Collapses unchanged runs longer than `threshold` lines, keeping `keep_context` lines next
    /// to each edit (none before the first edit or after the last).
    #[uniffi::method(default(threshold = 7, keep_context = 2))]
    pub fn collapsed_chunks(&self, threshold: u32, keep_context: u32) -> Vec<RbDiffChunk> {
        let threshold = threshold as usize;
        let keep_context = keep_context as usize;
        let mut chunks = Vec::new();
        let mut context_run: Vec<RbDiffLine> = Vec::new();
        let mut next_collapse_id = 0;
        let mut flush = |run: &mut Vec<RbDiffLine>,
                         chunks: &mut Vec<RbDiffChunk>,
                         is_start: bool,
                         is_end: bool| {
            if run.is_empty() {
                return;
            }
            let lead = if is_start { 0 } else { keep_context };
            let trail = if is_end { 0 } else { keep_context };
            if run.len() > threshold && run.len() > lead + trail + 2 {
                let mut lines = std::mem::take(run);
                let tail = lines.split_off(lines.len() - trail);
                let hidden = lines.split_off(lead);
                chunks.extend(lines.into_iter().map(|line| RbDiffChunk::Line { line }));
                chunks.push(RbDiffChunk::Collapsed {
                    id: next_collapse_id,
                    lines: hidden,
                });
                next_collapse_id += 1;
                chunks.extend(tail.into_iter().map(|line| RbDiffChunk::Line { line }));
            } else {
                chunks.extend(run.drain(..).map(|line| RbDiffChunk::Line { line }));
            }
        };

        let mut seen_change = false;
        for line in &self.lines {
            if line.kind == RbDiffLineKind::Context {
                context_run.push(line.clone());
            } else {
                flush(&mut context_run, &mut chunks, !seen_change, false);
                seen_change = true;
                chunks.push(RbDiffChunk::Line { line: line.clone() });
            }
        }
        flush(&mut context_run, &mut chunks, !seen_change, true);
        chunks
    }
}

/// Builds side-by-side rows, aligning each removed/added hunk row for row.
#[uniffi::export]
pub fn rb_diff_side_by_side_pairs(lines: Vec<RbDiffLine>) -> Vec<RbDiffSidePair> {
    let mut pairs = Vec::new();
    let mut next_id = 0;
    let mut iter = lines.into_iter().peekable();
    while let Some(line) = iter.next() {
        match line.kind {
            RbDiffLineKind::Context | RbDiffLineKind::HunkHeader => {
                pairs.push(RbDiffSidePair {
                    id: next_id,
                    left: Some(line.clone()),
                    right: Some(line),
                });
                next_id += 1;
            }
            RbDiffLineKind::Removed | RbDiffLineKind::Added => {
                let mut removed = Vec::new();
                let mut added = Vec::new();
                let mut push = |l: RbDiffLine| {
                    if l.kind == RbDiffLineKind::Removed {
                        removed.push(l);
                    } else {
                        added.push(l);
                    }
                };
                push(line);
                while let Some(l) = iter
                    .next_if(|l| matches!(l.kind, RbDiffLineKind::Removed | RbDiffLineKind::Added))
                {
                    push(l);
                }
                let count = removed.len().max(added.len());
                let mut removed = removed.into_iter();
                let mut added = added.into_iter();
                for _ in 0..count {
                    pairs.push(RbDiffSidePair {
                        id: next_id,
                        left: removed.next(),
                        right: added.next(),
                    });
                    next_id += 1;
                }
            }
        }
    }
    pairs
}

enum DiffOp<'a, T> {
    Equal(&'a T),
    Delete(&'a T),
    Insert(&'a T),
}

fn diff_line_sequences(old: &[String], new: &[String]) -> Vec<RbDiffLine> {
    let ops = lcs_diff(old, new);
    let mut out = Vec::with_capacity(ops.len());
    let mut old_num: i64 = 1;
    let mut new_num: i64 = 1;
    for (idx, op) in ops.into_iter().enumerate() {
        let id = idx as u32;
        match op {
            DiffOp::Equal(s) => {
                out.push(RbDiffLine {
                    id,
                    kind: RbDiffLineKind::Context,
                    old_line: Some(old_num),
                    new_line: Some(new_num),
                    text: s.clone(),
                    word_spans: Vec::new(),
                });
                old_num += 1;
                new_num += 1;
            }
            DiffOp::Delete(s) => {
                out.push(RbDiffLine {
                    id,
                    kind: RbDiffLineKind::Removed,
                    old_line: Some(old_num),
                    new_line: None,
                    text: s.clone(),
                    word_spans: Vec::new(),
                });
                old_num += 1;
            }
            DiffOp::Insert(s) => {
                out.push(RbDiffLine {
                    id,
                    kind: RbDiffLineKind::Added,
                    old_line: None,
                    new_line: Some(new_num),
                    text: s.clone(),
                    word_spans: Vec::new(),
                });
                new_num += 1;
            }
        }
    }
    out
}

fn enrich_word_diffs(mut lines: Vec<RbDiffLine>) -> Vec<RbDiffLine> {
    let mut i = 0;
    while i < lines.len() {
        if lines[i].kind == RbDiffLineKind::Removed {
            let mut r_indices = Vec::new();
            let mut a_indices = Vec::new();
            while i < lines.len() && lines[i].kind == RbDiffLineKind::Removed {
                r_indices.push(i);
                i += 1;
            }
            while i < lines.len() && lines[i].kind == RbDiffLineKind::Added {
                a_indices.push(i);
                i += 1;
            }
            let pair_count = r_indices.len().min(a_indices.len());
            for k in 0..pair_count {
                let ri = r_indices[k];
                let ai = a_indices[k];
                let (old_spans, new_spans) = word_diff(&lines[ri].text, &lines[ai].text);
                lines[ri].word_spans = old_spans;
                lines[ai].word_spans = new_spans;
            }
        } else {
            i += 1;
        }
    }
    lines
}

fn word_diff(old: &str, new: &str) -> (Vec<RbDiffWordSpan>, Vec<RbDiffWordSpan>) {
    let a = tokenize_words(old);
    let b = tokenize_words(new);
    let ops = lcs_diff(&a, &b);
    let mut old_spans = Vec::new();
    let mut new_spans = Vec::new();
    for op in ops {
        match op {
            DiffOp::Equal(token) => {
                append_span(&mut old_spans, token, false);
                append_span(&mut new_spans, token, false);
            }
            DiffOp::Delete(token) => {
                append_span(&mut old_spans, token, true);
            }
            DiffOp::Insert(token) => {
                append_span(&mut new_spans, token, true);
            }
        }
    }
    (old_spans, new_spans)
}

fn lcs_diff<'a, T: PartialEq>(a: &'a [T], b: &'a [T]) -> Vec<DiffOp<'a, T>> {
    let m = a.len();
    let n = b.len();
    if m == 0 {
        return b.iter().map(DiffOp::Insert).collect();
    }
    if n == 0 {
        return a.iter().map(DiffOp::Delete).collect();
    }
    if m.saturating_mul(n) > LCS_CELL_LIMIT {
        let mut ops = Vec::with_capacity(m + n);
        ops.extend(a.iter().map(DiffOp::Delete));
        ops.extend(b.iter().map(DiffOp::Insert));
        return ops;
    }

    let stride = n + 1;
    let mut dp = vec![0usize; (m + 1) * stride];
    for i in (0..m).rev() {
        for j in (0..n).rev() {
            if a[i] == b[j] {
                dp[i * stride + j] = dp[(i + 1) * stride + (j + 1)] + 1;
            } else {
                dp[i * stride + j] = dp[(i + 1) * stride + j].max(dp[i * stride + (j + 1)]);
            }
        }
    }

    let mut ops = Vec::with_capacity(m + n);
    let mut i = 0;
    let mut j = 0;
    while i < m && j < n {
        if a[i] == b[j] {
            ops.push(DiffOp::Equal(&a[i]));
            i += 1;
            j += 1;
        } else if dp[(i + 1) * stride + j] >= dp[i * stride + (j + 1)] {
            ops.push(DiffOp::Delete(&a[i]));
            i += 1;
        } else {
            ops.push(DiffOp::Insert(&b[j]));
            j += 1;
        }
    }
    while i < m {
        ops.push(DiffOp::Delete(&a[i]));
        i += 1;
    }
    while j < n {
        ops.push(DiffOp::Insert(&b[j]));
        j += 1;
    }
    ops
}

fn tokenize_words(text: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut in_whitespace = false;
    for ch in text.chars() {
        let ws = ch.is_whitespace();
        if !current.is_empty() && ws != in_whitespace {
            tokens.push(std::mem::take(&mut current));
        }
        current.push(ch);
        in_whitespace = ws;
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
}

fn append_span(spans: &mut Vec<RbDiffWordSpan>, text: &str, changed: bool) {
    if let Some(last) = spans.last_mut()
        && last.changed == changed
    {
        last.text.push_str(text);
    } else {
        spans.push(RbDiffWordSpan {
            text: text.to_string(),
            changed,
        });
    }
}

fn parse_hunk_header(line: &str) -> Option<(i64, i64)> {
    // @@ -12,4 +15,6 @@
    let parts: Vec<&str> = line.split(' ').filter(|s| !s.is_empty()).collect();
    if parts.len() < 3 {
        return None;
    }
    let old_part = parts[1].chars().skip(1).collect::<String>();
    let new_part = parts[2].chars().skip(1).collect::<String>();
    let old_str = old_part.split(',').next().unwrap_or("");
    let new_str = new_part.split(',').next().unwrap_or("");
    let o: i64 = old_str.parse().ok()?;
    let n: i64 = new_str.parse().ok()?;
    Some((o, n))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_json_before_after_with_prose_word_spans() {
        let json = r#"{
            "title": "Chapter 1 Edit",
            "mode": "prose",
            "before": "The quick brown fox jumps over the lazy dog.",
            "after": "The swift brown fox leaps over the lazy dog."
        }"#;
        let spec = parse_rb_diff(json.into(), None).unwrap();
        assert_eq!(spec.title.as_deref(), Some("Chapter 1 Edit"));
        assert_eq!(spec.mode, RbDiffMode::Prose);
        assert_eq!(spec.additions, 1);
        assert_eq!(spec.deletions, 1);

        let removed = spec
            .lines
            .iter()
            .find(|l| l.kind == RbDiffLineKind::Removed)
            .unwrap();
        let added = spec
            .lines
            .iter()
            .find(|l| l.kind == RbDiffLineKind::Added)
            .unwrap();
        assert!(
            removed
                .word_spans
                .iter()
                .any(|s| s.changed && s.text.contains("quick"))
        );
        assert!(
            added
                .word_spans
                .iter()
                .any(|s| s.changed && s.text.contains("swift"))
        );
    }

    #[test]
    fn parses_unified_diff_with_fence_language_and_hunk_numbers() {
        let unified = "\
diff --git a/main.go b/main.go
index 1234567..89abcdef 100644
--- a/main.go
+++ b/main.go
@@ -10,3 +20,3 @@ func main() {
-old()
+new()
 keep()";
        let spec = parse_rb_diff(unified.into(), Some("diff golang".into())).unwrap();
        assert_eq!(spec.filename.as_deref(), Some("main.go"));
        assert_eq!(spec.language.as_deref(), Some("go"));
        assert_eq!(spec.additions, 1);
        assert_eq!(spec.deletions, 1);
        assert_eq!(spec.lines.len(), 4);
        assert_eq!(spec.lines[0].kind, RbDiffLineKind::HunkHeader);
        assert_eq!(spec.lines[1].old_line, Some(10));
        assert_eq!(spec.lines[1].new_line, None);
        assert_eq!(spec.lines[2].old_line, None);
        assert_eq!(spec.lines[2].new_line, Some(20));
        assert_eq!(spec.lines[3].old_line, Some(11));
        assert_eq!(spec.lines[3].new_line, Some(21));
    }

    #[test]
    fn parses_json_patch_field_and_explicit_language() {
        let json = r#"{
            "filename": "lib.rs",
            "language": "rs",
            "patch": "@@ -1,1 +1,1 @@\n-let x = 1;\n+let x = 2;"
        }"#;
        let spec = parse_rb_diff(json.into(), None).unwrap();
        assert_eq!(spec.filename.as_deref(), Some("lib.rs"));
        assert_eq!(spec.language.as_deref(), Some("rust"));
        assert_eq!(spec.additions, 1);
        assert_eq!(spec.deletions, 1);
    }

    #[test]
    fn ignores_dev_null_filename_in_unified_diff() {
        let unified = "--- a/old.txt\n+++ /dev/null\n@@ -1,1 +0,0 @@\n-gone";
        let spec = parse_rb_diff(unified.into(), None).unwrap();
        assert_eq!(spec.filename, None);
        assert_eq!(spec.deletions, 1);
    }

    fn line(id: u32, kind: RbDiffLineKind) -> RbDiffLine {
        RbDiffLine {
            id,
            kind,
            old_line: None,
            new_line: None,
            text: format!("l{id}"),
            word_spans: Vec::new(),
        }
    }

    fn spec_with(kinds: &[RbDiffLineKind]) -> RbDiffSpec {
        RbDiffSpec {
            title: None,
            filename: None,
            language: None,
            mode: RbDiffMode::Code,
            lines: kinds
                .iter()
                .enumerate()
                .map(|(i, k)| line(i as u32, *k))
                .collect(),
            additions: 0,
            deletions: 0,
        }
    }

    #[test]
    fn collapses_long_unchanged_runs_keeping_context_around_edits() {
        use RbDiffLineKind::{Added, Context};
        let mut kinds = vec![Context; 10];
        kinds.push(Added);
        kinds.extend([Context; 10]);
        kinds.push(Added);
        kinds.extend([Context; 3]);
        let chunks = spec_with(&kinds).collapsed_chunks(7, 2);

        // Leading run: no lead context, two trailing lines before the edit.
        let RbDiffChunk::Collapsed { id: 0, lines } = &chunks[0] else {
            panic!("expected leading collapse, got {:?}", chunks[0]);
        };
        assert_eq!(lines.len(), 8);
        assert!(matches!(&chunks[1], RbDiffChunk::Line { line } if line.id == 8));
        assert!(matches!(&chunks[3], RbDiffChunk::Line { line } if line.id == 10));
        // Middle run keeps two lines on each side of the fold.
        let RbDiffChunk::Collapsed { id: 1, lines } = &chunks[6] else {
            panic!("expected middle collapse, got {:?}", chunks[6]);
        };
        assert_eq!(lines.first().map(|l| l.id), Some(13));
        assert_eq!(lines.len(), 6);
        // A short trailing run stays expanded.
        assert_eq!(chunks.len(), 3 + 1 + 2 + 1 + 2 + 1 + 3);
        assert!(
            chunks[10..]
                .iter()
                .all(|c| matches!(c, RbDiffChunk::Line { .. }))
        );
    }

    #[test]
    fn keeps_short_runs_and_unchanged_only_diffs_whole_below_threshold() {
        let chunks = spec_with(&[RbDiffLineKind::Context; 7]).collapsed_chunks(7, 2);
        assert_eq!(chunks.len(), 7);
    }

    #[test]
    fn pairs_removed_and_added_hunks_row_for_row() {
        use RbDiffLineKind::{Added, Context, HunkHeader, Removed};
        let lines = spec_with(&[HunkHeader, Removed, Removed, Added, Context, Added]).lines;
        let pairs = rb_diff_side_by_side_pairs(lines);
        let shape: Vec<(Option<u32>, Option<u32>)> = pairs
            .iter()
            .map(|p| {
                (
                    p.left.as_ref().map(|l| l.id),
                    p.right.as_ref().map(|l| l.id),
                )
            })
            .collect();
        assert_eq!(
            shape,
            vec![
                (Some(0), Some(0)),
                (Some(1), Some(3)),
                (Some(2), None),
                (Some(4), Some(4)),
                (None, Some(5)),
            ]
        );
        assert_eq!(
            pairs.iter().map(|p| p.id).collect::<Vec<_>>(),
            vec![0, 1, 2, 3, 4]
        );
    }

    #[test]
    fn rejects_invalid_and_empty_inputs() {
        assert_eq!(
            parse_rb_diff("   \n ".into(), None).unwrap_err(),
            RbError::invalid("Diff block is empty.")
        );
        assert_eq!(
            parse_rb_diff("{bad json".into(), None).unwrap_err(),
            RbError::invalid("Diff JSON spec isn't valid JSON.")
        );
        assert_eq!(
            parse_rb_diff(r#"{"title":"missing"}"#.into(), None).unwrap_err(),
            RbError::invalid("Diff JSON spec needs either before/after strings or a diff string.")
        );
        assert_eq!(
            parse_rb_diff("not a diff at all".into(), None).unwrap_err(),
            RbError::invalid(
                "Diff block must contain unified diff lines (+/-, @@) or a JSON before/after spec."
            )
        );
    }
}
