//! Interactive and everyday rich blocks: `ask`, `quiz`, `week`, `workout`, `recipe`,
//! `itinerary` and `briefing` (the Swift cards in `ChatRichBlocksInteractive.swift` and its
//! `+Plans` file). What the cards do with a parsed block (answer replies, timers, scaling,
//! laying out the week in its time zone, fetching link previews) stays in the shell; `cards`
//! holds the logic those cards share: answers, scaling, labels and the markdown fallbacks.

pub mod ask;
pub mod briefing;
pub mod cards;
pub mod itinerary;
mod json;
pub mod quiz;
pub mod recipe;
pub mod week;
pub mod workout;
