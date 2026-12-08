//! Markdown task lists in assistant replies, with the person's ticks
//! persisted per message. Port of `server/internal/runs/chat_checklists.go`,
//! (the chat turn path is its only caller so far).

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;
use sqlx::PgConnection;
use uuid::Uuid;
use vesper_core::error::AppError;

use crate::store::chat::list_recent_assistant_checklist_messages;

/// Go's `\s` and `\d` are ASCII, spelled out here.
#[allow(clippy::expect_used)]
static TASK_LIST_LINE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^([\t\n\f\r ]*(?:[-*+]|[0-9]+\.)[\t\n\f\r ]+)\[([ xX])\]([\t\n\f\r ]+.*)$")
        .expect("static regex")
});

/// One markdown task-list item extracted from a message outside fenced code
/// blocks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChecklistItem {
    pub index: usize,
    pub checked: bool,
    pub text: String,
}

/// Decodes a `chat_messages.checklist_state` column: item index → ticked.
/// Anything but an object of booleans reads as no state.
pub fn parse_checklist_state(raw: &Value) -> BTreeMap<String, bool> {
    serde_json::from_value::<Option<BTreeMap<String, bool>>>(raw.clone())
        .ok()
        .flatten()
        .unwrap_or_default()
}

/// Walks the lines of `body` outside fenced code blocks.
fn outside_fences(body: &str, mut f: impl FnMut(usize, &str)) {
    let mut fence: Option<(u8, usize)> = None;
    for (i, line) in body.split('\n').enumerate() {
        if let Some((ch, n)) = checklist_fence_opener(line)
            && fence.is_none()
        {
            fence = Some((ch, n));
            continue;
        }
        if let Some((ch, n)) = fence {
            if checklist_fence_closer(line, ch, n) {
                fence = None;
            }
            continue;
        }
        f(i, line);
    }
}

/// Every GFM task-list item outside fenced code blocks, in 0-based order.
pub fn extract_checklist_items(body: &str) -> Vec<ChecklistItem> {
    let mut items = Vec::new();
    outside_fences(body, |_, line| {
        if let Some(m) = TASK_LIST_LINE.captures(line) {
            items.push(ChecklistItem {
                index: items.len(),
                checked: matches!(&m[2], "x" | "X"),
                text: m[3].trim().to_owned(),
            });
        }
    });
    items
}

/// Rewrites task-list markers in `body` using persisted state overrides.
pub fn apply_checklist_state(body: &str, state: &BTreeMap<String, bool>) -> String {
    if state.is_empty() {
        return body.to_owned();
    }
    let mut lines: Vec<String> = body.split('\n').map(str::to_owned).collect();
    let mut idx = 0;
    let mut changed = false;
    let mut rewrites = Vec::new();
    outside_fences(body, |i, line| {
        if let Some(m) = TASK_LIST_LINE.captures(line) {
            if let Some(&checked) = state.get(&idx.to_string()) {
                let mark = if checked { "x" } else { " " };
                rewrites.push((i, format!("{}[{mark}]{}", &m[1], &m[3])));
                changed = true;
            }
            idx += 1;
        }
    });
    if !changed {
        return body.to_owned();
    }
    for (i, line) in rewrites {
        lines[i] = line;
    }
    lines.join("\n")
}

/// The persisted checklist states from recent assistant replies, so
/// continuing an active session shows the persona the person's latest
/// ticks; "" when there are none.
pub async fn checklist_prompt_notice(
    conn: &mut PgConnection,
    session_id: Uuid,
) -> Result<String, AppError> {
    const MAX_LINES: usize = 30;
    let rows = list_recent_assistant_checklist_messages(conn, session_id)
        .await
        .map_err(AppError::internal)?;
    let mut b = String::new();
    let mut written = 0;
    // Rows are newest first; show oldest first for natural reading order.
    for r in rows.iter().rev() {
        if written >= MAX_LINES {
            break;
        }
        let state = parse_checklist_state(&r.checklist_state);
        if state.is_empty() {
            continue;
        }
        for item in extract_checklist_items(&r.body_md) {
            if written >= MAX_LINES {
                break;
            }
            let checked = state
                .get(&item.index.to_string())
                .copied()
                .unwrap_or(item.checked);
            if written == 0 {
                b.push_str(
                    "\n\n(Vesper: current checklist state from earlier replies in this chat:\n",
                );
            }
            let mark = if checked { "x" } else { " " };
            let _ = writeln!(b, "- [{mark}] {}", item.text);
            written += 1;
        }
    }
    if written == 0 {
        return Ok(String::new());
    }
    b.push(')');
    Ok(b)
}

fn checklist_fence_opener(line: &str) -> Option<(u8, usize)> {
    let trimmed = line.trim_start_matches([' ', '\t']).as_bytes();
    let &ch = trimmed.first()?;
    if trimmed.len() < 3 || (ch != b'`' && ch != b'~') {
        return None;
    }
    let n = trimmed.iter().take_while(|&&b| b == ch).count();
    (n >= 3).then_some((ch, n))
}

fn checklist_fence_closer(line: &str, ch: u8, min_len: usize) -> bool {
    let trimmed = line.trim().as_bytes();
    trimmed.len() >= min_len && trimmed.iter().all(|&b| b == ch)
}
