//! Floating citation bubble screen-space placement and source display metadata
//! (`CitationBubblePlacement.swift`).

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct CcChatRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct CcChatSize {
    pub width: f64,
    pub height: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct CcChatCitationPlacement {
    pub origin_x: f64,
    pub origin_y: f64,
    pub placed_above: bool,
    pub anchor_unit_x: f64,
    pub anchor_unit_y: f64,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum CcChatCitationDestination {
    External { url: String },
    KnowledgePath { path: String },
}

#[uniffi::export]
pub fn cc_chat_citation_bubble_place(
    anchor: CcChatRect,
    bubble_size: CcChatSize,
    visible_frame: CcChatRect,
    gap: f64,
    edge_padding: f64,
) -> CcChatCitationPlacement {
    let vis_min_x = visible_frame.x;
    let vis_max_x = visible_frame.x + visible_frame.width;
    let vis_min_y = visible_frame.y;
    let vis_max_y = visible_frame.y + visible_frame.height;

    let anchor_mid_x = anchor.x + anchor.width / 2.0;
    let anchor_min_y = anchor.y;
    let anchor_max_y = anchor.y + anchor.height;

    let min_allowed_x = vis_min_x + edge_padding;
    let max_allowed_x = vis_max_x - edge_padding - bubble_size.width;
    let centered_x = anchor_mid_x - bubble_size.width / 2.0;
    let clamped_x = if max_allowed_x < min_allowed_x {
        min_allowed_x
    } else {
        centered_x.clamp(min_allowed_x, max_allowed_x)
    };

    let min_allowed_y = vis_min_y + edge_padding;
    let max_allowed_y = vis_max_y - edge_padding - bubble_size.height;
    let above_y = anchor_max_y + gap;
    let below_y = anchor_min_y - gap - bubble_size.height;

    let (chosen_y, placed_above) = if above_y <= max_allowed_y {
        (above_y.max(min_allowed_y), true)
    } else if below_y >= min_allowed_y {
        (below_y.min(max_allowed_y), false)
    } else {
        let room_above = vis_max_y - anchor_max_y;
        let room_below = anchor_min_y - vis_min_y;
        let above = room_above >= room_below;
        let raw_y = if above { above_y } else { below_y };
        let y = if max_allowed_y < min_allowed_y {
            min_allowed_y
        } else {
            raw_y.clamp(min_allowed_y, max_allowed_y)
        };
        (y, above)
    };

    let rounded_x = clamped_x.round();
    let rounded_y = chosen_y.round();

    let raw_unit_x = if bubble_size.width > 0.0 {
        (anchor_mid_x - rounded_x) / bubble_size.width
    } else {
        0.5
    };
    let clamped_unit_x = raw_unit_x.clamp(0.12, 0.88);
    let anchor_unit_y = if placed_above { 1.0 } else { 0.0 };

    CcChatCitationPlacement {
        origin_x: rounded_x,
        origin_y: rounded_y,
        placed_above,
        anchor_unit_x: clamped_unit_x,
        anchor_unit_y,
    }
}

#[uniffi::export]
pub fn cc_chat_citation_display_title(
    source_title: String,
    source_url: String,
    source_ref: Option<String>,
    preview_title: Option<String>,
) -> String {
    if let Some(p) = preview_title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return p.to_string();
    }
    let title = source_title.trim();
    if !title.is_empty() {
        return title.to_string();
    }
    if let Some(r) = source_ref
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return r.to_string();
    }
    if let Some(host) = host_label(&source_url)
        && !host.is_empty()
    {
        return host;
    }
    if source_url.is_empty() {
        "Source".to_string()
    } else {
        source_url
    }
}

#[uniffi::export]
pub fn cc_chat_citation_display_destination(
    source_url: String,
    source_ref: Option<String>,
    preview_site: Option<String>,
) -> String {
    if !source_url.is_empty() {
        if let Some(site) = preview_site
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return site.to_string();
        }
        return host_label(&source_url).unwrap_or(source_url);
    }
    if let Some(r) = source_ref.as_deref().filter(|s| !s.is_empty()) {
        return r.to_string();
    }
    "Knowledge".to_string()
}

#[uniffi::export]
pub fn cc_chat_citation_destination(
    source_url: String,
    source_ref: Option<String>,
) -> Option<CcChatCitationDestination> {
    let url = source_url.trim();
    if !url.is_empty() {
        return Some(CcChatCitationDestination::External {
            url: url.to_string(),
        });
    }
    if let Some(r) = source_ref
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let encoded = r
            .split('/')
            .map(encode_uri_component)
            .collect::<Vec<_>>()
            .join("/");
        return Some(CcChatCitationDestination::KnowledgePath {
            path: format!("/wiki/{encoded}"),
        });
    }
    None
}

fn host_label(raw_url: &str) -> Option<String> {
    let after_scheme = raw_url.split_once("://")?.1;
    let authority = after_scheme.split(['/', '?', '#']).next()?;
    let host_port = authority.rsplit('@').next()?;
    let host = if host_port.starts_with('[') {
        host_port.split(']').next()?.trim_start_matches('[')
    } else {
        host_port.split(':').next()?
    };
    if host.is_empty() {
        return None;
    }
    let stripped = host.strip_prefix("www.").unwrap_or(host);
    Some(stripped.to_string())
}

fn encode_uri_component(segment: &str) -> String {
    let mut out = String::with_capacity(segment.len());
    for byte in segment.as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(*byte as char);
        } else {
            out.push_str(&format!("%{:02X}", byte));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places_above_by_default_and_flips_near_top() {
        let screen = CcChatRect {
            x: 0.0,
            y: 0.0,
            width: 1440.0,
            height: 900.0,
        };
        let bubble = CcChatSize {
            width: 300.0,
            height: 132.0,
        };
        let above = cc_chat_citation_bubble_place(
            CcChatRect {
                x: 600.0,
                y: 400.0,
                width: 18.0,
                height: 16.0,
            },
            bubble,
            screen,
            8.0,
            10.0,
        );
        assert!(above.placed_above);
        assert_eq!(above.origin_y, 424.0);
        assert_eq!(above.origin_x, 459.0);
        assert_eq!(above.anchor_unit_y, 1.0);

        let below = cc_chat_citation_bubble_place(
            CcChatRect {
                x: 600.0,
                y: 840.0,
                width: 18.0,
                height: 16.0,
            },
            bubble,
            screen,
            8.0,
            10.0,
        );
        assert!(!below.placed_above);
        assert_eq!(below.origin_y, 700.0);
        assert_eq!(below.anchor_unit_y, 0.0);
    }

    #[test]
    fn resolves_web_and_knowledge_metadata() {
        assert_eq!(
            cc_chat_citation_display_destination(
                "https://www.swift.org/documentation".into(),
                None,
                None
            ),
            "swift.org"
        );
        assert_eq!(
            cc_chat_citation_destination(String::new(), Some("Architecture/ADR 175".into())),
            Some(CcChatCitationDestination::KnowledgePath {
                path: "/wiki/Architecture/ADR%20175".into()
            })
        );
    }
}
