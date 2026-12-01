package agentapi

import (
	"testing"
	"time"
)

func mustLocation(t *testing.T, name string) *time.Location {
	t.Helper()
	loc, err := calendarLocation(name)
	if err != nil {
		t.Fatalf("calendarLocation(%q): %v", name, err)
	}
	return loc
}

// The week of 2026-12-07 asked for in Los Angeles time used to start at UTC
// midnight, 4 pm on Sunday the 6th, so find_free_slots offered Sunday evening.
func TestBareDatesAreReadInTheToolTimezone(t *testing.T) {
	la := mustLocation(t, "America/Los_Angeles")

	start, err := parseFlexibleTime("start", "2026-12-07", la)
	if err != nil {
		t.Fatal(err)
	}
	if got := start.In(la).Format(time.RFC3339); got != "2026-12-07T00:00:00-08:00" {
		t.Errorf("start = %s, want midnight on Monday the 7th in Los Angeles", got)
	}

	end, err := parseFlexibleEnd("end", "2026-12-11", la)
	if err != nil {
		t.Fatal(err)
	}
	if got := end.In(la).Format(time.RFC3339); got != "2026-12-12T00:00:00-08:00" {
		t.Errorf("end = %s, want the end of Friday the 11th in Los Angeles", got)
	}
}

func TestBareEndDateCoversADaylightSavingDay(t *testing.T) {
	la := mustLocation(t, "America/Los_Angeles")
	start, err := parseFlexibleTime("start", "2026-11-01", la)
	if err != nil {
		t.Fatal(err)
	}
	end, err := parseFlexibleEnd("end", "2026-11-01", la)
	if err != nil {
		t.Fatal(err)
	}
	if got := end.Sub(*start); got != 25*time.Hour {
		t.Errorf("1 November 2026 in Los Angeles spans %s, want 25h", got)
	}
}

func TestTimestampsKeepTheirOwnOffset(t *testing.T) {
	la := mustLocation(t, "America/Los_Angeles")
	for _, parse := range []func(string, string, *time.Location) (*time.Time, error){parseFlexibleTime, parseFlexibleEnd} {
		got, err := parse("start", "2026-12-07T17:00:00Z", la)
		if err != nil {
			t.Fatal(err)
		}
		if want := time.Date(2026, 12, 7, 17, 0, 0, 0, time.UTC); !got.Equal(want) {
			t.Errorf("got %s, want %s", got, want)
		}
	}
}

func TestBareDatesDefaultToUTC(t *testing.T) {
	got, err := parseFlexibleTime("due_at", "2026-12-11", mustLocation(t, ""))
	if err != nil {
		t.Fatal(err)
	}
	if want := time.Date(2026, 12, 11, 0, 0, 0, 0, time.UTC); !got.Equal(want) {
		t.Errorf("got %s, want %s", got, want)
	}
}

func TestCalendarTimeInputErrors(t *testing.T) {
	if _, err := calendarLocation("Pacific/Atlantis"); err == nil {
		t.Error("an unknown time zone was accepted")
	}
	if _, err := parseFlexibleTime("start", "next friday", time.UTC); err == nil {
		t.Error("an unparseable start was accepted")
	}
	if got, err := parseFlexibleEnd("end", "  ", time.UTC); err != nil || got != nil {
		t.Errorf("a blank end = (%v, %v), want (nil, nil)", got, err)
	}
}

func TestStartOfTodayIsLocalMidnight(t *testing.T) {
	la := mustLocation(t, "America/Los_Angeles")
	// 02:00 UTC on the 8th is still the evening of the 7th in Los Angeles.
	now := time.Date(2026, 12, 8, 2, 0, 0, 0, time.UTC)
	if got := startOfToday(now, la).Format(time.RFC3339); got != "2026-12-07T00:00:00-08:00" {
		t.Errorf("startOfToday = %s, want midnight on the 7th in Los Angeles", got)
	}
}
