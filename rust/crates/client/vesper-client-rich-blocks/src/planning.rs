//! Planning and design rich blocks: `estimate`, `decision`, `positions`, `palette`, `gauge` and
//! `annotate`. These parse the fence body; `cards` derives what the decision, positions and
//! annotate cards show; `estimate_cards` and `design_cards` do the same for the estimate totals and
//! figures, palette contrast and gauge progress.

mod annotate;
mod cards;
mod decision;
mod design_cards;
mod estimate;
mod estimate_cards;
mod gauge;
mod json;
mod palette;
mod positions;

pub use annotate::*;
pub use cards::RbPositionsTally;
pub use decision::*;
pub use design_cards::*;
pub use estimate::*;
pub use estimate_cards::*;
pub use gauge::*;
pub use palette::*;
pub use positions::*;

use json::Object;

/// A block title, nil when missing or blank so the card falls back to the kind's name.
fn title(obj: &Object) -> Option<String> {
    json::string(obj, &["title"])
}

/// A 0–100 confidence, clamped; a 0–1 fraction is read as a probability.
fn confidence(obj: &Object) -> Option<i64> {
    let raw = json::number(obj, &["confidence"]).filter(|r| r.is_finite())?;
    let pct = if raw > 0.0 && raw < 1.0 {
        raw * 100.0
    } else {
        raw
    };
    Some(whole(pct.clamp(0.0, 100.0)))
}

/// `value` rounded half away from zero, as Swift's `rounded()`, and clamped so it always fits.
fn whole(value: f64) -> i64 {
    if value.is_nan() {
        0
    } else {
        value.round().clamp(-9e18, 9e18) as i64
    }
}
