//! Interactive and everyday rich blocks: `ask`, `quiz`, `week`, `workout`, `recipe` and
//! `itinerary` (the Swift cards in `ChatRichBlocksInteractive.swift` and its `+Plans` file).
//! What the cards do with a parsed block (answer replies, timers, scaling, laying out the week
//! in its time zone) stays in the shell.

pub mod ask;
pub mod itinerary;
mod json;
pub mod quiz;
pub mod recipe;
pub mod week;
pub mod workout;
