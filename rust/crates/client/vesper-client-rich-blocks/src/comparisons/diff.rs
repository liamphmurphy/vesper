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

/// One entry of a collapsed diff: a visible line or a run of hidden unchanged lines.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum RbDiffChunk {
    Line { line: RbDiffLine },
    Collapsed { id: u32, lines: Vec<RbDiffLine> },
}

/// A left/right row in the side-by-side diff layout.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RbDiffSidePair {
    pub id: u32,
    pub left: Option<RbDiffLine>,
    pub right: Option<RbDiffLine>,
}

/// Word-level spans for an old/new line pair.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RbDiffWordDiff {
    pub old_spans: Vec<RbDiffWordSpan>,
    pub new_spans: Vec<RbDiffWordSpan>,
}

/// Collapses long unchanged runs (> `threshold` lines) while keeping `keep_context` lines around edits.
#[uniffi::export]
pub fn rb_diff_collapsed_chunks(
    lines: Vec<RbDiffLine>,
    threshold: u32,
    keep_context: u32,
) -> Vec<RbDiffChunk> {
    let threshold = threshold as usize;
    let keep = keep_context as usize;
    let mut chunks = Vec::new();
    let mut run: Vec<RbDiffLine> = Vec::new();
    let mut next_id = 0u32;

    fn flush(
        run: &mut Vec<RbDiffLine>,
        chunks: &mut Vec<RbDiffChunk>,
        next_id: &mut u32,
        threshold: usize,
        keep: usize,
        is_start: bool,
        is_end: bool,
    ) {
        if run.is_empty() {
            return;
        }
        let lead = if is_start { 0 } else { keep };
        let trail = if is_end { 0 } else { keep };
        if run.len() > threshold && run.len() > lead + trail + 2 {
            let tail_start = run.len() - trail;
            for l in &run[..lead] {
                chunks.push(RbDiffChunk::Line { line: l.clone() });
            }
            chunks.push(RbDiffChunk::Collapsed {
                id: *next_id,
                lines: run[lead..tail_start].to_vec(),
            });
            *next_id += 1;
            for l in &run[tail_start..] {
                chunks.push(RbDiffChunk::Line { line: l.clone() });
            }
        } else {
            for l in run.iter() {
                chunks.push(RbDiffChunk::Line { line: l.clone() });
            }
        }
        run.clear();
    }

    let mut seen_change = false;
    for line in lines {
        if line.kind == RbDiffLineKind::Context {
            run.push(line);
        } else {
            flush(
                &mut run,
                &mut chunks,
                &mut next_id,
                threshold,
                keep,
                !seen_change,
                false,
            );
            seen_change = true;
            chunks.push(RbDiffChunk::Line { line });
        }
    }
    flush(
        &mut run,
        &mut chunks,
        &mut next_id,
        threshold,
        keep,
        !seen_change,
        true,
    );
    chunks
}

/// Builds side-by-side pairs aligning removed/added hunks row-for-row.
#[uniffi::export]
pub fn rb_diff_side_by_side_pairs(lines: Vec<RbDiffLine>) -> Vec<RbDiffSidePair> {
    let mut pairs = Vec::new();
    let mut i = 0;
    let mut next_id = 0u32;
    while i < lines.len() {
        match lines[i].kind {
            RbDiffLineKind::Context | RbDiffLineKind::HunkHeader => {
                pairs.push(RbDiffSidePair {
                    id: next_id,
                    left: Some(lines[i].clone()),
                    right: Some(lines[i].clone()),
                });
                next_id += 1;
                i += 1;
            }
            RbDiffLineKind::Removed | RbDiffLineKind::Added => {
                let mut removed = Vec::new();
                let mut added = Vec::new();
                while i < lines.len()
                    && matches!(
                        lines[i].kind,
                        RbDiffLineKind::Removed | RbDiffLineKind::Added
                    )
                {
                    if lines[i].kind == RbDiffLineKind::Removed {
                        removed.push(lines[i].clone());
                    } else {
                        added.push(lines[i].clone());
                    }
                    i += 1;
                }
                for k in 0..removed.len().max(added.len()) {
                    pairs.push(RbDiffSidePair {
                        id: next_id,
                        left: removed.get(k).cloned(),
                        right: added.get(k).cloned(),
                    });
                    next_id += 1;
                }
            }
        }
    }
    pairs
}

/// Word-level diff spans between two strings (prose diffs and changed-line pairs).
#[uniffi::export]
pub fn rb_diff_word_diff(old: String, new: String) -> RbDiffWordDiff {
    let (old_spans, new_spans) = word_diff(&old, &new);
    RbDiffWordDiff {
        old_spans,
        new_spans,
    }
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

    fn ctx(id: u32) -> RbDiffLine {
        RbDiffLine {
            id,
            kind: RbDiffLineKind::Context,
            old_line: Some(id as i64 + 1),
            new_line: Some(id as i64 + 1),
            text: format!("l{id}"),
            word_spans: Vec::new(),
        }
    }

    fn change(id: u32, kind: RbDiffLineKind) -> RbDiffLine {
        RbDiffLine { kind, ..ctx(id) }
    }

    #[test]
    fn collapses_long_context_runs_but_keeps_edge_context() {
        let mut lines: Vec<RbDiffLine> = (0..12).map(ctx).collect();
        lines.push(change(12, RbDiffLineKind::Added));
        lines.extend((13..25).map(ctx));
        let chunks = rb_diff_collapsed_chunks(lines, 7, 2);
        let collapsed: Vec<_> = chunks
            .iter()
            .filter_map(|c| match c {
                RbDiffChunk::Collapsed { id, lines } => Some((*id, lines.len())),
                _ => None,
            })
            .collect();
        // Leading run keeps only trailing context (12 - 2), trailing run keeps leading context.
        assert_eq!(collapsed, vec![(0, 10), (1, 10)]);
        assert_eq!(chunks.len(), 7);
    }

    #[test]
    fn short_context_runs_stay_visible() {
        let mut lines: Vec<RbDiffLine> = (0..3).map(ctx).collect();
        lines.push(change(3, RbDiffLineKind::Removed));
        let chunks = rb_diff_collapsed_chunks(lines, 7, 2);
        assert_eq!(chunks.len(), 4);
        assert!(chunks.iter().all(|c| matches!(c, RbDiffChunk::Line { .. })));
    }

    #[test]
    fn side_by_side_pairs_align_hunks() {
        let lines = vec![
            ctx(0),
            change(1, RbDiffLineKind::Removed),
            change(2, RbDiffLineKind::Removed),
            change(3, RbDiffLineKind::Added),
            ctx(4),
        ];
        let pairs = rb_diff_side_by_side_pairs(lines);
        assert_eq!(pairs.len(), 4);
        assert_eq!(pairs[0].left, pairs[0].right);
        assert_eq!(pairs[1].left.as_ref().unwrap().id, 1);
        assert_eq!(pairs[1].right.as_ref().unwrap().id, 3);
        assert_eq!(pairs[2].left.as_ref().unwrap().id, 2);
        assert!(pairs[2].right.is_none());
        assert_eq!(pairs[3].id, 3);
    }

    #[test]
    fn word_diff_marks_changed_tokens() {
        let d = rb_diff_word_diff("a b c".into(), "a x c".into());
        assert!(d.old_spans.iter().any(|s| s.changed && s.text == "b"));
        assert!(d.new_spans.iter().any(|s| s.changed && s.text == "x"));
    }
}
