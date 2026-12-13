//! Reviewable page changes: diffs between versions and applying a change
//! (with context checks) to a newer head.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::properties::Properties;

/// The exact text and adjacent context needed to rebase a review onto the
/// current head without overwriting intervening human edits.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageChange {
    pub index: i32,
    pub kind: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub key: String,
    pub before: String,
    pub after: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub prefix: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub suffix: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub why: String,
    pub state: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reason: String,
}

/// Splits after each `\n`: the pieces keep their newline, and a final empty
/// piece follows a trailing newline.
fn split_after(s: &str) -> Vec<&str> {
    let mut v: Vec<&str> = s.split_inclusive('\n').collect();
    if s.is_empty() || s.ends_with('\n') {
        v.push("");
    }
    v
}

/// Serializes a value to JSON with HTML-sensitive characters and the line
/// separators U+2028/2029 escaped, so before/after strings written at
/// different times compare equal.
pub(crate) fn go_json(v: &Value) -> String {
    serde_json::to_string(v)
        .unwrap_or_else(|_| "null".to_owned())
        .replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('&', "\\u0026")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029")
}

/// Diffs two page versions into reviewable hunks and property changes.
pub fn page_changes(
    before: &str,
    after: &str,
    old: &Properties,
    next: &Properties,
    why: &str,
) -> Vec<PageChange> {
    let mut out: Vec<PageChange> = Vec::new();
    let a = split_after(before);
    let b = split_after(after);
    // Bound memory on large pages. A single conservative hunk is preferable to
    // an unbounded quadratic diff; if its context changes it becomes stale.
    if a.len() * b.len() > 1_000_000 {
        if before != after {
            out.push(PageChange {
                kind: "body".into(),
                before: before.into(),
                after: after.into(),
                ..PageChange::default()
            });
        }
    } else {
        let w = b.len() + 1;
        let mut dp = vec![0usize; (a.len() + 1) * w];
        for i in (0..a.len()).rev() {
            for j in (0..b.len()).rev() {
                dp[i * w + j] = if a[i] == b[j] {
                    1 + dp[(i + 1) * w + j + 1]
                } else {
                    dp[(i + 1) * w + j].max(dp[i * w + j + 1])
                };
            }
        }
        let (mut i, mut j) = (0, 0);
        while i < a.len() || j < b.len() {
            if i < a.len() && j < b.len() && a[i] == b[j] {
                i += 1;
                j += 1;
                continue;
            }
            let ai = i;
            let (mut removed, mut added) = (String::new(), String::new());
            while i < a.len() || j < b.len() {
                if i < a.len() && j < b.len() && a[i] == b[j] {
                    break;
                }
                if j < b.len() && (i == a.len() || dp[i * w + j + 1] >= dp[(i + 1) * w + j]) {
                    added.push_str(b[j]);
                    j += 1;
                } else {
                    removed.push_str(a[i]);
                    i += 1;
                }
            }
            out.push(PageChange {
                kind: "body".into(),
                before: removed,
                after: added,
                prefix: a[ai.saturating_sub(1)..ai].concat(),
                suffix: a[i..a.len().min(i + 1)].concat(),
                ..PageChange::default()
            });
        }
    }
    let keys: BTreeSet<&String> = old.keys().chain(next.keys()).collect();
    for k in keys {
        let (x, y) = (old.get(k), next.get(k));
        let xb = go_json(x.unwrap_or(&Value::Null));
        let yb = go_json(y.unwrap_or(&Value::Null));
        if x.is_some() == y.is_some() && xb == yb {
            continue;
        }
        out.push(PageChange {
            kind: "property".into(),
            key: k.clone(),
            before: if x.is_some() { xb } else { String::new() },
            after: if y.is_some() { yb } else { String::new() },
            ..PageChange::default()
        });
    }
    for (i, c) in out.iter_mut().enumerate() {
        c.index = i as i32;
        c.state = "pending".into();
        c.why = why.into();
    }
    out
}

/// Fails closed on ambiguous or missing context. For a direct edit rejection
/// `reverse` applies the inverse to the current head. Returns the new body and
/// whether the change applied.
pub fn apply_page_change(
    body: &str,
    props: &mut Properties,
    c: &PageChange,
    reverse: bool,
) -> (String, bool) {
    let (before, after) = if reverse {
        (&c.after, &c.before)
    } else {
        (&c.before, &c.after)
    };
    if c.kind == "property" {
        let raw = props.get(&c.key).map(go_json).unwrap_or_default();
        if raw != *before {
            return (body.to_owned(), false);
        }
        if after.is_empty() {
            props.remove(&c.key);
        } else {
            let Ok(v) = serde_json::from_str::<Value>(after) else {
                return (body.to_owned(), false);
            };
            props.insert(c.key.clone(), v);
        }
        return (body.to_owned(), true);
    }
    let needle = format!("{}{}{}", c.prefix, before, c.suffix);
    if needle.is_empty() {
        return if body.is_empty() {
            (after.clone(), true)
        } else {
            (body.to_owned(), false)
        };
    }
    if body.matches(&needle).count() != 1 {
        return (body.to_owned(), false);
    }
    (
        body.replacen(&needle, &format!("{}{}{}", c.prefix, after, c.suffix), 1),
        true,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn props(v: Value) -> Properties {
        match v {
            Value::Object(m) => m,
            _ => Properties::new(),
        }
    }

    #[test]
    fn diffs_body_hunks_with_context() {
        let before = "a\nb\nc\nd\n";
        let after = "a\nB\nc\nd\ne\n";
        let got = page_changes(
            before,
            after,
            &props(Value::Null),
            &props(Value::Null),
            "why",
        );
        assert_eq!(got.len(), 2, "{got:?}");
        assert_eq!(
            (
                got[0].before.as_str(),
                got[0].after.as_str(),
                got[0].prefix.as_str(),
                got[0].suffix.as_str()
            ),
            ("b\n", "B\n", "a\n", "c\n")
        );
        assert_eq!((got[1].before.as_str(), got[1].after.as_str()), ("", "e\n"));
        assert!(
            got.iter()
                .enumerate()
                .all(|(i, c)| c.index == i as i32 && c.state == "pending" && c.why == "why")
        );
        // Applying every hunk in order rebuilds the new body.
        let mut body = before.to_owned();
        let mut p = Properties::new();
        for c in &got {
            let (next, ok) = apply_page_change(&body, &mut p, c, false);
            assert!(ok, "{c:?}");
            body = next;
        }
        assert_eq!(body, after);
        // Reversing the first hunk against the new body restores the old text.
        let (undone, ok) = apply_page_change(after, &mut p, &got[0], true);
        assert!(ok);
        assert_eq!(undone, "a\nb\nc\nd\ne\n");
        assert!(
            page_changes("same", "same", &Properties::new(), &Properties::new(), "").is_empty()
        );
    }

    #[test]
    fn property_changes_round_trip_and_fail_closed() {
        let old = props(serde_json::json!({"keep": 1, "gone": "x", "edit": ["a"]}));
        let next = props(serde_json::json!({"keep": 1, "edit": ["a", "b"], "new": true}));
        let got = page_changes("", "", &old, &next, "");
        let keys: Vec<(&str, &str, &str)> = got
            .iter()
            .map(|c| (c.key.as_str(), c.before.as_str(), c.after.as_str()))
            .collect();
        assert_eq!(
            keys,
            vec![
                ("edit", r#"["a"]"#, r#"["a","b"]"#),
                ("gone", r#""x""#, ""),
                ("new", "", "true"),
            ]
        );
        let mut p = old.clone();
        for c in &got {
            assert!(apply_page_change("", &mut p, c, false).1, "{c:?}");
        }
        assert_eq!(p, next);
        // A property that moved on since the review no longer applies.
        let mut moved = props(serde_json::json!({"edit": ["z"]}));
        assert!(!apply_page_change("", &mut moved, &got[0], false).1);
        // Ambiguous or missing context fails closed.
        let c = PageChange {
            kind: "body".into(),
            before: "x".into(),
            after: "y".into(),
            ..PageChange::default()
        };
        assert!(!apply_page_change("x x", &mut p, &c, false).1);
        assert!(!apply_page_change("none", &mut p, &c, false).1);
        let c = PageChange {
            kind: "body".into(),
            after: "new".into(),
            ..PageChange::default()
        };
        assert_eq!(
            apply_page_change("", &mut p, &c, false),
            ("new".to_owned(), true)
        );
        assert!(!apply_page_change("not empty", &mut p, &c, false).1);
    }

    #[test]
    fn json_matches_go_marshal_escaping() {
        assert_eq!(
            go_json(&serde_json::json!("<a&b>")),
            r#""\u003ca\u0026b\u003e""#
        );
    }

    #[test]
    fn oversized_diff_is_one_hunk() {
        let a = "x\n".repeat(1100);
        let b = "y\n".repeat(1100);
        let got = page_changes(&a, &b, &Properties::new(), &Properties::new(), "");
        assert_eq!(got.len(), 1);
        assert_eq!(
            (got[0].before.len(), got[0].after.len()),
            (a.len(), b.len())
        );
    }
}
