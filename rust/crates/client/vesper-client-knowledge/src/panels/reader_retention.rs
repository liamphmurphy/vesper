//! Deep Reader helpers & full 19-parameter FSRS-5 spaced-repetition scheduler
//! (matching `server/internal/retention/fsrs.go`), interval formatting, deck stats,
//! and request path/query helpers.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

// MARK: - Canonical FSRS-5 Parameters

pub const FSRS_FACTOR: f64 = 19.0 / 81.0;
pub const FSRS_DECAY: f64 = -0.5;
pub const FSRS_DEFAULT_RETENTION: f64 = 0.90;
pub const FSRS_MAX_INTERVAL_DAYS: f64 = 36500.0;
const MIN_STABILITY: f64 = 0.1;

pub const FSRS_DEFAULT_WEIGHTS: [f64; 19] = [
    0.40255, 1.18385, 3.173, 15.69105, 7.1949, 0.5345, 1.4604, 0.0046, 1.54575, 0.1192, 1.01925,
    1.9395, 0.11, 0.29605, 2.2698, 0.2315, 2.9898, 0.51655, 0.6621,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FsrsRating {
    Again = 1,
    Hard = 2,
    Good = 3,
    Easy = 4,
}

impl FsrsRating {
    pub fn from_i64(v: i64) -> Self {
        match v {
            1 => Self::Again,
            2 => Self::Hard,
            4 => Self::Easy,
            _ => Self::Good,
        }
    }

    pub fn as_f64(self) -> f64 {
        self as u8 as f64
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FsrsCardState {
    #[serde(default = "default_new_state")]
    pub state: String,
    #[serde(default)]
    pub stability: f64,
    #[serde(default)]
    pub difficulty: f64,
    #[serde(default)]
    pub elapsed_days: f64,
    #[serde(default)]
    pub scheduled_days: f64,
    #[serde(default)]
    pub reps: i32,
    #[serde(default)]
    pub lapses: i32,
    /// Unix epoch seconds for `due_at`.
    #[serde(default)]
    pub due_epoch_secs: f64,
    /// Optional unix epoch seconds for `last_review_at`.
    #[serde(default)]
    pub last_review_epoch_secs: Option<f64>,
}

fn default_new_state() -> String {
    "new".to_string()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FsrsScheduleResult {
    pub state: String,
    pub stability: f64,
    pub difficulty: f64,
    pub elapsed_days: f64,
    pub scheduled_days: f64,
    pub reps: i32,
    pub lapses: i32,
    pub due_epoch_secs: f64,
    pub last_review_epoch_secs: f64,
    pub interval_secs: f64,
    pub interval_label: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FsrsIntervalPreviews {
    pub again: String,
    pub hard: String,
    pub good: String,
    pub easy: String,
}

/// FSRS-5 power-law forgetting curve R(t, S).
pub fn fsrs_retrievability(elapsed_days: f64, stability: f64) -> f64 {
    if stability <= 0.0 {
        return 0.0;
    }
    if elapsed_days <= 0.0 {
        return 1.0;
    }
    (1.0 + FSRS_FACTOR * elapsed_days / stability).powf(FSRS_DECAY)
}

/// Optimal interval in days for the given stability and desired retention, clamped to [1, 36500].
pub fn fsrs_next_interval(stability: f64, desired_retention: f64) -> f64 {
    let r = if desired_retention <= 0.0 || desired_retention >= 1.0 {
        FSRS_DEFAULT_RETENTION
    } else {
        desired_retention
    };
    if stability <= 0.0 {
        return 1.0;
    }
    let ivl = stability / FSRS_FACTOR * (r.powf(1.0 / FSRS_DECAY) - 1.0);
    ivl.round().clamp(1.0, FSRS_MAX_INTERVAL_DAYS)
}

pub fn fsrs_init_stability(g: FsrsRating) -> f64 {
    FSRS_DEFAULT_WEIGHTS[(g as usize) - 1].max(MIN_STABILITY)
}

pub fn fsrs_init_difficulty(g: FsrsRating) -> f64 {
    let w = &FSRS_DEFAULT_WEIGHTS;
    (w[4] - (w[5] * (g.as_f64() - 1.0)).exp() + 1.0).clamp(1.0, 10.0)
}

pub fn fsrs_next_difficulty(d: f64, g: FsrsRating) -> f64 {
    let w = &FSRS_DEFAULT_WEIGHTS;
    if d <= 0.0 {
        return fsrs_init_difficulty(g);
    }
    let delta_d = -w[6] * (g.as_f64() - 3.0);
    let d_prime = d + delta_d * (10.0 - d) / 9.0;
    let d0_easy = fsrs_init_difficulty(FsrsRating::Easy);
    let reverted = w[7] * d0_easy + (1.0 - w[7]) * d_prime;
    reverted.clamp(1.0, 10.0)
}

pub fn fsrs_short_term_stability(stability: f64, g: FsrsRating) -> f64 {
    let w = &FSRS_DEFAULT_WEIGHTS;
    if stability <= 0.0 {
        return fsrs_init_stability(g);
    }
    (stability * (w[17] * (g.as_f64() - 3.0 + w[18])).exp()).max(MIN_STABILITY)
}

pub fn fsrs_recall_stability(d: f64, s: f64, r: f64, g: FsrsRating) -> f64 {
    let w = &FSRS_DEFAULT_WEIGHTS;
    let hard_penalty = if g == FsrsRating::Hard { w[15] } else { 1.0 };
    let easy_bonus = if g == FsrsRating::Easy { w[16] } else { 1.0 };
    let inc = w[8].exp()
        * (11.0 - d)
        * s.powf(-w[9])
        * ((w[10] * (1.0 - r)).exp() - 1.0)
        * hard_penalty
        * easy_bonus;
    (s * (1.0 + inc)).max(MIN_STABILITY)
}

pub fn fsrs_forget_stability(d: f64, s: f64, r: f64) -> f64 {
    let w = &FSRS_DEFAULT_WEIGHTS;
    let s_new = w[11] * d.powf(-w[12]) * ((s + 1.0).powf(w[13]) - 1.0) * (w[14] * (1.0 - r)).exp();
    s_new.min(s).max(MIN_STABILITY)
}

fn stability_after_review(d: f64, s: f64, elapsed_days: f64, g: FsrsRating) -> f64 {
    if s <= 0.0 {
        return fsrs_init_stability(g);
    }
    if elapsed_days < 1.0 {
        return fsrs_short_term_stability(s, g);
    }
    let r = fsrs_retrievability(elapsed_days, s);
    if g == FsrsRating::Again {
        fsrs_forget_stability(d, s, r)
    } else {
        fsrs_recall_stability(d, s, r, g)
    }
}

pub fn fsrs_format_interval(seconds: f64) -> String {
    if !seconds.is_finite() || seconds <= 0.0 {
        return "0m".to_string();
    }
    if seconds < 3600.0 {
        let mins = (seconds / 60.0).round().max(1.0) as i64;
        return format!("{mins}m");
    }
    if seconds < 86400.0 {
        let hrs = (seconds / 3600.0).round().max(1.0) as i64;
        return format!("{hrs}h");
    }
    let days = seconds / 86400.0;
    if days < 30.0 {
        return format!("{}d", days.round() as i64);
    }
    if days < 365.0 {
        let months = days / 30.0;
        if (months - months.round()).abs() < 0.05 {
            return format!("{}mo", months.round() as i64);
        }
        return format!("{months:.1}mo");
    }
    let years = days / 365.0;
    if (years - years.round()).abs() < 0.05 {
        return format!("{}y", years.round() as i64);
    }
    format!("{years:.1}y")
}

pub fn fsrs_schedule(
    card: &FsrsCardState,
    rating: FsrsRating,
    now_epoch_secs: f64,
    desired_retention: f64,
) -> FsrsScheduleResult {
    let retention = if desired_retention <= 0.0 || desired_retention >= 1.0 {
        FSRS_DEFAULT_RETENTION
    } else {
        desired_retention
    };

    let elapsed_days = match card.last_review_epoch_secs {
        Some(last) if last > 0.0 && now_epoch_secs > last => (now_epoch_secs - last) / 86400.0,
        _ => 0.0,
    };

    let state = if card.state.is_empty() {
        "new"
    } else {
        card.state.as_str()
    };

    let next_state: String;
    let next_stability: f64;
    let next_difficulty: f64;
    let mut next_lapses = card.lapses;
    let scheduled_days: f64;
    let interval_secs: f64;

    match state {
        "new" => {
            next_stability = fsrs_init_stability(rating);
            next_difficulty = fsrs_init_difficulty(rating);
            match rating {
                FsrsRating::Again => {
                    next_state = "learning".to_string();
                    interval_secs = 60.0;
                    scheduled_days = interval_secs / 86400.0;
                }
                FsrsRating::Hard => {
                    next_state = "learning".to_string();
                    interval_secs = 360.0;
                    scheduled_days = interval_secs / 86400.0;
                }
                FsrsRating::Good => {
                    next_state = "learning".to_string();
                    interval_secs = 600.0;
                    scheduled_days = interval_secs / 86400.0;
                }
                FsrsRating::Easy => {
                    next_state = "review".to_string();
                    let days = fsrs_next_interval(next_stability, retention);
                    scheduled_days = days;
                    interval_secs = days * 86400.0;
                }
            }
        }
        "learning" | "relearning" => {
            next_difficulty = fsrs_next_difficulty(card.difficulty, rating);
            next_stability =
                stability_after_review(card.difficulty, card.stability, elapsed_days, rating);
            match rating {
                FsrsRating::Again => {
                    next_state = state.to_string();
                    interval_secs = if state == "relearning" { 300.0 } else { 60.0 };
                    scheduled_days = interval_secs / 86400.0;
                }
                FsrsRating::Hard => {
                    next_state = state.to_string();
                    interval_secs = if state == "relearning" { 600.0 } else { 360.0 };
                    scheduled_days = interval_secs / 86400.0;
                }
                FsrsRating::Good => {
                    next_state = "review".to_string();
                    let days = fsrs_next_interval(next_stability, retention);
                    scheduled_days = days;
                    interval_secs = days * 86400.0;
                }
                FsrsRating::Easy => {
                    next_state = "review".to_string();
                    let good_s = stability_after_review(
                        card.difficulty,
                        card.stability,
                        elapsed_days,
                        FsrsRating::Good,
                    );
                    let good_days = fsrs_next_interval(good_s, retention);
                    let mut easy_days = fsrs_next_interval(next_stability, retention);
                    if easy_days <= good_days {
                        easy_days = (good_days + 1.0).min(FSRS_MAX_INTERVAL_DAYS);
                    }
                    scheduled_days = easy_days;
                    interval_secs = easy_days * 86400.0;
                }
            }
        }
        _ => {
            next_difficulty = fsrs_next_difficulty(card.difficulty, rating);
            next_stability =
                stability_after_review(card.difficulty, card.stability, elapsed_days, rating);
            if rating == FsrsRating::Again {
                next_state = "relearning".to_string();
                next_lapses += 1;
                interval_secs = 600.0;
                scheduled_days = interval_secs / 86400.0;
            } else {
                next_state = "review".to_string();
                let s_hard = stability_after_review(
                    card.difficulty,
                    card.stability,
                    elapsed_days,
                    FsrsRating::Hard,
                );
                let s_good = stability_after_review(
                    card.difficulty,
                    card.stability,
                    elapsed_days,
                    FsrsRating::Good,
                );
                let s_easy = stability_after_review(
                    card.difficulty,
                    card.stability,
                    elapsed_days,
                    FsrsRating::Easy,
                );
                let mut hard_days = fsrs_next_interval(s_hard, retention);
                let mut good_days = fsrs_next_interval(s_good, retention);
                let mut easy_days = fsrs_next_interval(s_easy, retention);
                if hard_days > good_days {
                    hard_days = good_days;
                }
                if good_days <= hard_days {
                    good_days = (hard_days + 1.0).min(FSRS_MAX_INTERVAL_DAYS);
                }
                if easy_days <= good_days {
                    easy_days = (good_days + 1.0).min(FSRS_MAX_INTERVAL_DAYS);
                }
                let days = match rating {
                    FsrsRating::Hard => hard_days,
                    FsrsRating::Good => good_days,
                    FsrsRating::Easy => easy_days,
                    FsrsRating::Again => 1.0,
                };
                scheduled_days = days;
                interval_secs = days * 86400.0;
            }
        }
    }

    FsrsScheduleResult {
        state: next_state,
        stability: next_stability,
        difficulty: next_difficulty,
        elapsed_days,
        scheduled_days,
        reps: card.reps + 1,
        lapses: next_lapses,
        due_epoch_secs: now_epoch_secs + interval_secs,
        last_review_epoch_secs: now_epoch_secs,
        interval_secs,
        interval_label: fsrs_format_interval(interval_secs),
    }
}

pub fn fsrs_preview_intervals(
    card: &FsrsCardState,
    now_epoch_secs: f64,
    desired_retention: f64,
) -> FsrsIntervalPreviews {
    FsrsIntervalPreviews {
        again: fsrs_schedule(card, FsrsRating::Again, now_epoch_secs, desired_retention)
            .interval_label,
        hard: fsrs_schedule(card, FsrsRating::Hard, now_epoch_secs, desired_retention)
            .interval_label,
        good: fsrs_schedule(card, FsrsRating::Good, now_epoch_secs, desired_retention)
            .interval_label,
        easy: fsrs_schedule(card, FsrsRating::Easy, now_epoch_secs, desired_retention)
            .interval_label,
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeckStatsCardInput {
    pub deck: String,
    pub state: String,
    pub stability: f64,
    pub due_epoch_secs: f64,
    #[serde(default)]
    pub last_review_epoch_secs: Option<f64>,
    #[serde(default)]
    pub suspended: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeckSummaryOut {
    pub name: String,
    pub total: usize,
    pub due: usize,
    pub new_count: usize,
    pub review_count: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeckStatsOut {
    pub total_cards: usize,
    pub due_now: usize,
    pub new_count: usize,
    pub learning_count: usize,
    pub review_count: usize,
    pub avg_retrievability: f64,
    pub decks: Vec<DeckSummaryOut>,
}

pub fn compute_deck_stats(cards: &[DeckStatsCardInput], now_epoch_secs: f64) -> DeckStatsOut {
    let mut total_cards = 0usize;
    let mut due_now = 0usize;
    let mut new_count = 0usize;
    let mut learning_count = 0usize;
    let mut review_count = 0usize;
    let mut r_sum = 0.0_f64;
    let mut r_count = 0usize;
    let mut decks: BTreeMap<String, DeckSummaryOut> = BTreeMap::new();

    for c in cards {
        if c.suspended {
            continue;
        }
        total_cards += 1;
        let is_due = c.due_epoch_secs <= now_epoch_secs || c.state == "new";
        if is_due {
            due_now += 1;
        }
        match c.state.as_str() {
            "new" => new_count += 1,
            "learning" | "relearning" => learning_count += 1,
            _ => review_count += 1,
        }
        if c.stability > 0.0 {
            let elapsed = c
                .last_review_epoch_secs
                .map(|l| ((now_epoch_secs - l) / 86400.0).max(0.0))
                .unwrap_or(0.0);
            r_sum += fsrs_retrievability(elapsed, c.stability);
            r_count += 1;
        }
        let deck_name = if c.deck.is_empty() {
            "General".to_string()
        } else {
            c.deck.clone()
        };
        let entry = decks
            .entry(deck_name.clone())
            .or_insert_with(|| DeckSummaryOut {
                name: deck_name,
                total: 0,
                due: 0,
                new_count: 0,
                review_count: 0,
            });
        entry.total += 1;
        if is_due {
            entry.due += 1;
        }
        if c.state == "new" {
            entry.new_count += 1;
        } else if c.state == "review" {
            entry.review_count += 1;
        }
    }

    DeckStatsOut {
        total_cards,
        due_now,
        new_count,
        learning_count,
        review_count,
        avg_retrievability: if r_count > 0 {
            r_sum / (r_count as f64)
        } else {
            0.0
        },
        decks: decks.into_values().collect(),
    }
}

// MARK: - Deep Reader Pure Logic Helpers

pub fn format_timestamp(seconds: f64) -> String {
    if !seconds.is_finite() || seconds <= 0.0 {
        return "0:00".to_string();
    }
    let total = seconds.floor() as i64;
    let hours = total / 3600;
    let minutes = (total % 3600) / 60;
    let secs = total % 60;
    if hours > 0 {
        format!("{hours}:{minutes:02}:{secs:02}")
    } else {
        format!("{minutes}:{secs:02}")
    }
}

pub fn youtube_timestamp_url(base_url: &str, video_id: &str, start_seconds: f64) -> String {
    let sec = if start_seconds.is_finite() && start_seconds > 0.0 {
        start_seconds.floor() as i64
    } else {
        0
    };
    let trimmed_base = base_url.trim();
    if !trimmed_base.is_empty() && trimmed_base.contains("://") {
        let (without_frag, frag) = match trimmed_base.split_once('#') {
            Some((l, r)) => (l, Some(r)),
            None => (trimmed_base, None),
        };
        let (path_part, query_part) = match without_frag.split_once('?') {
            Some((p, q)) => (p, Some(q)),
            None => (without_frag, None),
        };
        let mut params: Vec<String> = query_part
            .unwrap_or("")
            .split('&')
            .filter(|pair| !pair.is_empty())
            .filter(|pair| {
                let key = pair.split_once('=').map(|(k, _)| k).unwrap_or(pair);
                key != "t"
            })
            .map(String::from)
            .collect();
        params.push(format!("t={sec}"));
        let mut out = format!("{path_part}?{}", params.join("&"));
        if let Some(f) = frag {
            out.push('#');
            out.push_str(f);
        }
        return out;
    }
    let clean_id = video_id.trim();
    if clean_id.is_empty() {
        return trimmed_base.to_string();
    }
    format!("https://www.youtube.com/watch?v={clean_id}&t={sec}")
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TranscriptLine {
    pub start: f64,
    pub dur: f64,
    pub text: String,
    pub timestamp: String,
}

pub fn filter_transcript_lines(lines: &[TranscriptLine], query: &str) -> Vec<TranscriptLine> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return lines.to_vec();
    }
    lines
        .iter()
        .filter(|line| {
            line.text.to_lowercase().contains(&q) || line.timestamp.to_lowercase().contains(&q)
        })
        .cloned()
        .collect()
}

pub fn retrievability_percent(r: f64) -> String {
    if !r.is_finite() {
        return "0%".to_string();
    }
    let clamped = r.clamp(0.0, 1.0);
    format!("{}%", (clamped * 100.0).round() as i64)
}

pub fn pdf_locator(page_index: i64, rects: &[Vec<f64>]) -> Map<String, Value> {
    let mut m = Map::new();
    m.insert(
        "page_index".to_string(),
        Value::Number(page_index.max(0).into()),
    );
    let encoded: Vec<Value> = rects
        .iter()
        .map(|rect| {
            Value::Array(
                rect.iter()
                    .map(|&v| {
                        serde_json::Number::from_f64(v)
                            .map(Value::Number)
                            .unwrap_or(Value::Null)
                    })
                    .collect(),
            )
        })
        .collect();
    m.insert("rects".to_string(), Value::Array(encoded));
    m
}

fn parse_non_negative_int(v: &Value) -> Option<i64> {
    match v {
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                if i >= 0 { Some(i) } else { None }
            } else if let Some(d) = n.as_f64() {
                if d.is_finite() && d >= 0.0 {
                    Some(d as i64)
                } else {
                    None
                }
            } else {
                None
            }
        }
        Value::String(s) => s.trim().parse::<i64>().ok().filter(|&i| i >= 0),
        _ => None,
    }
}

pub fn pdf_page_index(locator: &Map<String, Value>) -> Option<i64> {
    if let Some(v) = locator.get("page_index") {
        return parse_non_negative_int(v);
    }
    if let Some(v) = locator.get("page")
        && let Some(one_based) = parse_non_negative_int(v)
    {
        return Some((one_based - 1).max(0));
    }
    None
}

pub fn pdf_rects(locator: &Map<String, Value>) -> Vec<Vec<f64>> {
    let Some(Value::Array(outer)) = locator.get("rects") else {
        return Vec::new();
    };
    outer
        .iter()
        .filter_map(|item| {
            let coords = item.as_array()?;
            if coords.len() != 4 {
                return None;
            }
            let nums: Vec<f64> = coords
                .iter()
                .filter_map(|v| v.as_f64().filter(|d| d.is_finite()))
                .collect();
            if nums.len() == 4 { Some(nums) } else { None }
        })
        .collect()
}

pub fn ask_persona_prompt(source_title: &str, quote: &str, note: Option<&str>) -> String {
    let title = source_title.trim();
    let clean_quote = quote.trim();
    let clean_note = note.map(str::trim).unwrap_or("");
    let mut parts: Vec<String> = Vec::new();
    if !title.is_empty() {
        parts.push(format!("From \"{title}\":"));
    }
    if !clean_quote.is_empty() {
        parts.push(format!("> {clean_quote}"));
    }
    if !clean_note.is_empty() {
        parts.push(format!("My note: {clean_note}"));
    }
    parts.push("Can you help me unpack this and connect it to what I'm working on?".to_string());
    parts.join("\n\n")
}

// MARK: - Typed UniFFI exports

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct KlReaderTranscriptLine {
    pub start: f64,
    pub dur: f64,
    pub text: String,
    pub timestamp: String,
}

#[uniffi::export]
pub fn kl_reader_format_timestamp(seconds: f64) -> String {
    format_timestamp(seconds)
}

#[uniffi::export]
pub fn kl_reader_youtube_timestamp_url(
    base_url: String,
    video_id: String,
    start_seconds: f64,
) -> String {
    youtube_timestamp_url(&base_url, &video_id, start_seconds)
}

#[uniffi::export]
pub fn kl_reader_filter_transcript_lines(
    lines: Vec<KlReaderTranscriptLine>,
    query: String,
) -> Vec<KlReaderTranscriptLine> {
    let internal: Vec<TranscriptLine> = lines
        .into_iter()
        .map(|l| TranscriptLine {
            start: l.start,
            dur: l.dur,
            text: l.text,
            timestamp: l.timestamp,
        })
        .collect();
    filter_transcript_lines(&internal, &query)
        .into_iter()
        .map(|l| KlReaderTranscriptLine {
            start: l.start,
            dur: l.dur,
            text: l.text,
            timestamp: l.timestamp,
        })
        .collect()
}

#[uniffi::export]
pub fn kl_reader_retrievability_percent(r: f64) -> String {
    retrievability_percent(r)
}

#[uniffi::export]
pub fn kl_reader_fsrs_retrievability(elapsed_days: f64, stability: f64) -> f64 {
    fsrs_retrievability(elapsed_days, stability)
}

#[uniffi::export]
pub fn kl_reader_fsrs_format_interval(seconds: f64) -> String {
    fsrs_format_interval(seconds)
}

#[uniffi::export]
pub fn kl_reader_pdf_locator_json(page_index: i64, rects: Vec<Vec<f64>>) -> String {
    let loc = pdf_locator(page_index, &rects);
    serde_json::to_string(&loc).unwrap_or_else(|_| "{}".to_string())
}

#[uniffi::export]
pub fn kl_reader_pdf_page_index(locator_json: String) -> Option<i64> {
    let loc: Map<String, Value> = serde_json::from_str(&locator_json).ok()?;
    pdf_page_index(&loc)
}

#[uniffi::export]
pub fn kl_reader_pdf_rects(locator_json: String) -> Vec<Vec<f64>> {
    let loc: Map<String, Value> = serde_json::from_str(&locator_json).unwrap_or_default();
    pdf_rects(&loc)
}

#[uniffi::export]
pub fn kl_reader_ask_persona_prompt(
    source_title: String,
    quote: String,
    note: Option<String>,
) -> String {
    ask_persona_prompt(&source_title, &quote, note.as_deref())
}

// MARK: - Dispatch

#[derive(Debug, Deserialize)]
struct SecondsInput {
    seconds: f64,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct YoutubeUrlInput {
    base_url: String,
    video_id: String,
    start_seconds: f64,
}

#[derive(Debug, Deserialize)]
struct FilterTranscriptInput {
    lines: Vec<TranscriptLine>,
    query: String,
}

#[derive(Debug, Deserialize)]
struct RetrievabilityPercentInput {
    r: f64,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PdfLocatorInput {
    page_index: i64,
    rects: Vec<Vec<f64>>,
}

#[derive(Debug, Deserialize)]
struct LocatorInput {
    locator: Map<String, Value>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AskPersonaInput {
    source_title: String,
    quote: String,
    #[serde(default)]
    note: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FsrsRetrievabilityInput {
    elapsed_days: f64,
    stability: f64,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FsrsNextIntervalInput {
    stability: f64,
    #[serde(default = "default_retention")]
    desired_retention: f64,
}
fn default_retention() -> f64 {
    FSRS_DEFAULT_RETENTION
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FsrsScheduleInput {
    card: FsrsCardState,
    rating: i64,
    now_epoch_secs: f64,
    #[serde(default = "default_retention")]
    desired_retention: f64,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FsrsPreviewInput {
    card: FsrsCardState,
    now_epoch_secs: f64,
    #[serde(default = "default_retention")]
    desired_retention: f64,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DeckStatsInput {
    cards: Vec<DeckStatsCardInput>,
    now_epoch_secs: f64,
}

pub fn dispatch(op: &str, input_json: &str) -> Result<String, String> {
    match op {
        "reader.format_timestamp" => {
            let input: SecondsInput =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            serde_json::to_string(&serde_json::json!({ "text": format_timestamp(input.seconds) }))
                .map_err(|e| e.to_string())
        }
        "reader.youtube_timestamp_url" => {
            let input: YoutubeUrlInput =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            let url = youtube_timestamp_url(&input.base_url, &input.video_id, input.start_seconds);
            serde_json::to_string(&serde_json::json!({ "url": url })).map_err(|e| e.to_string())
        }
        "reader.filter_transcript_lines" => {
            let input: FilterTranscriptInput =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            serde_json::to_string(&filter_transcript_lines(&input.lines, &input.query))
                .map_err(|e| e.to_string())
        }
        "reader.retrievability_percent" => {
            let input: RetrievabilityPercentInput =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            serde_json::to_string(&serde_json::json!({ "text": retrievability_percent(input.r) }))
                .map_err(|e| e.to_string())
        }
        "reader.pdf_locator" => {
            let input: PdfLocatorInput =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            serde_json::to_string(&pdf_locator(input.page_index, &input.rects))
                .map_err(|e| e.to_string())
        }
        "reader.pdf_page_index" => {
            let input: LocatorInput =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            serde_json::to_string(&serde_json::json!({
                "pageIndex": pdf_page_index(&input.locator)
            }))
            .map_err(|e| e.to_string())
        }
        "reader.pdf_rects" => {
            let input: LocatorInput =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            serde_json::to_string(&pdf_rects(&input.locator)).map_err(|e| e.to_string())
        }
        "reader.ask_persona_prompt" => {
            let input: AskPersonaInput =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            let prompt =
                ask_persona_prompt(&input.source_title, &input.quote, input.note.as_deref());
            serde_json::to_string(&serde_json::json!({ "prompt": prompt }))
                .map_err(|e| e.to_string())
        }
        "fsrs.retrievability" => {
            let input: FsrsRetrievabilityInput =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            serde_json::to_string(&serde_json::json!({
                "retrievability": fsrs_retrievability(input.elapsed_days, input.stability)
            }))
            .map_err(|e| e.to_string())
        }
        "fsrs.next_interval" => {
            let input: FsrsNextIntervalInput =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            serde_json::to_string(&serde_json::json!({
                "days": fsrs_next_interval(input.stability, input.desired_retention)
            }))
            .map_err(|e| e.to_string())
        }
        "fsrs.format_interval" => {
            let input: SecondsInput =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            serde_json::to_string(
                &serde_json::json!({ "label": fsrs_format_interval(input.seconds) }),
            )
            .map_err(|e| e.to_string())
        }
        "fsrs.schedule" => {
            let input: FsrsScheduleInput =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            let res = fsrs_schedule(
                &input.card,
                FsrsRating::from_i64(input.rating),
                input.now_epoch_secs,
                input.desired_retention,
            );
            serde_json::to_string(&res).map_err(|e| e.to_string())
        }
        "fsrs.preview_intervals" => {
            let input: FsrsPreviewInput =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            let previews =
                fsrs_preview_intervals(&input.card, input.now_epoch_secs, input.desired_retention);
            serde_json::to_string(&previews).map_err(|e| e.to_string())
        }
        "fsrs.deck_stats" => {
            let input: DeckStatsInput =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            serde_json::to_string(&compute_deck_stats(&input.cards, input.now_epoch_secs))
                .map_err(|e| e.to_string())
        }
        _ => Err(format!("unknown reader/fsrs op: {op}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fsrs5_forgetting_curve_and_initial_values() {
        // R(S, S) == 0.90 by definition of FSRS-5
        let r = fsrs_retrievability(10.0, 10.0);
        assert!((r - 0.90).abs() < 1e-9);
        assert_eq!(fsrs_retrievability(0.0, 10.0), 1.0);
        assert_eq!(fsrs_retrievability(5.0, 0.0), 0.0);

        // Initial stability increases monotonically with rating
        assert!(fsrs_init_stability(FsrsRating::Again) < fsrs_init_stability(FsrsRating::Hard));
        assert!(fsrs_init_stability(FsrsRating::Hard) < fsrs_init_stability(FsrsRating::Good));
        assert!(fsrs_init_stability(FsrsRating::Good) < fsrs_init_stability(FsrsRating::Easy));
    }

    #[test]
    fn fsrs5_schedule_monotonic_intervals_and_lapse() {
        let now = 1_700_000_000.0;
        let new_card = FsrsCardState {
            state: "new".into(),
            stability: 0.0,
            difficulty: 0.0,
            elapsed_days: 0.0,
            scheduled_days: 0.0,
            reps: 0,
            lapses: 0,
            due_epoch_secs: now,
            last_review_epoch_secs: None,
        };
        let previews = fsrs_preview_intervals(&new_card, now, FSRS_DEFAULT_RETENTION);
        assert_eq!(previews.again, "1m");
        assert_eq!(previews.hard, "6m");
        assert_eq!(previews.good, "10m");
        assert_eq!(previews.easy, "16d");

        // Review card after 10 days
        let review_card = FsrsCardState {
            state: "review".into(),
            stability: 10.0,
            difficulty: 5.0,
            elapsed_days: 0.0,
            scheduled_days: 10.0,
            reps: 3,
            lapses: 0,
            due_epoch_secs: now,
            last_review_epoch_secs: Some(now - 10.0 * 86400.0),
        };
        let hard = fsrs_schedule(&review_card, FsrsRating::Hard, now, FSRS_DEFAULT_RETENTION);
        let good = fsrs_schedule(&review_card, FsrsRating::Good, now, FSRS_DEFAULT_RETENTION);
        let easy = fsrs_schedule(&review_card, FsrsRating::Easy, now, FSRS_DEFAULT_RETENTION);
        assert!(hard.scheduled_days < good.scheduled_days);
        assert!(good.scheduled_days < easy.scheduled_days);

        let again = fsrs_schedule(&review_card, FsrsRating::Again, now, FSRS_DEFAULT_RETENTION);
        assert_eq!(again.state, "relearning");
        assert_eq!(again.lapses, 1);
        assert_eq!(again.interval_label, "10m");
    }

    #[test]
    fn reader_helpers_timestamps_youtube_pdf_and_prompt() {
        assert_eq!(format_timestamp(-5.0), "0:00");
        assert_eq!(format_timestamp(65.0), "1:05");
        assert_eq!(format_timestamp(3661.0), "1:01:01");

        let yt = youtube_timestamp_url(
            "https://www.youtube.com/watch?v=abc123&t=10",
            "abc123",
            272.9,
        );
        assert!(yt.contains("v=abc123"));
        assert!(yt.contains("t=272"));
        assert!(!yt.contains("t=10"));

        let loc = pdf_locator(4, &[vec![1.0, 2.0, 30.0, 12.0]]);
        assert_eq!(pdf_page_index(&loc), Some(4));
        assert_eq!(pdf_rects(&loc), vec![vec![1.0, 2.0, 30.0, 12.0]]);

        let prompt = ask_persona_prompt("Raft Paper", "Elections use timeouts.", Some("Why?"));
        assert!(prompt.contains("From \"Raft Paper\":"));
        assert!(prompt.contains("My note: Why?"));
    }
}
