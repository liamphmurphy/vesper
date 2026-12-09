//! Port of `server/internal/wiki/adrs.go`: the ADR index. ADR documents and
//! wiki pages titled "ADR …" with the state parsed from their Status line.

use std::sync::LazyLock;

use chrono::{DateTime, Utc};
use regex::Regex;
use sqlx::PgConnection;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_core::pageview;

use super::patterns::HEADING_RE;
use super::queries::db;
use crate::artifacts::display_id;
use crate::links::note_href;

// ADR states parsed from a "Status: …" line.
pub const ADR_ACCEPTED: &str = "accepted";
pub const ADR_PROPOSED: &str = "proposed";
pub const ADR_SUPERSEDED: &str = "superseded";
pub const ADR_DEPRECATED: &str = "deprecated";
pub const ADR_REJECTED: &str = "rejected";
pub const ADR_OTHER: &str = "other";
pub const ADR_NONE: &str = "none";

/// What an ADR's body says about its state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdrStatus {
    /// "Accepted"; empty without a Status line.
    pub status: String,
    /// One of the `ADR_*` states.
    pub state: String,
    /// YYYY-MM-DD, or empty.
    pub date: String,
    /// Ticket key from "Ticket: [[KEY]]", or empty.
    pub ticket: String,
    /// Items of the "Open questions" section, as Markdown.
    pub open_questions: Vec<String>,
    /// Questions are listed, or the Status line says "with open questions"
    /// (some ADRs list them elsewhere).
    pub has_open_questions: bool,
}

impl Default for AdrStatus {
    fn default() -> Self {
        Self {
            status: String::new(),
            state: ADR_NONE.to_owned(),
            date: String::new(),
            ticket: String::new(),
            open_questions: Vec::new(),
            has_open_questions: false,
        }
    }
}

#[allow(clippy::expect_used)]
static STATUS_LINE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?im)^[ \t>]*[*_]*status[*_]*[ \t]*:[*_]*[ \t]*(.+)$").expect("static regex")
});
#[allow(clippy::expect_used)]
static DATE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b\d{4}-\d{2}-\d{2}\b").expect("static regex"));
#[allow(clippy::expect_used)]
static TICKET_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)ticket[*_]*\s*:[*_]*\s*\[\[([A-Za-z][A-Za-z0-9]*-\d+)").expect("static regex")
});
#[allow(clippy::expect_used)]
static WITH_OPEN_Q_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)[,;]?\s*(with|has)\s+open\s+questions?").expect("static regex")
});
#[allow(clippy::expect_used)]
static OPEN_Q_HEAD_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^#{1,6}\s+open\s+questions?\b").expect("static regex"));
#[allow(clippy::expect_used)]
static LIST_ITEM_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(\s*)(?:[-*+]|\d+[.)])\s+(.*)$").expect("static regex"));

/// Reads the Status line (status, date, ticket) and the Open questions
/// section of an ADR body. "with open questions" moves from the status to
/// `has_open_questions`.
pub fn parse_adr(body: &str) -> AdrStatus {
    let body = body.replace("\r\n", "\n");
    let mut out = AdrStatus {
        open_questions: open_questions(&body),
        ..AdrStatus::default()
    };
    out.has_open_questions = !out.open_questions.is_empty();
    let Some(m) = STATUS_LINE_RE.captures(&body) else {
        return out;
    };
    let line = m[1].trim();
    out.has_open_questions = out.has_open_questions || WITH_OPEN_Q_RE.is_match(line);
    if let Some(d) = DATE_RE.find(line) {
        out.date = d.as_str().to_owned();
    }
    if let Some(t) = TICKET_RE.captures(line) {
        out.ticket = t[1].to_uppercase();
    }
    // The status is the first clause: up to "(" or the end of the sentence.
    let mut st = line;
    if let Some(i) = st.find(['(', '\n']) {
        st = &st[..i];
    }
    if let Some(i) = st.find(". ") {
        st = &st[..i];
    }
    let st = WITH_OPEN_Q_RE.replace_all(st, "");
    let st = st
        .trim()
        .trim_matches(|c| matches!(c, '.' | ',' | ';' | ':' | '*' | '_' | ' '))
        .to_owned();
    let first = st
        .split(' ')
        .next()
        .unwrap_or("")
        .trim_matches(|c| matches!(c, '.' | ',' | ';' | ':'))
        .to_lowercase();
    out.state = match first.as_str() {
        "accepted" | "approved" => ADR_ACCEPTED,
        "proposed" | "draft" => ADR_PROPOSED,
        "superseded" => ADR_SUPERSEDED,
        "deprecated" => ADR_DEPRECATED,
        "rejected" => ADR_REJECTED,
        _ => ADR_OTHER,
    }
    .to_owned();
    out.status = st;
    out
}

/// Lists the items of the first "Open questions" section; a line that isn't
/// an item continues the previous one.
fn open_questions(body: &str) -> Vec<String> {
    let lines: Vec<&str> = body.split('\n').collect();
    let Some(start) = lines
        .iter()
        .position(|l| OPEN_Q_HEAD_RE.is_match(l.trim()))
        .map(|i| i + 1)
    else {
        return Vec::new();
    };
    let mut out: Vec<String> = Vec::new();
    let mut indent: Option<usize> = None;
    let mut fence = false;
    for l in &lines[start..] {
        let t = l.trim();
        if t.starts_with("```") {
            fence = !fence;
            continue;
        }
        if fence {
            continue;
        }
        if HEADING_RE.is_match(t) {
            break;
        }
        if t.is_empty() {
            continue;
        }
        let item = LIST_ITEM_RE
            .captures(l)
            .filter(|m| indent.is_none_or(|i| m[1].len() <= i));
        if let Some(m) = item {
            indent = Some(m[1].len());
            out.push(m[2].trim().to_owned());
        } else if let Some(last) = out.last_mut() {
            last.push(' ');
            last.push_str(t);
        }
    }
    out
}

/// One architecture decision as listed in the ADR index.
#[derive(Debug, Clone)]
pub struct Adr {
    pub id: Uuid,
    pub title: String,
    /// Wiki pages.
    pub path: String,
    /// ADR documents.
    pub display_id: String,
    pub href: String,
    pub updated_at: DateTime<Utc>,
    pub status: AdrStatus,
}

#[derive(sqlx::FromRow)]
struct AdrDocRow {
    id: Uuid,
    r#type: String,
    title: String,
    path: Option<String>,
    number: Option<i32>,
    updated_at: DateTime<Utc>,
    body_md: Option<String>,
}

/// Lists ADR documents and wiki pages titled "ADR …": those with open
/// questions first, then the most recently updated.
pub async fn list_adrs(conn: &mut PgConnection, ws: Uuid) -> Result<Vec<Adr>, AppError> {
    let v = pageview::from();
    let rows = sqlx::query_as::<_, AdrDocRow>(
        "SELECT ar.id, ar.type, ar.title, ar.path, ar.number, ar.updated_at, v.body_md
FROM artifacts ar JOIN artifact_versions v ON v.id = ar.current_version_id
WHERE artifact_visible(ar.audience, ar.owner_user_id, $2::uuid) AND ($3::boolean OR ar.audience <> 'agent') AND ar.workspace_id = $1 AND v.body_md IS NOT NULL
  AND (ar.type = 'adr'
       OR (ar.type = 'note' AND ar.title ~* '^adr([^a-z]|$)'
           AND lower(ar.path) NOT LIKE 'agents/%' AND lower(ar.path) NOT LIKE 'patterns/%'))
ORDER BY ar.updated_at DESC",
    )
    .bind(ws)
    .bind(v.user_id)
    .bind(v.include_agent)
    .fetch_all(conn)
    .await
    .map_err(db)?;
    let mut out: Vec<Adr> = rows
        .into_iter()
        .map(|r| {
            let mut a = Adr {
                id: r.id,
                title: r.title,
                path: String::new(),
                display_id: String::new(),
                href: String::new(),
                updated_at: r.updated_at,
                status: parse_adr(r.body_md.as_deref().unwrap_or("")),
            };
            if r.r#type == "note" {
                a.path = r.path.unwrap_or_default();
                a.href = note_href(&a.path);
            } else {
                a.display_id = display_id(&r.r#type, r.number).unwrap_or_default();
                a.href = format!("/artifacts/{}", r.id);
            }
            a
        })
        .collect();
    // Stable: open questions first.
    out.sort_by_key(|a| !a.status.has_open_questions);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_adr_cases() {
        let st = |status: &str, state: &str| AdrStatus {
            status: status.into(),
            state: state.into(),
            ..AdrStatus::default()
        };
        let cases: Vec<(&str, &str, AdrStatus)> = vec![
            ("none", "# ADR\n\nNo status here.\n", AdrStatus::default()),
            (
                "accepted",
                "Status: Accepted (2026-11-01). Ticket: [[lazy-4]].\n",
                AdrStatus {
                    date: "2026-11-01".into(),
                    ticket: "LAZY-4".into(),
                    ..st("Accepted", ADR_ACCEPTED)
                },
            ),
            (
                "bold proposed",
                "**Status:** Proposed\n",
                st("Proposed", ADR_PROPOSED),
            ),
            (
                "superseded",
                "Status: Superseded by [[ADR-014]].\n",
                st("Superseded by [[ADR-014]]", ADR_SUPERSEDED),
            ),
            (
                "open questions without a list",
                "Status: Accepted, with open questions\n",
                AdrStatus {
                    has_open_questions: true,
                    ..st("Accepted", ADR_ACCEPTED)
                },
            ),
            (
                "open questions",
                "Status: Accepted, with open questions (2026-11-06).\n\n## Open questions\n\n- One\n  - nested detail\n- Two\n  continued\n\n```\n- not this\n```\n\n## Next\n\n- Not a question\n",
                AdrStatus {
                    date: "2026-11-06".into(),
                    open_questions: vec!["One - nested detail".into(), "Two continued".into()],
                    has_open_questions: true,
                    ..st("Accepted", ADR_ACCEPTED)
                },
            ),
            (
                "other",
                "Status: Under discussion\n",
                st("Under discussion", ADR_OTHER),
            ),
        ];
        for (name, body, want) in cases {
            assert_eq!(parse_adr(body), want, "{name}");
        }
    }
}
