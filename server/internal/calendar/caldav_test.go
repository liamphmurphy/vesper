package calendar

import (
	"context"
	"io"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
	"time"

	"github.com/google/uuid"
)

func TestParseICalendar_VEventAndVTodo(t *testing.T) {
	raw := strings.Join([]string{
		"BEGIN:VCALENDAR",
		"VERSION:2.0",
		"X-WR-CALNAME:Work\\, Team",
		"BEGIN:VEVENT",
		"UID:evt-utc-1",
		"DTSTART:20261201T140000Z",
		"DTEND:20261201T153000Z",
		"SUMMARY:Design Review\\, Q4",
		"DESCRIPTION:Line one\\nLine two with \\; semicolon and ",
		" folded continuation\\\\end",
		"LOCATION:Room 4B\\, HQ",
		"URL:https://meet.example.com/abc",
		"STATUS:TENTATIVE",
		"RRULE:FREQ=WEEKLY;BYDAY=TU",
		`ATTENDEE;CN="Alice, Eng";PARTSTAT=ACCEPTED:mailto:alice@example.com`,
		`ATTENDEE;CN=Bob;PARTSTAT=NEEDS-ACTION:mailto:bob@example.com`,
		"END:VEVENT",
		"BEGIN:VEVENT",
		"UID:evt-tz-2",
		"DTSTART;TZID=America/New_York:20261202T090000",
		"DTEND;TZID=America/New_York:20261202T100000",
		"SUMMARY:NYC Standup",
		"END:VEVENT",
		"BEGIN:VEVENT",
		"UID:evt-allday-3",
		"DTSTART;VALUE=DATE:20261225",
		"DTEND;VALUE=DATE:20261226",
		"SUMMARY:Holiday",
		"END:VEVENT",
		"BEGIN:VTODO",
		"UID:todo-1",
		"SUMMARY:Submit expenses",
		"DESCRIPTION:Attach receipts\\nBefore Friday",
		"DUE:20261204T170000Z",
		"PRIORITY:1",
		"STATUS:COMPLETED",
		"COMPLETED:20261203T120000Z",
		"END:VTODO",
		"END:VCALENDAR",
	}, "\r\n")

	cal, err := ParseICalendar(raw)
	if err != nil {
		t.Fatalf("ParseICalendar: %v", err)
	}
	if cal.CalendarName != "Work, Team" {
		t.Fatalf("CalendarName = %q, want %q", cal.CalendarName, "Work, Team")
	}
	if len(cal.Events) != 3 {
		t.Fatalf("len(Events) = %d, want 3", len(cal.Events))
	}

	ev1 := cal.Events[0]
	if ev1.ExternalID != "evt-utc-1" || ev1.Title != "Design Review, Q4" {
		t.Fatalf("unexpected ev1: %+v", ev1)
	}
	wantNotes := "Line one\nLine two with ; semicolon and folded continuation\\end"
	if ev1.Notes != wantNotes {
		t.Fatalf("ev1.Notes = %q, want %q", ev1.Notes, wantNotes)
	}
	if ev1.Location != "Room 4B, HQ" || ev1.URL != "https://meet.example.com/abc" {
		t.Fatalf("unexpected location/url: %+v", ev1)
	}
	if ev1.Status != "tentative" || ev1.RecurrenceRule != "FREQ=WEEKLY;BYDAY=TU" {
		t.Fatalf("unexpected status/rrule: %+v", ev1)
	}
	if len(ev1.Attendees) != 2 || ev1.Attendees[0].Email != "alice@example.com" || ev1.Attendees[0].Name != "Alice, Eng" || ev1.Attendees[0].Status != "accepted" {
		t.Fatalf("unexpected attendees: %+v", ev1.Attendees)
	}

	ev2 := cal.Events[1]
	if ev2.Timezone != "America/New_York" {
		t.Fatalf("ev2.Timezone = %q, want America/New_York", ev2.Timezone)
	}
	// 09:00 EST (UTC-5 in December) == 14:00 UTC.
	if ev2.StartAt.UTC().Hour() != 14 || ev2.EndAt.UTC().Hour() != 15 {
		t.Fatalf("ev2 times = %s..%s, want 14:00..15:00 UTC", ev2.StartAt.UTC(), ev2.EndAt.UTC())
	}

	ev3 := cal.Events[2]
	if !ev3.AllDay || ev3.StartAt.Format("2006-01-02") != "2026-12-25" || ev3.EndAt.Format("2006-01-02") != "2026-12-26" {
		t.Fatalf("unexpected all-day ev3: %+v", ev3)
	}

	if len(cal.Todos) != 1 {
		t.Fatalf("len(Todos) = %d, want 1", len(cal.Todos))
	}
	td := cal.Todos[0]
	if td.ExternalID != "todo-1" || td.Title != "Submit expenses" || td.Priority != 1 || !td.Completed {
		t.Fatalf("unexpected todo: %+v", td)
	}
	if td.DueAt == nil || td.CompletedAt == nil {
		t.Fatalf("expected due_at and completed_at on todo: %+v", td)
	}
}

func TestFormatVEvent_RoundTrip(t *testing.T) {
	ev := Event{
		ID:             uuid.New(),
		ExternalID:     "roundtrip-uid-1",
		Title:          "1:1, Sync; Notes",
		Notes:          "Agenda:\n- Roadmap\n- Hiring",
		Location:       "Cafe, Floor 2",
		URL:            "https://vesper.local/meetings/1",
		StartAt:        time.Date(2026, 12, 5, 16, 0, 0, 0, time.UTC),
		EndAt:          time.Date(2026, 12, 5, 16, 45, 0, 0, time.UTC),
		Status:         "confirmed",
		RecurrenceRule: "FREQ=WEEKLY",
		Attendees: []Attendee{
			{Email: "jane@example.com", Name: "Jane Doe", Status: "accepted"},
		},
	}

	ics := FormatVEvent(ev)
	parsed, err := ParseICalendar(ics)
	if err != nil {
		t.Fatalf("ParseICalendar(FormatVEvent): %v", err)
	}
	if len(parsed.Events) != 1 {
		t.Fatalf("expected 1 event, got %d", len(parsed.Events))
	}
	got := parsed.Events[0]
	if got.ExternalID != ev.ExternalID || got.Title != ev.Title || got.Notes != ev.Notes || got.Location != ev.Location || got.URL != ev.URL || got.RecurrenceRule != ev.RecurrenceRule {
		t.Fatalf("round-trip mismatch:\ngot:  %+v\nwant: %+v", got, ev)
	}
	if !got.StartAt.Equal(ev.StartAt) || !got.EndAt.Equal(ev.EndAt) {
		t.Fatalf("time mismatch: got %s..%s, want %s..%s", got.StartAt, got.EndAt, ev.StartAt, ev.EndAt)
	}
	if len(got.Attendees) != 1 || got.Attendees[0].Email != "jane@example.com" || got.Attendees[0].Name != "Jane Doe" {
		t.Fatalf("attendee mismatch: %+v", got.Attendees)
	}
}

func TestValidateCalDAVURL_SSRF(t *testing.T) {
	allowed := []string{
		"https://caldav.icloud.com/12345/calendars/",
		"http://127.0.0.1:8080/dav",
		"http://localhost:8080/dav",
		"https://127.0.0.1:8443/dav",
	}
	for _, u := range allowed {
		if _, err := ValidateCalDAVURL(u); err != nil {
			t.Errorf("ValidateCalDAVURL(%q) unexpected error: %v", u, err)
		}
	}

	blocked := []string{
		"",
		"ftp://caldav.icloud.com/dav",
		"http://example.com/dav",
		"https://169.254.169.254/latest/meta-data/",
		"https://10.0.0.1/dav",
		"https://192.168.1.10/dav",
		"https://172.16.5.1/dav",
		"https://[fe80::1]/dav",
	}
	for _, u := range blocked {
		if _, err := ValidateCalDAVURL(u); err == nil {
			t.Errorf("ValidateCalDAVURL(%q) expected error, got nil", u)
		}
	}
}

func TestCalDAVClient_FetchRange(t *testing.T) {
	var (
		gotMethod string
		gotDepth  string
		gotUser   string
		gotPass   string
		gotBody   string
	)
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		gotMethod = r.Method
		gotDepth = r.Header.Get("Depth")
		gotUser, gotPass, _ = r.BasicAuth()
		b, _ := io.ReadAll(r.Body)
		gotBody = string(b)

		w.Header().Set("Content-Type", "application/xml; charset=utf-8")
		w.WriteHeader(http.StatusMultiStatus)
		_, _ = io.WriteString(w, `<?xml version="1.0" encoding="utf-8"?>
<D:multistatus xmlns:D="DAV:" xmlns:C="urn:ietf:params:xml:ns:caldav">
  <D:response>
    <D:href>/cal/evt1.ics</D:href>
    <D:propstat>
      <D:prop>
        <D:getetag>"etag-1"</D:getetag>
        <C:calendar-data>BEGIN:VCALENDAR
VERSION:2.0
BEGIN:VEVENT
UID:caldav-evt-1
DTSTART:20261210T100000Z
DTEND:20261210T110000Z
SUMMARY:Architecture Sync
END:VEVENT
END:VCALENDAR</C:calendar-data>
      </D:prop>
      <D:status>HTTP/1.1 200 OK</D:status>
    </D:propstat>
  </D:response>
  <D:response>
    <D:href>/cal/todo1.ics</D:href>
    <D:propstat>
      <D:prop>
        <C:calendar-data>BEGIN:VCALENDAR
VERSION:2.0
BEGIN:VTODO
UID:caldav-todo-1
SUMMARY:Review RFC
PRIORITY:2
END:VTODO
END:VCALENDAR</C:calendar-data>
      </D:prop>
      <D:status>HTTP/1.1 200 OK</D:status>
    </D:propstat>
  </D:response>
</D:multistatus>`)
	}))
	defer srv.Close()

	client := &CalDAVClient{HTTPClient: srv.Client()}
	start := time.Date(2026, 12, 1, 0, 0, 0, 0, time.UTC)
	end := time.Date(2026, 12, 31, 0, 0, 0, 0, time.UTC)

	cal, err := client.FetchRange(context.Background(), srv.URL+"/cal/", "alice@icloud.com", "app-pass-123", start, end)
	if err != nil {
		t.Fatalf("FetchRange: %v", err)
	}
	if gotMethod != "REPORT" {
		t.Fatalf("method = %q, want REPORT", gotMethod)
	}
	if gotDepth != "1" {
		t.Fatalf("Depth = %q, want 1", gotDepth)
	}
	if gotUser != "alice@icloud.com" || gotPass != "app-pass-123" {
		t.Fatalf("basic auth = %q/%q", gotUser, gotPass)
	}
	if !strings.Contains(gotBody, "calendar-query") || !strings.Contains(gotBody, "20261201T000000Z") {
		t.Fatalf("unexpected REPORT body: %s", gotBody)
	}
	if len(cal.Events) != 1 || cal.Events[0].ExternalID != "caldav-evt-1" || cal.Events[0].Title != "Architecture Sync" {
		t.Fatalf("unexpected events: %+v", cal.Events)
	}
	if len(cal.Todos) != 1 || cal.Todos[0].ExternalID != "caldav-todo-1" || cal.Todos[0].Priority != 2 {
		t.Fatalf("unexpected todos: %+v", cal.Todos)
	}
}

func TestScopedBasicAuthHostAllowed(t *testing.T) {
	tr := &scopedBasicAuthTransport{allowedHost: "p123-caldav.icloud.com"}
	if !tr.hostAllowed("p123-caldav.icloud.com") {
		t.Fatal("expected exact host allowed")
	}
	if !tr.hostAllowed("p999-caldav.icloud.com") {
		t.Fatal("expected *.icloud.com allowed")
	}
	if tr.hostAllowed("evil-icloud.com") {
		t.Fatal("expected unrelated host rejected")
	}
}
