//! Port of `server/internal/deck/starters.go`.
//!
//! Starter decks are deck JSON fixtures a new deck can start from instead of
//! one blank title slide. Each is a complete deck in the light theme using
//! theme colour names only, so it takes any theme it's created in. The
//! fixtures are copied from `server/internal/deck/starters/` into
//! `starters/` beside this file.

use vesper_core::error::AppError;

use super::schema::{Deck, Theme, invalid, new_id, parse};

/// One entry in the New deck chooser.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Starter {
    pub key: &'static str,
    pub name: &'static str,
    pub description: &'static str,
}

/// The starter decks in chooser order.
pub const STARTERS: &[Starter] = &[
    Starter {
        key: "project-update",
        name: "Project update",
        description: "Status, milestones, timeline and asks",
    },
    Starter {
        key: "pitch",
        name: "Pitch",
        description: "Problem, solution, traction and the ask",
    },
    Starter {
        key: "retro",
        name: "Retro",
        description: "What went well, what didn't, action items",
    },
    Starter {
        key: "teaching",
        name: "Teaching / lesson",
        description: "Objectives, explanation and a quick check",
    },
    Starter {
        key: "research-findings",
        name: "Research findings",
        description: "Question, method, evidence and recommendations",
    },
];

/// A starter's fixture as embedded: `(key, json)`.
pub(crate) const STARTER_FILES: &[(&str, &str)] = &[
    (
        "project-update",
        include_str!("starters/project-update.json"),
    ),
    ("pitch", include_str!("starters/pitch.json")),
    ("retro", include_str!("starters/retro.json")),
    ("teaching", include_str!("starters/teaching.json")),
    (
        "research-findings",
        include_str!("starters/research-findings.json"),
    ),
];

/// A starter's catalogue entry.
pub fn starter_named(key: &str) -> Option<Starter> {
    STARTERS.iter().find(|s| s.key == key).copied()
}

/// A starter's fixture as stored, validated, with its own ids.
pub fn starter_deck(key: &str) -> Result<Deck, AppError> {
    if starter_named(key).is_none() {
        return Err(invalid(format!("unknown starter {key:?}")));
    }
    let Some((_, raw)) = STARTER_FILES.iter().find(|(k, _)| *k == key) else {
        return Err(AppError::internal(format!("starter {key}: no fixture")));
    };
    let mut d = parse(raw)?;
    d.validate()?;
    Ok(d)
}

/// A new deck from a starter in `theme`, with fresh slide and element ids. A
/// non-empty `title` replaces the first slide's title.
pub fn from_starter(key: &str, theme: Theme, title: &str) -> Result<Deck, AppError> {
    let mut d = starter_deck(key)?;
    d.theme = theme;
    for (i, s) in d.slides.iter_mut().enumerate() {
        s.id = new_id("s");
        for e in &mut s.elements {
            e.id = new_id("e");
            if i == 0
                && !title.is_empty()
                && e.placeholder == "title"
                && let Some(p) = e.paragraphs.first_mut()
                && !p.runs.is_empty()
            {
                p.runs.truncate(1);
                p.runs[0].text = title.to_owned();
                e.paragraphs.truncate(1);
            }
        }
    }
    d.validate()?;
    Ok(d)
}
