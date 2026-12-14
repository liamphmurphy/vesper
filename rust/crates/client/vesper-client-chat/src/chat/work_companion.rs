//! Docked companion welcome starters and Knowledge / Maps context block builders
//! (`WorkCompanionLogic.swift`).

pub const KNOWLEDGE_CONTEXT_MARKER: &str = "\n\n<!-- vesper:knowledge-context -->\n";
pub const MAPS_CONTEXT_MARKER: &str = "\n\n<!-- vesper:maps-context -->\n";

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatDockedStarter {
    pub id: String,
    pub icon: String,
    pub title: String,
    pub prompt: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatDockedWelcome {
    pub where_text: String,
    pub intro: String,
    pub starters: Vec<CcChatDockedStarter>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct CcChatMapsEventInput {
    pub title: String,
    pub status: String,
    pub time_label: String,
    pub location_title: String,
    pub location: String,
    pub location_lat: Option<f64>,
    pub location_lng: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct CcChatMapsSavedPlaceInput {
    pub label: String,
    pub kind: String,
    pub address: String,
    pub lat: f64,
    pub lng: f64,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct CcChatMapsContextInput {
    pub body: String,
    pub day_key: String,
    pub is_today: bool,
    pub transport_mode: String,
    pub anchor_label: String,
    pub anchor_subtitle: String,
    pub anchor_lat: Option<f64>,
    pub anchor_lng: Option<f64>,
    pub events: Vec<CcChatMapsEventInput>,
    pub saved_places: Vec<CcChatMapsSavedPlaceInput>,
}

fn starter(icon: &str, title: &str, prompt: &str) -> CcChatDockedStarter {
    CcChatDockedStarter {
        id: title.to_string(),
        icon: icon.to_string(),
        title: title.to_string(),
        prompt: prompt.to_string(),
    }
}

#[uniffi::export]
pub fn cc_chat_work_companion_welcome() -> CcChatDockedWelcome {
    CcChatDockedWelcome {
        where_text: "beside this page".into(),
        intro: "One chat that follows you around Vesper.".into(),
        starters: vec![starter(
            "magnifyingglass",
            "What needs me?",
            "What needs me right now, most urgent first?",
        )],
    }
}

#[uniffi::export(default(unsaved_draft = None, saved_body = None))]
pub fn cc_chat_work_companion_knowledge_context_body(
    body: String,
    page_path: Option<String>,
    page_title: Option<String>,
    screen: Option<String>,
    unsaved_draft: Option<String>,
    saved_body: Option<String>,
) -> String {
    let mut blocks: Vec<String> = Vec::new();
    if let Some(title) = page_title.as_deref().filter(|s| !s.is_empty()) {
        let path_or_title = page_path
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(title);
        let label = format!("[[{path_or_title}]]");
        blocks.push(format!("Currently viewing Knowledge page {label}."));
        if let Some(draft) = unsaved_draft
            && draft.trim() != saved_body.as_deref().unwrap_or("").trim()
        {
            let quoted = draft
                .split('\n')
                .map(|line| format!("> {line}"))
                .collect::<Vec<_>>()
                .join("\n");
            blocks.push(format!(
                "Current editor text of {label} (includes unsaved edits; use this over the saved page):\n{quoted}"
            ));
        }
    } else if let Some(screen_name) = screen.as_deref().filter(|s| !s.is_empty()) {
        blocks.push(format!(
            "On the Knowledge {screen_name} screen, not viewing a page."
        ));
    }
    if blocks.is_empty() {
        return body;
    }
    let suffix = format!("{KNOWLEDGE_CONTEXT_MARKER}{}", blocks.join("\n\n"));
    if body.ends_with(&suffix) {
        body
    } else {
        format!("{body}{suffix}")
    }
}

#[uniffi::export]
pub fn cc_chat_work_companion_knowledge_welcome(
    page_title: Option<String>,
    screen: Option<String>,
) -> CcChatDockedWelcome {
    if let Some(title) = page_title.as_deref().filter(|s| !s.is_empty()) {
        return CcChatDockedWelcome {
            where_text: format!("on \u{201C}{title}\u{201D}"),
            intro: "I can read this page, link it and suggest edits you accept or reject.".into(),
            starters: vec![
                starter(
                    "doc.text",
                    "Summarise this page",
                    "Summarise this page in three lines, and suggest adding it as a TL;DR at the top.",
                ),
                starter(
                    "link",
                    "Suggest links",
                    "Find mentions of other pages in this one that aren't linked yet, and propose links.",
                ),
                starter(
                    "magnifyingglass",
                    "Find related pages",
                    "Which of my pages are related to this one? Group them by how they relate.",
                ),
                starter(
                    "pencil",
                    "Tidy tags and properties",
                    "Suggest tags and properties for this page that match the pages beside it.",
                ),
            ],
        };
    }
    let where_text = match screen.as_deref() {
        Some(s) if s != "Home" => format!("in Knowledge \u{00B7} {s}"),
        _ => "in Knowledge".to_string(),
    };
    CcChatDockedWelcome {
        where_text,
        intro: "Ask about your notes. I can search, link, tag and write pages with you.".into(),
        starters: vec![
            starter(
                "tray",
                "File my inbox",
                "Look at the captures in my Inbox and suggest a folder or page for each. Don't move anything until I say.",
            ),
            starter(
                "point.3.connected.trianglepath.dotted",
                "Connect orphan pages",
                "Find pages nothing links to and propose links to them from related pages.",
            ),
            starter(
                "clock",
                "What did I write this week?",
                "Summarise the pages I created or edited this week.",
            ),
            starter(
                "pencil",
                "Start today's note",
                "Start today's daily note, carrying over anything still open from my last one.",
            ),
        ],
    }
}

#[uniffi::export]
pub fn cc_chat_work_companion_maps_welcome(date_label: String) -> CcChatDockedWelcome {
    CcChatDockedWelcome {
        where_text: format!("on Map & Places \u{00B7} {date_label}"),
        intro: "Ask anything — I can route your day, pin places on the map with MapKit, or help with any other question.".into(),
        starters: vec![
            starter(
                "point.topleft.down.curvedto.point.bottomright.up",
                "Route for today's events",
                "What's the route for all my events today? Draw it on the map.",
            ),
            starter(
                "cup.and.saucer",
                "Coffee near my stops",
                "Find good coffee spots near my stops today and pin them on the map.",
            ),
            starter(
                "map",
                "Plan a multi-stop route",
                "Help me plan a route from Home through my errands today and draw it on the map.",
            ),
        ],
    }
}

#[uniffi::export]
pub fn cc_chat_work_companion_maps_context_body(input: CcChatMapsContextInput) -> String {
    let mut lines: Vec<String> = Vec::new();
    let day_note = if input.is_today {
        format!("{} (Today)", input.day_key)
    } else {
        input.day_key.clone()
    };
    lines.push(format!(
        "Viewing Map & Places for {day_note} \u{00B7} transport mode: {}.",
        input.transport_mode
    ));

    if let (Some(lat), Some(lng)) = (input.anchor_lat, input.anchor_lng) {
        let sub = if input.anchor_subtitle.is_empty() {
            String::new()
        } else {
            format!(" ({})", input.anchor_subtitle)
        };
        lines.push(format!(
            "Starting anchor: {}{sub} [{lat:.5}, {lng:.5}]",
            input.anchor_label
        ));
    }

    let active_events: Vec<&CcChatMapsEventInput> = input
        .events
        .iter()
        .filter(|e| !e.status.eq_ignore_ascii_case("cancelled"))
        .collect();
    if active_events.is_empty() {
        lines.push(format!("Calendar events on {}: none.", input.day_key));
    } else {
        lines.push(format!("Calendar events on {}:", input.day_key));
        for ev in active_events.into_iter().take(20) {
            let loc_label = if ev.location_title.is_empty() {
                ev.location.as_str()
            } else {
                ev.location_title.as_str()
            };
            let loc_part = if let (Some(lat), Some(lng)) = (ev.location_lat, ev.location_lng) {
                let addr = if loc_label.is_empty() {
                    String::new()
                } else {
                    format!(" @ {loc_label}")
                };
                format!("{addr} [{lat:.5}, {lng:.5}]")
            } else if !loc_label.is_empty() {
                format!(" @ {loc_label} (no coordinates yet)")
            } else {
                " (no location)".to_string()
            };
            lines.push(format!("- {}: {}{loc_part}", ev.time_label, ev.title));
        }
    }

    if !input.saved_places.is_empty() {
        lines.push("Saved places:".into());
        for place in input.saved_places.iter().take(15) {
            let addr = if place.address.is_empty() {
                String::new()
            } else {
                format!(" — {}", place.address)
            };
            lines.push(format!(
                "- {} ({}){addr} [{:.5}, {:.5}]",
                place.label, place.kind, place.lat, place.lng
            ));
        }
    }

    lines.push("To draw pins or routes directly on the live MapKit canvas, include a fenced ```map JSON block with pins and/or routes (lat/lon coordinates or \"query\"/\"address\" strings for MapKit to geocode and route).".into());

    let suffix = format!("{MAPS_CONTEXT_MARKER}{}", lines.join("\n"));
    if input.body.ends_with(&suffix) {
        input.body
    } else {
        format!("{}{suffix}", input.body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knowledge_context_includes_page_and_unsaved_draft() {
        let body = cc_chat_work_companion_knowledge_context_body(
            "Check this".into(),
            Some("Notes/Design".into()),
            Some("Design".into()),
            None,
            Some("Draft line 1\nDraft line 2".into()),
            Some("Saved text".into()),
        );
        assert!(body.contains(KNOWLEDGE_CONTEXT_MARKER));
        assert!(body.contains("Currently viewing Knowledge page [[Notes/Design]]."));
        assert!(body.contains("> Draft line 1\n> Draft line 2"));

        let screen = cc_chat_work_companion_knowledge_context_body(
            "What's new?".into(),
            None,
            None,
            Some("Graph".into()),
            None,
            None,
        );
        assert!(screen.contains("On the Knowledge Graph screen, not viewing a page."));
    }
}
