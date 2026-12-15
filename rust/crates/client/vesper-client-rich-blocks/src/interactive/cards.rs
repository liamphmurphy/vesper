//! What the ask, quiz, workout, recipe, itinerary, briefing and week cards derive from a parsed
//! block: answer replies, timers' labels, scaling, the week's column layout, and the
//! plain-markdown fallbacks. The shell keeps what needs the calendar and the time zone database.

use std::collections::HashMap;

use super::ask::{RbAsk, RbAskAnswer, RbAskField, RbAskFieldKind, slider_range};
use super::briefing::{RbBriefing, RbBriefingItem, RbBriefingLayout};
use super::itinerary::{RbItinerary, RbItineraryDay, RbItineraryItem, RbItineraryKind};
use super::json::{self, format_number};
use super::quiz::RbQuiz;
use super::recipe::{RbRecipe, RbRecipeIngredient, RbRecipeStep};
use super::workout::{RbWorkout, RbWorkoutExercise, RbWorkoutSet};

// MARK: - numbers and clocks

/// A number as the cards write it: up to `decimals` decimals, trailing zeros dropped ("2", "1.5").
#[uniffi::export(default(decimals = 2))]
pub fn rb_format_number(value: f64, decimals: i64) -> String {
    format_number(value, decimals.max(0) as usize)
}

/// A countdown as "m:ss", rounding up so a running timer never reads 0:00.
#[uniffi::export]
pub fn rb_format_countdown(seconds: f64) -> String {
    let total = seconds.ceil().max(0.0) as i64;
    format!("{}:{:02}", total / 60, total % 60)
}

/// A duration in minutes as "25 min" or "1 h 5 min".
#[uniffi::export]
pub fn rb_minutes_label(minutes: i64) -> String {
    if minutes < 60 {
        return format!("{} min", minutes.max(0));
    }
    match minutes % 60 {
        0 => format!("{} h", minutes / 60),
        rest => format!("{} h {rest} min", minutes / 60),
    }
}

// MARK: - ask

/// A slider's bounds.
#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct RbAskSliderRange {
    pub lower: f64,
    pub upper: f64,
}

#[uniffi::export]
impl RbAskField {
    /// The slider's range: the block's bounds, else 0–100.
    pub fn slider_range(&self) -> RbAskSliderRange {
        let (lower, upper) = slider_range(self);
        RbAskSliderRange { lower, upper }
    }

    /// The slider's step, 1 unless the block gives a positive one.
    pub fn slider_step(&self) -> f64 {
        self.step.filter(|s| *s > 0.0).unwrap_or(1.0)
    }

    /// What the field holds before the person touches it: its default, a slider's low end, or off.
    pub fn initial_answer(&self) -> Option<RbAskAnswer> {
        if let Some(answer) = &self.default_answer {
            return Some(answer.clone());
        }
        match self.kind {
            RbAskFieldKind::Slider => Some(RbAskAnswer::Number {
                value: slider_range(self).0,
            }),
            RbAskFieldKind::Toggle => Some(RbAskAnswer::Toggle { value: false }),
            _ => None,
        }
    }

    /// Why `answer` can't be sent for this field, None when it can.
    pub fn problem(&self, answer: Option<RbAskAnswer>) -> Option<String> {
        if !rb_ask_is_answered(answer.clone()) {
            return self.required.then(|| "Required".to_string());
        }
        if self.kind != RbAskFieldKind::Number {
            return None;
        }
        let value = match &answer {
            Some(RbAskAnswer::Number { value }) => Some(*value),
            Some(RbAskAnswer::Text { value }) => typed_number(value),
            _ => None,
        };
        let Some(value) = value.filter(|v| v.is_finite()) else {
            return Some("Enter a number".into());
        };
        if let Some(lo) = self.min.filter(|lo| value < *lo) {
            return Some(format!("At least {}", format_number(lo, 2)));
        }
        if let Some(hi) = self.max.filter(|hi| value > *hi) {
            return Some(format!("At most {}", format_number(hi, 2)));
        }
        None
    }
}

/// A typed number, allowing thousands separators.
fn typed_number(typed: &str) -> Option<f64> {
    json::double(&json::trim_spaces(typed).replace(',', ""))
}

/// Whether `answer` counts as answered for its field.
#[uniffi::export]
pub fn rb_ask_is_answered(answer: Option<RbAskAnswer>) -> bool {
    match answer {
        None => false,
        Some(RbAskAnswer::Text { value } | RbAskAnswer::Date { value }) => {
            !json::trim(&value).is_empty()
        }
        Some(RbAskAnswer::Choices { values }) => !values.is_empty(),
        Some(RbAskAnswer::Number { .. } | RbAskAnswer::Toggle { .. }) => true,
    }
}

/// An answer as written in the reply: picks joined with ", ", numbers without trailing zeros,
/// dates yyyy-MM-dd, toggles Yes/No, and "—" for anything unanswered.
#[uniffi::export]
pub fn rb_ask_display_value(answer: Option<RbAskAnswer>) -> String {
    if !rb_ask_is_answered(answer.clone()) {
        return "—".into();
    }
    match answer {
        Some(RbAskAnswer::Text { value }) => json::trim(&value).to_string(),
        Some(RbAskAnswer::Choices { values }) => values.join(", "),
        Some(RbAskAnswer::Number { value }) => format_number(value, 6),
        Some(RbAskAnswer::Date { value }) => value,
        Some(RbAskAnswer::Toggle { value }) => if value { "Yes" } else { "No" }.into(),
        None => "—".into(),
    }
}

/// The label as it appears between the reply's bold markers: no asterisks or line breaks.
fn reply_label(label: &str) -> String {
    let is_break = |c: char| {
        matches!(
            c,
            '\n' | '\u{0B}' | '\u{0C}' | '\r' | '\u{85}' | '\u{2028}' | '\u{2029}'
        )
    };
    let joined = label
        .replace('*', "")
        .split(is_break)
        .collect::<Vec<_>>()
        .join(" ");
    json::trim_spaces(&joined).to_string()
}

#[uniffi::export]
impl RbAsk {
    /// The answers to send: the person's drafts over each field's initial value.
    pub fn effective_answers(
        &self,
        drafts: HashMap<String, RbAskAnswer>,
    ) -> HashMap<String, RbAskAnswer> {
        let mut out = HashMap::new();
        for field in &self.fields {
            let Some(mut answer) = drafts
                .get(&field.id)
                .cloned()
                .or_else(|| field.initial_answer())
            else {
                continue;
            };
            if field.kind == RbAskFieldKind::Number
                && let RbAskAnswer::Text { value } = &answer
                && let Some(value) = typed_number(value)
            {
                answer = RbAskAnswer::Number { value };
            }
            out.insert(field.id.clone(), answer);
        }
        out
    }

    /// Whether every field's answer can be sent.
    pub fn can_send(&self, answers: HashMap<String, RbAskAnswer>) -> bool {
        self.fields
            .iter()
            .all(|f| f.problem(answers.get(&f.id).cloned()).is_none())
    }

    /// The labels of required fields still empty.
    pub fn missing_required(&self, answers: HashMap<String, RbAskAnswer>) -> Vec<String> {
        self.fields
            .iter()
            .filter(|f| f.required && !rb_ask_is_answered(answers.get(&f.id).cloned()))
            .map(|f| f.label.clone())
            .collect()
    }

    /// The whole form as one reply: a `**Label:** value` line per field, in order, which
    /// `submitted_answers` reads back.
    pub fn reply_message(&self, answers: HashMap<String, RbAskAnswer>) -> String {
        self.fields
            .iter()
            .map(|f| {
                format!(
                    "**{}:** {}",
                    reply_label(&f.label),
                    rb_ask_display_value(answers.get(&f.id).cloned())
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// The submitted values by field id when `next_message_body` is this form's reply, else None.
    /// Every field's marker must appear in order, the first at the start of a line; a value runs
    /// to the next marker, so a long answer may span lines.
    pub fn submitted_answers(
        &self,
        next_message_body: Option<String>,
    ) -> Option<HashMap<String, String>> {
        let raw = next_message_body.filter(|b| !b.is_empty())?;
        let body = raw.replace("\r\n", "\n");
        let mut markers: Vec<(&str, usize, usize)> = Vec::new();
        let mut cursor = 0;
        for field in &self.fields {
            let marker = format!("**{}:**", reply_label(&field.label));
            let at = cursor + body[cursor..].find(&marker)?;
            markers.push((&field.id, at, at + marker.len()));
            cursor = at + marker.len();
        }
        let first = markers.first()?.1;
        if first != 0 && body.as_bytes()[first - 1] != b'\n' {
            return None;
        }
        let mut out = HashMap::new();
        for (i, (id, _, value_start)) in markers.iter().enumerate() {
            let end = markers.get(i + 1).map_or(body.len(), |next| next.1);
            out.insert(
                (*id).to_string(),
                json::trim(&body[*value_start..end]).to_string(),
            );
        }
        Some(out)
    }

    pub fn markdown_fallback(&self) -> String {
        let mut lines: Vec<String> = Vec::new();
        for (i, field) in self.fields.iter().enumerate() {
            let mut line = format!("{}. **{}**", i + 1, reply_label(&field.label));
            if field.required {
                line.push_str(" (required)");
            }
            match field.kind {
                RbAskFieldKind::Single => {
                    line.push_str(&format!(": pick one of {}", field.options.join(", ")))
                }
                RbAskFieldKind::Multi => {
                    line.push_str(&format!(": pick any of {}", field.options.join(", ")))
                }
                RbAskFieldKind::Slider => {
                    let (lo, hi) = slider_range(field);
                    line.push_str(&format!(
                        ": {}–{}",
                        format_number(lo, 2),
                        format_number(hi, 2)
                    ));
                }
                RbAskFieldKind::Number => line.push_str(": a number"),
                RbAskFieldKind::Date => line.push_str(": a date"),
                RbAskFieldKind::Toggle => line.push_str(": yes or no"),
                RbAskFieldKind::Text | RbAskFieldKind::Longtext => {}
            }
            if let Some(d) = &field.default_answer {
                line.push_str(&format!(
                    " (default: {})",
                    rb_ask_display_value(Some(d.clone()))
                ));
            }
            lines.push(line);
            if let Some(help) = &field.help {
                lines.push(format!("   {help}"));
            }
        }
        lines.join("\n")
    }
}

// MARK: - quiz

#[uniffi::export]
impl RbQuiz {
    /// The deck unsaved cards are added to.
    pub fn deck_name(&self) -> String {
        self.deck.clone().unwrap_or_else(|| "General".into())
    }

    /// The cards with no retention id, which the card offers to save.
    pub fn unsaved_cards(&self) -> Vec<super::quiz::RbQuizCard> {
        self.cards
            .iter()
            .filter(|c| c.card_id.is_none())
            .cloned()
            .collect()
    }

    /// The progress label for a zero-based position: "3 / 10".
    pub fn progress_label(&self, index: i64) -> String {
        let count = self.cards.len() as i64;
        format!("{} / {count}", count.min(index + 1))
    }

    pub fn markdown_fallback(&self) -> String {
        self.cards
            .iter()
            .enumerate()
            .map(|(i, card)| format!("**{}. {}**\n\n{}", i + 1, card.front, card.back))
            .collect::<Vec<_>>()
            .join("\n\n---\n\n")
    }
}

// MARK: - workout

/// Rest when neither the exercise nor the block sets one.
const DEFAULT_REST_SECONDS: i64 = 90;

/// The stable key a ticked set is stored under.
#[uniffi::export]
pub fn rb_workout_set_id(exercise: i64, set: i64) -> String {
    format!("{exercise}.{set}")
}

/// One set as "10 @ 55 lb".
fn row_label(row: &RbWorkoutSet) -> String {
    match (&row.reps, &row.weight) {
        (Some(r), Some(w)) => format!("{r} @ {w}"),
        (Some(r), None) => r.clone(),
        (None, Some(w)) => w.clone(),
        (None, None) => "1 set".into(),
    }
}

#[uniffi::export]
impl RbWorkoutExercise {
    /// Whether every set is the same, so the header reads "4 × 6–8 @ 135 lb".
    pub fn is_uniform(&self) -> bool {
        self.sets.iter().all(|s| Some(s) == self.sets.first())
    }

    /// The exercise's prescription: "4 × 6–8 @ 135 lb", "3 × AMRAP", or each set listed when they differ.
    pub fn summary(&self) -> String {
        if let (true, Some(row)) = (self.is_uniform(), self.sets.first()) {
            let count = self.sets.len();
            let mut text = match &row.reps {
                Some(reps) => format!("{count} × {reps}"),
                None => format!("{count} {}", if count == 1 { "set" } else { "sets" }),
            };
            if let Some(w) = &row.weight {
                text.push_str(&format!(" @ {w}"));
            }
            return text;
        }
        self.sets
            .iter()
            .map(row_label)
            .collect::<Vec<_>>()
            .join(" · ")
    }

    /// A set chip's label: the reps (or "Set 2") when sets match, the reps and weight when they differ.
    pub fn chip_label(&self, set_index: i64) -> String {
        let Some(row) = usize::try_from(set_index)
            .ok()
            .and_then(|i| self.sets.get(i))
        else {
            return format!("Set {}", set_index + 1);
        };
        if self.is_uniform() {
            return row
                .reps
                .clone()
                .unwrap_or_else(|| format!("Set {}", set_index + 1));
        }
        row_label(row)
    }
}

#[uniffi::export]
impl RbWorkout {
    /// The rest after a set of exercise `index`: its own, else the block's, else 90 seconds.
    pub fn rest_for_exercise(&self, index: i64) -> i64 {
        let own = usize::try_from(index)
            .ok()
            .and_then(|i| self.exercises.get(i))
            .and_then(|e| e.rest_seconds);
        own.or(self.rest_seconds).unwrap_or(DEFAULT_REST_SECONDS)
    }

    pub fn total_sets(&self) -> i64 {
        self.exercises.iter().map(|e| e.sets.len() as i64).sum()
    }

    /// Every set's key, in order.
    pub fn all_set_ids(&self) -> Vec<String> {
        self.exercises
            .iter()
            .enumerate()
            .flat_map(|(ei, ex)| {
                (0..ex.sets.len()).map(move |si| rb_workout_set_id(ei as i64, si as i64))
            })
            .collect()
    }

    pub fn markdown_fallback(&self) -> String {
        let mut lines: Vec<String> = Vec::new();
        for (i, ex) in self.exercises.iter().enumerate() {
            lines.push(format!(
                "{}. **{}**: {}, rest {}",
                i + 1,
                ex.name,
                ex.summary(),
                rb_format_countdown(self.rest_for_exercise(i as i64) as f64)
            ));
            if let Some(note) = &ex.note {
                lines.push(format!("   _{note}_"));
            }
        }
        lines.join("\n")
    }
}

// MARK: - recipe

/// A quantity as a cook would write it: eighths, thirds and quarters as ⅛ ¼ ⅓ ⅜ ½ ⅝ ⅔ ¾ ⅞ and
/// mixed numbers like 1½ for small amounts close to one; otherwise at most one decimal, or two
/// significant digits under 1 so a pinch scaled down never reads "0".
#[uniffi::export]
pub fn rb_recipe_format_quantity(value: f64) -> String {
    const GLYPHS: [(f64, &str); 9] = [
        (0.125, "⅛"),
        (0.25, "¼"),
        (1.0 / 3.0, "⅓"),
        (0.375, "⅜"),
        (0.5, "½"),
        (0.625, "⅝"),
        (2.0 / 3.0, "⅔"),
        (0.75, "¾"),
        (0.875, "⅞"),
    ];
    const TOLERANCE: f64 = 0.03;
    // Tighter than `TOLERANCE`: eighths sit close together, and 0.1 or 2.4 shouldn't snap to one.
    const GLYPH_TOLERANCE: f64 = 0.02;
    if !value.is_finite() || value <= 0.0 {
        return "0".into();
    }
    if value < 10.0 {
        let whole = value.floor();
        let fraction = value - whole;
        if whole > 0.0 && fraction < TOLERANCE {
            return format_number(whole, 2);
        }
        if fraction > 1.0 - TOLERANCE {
            return format_number(whole + 1.0, 2);
        }
        let nearest = GLYPHS.iter().fold(GLYPHS[0], |best, g| {
            if (g.0 - fraction).abs() < (best.0 - fraction).abs() {
                *g
            } else {
                best
            }
        });
        if (nearest.0 - fraction).abs() < GLYPH_TOLERANCE {
            return if whole == 0.0 {
                nearest.1.into()
            } else {
                format!("{}{}", format_number(whole, 2), nearest.1)
            };
        }
    }
    if value < 1.0 {
        let decimals = (1 - value.log10().floor() as i64).max(2);
        return format_number(value, decimals as usize);
    }
    format_number(value, 1)
}

#[uniffi::export]
impl RbRecipeStep {
    /// The step timer's length in seconds, None when the step has none.
    pub fn timer_seconds(&self) -> Option<f64> {
        self.minutes.filter(|m| *m > 0.0).map(|m| m * 60.0)
    }
}

#[uniffi::export]
impl RbRecipe {
    /// How much each quantity is multiplied by when cooking for `servings`.
    pub fn scale(&self, servings: i64) -> f64 {
        match self.servings {
            Some(base) if base > 0 && servings > 0 => servings as f64 / base as f64,
            _ => 1.0,
        }
    }

    /// One ingredient for `servings` (the recipe's own when None): "2 cans chickpeas, drained",
    /// "1½ onion, diced", "salt, to taste".
    pub fn line(&self, ingredient: RbRecipeIngredient, servings: Option<i64>) -> String {
        let Some(quantity) = ingredient.quantity else {
            return [Some(ingredient.item), ingredient.unit]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(", ");
        };
        let amount = rb_recipe_format_quantity(
            quantity * self.scale(servings.or(self.servings).unwrap_or(1)),
        );
        [Some(amount), ingredient.unit, Some(ingredient.item)]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// The scaled ingredients as a markdown list to paste into a shopping list.
    pub fn shopping_list(&self, servings: Option<i64>) -> String {
        let mut lines: Vec<String> = Vec::new();
        if let Some(title) = &self.title {
            let count = servings
                .map(|s| format!(" ({s} servings)"))
                .unwrap_or_default();
            lines.push(format!("**{title}**{count}"));
        }
        lines.extend(
            self.ingredients
                .iter()
                .map(|i| format!("- [ ] {}", self.line(i.clone(), servings))),
        );
        lines.join("\n")
    }

    pub fn total_minutes(&self) -> Option<i64> {
        if self.prep_minutes.is_none() && self.cook_minutes.is_none() {
            return None;
        }
        Some(self.prep_minutes.unwrap_or(0) + self.cook_minutes.unwrap_or(0))
    }

    /// "Calories 420 · Protein 14 g".
    pub fn nutrition_line(&self) -> String {
        self.nutrition
            .iter()
            .map(|n| format!("{} {}", n.name, n.value))
            .collect::<Vec<_>>()
            .join(" · ")
    }

    pub fn markdown_fallback(&self) -> String {
        let mut meta: Vec<String> = Vec::new();
        if let Some(servings) = self.servings {
            meta.push(format!(
                "{servings} {}",
                if servings == 1 { "serving" } else { "servings" }
            ));
        }
        if let Some(prep) = self.prep_minutes {
            meta.push(format!("Prep {}", rb_minutes_label(prep)));
        }
        if let Some(cook) = self.cook_minutes {
            meta.push(format!("Cook {}", rb_minutes_label(cook)));
        }
        if !self.tags.is_empty() {
            meta.push(self.tags.join(", "));
        }
        let mut parts: Vec<String> = Vec::new();
        if !meta.is_empty() {
            parts.push(meta.join(" · "));
        }
        let ingredients: Vec<String> = self
            .ingredients
            .iter()
            .map(|i| format!("- {}", self.line(i.clone(), None)))
            .collect();
        parts.push(format!("**Ingredients**\n{}", ingredients.join("\n")));
        let steps: Vec<String> = self
            .steps
            .iter()
            .enumerate()
            .map(|(i, step)| {
                let minutes = step
                    .minutes
                    .map(|m| format!(" ({} min)", format_number(m, 1)))
                    .unwrap_or_default();
                format!("{}. {}{minutes}", i + 1, step.text)
            })
            .collect();
        parts.push(format!("**Steps**\n{}", steps.join("\n")));
        if !self.nutrition.is_empty() {
            parts.push(format!("**Per serving:** {}", self.nutrition_line()));
        }
        parts.join("\n\n")
    }
}

// MARK: - itinerary

/// A pin's position.
#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct RbItineraryCoordinate {
    pub lat: f64,
    pub lon: f64,
}

#[uniffi::export]
impl RbItineraryKind {
    /// The kind as the block writes it, which the card reads aloud as the item's label.
    pub fn wire_name(&self) -> String {
        match self {
            RbItineraryKind::Flight => "flight",
            RbItineraryKind::Train => "train",
            RbItineraryKind::Car => "car",
            RbItineraryKind::Stay => "stay",
            RbItineraryKind::Food => "food",
            RbItineraryKind::Sight => "sight",
            RbItineraryKind::Meeting => "meeting",
            RbItineraryKind::Other => "other",
        }
        .into()
    }
}

#[uniffi::export]
impl RbItineraryItem {
    /// The pin's coordinate when the item has a valid one.
    pub fn coordinate(&self) -> Option<RbItineraryCoordinate> {
        let (lat, lon) = (self.lat?, self.lon?);
        ((-90.0..=90.0).contains(&lat) && (-180.0..=180.0).contains(&lon))
            .then_some(RbItineraryCoordinate { lat, lon })
    }
}

#[uniffi::export]
impl RbItineraryDay {
    /// The items with coordinates, in order, for the day's map.
    pub fn pinned(&self) -> Vec<RbItineraryItem> {
        self.items
            .iter()
            .filter(|i| i.coordinate().is_some())
            .cloned()
            .collect()
    }
}

/// "Fri 12 Mar" for a yyyy-MM-dd day, in Foundation's Gregorian calendar (Julian before the
/// October 1582 switch); None for anything else.
fn day_heading(text: &str) -> Option<String> {
    const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    if !json::is_day(text) {
        return None;
    }
    let parts: Vec<&str> = json::trim_spaces(text)
        .split('-')
        .filter(|p| !p.is_empty())
        .collect();
    let (y, m, d) = (
        json::int_text(parts[0])?,
        json::int_text(parts[1])?,
        json::int_text(parts[2])?,
    );
    // Julian day number, then the weekday from it.
    let a = (14 - m) / 12;
    let year = y + 4800 - a;
    let month = m + 12 * a - 3;
    let base = d + (153 * month + 2) / 5 + 365 * year + year / 4;
    let jdn = if (y, m, d) < (1582, 10, 15) {
        base - 32083
    } else {
        base - year / 100 + year / 400 - 32045
    };
    let weekday = (jdn + 1).rem_euclid(7) as usize;
    Some(format!(
        "{} {d} {}",
        DAYS[weekday],
        MONTHS[(m - 1) as usize]
    ))
}

#[uniffi::export]
impl RbItinerary {
    /// A day's header: "Fri 12 Mar · Arrive", the raw date when it isn't yyyy-MM-dd, or "Day 2"
    /// from its position as written.
    pub fn heading(&self, index: i64) -> String {
        let Some(day) = usize::try_from(index).ok().and_then(|i| self.days.get(i)) else {
            return format!("Day {}", index + 1);
        };
        let date = day
            .date
            .as_ref()
            .map(|text| day_heading(text).unwrap_or_else(|| text.clone()));
        let parts: Vec<String> = [date, day.label.clone()].into_iter().flatten().collect();
        if parts.is_empty() {
            format!("Day {}", day.number)
        } else {
            parts.join(" · ")
        }
    }

    pub fn markdown_fallback(&self) -> String {
        self.days
            .iter()
            .enumerate()
            .map(|(i, day)| {
                let lines: Vec<String> = day
                    .items
                    .iter()
                    .map(|item| {
                        let time = item
                            .time
                            .as_ref()
                            .map(|t| format!("**{t}** "))
                            .unwrap_or_default();
                        let mut line = format!("- {time}{}", item.title);
                        if let Some(place) = &item.place {
                            line.push_str(&format!(" · {place}"));
                        }
                        if let Some(code) = &item.confirmation {
                            line.push_str(&format!(" · `{code}`"));
                        }
                        if let Some(note) = &item.note {
                            line.push_str(&format!("\n  _{note}_"));
                        }
                        line
                    })
                    .collect();
                format!("**{}**\n{}", self.heading(i as i64), lines.join("\n"))
            })
            .collect::<Vec<_>>()
            .join("\n\n")
    }
}

// MARK: - briefing

#[uniffi::export]
impl RbBriefingLayout {
    /// The layout as the card keeps it in its session state.
    pub fn wire_name(&self) -> String {
        match self {
            RbBriefingLayout::Hero => "hero",
            RbBriefingLayout::Grid => "grid",
        }
        .into()
    }
}

/// The host of an absolute URL without a leading "www.", empty for anything without one.
fn host_label(raw: &str) -> String {
    let Some((_, after_scheme)) = raw.split_once("://") else {
        return String::new();
    };
    let authority = after_scheme.split(['/', '?', '#']).next().unwrap_or("");
    let host_port = authority.rsplit('@').next().unwrap_or("");
    let host = host_port.split(':').next().unwrap_or("");
    host.strip_prefix("www.").unwrap_or(host).to_string()
}

fn is_external_http_url(raw: &str) -> bool {
    let lower = raw.to_lowercase();
    lower.starts_with("https://") || lower.starts_with("http://")
}

#[uniffi::export]
impl RbBriefingItem {
    /// Direct `http(s)` image URL when `image` points to a remote web image.
    pub fn external_image_url(&self) -> Option<String> {
        self.image.clone().filter(|i| is_external_http_url(i))
    }

    /// Concise display host extracted from `source` or `url`.
    pub fn source_label(&self) -> Option<String> {
        if let Some(source) = self.source.as_ref().filter(|s| !s.is_empty()) {
            return Some(source.clone());
        }
        let host = host_label(self.url.as_deref()?);
        (!host.is_empty()).then_some(host)
    }
}

#[uniffi::export]
impl RbBriefing {
    pub fn markdown_fallback(&self) -> String {
        let mut lines: Vec<String> = Vec::new();
        if let Some(title) = &self.title {
            lines.push(format!("**{title}**"));
        }
        if let Some(subtitle) = &self.subtitle {
            lines.push(format!("_{subtitle}_"));
        }
        if !lines.is_empty() {
            lines.push(String::new());
        }
        for (idx, item) in self.items.iter().enumerate() {
            let prefix = if self.items.len() > 1 {
                format!("{}. ", idx + 1)
            } else {
                String::new()
            };
            let mut header = format!("{prefix}**{}**", item.headline);
            let meta: Vec<String> = [item.tag.clone(), item.source_label(), item.meta.clone()]
                .into_iter()
                .flatten()
                .filter(|m| !m.is_empty())
                .collect();
            if !meta.is_empty() {
                header.push_str(&format!(" · {}", meta.join(" · ")));
            }
            lines.push(header);
            if let Some(summary) = &item.summary {
                lines.push(format!("   {summary}"));
            }
            for point in &item.highlights {
                lines.push(format!("   - {point}"));
            }
            if let Some(url) = &item.url {
                lines.push(format!(
                    "   [{}]({url})",
                    item.source_label().unwrap_or_else(|| url.clone())
                ));
            }
        }
        lines.join("\n")
    }
}

/// The briefing layout named by `wire_name`, None for anything else.
#[uniffi::export]
pub fn rb_briefing_layout_from_wire(raw: String) -> Option<RbBriefingLayout> {
    match raw.as_str() {
        "hero" => Some(RbBriefingLayout::Hero),
        "grid" => Some(RbBriefingLayout::Grid),
        _ => None,
    }
}

// MARK: - week layout

/// One item's piece of one day, placed side by side with whatever it overlaps.
#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct RbWeekBlock {
    pub item_index: i64,
    pub day: i64,
    /// Wall-clock minutes into the day in the block's zone, so a DST-change day still lines up
    /// with the hour rows; 1440 for a piece that runs to midnight.
    pub start_minute: f64,
    pub end_minute: f64,
    pub column: i64,
    pub column_count: i64,
}

/// An all-day item's bar in the strip above the hours, across the shown days it covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Record)]
pub struct RbWeekAllDayBar {
    pub item_index: i64,
    pub first_day: i64,
    pub last_day: i64,
    /// The bar's row in the strip, so all-day items on the same days stack instead of overlapping.
    pub lane: i64,
}

/// The hours a week draws, `start` inclusive and `end` exclusive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct RbWeekHours {
    pub start: i64,
    pub end: i64,
}

/// Greedy columns: blocks that overlap, directly or through a chain, share a group as wide as
/// its most columns; each block takes the first column free at its start.
#[uniffi::export]
pub fn rb_week_assign_columns(mut blocks: Vec<RbWeekBlock>) -> Vec<RbWeekBlock> {
    blocks.sort_by(|a, b| {
        a.start_minute
            .total_cmp(&b.start_minute)
            .then(b.end_minute.total_cmp(&a.end_minute))
            .then(a.item_index.cmp(&b.item_index))
    });
    let mut group: Vec<usize> = Vec::new();
    let mut column_ends: Vec<f64> = Vec::new();
    let mut group_end = f64::NEG_INFINITY;
    for i in 0..blocks.len() {
        if blocks[i].start_minute >= group_end {
            for &g in &group {
                blocks[g].column_count = column_ends.len() as i64;
            }
            group.clear();
            column_ends.clear();
        }
        let start = blocks[i].start_minute;
        match column_ends.iter().position(|end| *end <= start) {
            Some(free) => {
                blocks[i].column = free as i64;
                column_ends[free] = blocks[i].end_minute;
            }
            None => {
                blocks[i].column = column_ends.len() as i64;
                column_ends.push(blocks[i].end_minute);
            }
        }
        group.push(i);
        group_end = if group.len() == 1 {
            blocks[i].end_minute
        } else {
            group_end.max(blocks[i].end_minute)
        };
    }
    for &g in &group {
        blocks[g].column_count = column_ends.len() as i64;
    }
    blocks
}

/// Each bar takes the first lane free on all of its days, longer bars first.
#[uniffi::export]
pub fn rb_week_assign_lanes(mut bars: Vec<RbWeekAllDayBar>) -> Vec<RbWeekAllDayBar> {
    bars.sort_by_key(|b| (b.first_day, -b.last_day, b.item_index));
    let mut lane_last_days: Vec<i64> = Vec::new();
    for bar in &mut bars {
        match lane_last_days.iter().position(|last| *last < bar.first_day) {
            Some(free) => {
                bar.lane = free as i64;
                lane_last_days[free] = bar.last_day;
            }
            None => {
                bar.lane = lane_last_days.len() as i64;
                lane_last_days.push(bar.last_day);
            }
        }
    }
    bars
}

/// The hours drawn: the block's day hours, widened to fit every item.
#[uniffi::export]
pub fn rb_week_visible_hours(
    day_blocks: Vec<Vec<RbWeekBlock>>,
    day_start_hour: i64,
    day_end_hour: i64,
) -> RbWeekHours {
    let all = || day_blocks.iter().flatten();
    let earliest = all()
        .map(|b| b.start_minute)
        .min_by(f64::total_cmp)
        .map_or(day_start_hour, |m| (m / 60.0).floor() as i64);
    let latest = all()
        .map(|b| b.end_minute)
        .max_by(f64::total_cmp)
        .map_or(day_end_hour, |m| (m / 60.0).ceil() as i64);
    RbWeekHours {
        start: day_start_hour.min(earliest).max(0),
        end: day_end_hour.max(latest).min(24),
    }
}

/// An hour row's label: "9 AM", "12 PM".
#[uniffi::export]
pub fn rb_week_hour_label(hour: i64) -> String {
    let h = hour.rem_euclid(24);
    format!(
        "{} {}",
        if h % 12 == 0 { 12 } else { h % 12 },
        if h < 12 { "AM" } else { "PM" }
    )
}

#[cfg(test)]
mod tests {
    use super::super::ask::parse_rb_ask;
    use super::super::briefing::parse_rb_briefing;
    use super::super::itinerary::parse_rb_itinerary;
    use super::super::quiz::parse_rb_quiz;
    use super::super::recipe::parse_rb_recipe;
    use super::super::workout::parse_rb_workout;
    use super::*;

    const FORM: &str = r#"{"fields":[{"id":"platforms","label":"Platforms","type":"multi","options":["macOS","iOS"],"default":["macOS"],"required":true},{"id":"seats","label":"Seats","type":"number","min":1,"max":10},{"id":"budget","label":"Budget","type":"slider","min":10,"max":120,"step":10},{"id":"remote","label":"Remote","type":"toggle"},{"id":"notes","label":"Notes","type":"longtext","help":"Optional"}]}"#;

    fn ask() -> RbAsk {
        parse_rb_ask(FORM.into()).unwrap()
    }

    fn text(s: &str) -> RbAskAnswer {
        RbAskAnswer::Text { value: s.into() }
    }

    #[test]
    fn formats_numbers_and_clocks() {
        assert_eq!(rb_format_number(1.5, 2), "1.5");
        assert_eq!(rb_format_number(2.0, 2), "2");
        assert_eq!(rb_format_number(f64::NAN, 2), "0");
        assert_eq!(rb_format_countdown(0.2), "0:01");
        assert_eq!(rb_format_countdown(125.0), "2:05");
        assert_eq!(rb_format_countdown(-3.0), "0:00");
        assert_eq!(rb_minutes_label(25), "25 min");
        assert_eq!(rb_minutes_label(60), "1 h");
        assert_eq!(rb_minutes_label(65), "1 h 5 min");
    }

    #[test]
    fn starts_fields_at_their_default_low_end_or_off() {
        let spec = ask();
        let initial: Vec<_> = spec.fields.iter().map(RbAskField::initial_answer).collect();
        assert_eq!(
            initial[0],
            Some(RbAskAnswer::Choices {
                values: vec!["macOS".into()]
            })
        );
        assert_eq!(initial[1], None);
        assert_eq!(initial[2], Some(RbAskAnswer::Number { value: 10.0 }));
        assert_eq!(initial[3], Some(RbAskAnswer::Toggle { value: false }));
        assert_eq!(spec.fields[2].slider_step(), 10.0);
        assert_eq!(spec.fields[1].slider_step(), 1.0);
        assert_eq!(
            spec.fields[3].slider_range(),
            RbAskSliderRange {
                lower: 0.0,
                upper: 100.0
            }
        );
    }

    #[test]
    fn checks_answers_against_their_fields() {
        let spec = ask();
        let seats = &spec.fields[1];
        assert_eq!(seats.problem(None), None);
        assert_eq!(seats.problem(Some(text("  "))), None);
        assert_eq!(
            seats.problem(Some(text("abc"))).as_deref(),
            Some("Enter a number")
        );
        assert_eq!(
            seats.problem(Some(text("0"))).as_deref(),
            Some("At least 1")
        );
        assert_eq!(seats.problem(Some(text("1,0"))).as_deref(), None);
        assert_eq!(
            seats
                .problem(Some(RbAskAnswer::Number { value: 11.0 }))
                .as_deref(),
            Some("At most 10")
        );
        let platforms = &spec.fields[0];
        assert_eq!(
            platforms
                .problem(Some(RbAskAnswer::Choices { values: vec![] }))
                .as_deref(),
            Some("Required")
        );
    }

    #[test]
    fn sends_drafts_over_initial_answers_with_typed_numbers_parsed() {
        let spec = ask();
        let drafts = HashMap::from([("seats".to_string(), text("1,200"))]);
        let answers = spec.effective_answers(drafts);
        assert_eq!(answers["seats"], RbAskAnswer::Number { value: 1200.0 });
        assert_eq!(answers["budget"], RbAskAnswer::Number { value: 10.0 });
        assert!(!answers.contains_key("notes"));
        assert!(!spec.can_send(answers.clone()), "1200 is over the max");
        assert!(
            spec.missing_required(HashMap::new())
                .contains(&"Platforms".to_string())
        );
        assert!(spec.missing_required(answers).is_empty());
    }

    #[test]
    fn writes_the_reply_and_reads_it_back() {
        let spec = ask();
        let answers = HashMap::from([
            (
                "platforms".to_string(),
                RbAskAnswer::Choices {
                    values: vec!["macOS".into(), "iOS".into()],
                },
            ),
            ("seats".to_string(), RbAskAnswer::Number { value: 2.5 }),
            ("notes".to_string(), text("line one\nline two")),
            ("remote".to_string(), RbAskAnswer::Toggle { value: true }),
        ]);
        let reply = spec.reply_message(answers);
        assert_eq!(
            reply,
            "**Platforms:** macOS, iOS\n**Seats:** 2.5\n**Budget:** —\n**Remote:** Yes\n**Notes:** line one\nline two"
        );
        let back = spec.submitted_answers(Some(reply)).unwrap();
        assert_eq!(back["platforms"], "macOS, iOS");
        assert_eq!(back["budget"], "—");
        assert_eq!(back["notes"], "line one\nline two");
        assert_eq!(spec.submitted_answers(None), None);
        assert_eq!(spec.submitted_answers(Some("hello".into())), None);
        assert_eq!(
            spec.submitted_answers(Some("intro **Platforms:** x".into())),
            None,
            "the first marker must start a line"
        );
        assert_eq!(rb_ask_display_value(Some(text("  hi "))), "hi");
        assert!(!rb_ask_is_answered(Some(text(" \n"))));
    }

    #[test]
    fn labels_in_replies_lose_asterisks_and_breaks() {
        assert_eq!(reply_label(" **Bold**\nlabel "), "Bold label");
    }

    #[test]
    fn describes_the_form_as_markdown() {
        assert_eq!(
            ask().markdown_fallback(),
            "1. **Platforms** (required): pick any of macOS, iOS (default: macOS)\n2. **Seats**: a number\n3. **Budget**: 10–120\n4. **Remote**: yes or no\n5. **Notes**\n   Optional"
        );
    }

    #[test]
    fn quizzes_label_progress_and_unsaved_cards() {
        let quiz = parse_rb_quiz(
            r#"{"cards":[{"front":"Q1","back":"A1","cardId":"c1"},{"front":"Q2","back":"A2"}]}"#
                .into(),
        )
        .unwrap();
        assert_eq!(quiz.deck_name(), "General");
        assert_eq!(quiz.unsaved_cards().len(), 1);
        assert_eq!(quiz.progress_label(0), "1 / 2");
        assert_eq!(quiz.progress_label(5), "2 / 2");
        assert_eq!(
            quiz.markdown_fallback(),
            "**1. Q1**\n\nA1\n\n---\n\n**2. Q2**\n\nA2"
        );
    }

    #[test]
    fn workouts_summarise_sets_and_rest() {
        let workout = parse_rb_workout(
            r#"{"rest":60,"exercises":[{"name":"Squat","sets":4,"reps":"6-8","weight":"135 lb","rest":120,"note":"Brace"},{"name":"Curl","sets":[{"reps":"10","weight":"20 lb"},{"reps":"8"}]},{"name":"Plank"}]}"#
                .into(),
        )
        .unwrap();
        let [squat, curl, plank] = &workout.exercises[..] else {
            panic!("three exercises")
        };
        assert!(squat.is_uniform());
        assert_eq!(squat.summary(), "4 × 6–8 @ 135 lb");
        assert_eq!(squat.chip_label(1), "6–8");
        assert!(!curl.is_uniform());
        assert_eq!(curl.summary(), "10 @ 20 lb · 8");
        assert_eq!(curl.chip_label(0), "10 @ 20 lb");
        assert_eq!(plank.summary(), "1 set");
        assert_eq!(plank.chip_label(0), "Set 1");
        assert_eq!(squat.chip_label(9), "Set 10");
        assert_eq!(workout.rest_for_exercise(0), 120);
        assert_eq!(workout.rest_for_exercise(1), 60);
        assert_eq!(workout.rest_for_exercise(9), 60);
        assert_eq!(workout.total_sets(), 7);
        assert_eq!(workout.all_set_ids()[4], "1.0");
        assert_eq!(
            workout.markdown_fallback().lines().next(),
            Some("1. **Squat**: 4 × 6–8 @ 135 lb, rest 2:00")
        );
    }

    #[test]
    fn recipes_scale_and_write_quantities_like_a_cook() {
        let cases = [
            (0.0, "0"),
            (0.5, "½"),
            (1.5, "1½"),
            (2.0, "2"),
            (1.99, "2"),
            (1.0 / 3.0, "⅓"),
            (0.1, "0.1"),
            (0.04, "0.04"),
            (2.4, "2.4"),
            (12.0, "12"),
            (12.34, "12.3"),
        ];
        for (value, text) in cases {
            assert_eq!(rb_recipe_format_quantity(value), text, "{value}");
        }
        let recipe = parse_rb_recipe(
            r#"{"title":"Chili","servings":4,"prepMinutes":10,"cookMinutes":65,"tags":["vegan"],"ingredients":[{"item":"onion","quantity":1,"unit":"large"},{"item":"salt, to taste"}],"steps":[{"text":"Chop","minutes":5.5},{"text":"Simmer"}],"nutrition":{"calories":420}}"#
                .into(),
        );
        let recipe = recipe.unwrap();
        assert_eq!(recipe.scale(8), 2.0);
        assert_eq!(recipe.scale(0), 1.0);
        assert_eq!(
            recipe.line(recipe.ingredients[0].clone(), Some(6)),
            "1½ large onion"
        );
        assert_eq!(recipe.total_minutes(), Some(75));
        assert_eq!(recipe.steps[0].timer_seconds(), Some(330.0));
        assert_eq!(recipe.steps[1].timer_seconds(), None);
        let list = recipe.shopping_list(Some(2));
        assert!(list.starts_with("**Chili** (2 servings)\n- [ ] "), "{list}");
        let fallback = recipe.markdown_fallback();
        assert!(
            fallback.starts_with(
                "4 servings · Prep 10 min · Cook 1 h 5 min · vegan\n\n**Ingredients**"
            )
        );
        assert!(fallback.contains("1. Chop (5.5 min)\n2. Simmer"));
        assert!(fallback.ends_with("**Per serving:** Calories 420"));
    }

    #[test]
    fn itineraries_head_their_days_and_pin_valid_coordinates() {
        let trip = parse_rb_itinerary(
            r#"{"days":[{"date":"2026-03-12","label":"Arrive","items":[{"time":"09:00","title":"Land","place":"LIS","lat":38.7,"lon":-9.1,"confirmation":"ABC","note":"Gate 4"},{"title":"Walk","lat":123,"lon":0}]},{"date":"soon","items":[{"title":"A"}]},{"label":"Free","items":[{"title":"B"}]}]}"#.into(),
        )
        .unwrap();
        assert_eq!(trip.heading(0), "Thu 12 Mar · Arrive");
        assert_eq!(trip.heading(1), "soon");
        assert_eq!(trip.heading(2), "Free");
        assert_eq!(trip.heading(7), "Day 8");
        assert_eq!(trip.days[0].pinned().len(), 1);
        assert_eq!(trip.days[0].items[1].coordinate(), None);
        assert_eq!(trip.days[0].items[0].kind.wire_name(), "other");
        assert_eq!(
            trip.markdown_fallback().lines().take(2).collect::<Vec<_>>(),
            ["**Thu 12 Mar · Arrive**", "- **09:00** Land · LIS · `ABC`"]
        );
        assert_eq!(day_heading("1582-10-04").as_deref(), Some("Thu 4 Oct"));
        assert_eq!(day_heading("1582-10-15").as_deref(), Some("Fri 15 Oct"));
        assert_eq!(day_heading("2026-02-30"), None);
    }

    #[test]
    fn briefings_label_sources_and_list_items() {
        let briefing = parse_rb_briefing(
            r#"{"title":"News","items":[{"headline":"Lead","url":"https://www.example.com/a","tag":"Tech","highlights":["One"],"image":"HTTPS://x/y.png"},{"headline":"Second","source":"Wire"}]}"#.into(),
        )
        .unwrap();
        assert_eq!(
            briefing.items[0].source_label().as_deref(),
            Some("example.com")
        );
        assert_eq!(briefing.items[1].source_label().as_deref(), Some("Wire"));
        assert_eq!(
            briefing.items[0].external_image_url().as_deref(),
            Some("HTTPS://x/y.png")
        );
        assert_eq!(
            briefing.markdown_fallback(),
            "**News**\n\n1. **Lead** · Tech · example.com\n   - One\n   [example.com](https://www.example.com/a)\n2. **Second** · Wire"
        );
        assert_eq!(
            rb_briefing_layout_from_wire("grid".into()),
            Some(RbBriefingLayout::Grid)
        );
        assert_eq!(RbBriefingLayout::Hero.wire_name(), "hero");
        assert_eq!(rb_briefing_layout_from_wire("x".into()), None);
    }

    fn block(item_index: i64, start: f64, end: f64) -> RbWeekBlock {
        RbWeekBlock {
            item_index,
            day: 0,
            start_minute: start,
            end_minute: end,
            column: 0,
            column_count: 1,
        }
    }

    #[test]
    fn week_blocks_share_columns_only_with_what_they_overlap() {
        let placed = rb_week_assign_columns(vec![
            block(2, 600.0, 660.0),
            block(0, 540.0, 630.0),
            block(1, 540.0, 600.0),
            block(3, 700.0, 720.0),
        ]);
        let shape: Vec<_> = placed
            .iter()
            .map(|b| (b.item_index, b.column, b.column_count))
            .collect();
        assert_eq!(shape, [(0, 0, 2), (1, 1, 2), (2, 1, 2), (3, 0, 1)]);
    }

    #[test]
    fn all_day_bars_stack_in_lanes_and_hours_widen_to_fit() {
        let bar = |item_index, first_day, last_day| RbWeekAllDayBar {
            item_index,
            first_day,
            last_day,
            lane: 0,
        };
        let bars = rb_week_assign_lanes(vec![bar(2, 2, 2), bar(0, 0, 2), bar(1, 1, 1)]);
        let lanes: Vec<_> = bars.iter().map(|b| (b.item_index, b.lane)).collect();
        assert_eq!(lanes, [(0, 0), (1, 1), (2, 1)]);

        assert_eq!(
            rb_week_visible_hours(vec![], 9, 17),
            RbWeekHours { start: 9, end: 17 }
        );
        let wide = vec![vec![block(0, 450.0, 1130.0)]];
        assert_eq!(
            rb_week_visible_hours(wide, 9, 17),
            RbWeekHours { start: 7, end: 19 }
        );
        assert_eq!(rb_week_hour_label(0), "12 AM");
        assert_eq!(rb_week_hour_label(13), "1 PM");
        assert_eq!(rb_week_hour_label(-1), "11 PM");
    }
}
