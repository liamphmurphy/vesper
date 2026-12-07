//! Portable natural-language point-to-point route query parser (`MapRouteQueryParser.swift`).

use std::sync::OnceLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ParsedRouteQueryOut {
    pub origin_query: Option<String>,
    pub destination_query: String,
    pub transport_hint: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PeMapParsedRouteQuery {
    pub origin_query: Option<String>,
    pub destination_query: String,
    pub transport_hint_raw: Option<String>,
}

#[uniffi::export]
pub fn pe_map_parse_route_query(raw: String) -> Option<PeMapParsedRouteQuery> {
    parse(&raw).map(|p| PeMapParsedRouteQuery {
        origin_query: p.origin_query,
        destination_query: p.destination_query,
        transport_hint_raw: p.transport_hint,
    })
}

fn from_re() -> Option<&'static Regex> {
    static RE: OnceLock<Option<Regex>> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)\bfrom\s+").ok())
        .as_ref()
}

fn to_re() -> Option<&'static Regex> {
    static RE: OnceLock<Option<Regex>> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)\s+to\s+").ok()).as_ref()
}

fn clean_endpoint(raw: &str) -> String {
    raw.trim()
        .trim_matches(['"', '\'', '?', '!', '.', ','])
        .trim()
        .to_string()
}

fn clean_leading_intent(raw: &str) -> String {
    let mut s = raw.trim();
    const PREFIXES: &[&str] = &[
        "driving route between ",
        "route between ",
        "directions between ",
        "driving route ",
        "route ",
        "directions ",
        "drive ",
        "walk ",
        "transit ",
    ];
    for &prefix in PREFIXES {
        if let Some(head) = s.get(..prefix.len())
            && head.eq_ignore_ascii_case(prefix)
        {
            s = &s[prefix.len()..];
            break;
        }
    }
    clean_endpoint(s)
}

fn find_case_insensitive_sep<'a>(text: &'a str, sep: &str) -> Option<(&'a str, &'a str)> {
    if sep.is_ascii() {
        let lower_bytes = text.as_bytes();
        let sep_bytes = sep.as_bytes();
        if sep_bytes.is_empty() || sep_bytes.len() > lower_bytes.len() {
            return None;
        }
        for i in 0..=lower_bytes.len() - sep_bytes.len() {
            if !text.is_char_boundary(i) || !text.is_char_boundary(i + sep_bytes.len()) {
                continue;
            }
            if text[i..i + sep_bytes.len()].eq_ignore_ascii_case(sep) {
                return Some((&text[..i], &text[i + sep_bytes.len()..]));
            }
        }
        None
    } else {
        let idx = text.find(sep)?;
        Some((&text[..idx], &text[idx + sep.len()..]))
    }
}

pub fn parse(raw: &str) -> Option<ParsedRouteQueryOut> {
    let trimmed = raw.trim().trim_matches(['?', '!', '.']);
    if trimmed.is_empty() {
        return None;
    }

    let lower = trimmed.to_lowercase();
    let transport_hint = if lower.contains("walk") || lower.contains("on foot") {
        Some("Walk".to_string())
    } else if lower.contains("transit")
        || lower.contains("bus")
        || lower.contains("train")
        || lower.contains("subway")
    {
        Some("Transit".to_string())
    } else if lower.contains("drive") || lower.contains("driving") || lower.contains("car") {
        Some("Drive".to_string())
    } else {
        None
    };

    // 1. Explicit "from <origin> to <destination>" anywhere in the query.
    if let Some(from_match) = from_re().and_then(|re| re.find(trimmed)) {
        let after_from = &trimmed[from_match.end()..];
        if let Some(to_match) = to_re().and_then(|re| re.find(after_from)) {
            let origin = clean_endpoint(&after_from[..to_match.start()]);
            let dest = clean_endpoint(&after_from[to_match.end()..]);
            if !origin.is_empty() && !dest.is_empty() {
                return Some(ParsedRouteQueryOut {
                    origin_query: Some(origin),
                    destination_query: dest,
                    transport_hint,
                });
            }
        }
    }

    // 2. Destination-only route intent
    const DEST_ONLY_PREFIXES: &[&str] = &[
        "directions to ",
        "driving directions to ",
        "walking directions to ",
        "transit directions to ",
        "route to ",
        "driving route to ",
        "drive to ",
        "walk to ",
        "navigate to ",
        "how long to ",
        "how far to ",
        "how to get to ",
    ];
    for &prefix in DEST_ONLY_PREFIXES {
        if let Some(head) = trimmed.get(..prefix.len())
            && head.eq_ignore_ascii_case(prefix)
        {
            let dest = clean_endpoint(&trimmed[prefix.len()..]);
            if !dest.is_empty() {
                return Some(ParsedRouteQueryOut {
                    origin_query: None,
                    destination_query: dest,
                    transport_hint,
                });
            }
        }
    }

    // 3. Direct "<origin> to <destination>" or "<origin> -> <destination>"
    for sep in [" -> ", " \u{2192} ", " to "] {
        if let Some((lhs_raw, rhs_raw)) = find_case_insensitive_sep(trimmed, sep) {
            let origin = clean_leading_intent(lhs_raw);
            let dest = clean_endpoint(rhs_raw);
            if !origin.is_empty() && !dest.is_empty() {
                return Some(ParsedRouteQueryOut {
                    origin_query: Some(origin),
                    destination_query: dest,
                    transport_hint,
                });
            }
        }
    }

    None
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ParseReq {
    raw: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ParseRes {
    parsed: Option<ParsedRouteQueryOut>,
}

pub fn dispatch(op: &str, input_json: &str) -> Result<String, String> {
    match op {
        "map_route.parse" => {
            let req: ParseReq = serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            let parsed = parse(&req.raw);
            serde_json::to_string(&ParseRes { parsed }).map_err(|e| e.to_string())
        }
        _ => Err(format!("unknown map_route op: {op}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_from_to_queries() {
        let drive = parse("drive from Home to Guardian Games").unwrap();
        assert_eq!(drive.origin_query.as_deref(), Some("Home"));
        assert_eq!(drive.destination_query, "Guardian Games");
        assert_eq!(drive.transport_hint.as_deref(), Some("Drive"));

        let walk = parse("walking route from Powell's Books to Pioneer Square?").unwrap();
        assert_eq!(walk.origin_query.as_deref(), Some("Powell's Books"));
        assert_eq!(walk.destination_query, "Pioneer Square");
        assert_eq!(walk.transport_hint.as_deref(), Some("Walk"));

        let transit = parse("transit directions from Pearl District to PDX airport").unwrap();
        assert_eq!(transit.origin_query.as_deref(), Some("Pearl District"));
        assert_eq!(transit.destination_query, "PDX airport");
        assert_eq!(transit.transport_hint.as_deref(), Some("Transit"));
    }

    #[test]
    fn destination_only_and_direct_queries() {
        let q1 = parse("directions to Guardian Games").unwrap();
        assert_eq!(q1.origin_query, None);
        assert_eq!(q1.destination_query, "Guardian Games");
        assert_eq!(q1.transport_hint, None);

        let q2 = parse("drive to Cannon Beach").unwrap();
        assert_eq!(q2.origin_query, None);
        assert_eq!(q2.destination_query, "Cannon Beach");
        assert_eq!(q2.transport_hint.as_deref(), Some("Drive"));

        let q3 = parse("how long to PDX?").unwrap();
        assert_eq!(q3.origin_query, None);
        assert_eq!(q3.destination_query, "PDX");

        let q4 = parse("Portland to Cannon Beach").unwrap();
        assert_eq!(q4.origin_query.as_deref(), Some("Portland"));
        assert_eq!(q4.destination_query, "Cannon Beach");

        let q5 = parse("Home -> Seattle").unwrap();
        assert_eq!(q5.origin_query.as_deref(), Some("Home"));
        assert_eq!(q5.destination_query, "Seattle");

        assert!(parse("coffee near Pearl District").is_none());
        assert!(parse("Guardian Games").is_none());
        assert!(parse("   ").is_none());
    }
}
