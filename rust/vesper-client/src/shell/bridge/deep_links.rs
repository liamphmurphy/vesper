//! Strict `vesper://` deep link parsing and building (`Model/DeepLinks.swift`).

use super::common::{is_uuid, percent_decode};

pub const VESPER_SCHEME: &str = "vesper";
const MAX_LENGTH: usize = 200;

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum ShBrDeepLinkTarget {
    Navigate { path: String },
    Capture,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum ShBrDeepLinkResult {
    Ok { target: ShBrDeepLinkTarget },
    Rejected { reason: String },
}

fn is_ticket(s: &str) -> bool {
    let Some(dash) = s.rfind('-') else {
        return false;
    };
    let (key, num) = (&s[..dash], &s[dash + 1..]);
    let kb = key.as_bytes();
    if kb.is_empty() || kb.len() > 32 || !kb[0].is_ascii_uppercase() {
        return false;
    }
    if !kb
        .iter()
        .all(|&c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == b'_')
    {
        return false;
    }
    let nb = num.as_bytes();
    if nb.is_empty() || nb.len() > 9 || !(b'1'..=b'9').contains(&nb[0]) {
        return false;
    }
    nb.iter().all(|&c| c.is_ascii_digit())
}

struct IdRoute {
    host: &'static str,
    prefix: &'static str,
    valid: fn(&str) -> bool,
}

const ID_ROUTES: &[IdRoute] = &[
    IdRoute {
        host: "run",
        prefix: "/runs/",
        valid: is_uuid,
    },
    IdRoute {
        host: "ticket",
        prefix: "/tickets/",
        valid: is_ticket,
    },
    IdRoute {
        host: "epic",
        prefix: "/epics/",
        valid: is_uuid,
    },
    IdRoute {
        host: "page",
        prefix: "/knowledge/",
        valid: is_uuid,
    },
    IdRoute {
        host: "chat",
        prefix: "/chat/",
        valid: is_uuid,
    },
    IdRoute {
        host: "space",
        prefix: "/spaces/",
        valid: is_uuid,
    },
];

/// Parses and strictly validates a `vesper://` deep link.
#[uniffi::export]
pub fn sh_br_deep_link_parse(raw: String) -> ShBrDeepLinkResult {
    if raw.chars().count() > MAX_LENGTH {
        return ShBrDeepLinkResult::Rejected {
            reason: "too long".to_string(),
        };
    }
    if raw
        .chars()
        .any(|c| c.is_whitespace() || c == '\\' || (c as u32) < 0x20 || (c as u32) == 0x7f)
    {
        return ShBrDeepLinkResult::Rejected {
            reason: "invalid characters".to_string(),
        };
    }
    if raw.contains('?') || raw.contains('#') {
        return ShBrDeepLinkResult::Rejected {
            reason: "query or fragment".to_string(),
        };
    }
    let prefix = format!("{VESPER_SCHEME}:");
    let lower = raw.to_lowercase();
    if !lower.starts_with(&prefix) {
        return ShBrDeepLinkResult::Rejected {
            reason: if raw.contains(':') {
                "wrong scheme".to_string()
            } else {
                "malformed".to_string()
            },
        };
    }
    let rest = &raw[prefix.len()..];
    let Some(after_slashes) = rest.strip_prefix("//") else {
        return ShBrDeepLinkResult::Rejected {
            reason: "missing target".to_string(),
        };
    };
    let (host_part, path_part) = match after_slashes.find('/') {
        Some(idx) => (&after_slashes[..idx], &after_slashes[idx..]),
        None => (after_slashes, ""),
    };
    if host_part.contains('@') || host_part.contains(':') {
        return ShBrDeepLinkResult::Rejected {
            reason: "credentials or port".to_string(),
        };
    }
    let host = host_part.to_lowercase();
    if host.is_empty() {
        return ShBrDeepLinkResult::Rejected {
            reason: "missing target".to_string(),
        };
    }
    let segments: Vec<&str> = path_part.split('/').filter(|s| !s.is_empty()).collect();

    if segments.is_empty() {
        match host.as_str() {
            "inbox" => {
                return ShBrDeepLinkResult::Ok {
                    target: ShBrDeepLinkTarget::Navigate {
                        path: "/inbox".to_string(),
                    },
                };
            }
            "mission" => {
                return ShBrDeepLinkResult::Ok {
                    target: ShBrDeepLinkTarget::Navigate {
                        path: "/mission".to_string(),
                    },
                };
            }
            "spaces" => {
                return ShBrDeepLinkResult::Ok {
                    target: ShBrDeepLinkTarget::Navigate {
                        path: "/spaces".to_string(),
                    },
                };
            }
            "calendar" => {
                return ShBrDeepLinkResult::Ok {
                    target: ShBrDeepLinkTarget::Navigate {
                        path: "/calendar".to_string(),
                    },
                };
            }
            "maps" => {
                return ShBrDeepLinkResult::Ok {
                    target: ShBrDeepLinkTarget::Navigate {
                        path: "/maps".to_string(),
                    },
                };
            }
            "capture" => {
                return ShBrDeepLinkResult::Ok {
                    target: ShBrDeepLinkTarget::Capture,
                };
            }
            _ => {}
        }
    }

    let normalized_host = if host == "spaces" && !segments.is_empty() {
        "space"
    } else {
        host.as_str()
    };
    let Some(route) = ID_ROUTES.iter().find(|r| r.host == normalized_host) else {
        return ShBrDeepLinkResult::Rejected {
            reason: format!("unknown target \"{host}\""),
        };
    };
    if segments.len() != 1 {
        return ShBrDeepLinkResult::Rejected {
            reason: "expected exactly one id".to_string(),
        };
    }
    let Some(id) = percent_decode(segments[0]) else {
        return ShBrDeepLinkResult::Rejected {
            reason: "bad encoding".to_string(),
        };
    };
    if !(route.valid)(&id) {
        return ShBrDeepLinkResult::Rejected {
            reason: format!("invalid {host} id"),
        };
    }
    ShBrDeepLinkResult::Ok {
        target: ShBrDeepLinkTarget::Navigate {
            path: format!("{}{}", route.prefix, id),
        },
    }
}

/// Turns an in-app href into a `vesper://` link when it has a supported shape, else `None`.
#[uniffi::export]
pub fn sh_br_deep_link_href_to_vesper(href: String) -> Option<String> {
    if !href.starts_with('/') || href.starts_with("//") {
        return None;
    }
    let clean = href.split(['?', '#']).next().unwrap_or(&href);
    match clean {
        "/inbox" => return Some(format!("{VESPER_SCHEME}://inbox")),
        "/mission" => return Some(format!("{VESPER_SCHEME}://mission")),
        "/spaces" => return Some(format!("{VESPER_SCHEME}://spaces")),
        "/calendar" => return Some(format!("{VESPER_SCHEME}://calendar")),
        "/maps" => return Some(format!("{VESPER_SCHEME}://maps")),
        _ => {}
    }
    for route in ID_ROUTES {
        if let Some(id) = clean.strip_prefix(route.prefix)
            && (route.valid)(id)
        {
            return Some(format!("{VESPER_SCHEME}://{}/{id}", route.host));
        }
    }
    None
}

/// Finds the first `vesper://` link in an argument list, if any.
#[uniffi::export]
pub fn sh_br_deep_link_find_in_args(arguments: Vec<String>) -> Option<String> {
    let prefix = format!("{VESPER_SCHEME}://");
    arguments
        .into_iter()
        .find(|arg| arg.to_lowercase().starts_with(&prefix))
}

#[cfg(test)]
mod tests {
    use super::*;

    const RUN: &str = "0f9a3c1e-2b4d-4e6f-8a1b-3c5d7e9f1a2b";

    #[test]
    fn supported_targets_parse() {
        let cases = [
            (format!("vesper://run/{RUN}"), format!("/runs/{RUN}")),
            (
                "vesper://ticket/LAZYAGENTS-244".into(),
                "/tickets/LAZYAGENTS-244".into(),
            ),
            (format!("vesper://epic/{RUN}"), format!("/epics/{RUN}")),
            (format!("vesper://page/{RUN}"), format!("/knowledge/{RUN}")),
            (format!("vesper://chat/{RUN}"), format!("/chat/{RUN}")),
            (format!("vesper://space/{RUN}"), format!("/spaces/{RUN}")),
            (format!("vesper://spaces/{RUN}"), format!("/spaces/{RUN}")),
            ("vesper://spaces".into(), "/spaces".into()),
            ("vesper://spaces/".into(), "/spaces".into()),
            ("vesper://inbox".into(), "/inbox".into()),
            ("vesper://inbox/".into(), "/inbox".into()),
            ("VESPER://ticket/PAY-1".into(), "/tickets/PAY-1".into()),
        ];
        for (link, path) in cases {
            assert_eq!(
                sh_br_deep_link_parse(link.clone()),
                ShBrDeepLinkResult::Ok {
                    target: ShBrDeepLinkTarget::Navigate { path }
                },
                "{link}"
            );
        }
        assert_eq!(
            sh_br_deep_link_parse("vesper://capture".into()),
            ShBrDeepLinkResult::Ok {
                target: ShBrDeepLinkTarget::Capture
            }
        );
    }

    #[test]
    fn rejects_hostile_input() {
        let long_chat = format!("vesper://chat/{}", "a".repeat(300));
        let hostile = [
            "",
            "vesper:",
            "vesper://",
            "https://example.com/runs/x",
            "javascript:alert(1)",
            "vesper://run/not-a-uuid",
            &format!("vesper://run/{RUN}/extra"),
            &format!("vesper://run/{RUN}?next=https://evil.example"),
            &format!("vesper://run/{RUN}#frag"),
            "vesper://ticket/lowercase-1",
            "vesper://ticket/PAY-0",
            "vesper://ticket/PAY-1%2F..%2F..%2Fsettings",
            "vesper://ticket/..%2F..%2Fsettings",
            "vesper://settings",
            &format!("vesper://user:pass@run/{RUN}"),
            &format!("vesper://run:8080/{RUN}"),
            &format!("vesper://run/{RUN}%00"),
            "vesper://ticket/PAY-1 ",
            "vesper://ticket/PAY-1\nX",
            &format!("vesper://run\\{RUN}"),
            &long_chat,
            "vesper://inbox/extra",
            "vesper://capture/now",
            "vesper://space/not-a-uuid",
            "vesper://spaces/not-a-uuid",
            &format!("vesper://spaces/{RUN}/extra"),
            "vesper:////evil.example/runs",
        ];
        for link in hostile {
            assert!(
                matches!(
                    sh_br_deep_link_parse(link.to_string()),
                    ShBrDeepLinkResult::Rejected { .. }
                ),
                "should reject {link:?}"
            );
        }
    }

    #[test]
    fn href_round_trip_and_find_in_args() {
        assert_eq!(
            sh_br_deep_link_href_to_vesper(format!("/runs/{RUN}")),
            Some(format!("vesper://run/{RUN}"))
        );
        assert_eq!(
            sh_br_deep_link_href_to_vesper("/tickets/PAY-214?tab=runs".into()),
            Some("vesper://ticket/PAY-214".into())
        );
        assert_eq!(
            sh_br_deep_link_href_to_vesper("//evil.example/runs/x".into()),
            None
        );
        assert_eq!(
            sh_br_deep_link_find_in_args(vec![
                "/x/Vesper".into(),
                "--foo".into(),
                "vesper://inbox".into()
            ]),
            Some("vesper://inbox".into())
        );
        assert_eq!(
            sh_br_deep_link_find_in_args(vec!["/x".into(), "--inspect".into()]),
            None
        );
    }
}
