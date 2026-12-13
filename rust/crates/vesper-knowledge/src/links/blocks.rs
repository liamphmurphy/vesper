//! Obsidian-style block identifiers (`^id`) in markdown.

use std::collections::HashMap;
use std::sync::LazyLock;

use regex::Regex;

use super::parse::{LIST_MARKER, fence_marker};

#[allow(clippy::expect_used)]
static BLOCK_ID: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:^|[\t\n\f\r ])\^([A-Za-z0-9-]+)[\t\n\f\r ]*$").expect("block id pattern")
});

/// Returns Obsidian paragraph and list-item block identifiers outside fenced
/// code. A standalone `^id` belongs to the preceding paragraph.
pub fn blocks(md: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let lines: Vec<&str> = md.split('\n').collect();
    let mut fenced = "";
    for (i, line) in lines.iter().enumerate() {
        let marker = fence_marker(line);
        if !marker.is_empty() {
            if fenced.is_empty() {
                fenced = marker;
            } else if fenced == marker {
                fenced = "";
            }
            continue;
        }
        if !fenced.is_empty() {
            continue;
        }
        let Some(caps) = BLOCK_ID.captures(line) else {
            continue;
        };
        let (Some(whole), Some(id)) = (caps.get(0), caps.get(1)) else {
            continue;
        };
        let before = &line[..whole.start()];
        let mut start = i;
        let mut end = before.trim().to_owned();
        let standalone = end.is_empty();
        if standalone {
            let mut s = i;
            let found = loop {
                if s == 0 {
                    break false;
                }
                s -= 1;
                if !lines[s].trim().is_empty() {
                    break true;
                }
            };
            if !found {
                continue;
            }
            start = s;
            end = lines[start].to_owned();
        }
        if !LIST_MARKER.is_match(end.trim_start_matches([' ', '\t'])) {
            while start > 0
                && !lines[start - 1].trim().is_empty()
                && !lines[start - 1].trim().starts_with('#')
            {
                start -= 1;
            }
        }
        let mut preceding = String::new();
        if start < i {
            preceding = lines[start..i].join("\n");
            if standalone {
                end.clear();
            }
        }
        let text = format!("{preceding}\n{end}");
        out.entry(id.as_str().to_owned())
            .or_insert_with(|| format!("{}\n", text.trim()));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paragraph_and_list_item_ids() {
        let md = "# T\n\nFirst line\nsecond line ^para\n\n- item one ^item\n- item two\n\n```\nx ^code\n```\n\nTail\n\n^tail";
        let b = blocks(md);
        assert_eq!(b["para"], "First line\nsecond line\n");
        assert_eq!(b["item"], "- item one\n");
        assert_eq!(b["tail"], "Tail\n");
        assert!(!b.contains_key("code"));
    }

    #[test]
    fn first_id_wins_and_leading_standalone_is_skipped() {
        let b = blocks("^lonely\n\nA ^dup\n\nB ^dup\n");
        assert!(!b.contains_key("lonely"));
        assert_eq!(b["dup"], "A\n");
    }
}
