//! 19-parameter FSRS-5 spaced-repetition scheduler, ported from
//! `server/internal/retention/fsrs.go`.

use std::fmt;
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use vesper_core::error::AppError;

/// Canonical FSRS-5 default parameters from open-spaced-repetition.
pub const FACTOR: f64 = 19.0 / 81.0;
pub const DECAY: f64 = -0.5;
pub const DEFAULT_REQUEST_RETENTION: f64 = 0.90;
pub const MAX_INTERVAL_DAYS: f64 = 36_500.0;
const MIN_STABILITY: f64 = 0.1;

/// Canonical 19-parameter FSRS-5 default weights.
pub const DEFAULT_WEIGHTS: [f64; 19] = [
    0.40255, 1.18385, 3.173, 15.69105, 7.1949, 0.5345, 1.4604, 0.0046, 1.54575, 0.1192, 1.01925,
    1.9395, 0.11, 0.29605, 2.2698, 0.2315, 2.9898, 0.51655, 0.6621,
];

/// A 1..4 recall grade.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(i16)]
pub enum Rating {
    Again = 1,
    Hard = 2,
    Good = 3,
    Easy = 4,
}

impl Rating {
    pub fn as_i16(self) -> i16 {
        self as i16
    }

    pub fn from_i16(v: i16) -> Option<Self> {
        match v {
            1 => Some(Self::Again),
            2 => Some(Self::Hard),
            3 => Some(Self::Good),
            4 => Some(Self::Easy),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Again => "again",
            Self::Hard => "hard",
            Self::Good => "good",
            Self::Easy => "easy",
        }
    }

    /// Accepts `"again"|"hard"|"good"|"easy"` or `"1".."4"`.
    pub fn parse(raw: &str) -> Result<Self, AppError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "again" | "1" => Ok(Self::Again),
            "hard" | "2" => Ok(Self::Hard),
            "good" | "3" => Ok(Self::Good),
            "easy" | "4" => Ok(Self::Easy),
            _ => Err(AppError::invalid(
                "rating",
                "must be again (1), hard (2), good (3), or easy (4)",
            )),
        }
    }
}

impl fmt::Display for Rating {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Card scheduling states.
pub const STATE_NEW: &str = "new";
pub const STATE_LEARNING: &str = "learning";
pub const STATE_REVIEW: &str = "review";
pub const STATE_RELEARNING: &str = "relearning";

/// Minimal FSRS-5 scheduling state of a card.
#[derive(Debug, Clone, PartialEq)]
pub struct CardState {
    pub state: String,
    pub stability: f64,
    pub difficulty: f64,
    pub elapsed_days: f64,
    pub scheduled_days: f64,
    pub reps: i32,
    pub lapses: i32,
    pub due_at: DateTime<Utc>,
    pub last_review_at: Option<DateTime<Utc>>,
}

impl Default for CardState {
    fn default() -> Self {
        Self {
            state: STATE_NEW.to_string(),
            stability: 0.0,
            difficulty: 0.0,
            elapsed_days: 0.0,
            scheduled_days: 0.0,
            reps: 0,
            lapses: 0,
            due_at: Utc::now(),
            last_review_at: None,
        }
    }
}

/// Next FSRS-5 state produced by reviewing a card.
#[derive(Debug, Clone, PartialEq)]
pub struct ScheduleResult {
    pub state: String,
    pub stability: f64,
    pub difficulty: f64,
    pub elapsed_days: f64,
    pub scheduled_days: f64,
    pub reps: i32,
    pub lapses: i32,
    pub due_at: DateTime<Utc>,
    pub last_review_at: DateTime<Utc>,
    pub interval: Duration,
}

/// Human-formatted next intervals for all four ratings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IntervalPreviews {
    pub again: String,
    pub hard: String,
    pub good: String,
    pub easy: String,
}

pub(crate) fn clamp(v: f64, lo: f64, hi: f64) -> f64 {
    if v < lo {
        lo
    } else if v > hi {
        hi
    } else {
        v
    }
}

/// FSRS-5 power-law forgetting curve `R(t, S)`.
pub fn retrievability(elapsed_days: f64, stability: f64) -> f64 {
    if stability <= 0.0 {
        return 0.0;
    }
    if elapsed_days <= 0.0 {
        return 1.0;
    }
    (1.0 + FACTOR * elapsed_days / stability).powf(DECAY)
}

/// Optimal interval in days for the given stability and desired retention,
/// clamped to `[1, MAX_INTERVAL_DAYS]`.
pub fn next_interval(stability: f64, mut desired_retention: f64) -> f64 {
    if desired_retention <= 0.0 || desired_retention >= 1.0 {
        desired_retention = DEFAULT_REQUEST_RETENTION;
    }
    if stability <= 0.0 {
        return 1.0;
    }
    let ivl = stability / FACTOR * (desired_retention.powf(1.0 / DECAY) - 1.0);
    clamp(ivl.round(), 1.0, MAX_INTERVAL_DAYS)
}

/// Initial stability `S_0(g) = w[g-1]`.
pub fn init_stability(g: Rating) -> f64 {
    let idx = (g.as_i16() - 1) as usize;
    MIN_STABILITY.max(DEFAULT_WEIGHTS[idx])
}

/// Initial difficulty `D_0(g)`, clamped to `[1, 10]`.
pub fn init_difficulty(g: Rating) -> f64 {
    let w = DEFAULT_WEIGHTS;
    clamp(
        w[4] - (w[5] * f64::from(g.as_i16() - 1)).exp() + 1.0,
        1.0,
        10.0,
    )
}

/// Updates difficulty with FSRS-5 linear damping and mean reversion toward
/// `D_0(Easy)`, clamped to `[1, 10]`.
pub fn next_difficulty(d: f64, g: Rating) -> f64 {
    let w = DEFAULT_WEIGHTS;
    if d <= 0.0 {
        return init_difficulty(g);
    }
    let delta_d = -w[6] * (f64::from(g.as_i16()) - 3.0);
    let d_prime = d + delta_d * (10.0 - d) / 9.0;
    let d0_easy = init_difficulty(Rating::Easy);
    let reverted = w[7] * d0_easy + (1.0 - w[7]) * d_prime;
    clamp(reverted, 1.0, 10.0)
}

/// FSRS-5 same-day stability update: `S' = S * exp(w[17] * (g - 3 + w[18]))`.
pub fn short_term_stability(stability: f64, g: Rating) -> f64 {
    let w = DEFAULT_WEIGHTS;
    if stability <= 0.0 {
        return init_stability(g);
    }
    MIN_STABILITY.max(stability * (w[17] * (f64::from(g.as_i16()) - 3.0 + w[18])).exp())
}

/// Long-term stability after a successful review (`g >= 2`).
pub fn recall_stability(d: f64, s: f64, r: f64, g: Rating) -> f64 {
    let w = DEFAULT_WEIGHTS;
    let hard_penalty = if g == Rating::Hard { w[15] } else { 1.0 };
    let easy_bonus = if g == Rating::Easy { w[16] } else { 1.0 };
    let inc = w[8].exp()
        * (11.0 - d)
        * s.powf(-w[9])
        * ((w[10] * (1.0 - r)).exp() - 1.0)
        * hard_penalty
        * easy_bonus;
    MIN_STABILITY.max(s * (1.0 + inc))
}

/// Post-lapse stability after `Rating::Again` (`g == 1`).
pub fn forget_stability(d: f64, s: f64, r: f64) -> f64 {
    let w = DEFAULT_WEIGHTS;
    let s_new = w[11] * d.powf(-w[12]) * ((s + 1.0).powf(w[13]) - 1.0) * (w[14] * (1.0 - r)).exp();
    MIN_STABILITY.max(s.min(s_new))
}

fn stability_after_review(d: f64, s: f64, elapsed_days: f64, g: Rating) -> f64 {
    if s <= 0.0 {
        return init_stability(g);
    }
    if elapsed_days < 1.0 {
        return short_term_stability(s, g);
    }
    let r = retrievability(elapsed_days, s);
    if g == Rating::Again {
        return forget_stability(d, s, r);
    }
    recall_stability(d, s, r, g)
}

fn days_to_duration(days: f64) -> Duration {
    Duration::from_secs_f64((days * 86_400.0).max(0.0))
}

/// Computes the next FSRS-5 card state for a given rating at time `now`.
pub fn schedule(card: &CardState, rating: Rating, now: DateTime<Utc>) -> ScheduleResult {
    schedule_with_retention(card, rating, now, DEFAULT_REQUEST_RETENTION)
}

/// Computes the next FSRS-5 card state for a custom desired retention.
pub fn schedule_with_retention(
    card: &CardState,
    rating: Rating,
    now: DateTime<Utc>,
    mut desired_retention: f64,
) -> ScheduleResult {
    if desired_retention <= 0.0 || desired_retention >= 1.0 {
        desired_retention = DEFAULT_REQUEST_RETENTION;
    }

    let elapsed_days = match card.last_review_at {
        Some(prev) if now > prev => (now - prev).num_microseconds().unwrap_or(0) as f64 / 86_400e6,
        _ => 0.0,
    };

    let state = if card.state.is_empty() {
        STATE_NEW
    } else {
        card.state.as_str()
    };

    let mut res = ScheduleResult {
        state: String::new(),
        stability: 0.0,
        difficulty: 0.0,
        elapsed_days,
        scheduled_days: 0.0,
        reps: card.reps + 1,
        lapses: card.lapses,
        due_at: now,
        last_review_at: now,
        interval: Duration::ZERO,
    };

    match state {
        STATE_NEW => {
            res.stability = init_stability(rating);
            res.difficulty = init_difficulty(rating);
            match rating {
                Rating::Again => {
                    res.state = STATE_LEARNING.to_string();
                    res.interval = Duration::from_secs(60);
                    res.scheduled_days = res.interval.as_secs_f64() / 86_400.0;
                }
                Rating::Hard => {
                    res.state = STATE_LEARNING.to_string();
                    res.interval = Duration::from_secs(6 * 60);
                    res.scheduled_days = res.interval.as_secs_f64() / 86_400.0;
                }
                Rating::Good => {
                    res.state = STATE_LEARNING.to_string();
                    res.interval = Duration::from_secs(10 * 60);
                    res.scheduled_days = res.interval.as_secs_f64() / 86_400.0;
                }
                Rating::Easy => {
                    res.state = STATE_REVIEW.to_string();
                    let days = next_interval(res.stability, desired_retention);
                    res.scheduled_days = days;
                    res.interval = days_to_duration(days);
                }
            }
        }
        STATE_LEARNING | STATE_RELEARNING => {
            res.difficulty = next_difficulty(card.difficulty, rating);
            res.stability =
                stability_after_review(card.difficulty, card.stability, elapsed_days, rating);
            match rating {
                Rating::Again => {
                    res.state = state.to_string();
                    res.interval = if state == STATE_RELEARNING {
                        Duration::from_secs(5 * 60)
                    } else {
                        Duration::from_secs(60)
                    };
                    res.scheduled_days = res.interval.as_secs_f64() / 86_400.0;
                }
                Rating::Hard => {
                    res.state = state.to_string();
                    res.interval = if state == STATE_RELEARNING {
                        Duration::from_secs(10 * 60)
                    } else {
                        Duration::from_secs(6 * 60)
                    };
                    res.scheduled_days = res.interval.as_secs_f64() / 86_400.0;
                }
                Rating::Good => {
                    res.state = STATE_REVIEW.to_string();
                    let days = next_interval(res.stability, desired_retention);
                    res.scheduled_days = days;
                    res.interval = days_to_duration(days);
                }
                Rating::Easy => {
                    res.state = STATE_REVIEW.to_string();
                    let good_s = stability_after_review(
                        card.difficulty,
                        card.stability,
                        elapsed_days,
                        Rating::Good,
                    );
                    let good_days = next_interval(good_s, desired_retention);
                    let mut easy_days = next_interval(res.stability, desired_retention);
                    if easy_days <= good_days {
                        easy_days = MAX_INTERVAL_DAYS.min(good_days + 1.0);
                    }
                    res.scheduled_days = easy_days;
                    res.interval = days_to_duration(easy_days);
                }
            }
        }
        _ => {
            // STATE_REVIEW
            res.difficulty = next_difficulty(card.difficulty, rating);
            res.stability =
                stability_after_review(card.difficulty, card.stability, elapsed_days, rating);
            if rating == Rating::Again {
                res.state = STATE_RELEARNING.to_string();
                res.lapses += 1;
                res.interval = Duration::from_secs(10 * 60);
                res.scheduled_days = res.interval.as_secs_f64() / 86_400.0;
            } else {
                res.state = STATE_REVIEW.to_string();
                let s_hard = stability_after_review(
                    card.difficulty,
                    card.stability,
                    elapsed_days,
                    Rating::Hard,
                );
                let s_good = stability_after_review(
                    card.difficulty,
                    card.stability,
                    elapsed_days,
                    Rating::Good,
                );
                let s_easy = stability_after_review(
                    card.difficulty,
                    card.stability,
                    elapsed_days,
                    Rating::Easy,
                );

                let mut hard_days = next_interval(s_hard, desired_retention);
                let mut good_days = next_interval(s_good, desired_retention);
                let mut easy_days = next_interval(s_easy, desired_retention);

                if hard_days > good_days {
                    hard_days = good_days;
                }
                if good_days <= hard_days {
                    good_days = MAX_INTERVAL_DAYS.min(hard_days + 1.0);
                }
                if easy_days <= good_days {
                    easy_days = MAX_INTERVAL_DAYS.min(good_days + 1.0);
                }

                let days = match rating {
                    Rating::Hard => hard_days,
                    Rating::Good => good_days,
                    Rating::Easy => easy_days,
                    Rating::Again => unreachable!(),
                };
                res.scheduled_days = days;
                res.interval = days_to_duration(days);
            }
        }
    }

    let delta = chrono::Duration::from_std(res.interval)
        .unwrap_or_else(|_| chrono::Duration::days(MAX_INTERVAL_DAYS as i64));
    res.due_at = now + delta;
    res
}

/// Human-friendly interval labels for all 4 ratings.
pub fn preview_intervals(card: &CardState, now: DateTime<Utc>) -> IntervalPreviews {
    IntervalPreviews {
        again: format_interval(schedule(card, Rating::Again, now).interval),
        hard: format_interval(schedule(card, Rating::Hard, now).interval),
        good: format_interval(schedule(card, Rating::Good, now).interval),
        easy: format_interval(schedule(card, Rating::Easy, now).interval),
    }
}

/// Renders a scheduling duration as `"1m"`, `"10m"`, `"2d"`, `"1.4mo"`, or `"1.2y"`.
pub fn format_interval(d: Duration) -> String {
    if d.is_zero() {
        return "0m".to_string();
    }
    let secs = d.as_secs_f64();
    if secs < 3600.0 {
        let mins = (secs / 60.0).round().max(1.0) as i64;
        return format!("{mins}m");
    }
    if secs < 86_400.0 {
        let hrs = (secs / 3600.0).round().max(1.0) as i64;
        return format!("{hrs}h");
    }
    let days = secs / 86_400.0;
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

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn initial_stability_and_difficulty() {
        let s_again = init_stability(Rating::Again);
        let s_hard = init_stability(Rating::Hard);
        let s_good = init_stability(Rating::Good);
        let s_easy = init_stability(Rating::Easy);
        assert!(s_again < s_hard && s_hard < s_good && s_good < s_easy);

        let d_again = init_difficulty(Rating::Again);
        let d_hard = init_difficulty(Rating::Hard);
        let d_good = init_difficulty(Rating::Good);
        let d_easy = init_difficulty(Rating::Easy);
        assert!(d_again > d_hard && d_hard > d_good && d_good > d_easy);
        for d in [d_again, d_hard, d_good, d_easy] {
            assert!((1.0..=10.0).contains(&d));
        }
    }

    #[test]
    fn retrievability_curve() {
        assert_eq!(retrievability(0.0, 10.0), 1.0);
        assert_eq!(retrievability(5.0, 0.0), 0.0);
        let r_at_s = retrievability(10.0, 10.0);
        assert!((r_at_s - 0.90).abs() <= 1e-6, "R(S,S) = {r_at_s}");
        assert!(retrievability(1.0, 10.0) > retrievability(10.0, 10.0));
        assert!(retrievability(10.0, 10.0) > retrievability(30.0, 10.0));
    }

    #[test]
    fn monotonic_intervals_across_states() {
        let now = Utc.with_ymd_and_hms(2026, 11, 29, 12, 0, 0).unwrap();

        let check_monotonic = |label: &str, c: &CardState| {
            let a = schedule(c, Rating::Again, now);
            let h = schedule(c, Rating::Hard, now);
            let g = schedule(c, Rating::Good, now);
            let e = schedule(c, Rating::Easy, now);
            assert!(
                a.interval < h.interval && h.interval < g.interval && g.interval < e.interval,
                "{label}: again={:?} hard={:?} good={:?} easy={:?}",
                a.interval,
                h.interval,
                g.interval,
                e.interval
            );
        };

        check_monotonic("new", &CardState::default());

        let prev = now - chrono::Duration::minutes(10);
        let learning = CardState {
            state: STATE_LEARNING.to_string(),
            stability: init_stability(Rating::Good),
            difficulty: init_difficulty(Rating::Good),
            reps: 1,
            last_review_at: Some(prev),
            ..CardState::default()
        };
        check_monotonic("learning", &learning);

        let prev5d = now - chrono::Duration::days(5);
        let review = CardState {
            state: STATE_REVIEW.to_string(),
            stability: 5.0,
            difficulty: 5.2,
            reps: 3,
            scheduled_days: 5.0,
            last_review_at: Some(prev5d),
            ..CardState::default()
        };
        check_monotonic("review", &review);
    }

    #[test]
    fn stability_growth_and_lapse() {
        let now = Utc.with_ymd_and_hms(2026, 11, 29, 12, 0, 0).unwrap();
        let prev = now - chrono::Duration::days(10);
        let card = CardState {
            state: STATE_REVIEW.to_string(),
            stability: 10.0,
            difficulty: 5.0,
            reps: 4,
            lapses: 0,
            scheduled_days: 10.0,
            last_review_at: Some(prev),
            ..CardState::default()
        };

        let good = schedule(&card, Rating::Good, now);
        assert_eq!(good.state, STATE_REVIEW);
        assert!(good.stability > card.stability);
        assert_eq!(good.lapses, 0);
        assert_eq!(good.reps, 5);

        let again = schedule(&card, Rating::Again, now);
        assert_eq!(again.state, STATE_RELEARNING);
        assert!(again.stability < card.stability);
        assert_eq!(again.lapses, 1);
        assert_eq!(again.interval, Duration::from_secs(10 * 60));
    }

    #[test]
    fn same_day_short_term_stability() {
        let now = Utc.with_ymd_and_hms(2026, 11, 29, 12, 0, 0).unwrap();
        let prev = now - chrono::Duration::hours(2);
        let card = CardState {
            state: STATE_LEARNING.to_string(),
            stability: 3.173,
            difficulty: 5.0,
            reps: 1,
            last_review_at: Some(prev),
            ..CardState::default()
        };
        let res = schedule(&card, Rating::Good, now);
        let want = short_term_stability(card.stability, Rating::Good);
        assert!((res.stability - want).abs() <= 1e-9);
        assert_eq!(res.state, STATE_REVIEW);
    }

    #[test]
    fn difficulty_clamping() {
        let mut d = 1.0;
        for _ in 0..30 {
            d = next_difficulty(d, Rating::Easy);
            assert!((1.0..=10.0).contains(&d));
        }
        d = 10.0;
        for _ in 0..30 {
            d = next_difficulty(d, Rating::Again);
            assert!((1.0..=10.0).contains(&d));
        }
    }

    #[test]
    fn format_interval_and_previews() {
        let cases = [
            (Duration::from_secs(60), "1m"),
            (Duration::from_secs(10 * 60), "10m"),
            (Duration::from_secs(6 * 3600), "6h"),
            (Duration::from_secs(2 * 86_400), "2d"),
            (Duration::from_secs(42 * 86_400), "1.4mo"),
            (Duration::from_secs(438 * 86_400), "1.2y"),
        ];
        for (d, want) in cases {
            assert_eq!(format_interval(d), want);
        }

        let now = Utc.with_ymd_and_hms(2026, 11, 29, 12, 0, 0).unwrap();
        let p = preview_intervals(&CardState::default(), now);
        assert_eq!(p.again, "1m");
        assert_eq!(p.hard, "6m");
        assert_eq!(p.good, "10m");
        assert!(!p.easy.is_empty());
    }
}
