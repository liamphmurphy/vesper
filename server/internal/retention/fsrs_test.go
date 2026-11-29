package retention

import (
	"math"
	"testing"
	"time"
)

func TestFSRS5InitialStabilityAndDifficulty(t *testing.T) {
	sAgain := InitStability(RatingAgain)
	sHard := InitStability(RatingHard)
	sGood := InitStability(RatingGood)
	sEasy := InitStability(RatingEasy)
	if !(sAgain < sHard && sHard < sGood && sGood < sEasy) {
		t.Fatalf("expected strictly increasing initial stability: again=%v hard=%v good=%v easy=%v", sAgain, sHard, sGood, sEasy)
	}

	dAgain := InitDifficulty(RatingAgain)
	dHard := InitDifficulty(RatingHard)
	dGood := InitDifficulty(RatingGood)
	dEasy := InitDifficulty(RatingEasy)
	if !(dAgain > dHard && dHard > dGood && dGood > dEasy) {
		t.Fatalf("expected strictly decreasing initial difficulty: again=%v hard=%v good=%v easy=%v", dAgain, dHard, dGood, dEasy)
	}
	for _, d := range []float64{dAgain, dHard, dGood, dEasy} {
		if d < 1 || d > 10 {
			t.Fatalf("initial difficulty out of [1,10]: %v", d)
		}
	}
}

func TestFSRS5RetrievabilityCurve(t *testing.T) {
	if r := Retrievability(0, 10); r != 1.0 {
		t.Fatalf("expected R(0, 10) = 1.0, got %v", r)
	}
	if r := Retrievability(5, 0); r != 0 {
		t.Fatalf("expected R(5, 0) = 0, got %v", r)
	}
	// By FSRS definition, R(S, S) == 0.90.
	rAtS := Retrievability(10, 10)
	if math.Abs(rAtS-0.90) > 1e-6 {
		t.Fatalf("expected R(S, S) == 0.90, got %v", rAtS)
	}
	if !(Retrievability(1, 10) > Retrievability(10, 10) && Retrievability(10, 10) > Retrievability(30, 10)) {
		t.Fatalf("expected retrievability to decay monotonically with elapsed time")
	}
}

func TestFSRS5MonotonicIntervalsAcrossStates(t *testing.T) {
	now := time.Date(2026, 11, 29, 12, 0, 0, 0, time.UTC)

	// New card
	newCard := CardState{State: StateNew}
	checkMonotonic := func(label string, c CardState) {
		t.Helper()
		a := Schedule(c, RatingAgain, now)
		h := Schedule(c, RatingHard, now)
		g := Schedule(c, RatingGood, now)
		e := Schedule(c, RatingEasy, now)
		if !(a.Interval < h.Interval && h.Interval < g.Interval && g.Interval < e.Interval) {
			t.Fatalf("%s: expected Again < Hard < Good < Easy, got again=%v hard=%v good=%v easy=%v",
				label, a.Interval, h.Interval, g.Interval, e.Interval)
		}
	}
	checkMonotonic("new", newCard)

	// Learning card (same-day)
	prev := now.Add(-10 * time.Minute)
	learningCard := CardState{
		State:        StateLearning,
		Stability:    InitStability(RatingGood),
		Difficulty:   InitDifficulty(RatingGood),
		Reps:         1,
		LastReviewAt: &prev,
	}
	checkMonotonic("learning", learningCard)

	// Review card (after 5 days)
	prev5d := now.Add(-5 * 24 * time.Hour)
	reviewCard := CardState{
		State:         StateReview,
		Stability:     5.0,
		Difficulty:    5.2,
		Reps:          3,
		ScheduledDays: 5,
		LastReviewAt:  &prev5d,
	}
	checkMonotonic("review", reviewCard)
}

func TestFSRS5StabilityGrowthAndLapse(t *testing.T) {
	now := time.Date(2026, 11, 29, 12, 0, 0, 0, time.UTC)
	prev := now.Add(-10 * 24 * time.Hour)
	card := CardState{
		State:         StateReview,
		Stability:     10.0,
		Difficulty:    5.0,
		Reps:          4,
		Lapses:        0,
		ScheduledDays: 10,
		LastReviewAt:  &prev,
	}

	good := Schedule(card, RatingGood, now)
	if good.State != StateReview {
		t.Fatalf("expected review state after Good, got %q", good.State)
	}
	if good.Stability <= card.Stability {
		t.Fatalf("expected stability to grow on recall: before=%v after=%v", card.Stability, good.Stability)
	}
	if good.Lapses != 0 || good.Reps != 5 {
		t.Fatalf("unexpected reps/lapses: reps=%d lapses=%d", good.Reps, good.Lapses)
	}

	again := Schedule(card, RatingAgain, now)
	if again.State != StateRelearning {
		t.Fatalf("expected relearning state after Again, got %q", again.State)
	}
	if again.Stability >= card.Stability {
		t.Fatalf("expected stability to drop on lapse: before=%v after=%v", card.Stability, again.Stability)
	}
	if again.Lapses != 1 {
		t.Fatalf("expected lapses to increment to 1, got %d", again.Lapses)
	}
	if again.Interval != 10*time.Minute {
		t.Fatalf("expected 10m relearning step, got %v", again.Interval)
	}
}

func TestFSRS5SameDayShortTermStability(t *testing.T) {
	now := time.Date(2026, 11, 29, 12, 0, 0, 0, time.UTC)
	prev := now.Add(-2 * time.Hour) // < 1 day
	card := CardState{
		State:        StateLearning,
		Stability:    3.173,
		Difficulty:   5.0,
		Reps:         1,
		LastReviewAt: &prev,
	}
	res := Schedule(card, RatingGood, now)
	want := ShortTermStability(card.Stability, RatingGood)
	if math.Abs(res.Stability-want) > 1e-9 {
		t.Fatalf("expected FSRS-5 short-term stability %v, got %v", want, res.Stability)
	}
	if res.State != StateReview {
		t.Fatalf("expected learning Good to graduate to review, got %q", res.State)
	}
}

func TestFSRS5DifficultyClamping(t *testing.T) {
	d := 1.0
	for range 30 {
		d = NextDifficulty(d, RatingEasy)
		if d < 1 || d > 10 {
			t.Fatalf("difficulty escaped [1,10] on Easy: %v", d)
		}
	}
	d = 10.0
	for range 30 {
		d = NextDifficulty(d, RatingAgain)
		if d < 1 || d > 10 {
			t.Fatalf("difficulty escaped [1,10] on Again: %v", d)
		}
	}
}

func TestFormatIntervalAndPreviews(t *testing.T) {
	cases := []struct {
		d    time.Duration
		want string
	}{
		{1 * time.Minute, "1m"},
		{10 * time.Minute, "10m"},
		{6 * time.Hour, "6h"},
		{2 * 24 * time.Hour, "2d"},
		{42 * 24 * time.Hour, "1.4mo"},
		{438 * 24 * time.Hour, "1.2y"},
	}
	for _, tc := range cases {
		if got := FormatInterval(tc.d); got != tc.want {
			t.Errorf("FormatInterval(%v) = %q, want %q", tc.d, got, tc.want)
		}
	}

	now := time.Date(2026, 11, 29, 12, 0, 0, 0, time.UTC)
	p := PreviewIntervals(CardState{State: StateNew}, now)
	if p.Again != "1m" || p.Hard != "6m" || p.Good != "10m" || p.Easy == "" {
		t.Fatalf("unexpected new-card previews: %+v", p)
	}
}
