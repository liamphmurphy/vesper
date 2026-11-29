// Package retention implements the 19-parameter FSRS-5 spaced-repetition
// scheduler alongside Deep Reader annotations, reading progress, and offline
// article / video transcript readers.
package retention

import (
	"fmt"
	"math"
	"strings"
	"time"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
)

// Canonical FSRS-5 default parameters from open-spaced-repetition.
const (
	Factor                  = 19.0 / 81.0
	Decay                   = -0.5
	DefaultRequestRetention = 0.90
	MaxIntervalDays         = 36500.0
	minStability            = 0.1
)

// DefaultWeights are the canonical 19-parameter FSRS-5 default weights.
var DefaultWeights = [19]float64{
	0.40255, 1.18385, 3.173, 15.69105,
	7.1949, 0.5345, 1.4604, 0.0046,
	1.54575, 0.1192, 1.01925, 1.9395,
	0.11, 0.29605, 2.2698, 0.2315,
	2.9898, 0.51655, 0.6621,
}

// Rating is a 1..4 recall grade.
type Rating int16

const (
	RatingAgain Rating = 1
	RatingHard  Rating = 2
	RatingGood  Rating = 3
	RatingEasy  Rating = 4
)

// String returns the canonical lowercase name for a rating.
func (r Rating) String() string {
	switch r {
	case RatingAgain:
		return "again"
	case RatingHard:
		return "hard"
	case RatingGood:
		return "good"
	case RatingEasy:
		return "easy"
	default:
		return ""
	}
}

// Valid reports whether r is one of 1..4.
func (r Rating) Valid() bool {
	return r >= RatingAgain && r <= RatingEasy
}

// ParseRating accepts "again"|"hard"|"good"|"easy" or "1".."4".
func ParseRating(raw string) (Rating, error) {
	switch strings.ToLower(strings.TrimSpace(raw)) {
	case "again", "1":
		return RatingAgain, nil
	case "hard", "2":
		return RatingHard, nil
	case "good", "3":
		return RatingGood, nil
	case "easy", "4":
		return RatingEasy, nil
	default:
		return 0, apperr.Invalid("rating", "must be again (1), hard (2), good (3), or easy (4)")
	}
}

// Card scheduling states.
const (
	StateNew        = "new"
	StateLearning   = "learning"
	StateReview     = "review"
	StateRelearning = "relearning"
)

// CardState is the minimal FSRS-5 scheduling state of a card.
type CardState struct {
	State         string
	Stability     float64
	Difficulty    float64
	ElapsedDays   float64
	ScheduledDays float64
	Reps          int32
	Lapses        int32
	DueAt         time.Time
	LastReviewAt  *time.Time
}

// ScheduleResult is the next FSRS-5 state produced by reviewing a card.
type ScheduleResult struct {
	State         string
	Stability     float64
	Difficulty    float64
	ElapsedDays   float64
	ScheduledDays float64
	Reps          int32
	Lapses        int32
	DueAt         time.Time
	LastReviewAt  time.Time
	Interval      time.Duration
}

// IntervalPreviews holds human-formatted next intervals for all four ratings.
type IntervalPreviews struct {
	Again string `json:"again"`
	Hard  string `json:"hard"`
	Good  string `json:"good"`
	Easy  string `json:"easy"`
}

func clamp(v, lo, hi float64) float64 {
	if v < lo {
		return lo
	}
	if v > hi {
		return hi
	}
	return v
}

// Retrievability computes the FSRS-5 power-law forgetting curve R(t, S).
func Retrievability(elapsedDays, stability float64) float64 {
	if stability <= 0 {
		return 0
	}
	if elapsedDays <= 0 {
		return 1.0
	}
	return math.Pow(1+Factor*elapsedDays/stability, Decay)
}

// NextInterval computes the optimal interval in days for the given stability
// and desired retention, clamped to [1, MaxIntervalDays].
func NextInterval(stability, desiredRetention float64) float64 {
	if desiredRetention <= 0 || desiredRetention >= 1 {
		desiredRetention = DefaultRequestRetention
	}
	if stability <= 0 {
		return 1
	}
	ivl := stability / Factor * (math.Pow(desiredRetention, 1/Decay) - 1)
	return clamp(math.Round(ivl), 1, MaxIntervalDays)
}

// InitStability returns the initial stability S_0(g) = w[g-1].
func InitStability(g Rating) float64 {
	if !g.Valid() {
		g = RatingGood
	}
	return math.Max(minStability, DefaultWeights[g-1])
}

// InitDifficulty returns the initial difficulty D_0(g), clamped to [1, 10].
func InitDifficulty(g Rating) float64 {
	if !g.Valid() {
		g = RatingGood
	}
	w := DefaultWeights
	return clamp(w[4]-math.Exp(w[5]*float64(g-1))+1, 1, 10)
}

// NextDifficulty updates difficulty with FSRS-5 linear damping and mean
// reversion toward D_0(Easy), clamped to [1, 10].
func NextDifficulty(d float64, g Rating) float64 {
	w := DefaultWeights
	if d <= 0 {
		return InitDifficulty(g)
	}
	deltaD := -w[6] * (float64(g) - 3)
	dPrime := d + deltaD*(10-d)/9
	d0Easy := InitDifficulty(RatingEasy)
	reverted := w[7]*d0Easy + (1-w[7])*dPrime
	return clamp(reverted, 1, 10)
}

// ShortTermStability computes the FSRS-5 same-day stability update:
// S' = S * exp(w[17] * (g - 3 + w[18])).
func ShortTermStability(stability float64, g Rating) float64 {
	w := DefaultWeights
	if stability <= 0 {
		return InitStability(g)
	}
	return math.Max(minStability, stability*math.Exp(w[17]*(float64(g)-3+w[18])))
}

// RecallStability computes long-term stability after a successful review (g >= 2).
func RecallStability(d, s, r float64, g Rating) float64 {
	w := DefaultWeights
	hardPenalty := 1.0
	if g == RatingHard {
		hardPenalty = w[15]
	}
	easyBonus := 1.0
	if g == RatingEasy {
		easyBonus = w[16]
	}
	inc := math.Exp(w[8]) * (11 - d) * math.Pow(s, -w[9]) * (math.Exp(w[10]*(1-r)) - 1) * hardPenalty * easyBonus
	return math.Max(minStability, s*(1+inc))
}

// ForgetStability computes post-lapse stability after RatingAgain (g == 1).
func ForgetStability(d, s, r float64) float64 {
	w := DefaultWeights
	sNew := w[11] * math.Pow(d, -w[12]) * (math.Pow(s+1, w[13]) - 1) * math.Exp(w[14]*(1-r))
	return math.Max(minStability, math.Min(s, sNew))
}

func stabilityAfterReview(d, s, elapsedDays float64, g Rating) float64 {
	if s <= 0 {
		return InitStability(g)
	}
	if elapsedDays < 1.0 {
		return ShortTermStability(s, g)
	}
	r := Retrievability(elapsedDays, s)
	if g == RatingAgain {
		return ForgetStability(d, s, r)
	}
	return RecallStability(d, s, r, g)
}

// Schedule computes the next FSRS-5 card state for a given rating at time now.
func Schedule(card CardState, rating Rating, now time.Time) ScheduleResult {
	return ScheduleWithRetention(card, rating, now, DefaultRequestRetention)
}

// ScheduleWithRetention computes the next FSRS-5 card state for a custom desired retention.
func ScheduleWithRetention(card CardState, rating Rating, now time.Time, desiredRetention float64) ScheduleResult {
	if !rating.Valid() {
		rating = RatingGood
	}
	if desiredRetention <= 0 || desiredRetention >= 1 {
		desiredRetention = DefaultRequestRetention
	}

	var elapsedDays float64
	if card.LastReviewAt != nil && !card.LastReviewAt.IsZero() && now.After(*card.LastReviewAt) {
		elapsedDays = now.Sub(*card.LastReviewAt).Hours() / 24.0
	}

	state := card.State
	if state == "" {
		state = StateNew
	}

	res := ScheduleResult{
		ElapsedDays:  elapsedDays,
		Reps:         card.Reps + 1,
		Lapses:       card.Lapses,
		LastReviewAt: now,
	}

	switch state {
	case StateNew:
		res.Stability = InitStability(rating)
		res.Difficulty = InitDifficulty(rating)
		switch rating {
		case RatingAgain:
			res.State = StateLearning
			res.Interval = 1 * time.Minute
			res.ScheduledDays = res.Interval.Hours() / 24.0
		case RatingHard:
			res.State = StateLearning
			res.Interval = 6 * time.Minute
			res.ScheduledDays = res.Interval.Hours() / 24.0
		case RatingGood:
			res.State = StateLearning
			res.Interval = 10 * time.Minute
			res.ScheduledDays = res.Interval.Hours() / 24.0
		case RatingEasy:
			res.State = StateReview
			days := NextInterval(res.Stability, desiredRetention)
			res.ScheduledDays = days
			res.Interval = time.Duration(days * float64(24*time.Hour))
		}

	case StateLearning, StateRelearning:
		res.Difficulty = NextDifficulty(card.Difficulty, rating)
		res.Stability = stabilityAfterReview(card.Difficulty, card.Stability, elapsedDays, rating)
		switch rating {
		case RatingAgain:
			res.State = state
			if state == StateRelearning {
				res.Interval = 5 * time.Minute
			} else {
				res.Interval = 1 * time.Minute
			}
			res.ScheduledDays = res.Interval.Hours() / 24.0
		case RatingHard:
			res.State = state
			if state == StateRelearning {
				res.Interval = 10 * time.Minute
			} else {
				res.Interval = 6 * time.Minute
			}
			res.ScheduledDays = res.Interval.Hours() / 24.0
		case RatingGood:
			res.State = StateReview
			days := NextInterval(res.Stability, desiredRetention)
			res.ScheduledDays = days
			res.Interval = time.Duration(days * float64(24*time.Hour))
		case RatingEasy:
			res.State = StateReview
			goodS := stabilityAfterReview(card.Difficulty, card.Stability, elapsedDays, RatingGood)
			goodDays := NextInterval(goodS, desiredRetention)
			easyDays := NextInterval(res.Stability, desiredRetention)
			if easyDays <= goodDays {
				easyDays = math.Min(MaxIntervalDays, goodDays+1)
			}
			res.ScheduledDays = easyDays
			res.Interval = time.Duration(easyDays * float64(24*time.Hour))
		}

	default: // StateReview
		res.Difficulty = NextDifficulty(card.Difficulty, rating)
		res.Stability = stabilityAfterReview(card.Difficulty, card.Stability, elapsedDays, rating)
		if rating == RatingAgain {
			res.State = StateRelearning
			res.Lapses++
			res.Interval = 10 * time.Minute
			res.ScheduledDays = res.Interval.Hours() / 24.0
		} else {
			res.State = StateReview
			sHard := stabilityAfterReview(card.Difficulty, card.Stability, elapsedDays, RatingHard)
			sGood := stabilityAfterReview(card.Difficulty, card.Stability, elapsedDays, RatingGood)
			sEasy := stabilityAfterReview(card.Difficulty, card.Stability, elapsedDays, RatingEasy)

			hardDays := NextInterval(sHard, desiredRetention)
			goodDays := NextInterval(sGood, desiredRetention)
			easyDays := NextInterval(sEasy, desiredRetention)

			if hardDays > goodDays {
				hardDays = goodDays
			}
			if goodDays <= hardDays {
				goodDays = math.Min(MaxIntervalDays, hardDays+1)
			}
			if easyDays <= goodDays {
				easyDays = math.Min(MaxIntervalDays, goodDays+1)
			}

			var days float64
			switch rating {
			case RatingHard:
				days = hardDays
			case RatingGood:
				days = goodDays
			case RatingEasy:
				days = easyDays
			}
			res.ScheduledDays = days
			res.Interval = time.Duration(days * float64(24*time.Hour))
		}
	}

	res.DueAt = now.Add(res.Interval)
	return res
}

// PreviewIntervals returns human-friendly interval labels for all 4 ratings.
func PreviewIntervals(card CardState, now time.Time) IntervalPreviews {
	return IntervalPreviews{
		Again: FormatInterval(Schedule(card, RatingAgain, now).Interval),
		Hard:  FormatInterval(Schedule(card, RatingHard, now).Interval),
		Good:  FormatInterval(Schedule(card, RatingGood, now).Interval),
		Easy:  FormatInterval(Schedule(card, RatingEasy, now).Interval),
	}
}

// FormatInterval renders a scheduling duration as "1m", "10m", "2d", "1.4mo", or "1.2y".
func FormatInterval(d time.Duration) string {
	if d <= 0 {
		return "0m"
	}
	if d < time.Hour {
		mins := int(math.Round(d.Minutes()))
		if mins < 1 {
			mins = 1
		}
		return fmt.Sprintf("%dm", mins)
	}
	if d < 24*time.Hour {
		hrs := int(math.Round(d.Hours()))
		if hrs < 1 {
			hrs = 1
		}
		return fmt.Sprintf("%dh", hrs)
	}
	days := d.Hours() / 24.0
	if days < 30 {
		return fmt.Sprintf("%dd", int(math.Round(days)))
	}
	if days < 365 {
		months := days / 30.0
		if math.Abs(months-math.Round(months)) < 0.05 {
			return fmt.Sprintf("%dmo", int(math.Round(months)))
		}
		return fmt.Sprintf("%.1fmo", months)
	}
	years := days / 365.0
	if math.Abs(years-math.Round(years)) < 0.05 {
		return fmt.Sprintf("%dy", int(math.Round(years)))
	}
	return fmt.Sprintf("%.1fy", years)
}
