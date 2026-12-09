//! Port of `server/internal/deck`: the Slides deck schema (ADR: Slides deck
//! model and export): validation, normalisation and the ops a persona edits a
//! deck with. A deck is the JSON body of a canvas of kind "deck"; this module
//! knows nothing about storage.
//!
//! Go file → Rust file: `deck.go` → `schema.rs`, `paint.go` → `paint.rs`,
//! `ops.go` → `ops.rs`, `styles.go` → `styles.rs`, `templates.go` →
//! `templates.rs`, `starters.go` + `starters/*.json` → `starters.rs` +
//! `starters/*.json`. Go's `New` is [`new_deck`], and `Contrast` is
//! [`contrast()`](templates::contrast).

pub mod ops;
pub mod paint;
pub mod schema;
pub mod starters;
pub mod styles;
pub mod templates;

pub use ops::{Op, apply};
pub use paint::{Gradient, Paint};
pub use schema::{
    Asset, Background, Crop, DASHES, Deck, Element, Frame, HEIGHT, LAYOUTS, MAX_BODY, MAX_ELEMENTS,
    MAX_NOTES_RUNES, MAX_PARAGRAPHS, MAX_SLIDES, MAX_TEXT_RUNES, Paragraph, Run, SCHEMA, SHAPES,
    SLOTS, Size, Slide, THEME_COLORS, TextBox, Theme, WIDTH, asset_id_ok, bounds, count_elements,
    new_id, normalize, parse,
};
pub use starters::{STARTERS, Starter, from_starter, starter_deck, starter_named};
pub use styles::{STYLE_IDS, STYLES, Style, apply_style, style_named};
pub use templates::{
    THEME_ORDER, THEMES, ThemeDef, contrast, new_deck, new_slide, placeholders, saved_theme,
    theme_named, theme_preset,
};

#[cfg(test)]
mod tests;
