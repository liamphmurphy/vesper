package calendar_test

import (
	"context"
	"encoding/base64"
	"encoding/json"
	"errors"
	"io"
	"net/http"
	"net/http/httptest"
	"testing"
	"time"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/calendar"
	"github.com/liamphmurphy/vesper/server/internal/secrets"
	"github.com/liamphmurphy/vesper/server/internal/seed"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/testdb"
)

type testEnv struct {
	ctx  context.Context
	ws   uuid.UUID
	user uuid.UUID
	svc  *calendar.Service
}

func newTestEnv(t *testing.T) testEnv {
	t.Helper()
	pool := testdb.New(t)
	ctx := context.Background()
	if _, err := seed.Run(ctx, pool, seed.Options{}); err != nil {
		t.Fatalf("seed.Run: %v", err)
	}
	u, err := store.New(pool).GetLocalUser(ctx)
	if err != nil {
		t.Fatalf("GetLocalUser: %v", err)
	}
	key := make([]byte, 32)
	for i := range key {
		key[i] = byte(i + 1)
	}
	box, err := secrets.NewBox(base64.StdEncoding.EncodeToString(key))
	if err != nil {
		t.Fatalf("secrets.NewBox: %v", err)
	}
	return testEnv{
		ctx:  ctx,
		ws:   u.WorkspaceID,
		user: u.ID,
		svc: &calendar.Service{
			Pool: pool,
			Box:  box,
		},
	}
}

func TestSourcesAndCalDAVSync(t *testing.T) {
	e := newTestEnv(t)

	var gotUser, gotPass string
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		gotUser, gotPass, _ = r.BasicAuth()
		w.Header().Set("Content-Type", "application/xml")
		w.WriteHeader(http.StatusMultiStatus)
		_, _ = io.WriteString(w, `<?xml version="1.0" encoding="utf-8"?>
<D:multistatus xmlns:D="DAV:" xmlns:C="urn:ietf:params:xml:ns:caldav">
  <D:response>
    <D:propstat>
      <D:prop>
        <C:calendar-data>BEGIN:VCALENDAR
VERSION:2.0
BEGIN:VEVENT
UID:icloud-ev-1
DTSTART:20261215T150000Z
DTEND:20261215T160000Z
SUMMARY:iCloud Synced Meeting
END:VEVENT
BEGIN:VTODO
UID:icloud-todo-1
SUMMARY:Buy Coffee
PRIORITY:3
END:VTODO
END:VCALENDAR</C:calendar-data>
      </D:prop>
    </D:propstat>
  </D:response>
</D:multistatus>`)
	}))
	defer srv.Close()
	e.svc.HTTPClient = srv.Client()

	src, err := e.svc.UpsertSource(e.ctx, e.ws, e.user, calendar.UpsertSourceInput{
		Kind:      "caldav",
		Name:      "iCloud Work",
		CalDAVURL: srv.URL + "/calendars/work/",
		Username:  "user@icloud.com",
		Password:  "secret-app-pw",
		Color:     "#10B981",
	})
	if err != nil {
		t.Fatalf("UpsertSource: %v", err)
	}
	if !src.HasPassword || src.Color != "#10B981" {
		t.Fatalf("unexpected source: %+v", src)
	}

	// Update name without re-supplying password; stored password must be preserved.
	updated, err := e.svc.UpsertSource(e.ctx, e.ws, e.user, calendar.UpsertSourceInput{
		ID:        &src.ID,
		Kind:      "caldav",
		Name:      "iCloud Work Renamed",
		CalDAVURL: src.CalDAVURL,
		Username:  src.Username,
	})
	if err != nil {
		t.Fatalf("UpsertSource update: %v", err)
	}
	if updated.Name != "iCloud Work Renamed" || !updated.HasPassword {
		t.Fatalf("unexpected updated source: %+v", updated)
	}

	res, err := e.svc.SyncCalDAVSource(e.ctx, e.ws, e.user, src.ID, time.Time{}, time.Time{})
	if err != nil {
		t.Fatalf("SyncCalDAVSource: %v", err)
	}
	if gotUser != "user@icloud.com" || gotPass != "secret-app-pw" {
		t.Fatalf("CalDAV credentials mismatch: %q / %q", gotUser, gotPass)
	}
	if res.EventsUpserted != 1 || res.RemindersUpserted != 1 {
		t.Fatalf("unexpected sync counts: %+v", res)
	}

	// Re-sync is idempotent.
	if _, err := e.svc.SyncCalDAVSource(e.ctx, e.ws, e.user, src.ID, time.Time{}, time.Time{}); err != nil {
		t.Fatalf("second SyncCalDAVSource: %v", err)
	}
	events, err := e.svc.ListEvents(e.ctx, e.ws, e.user, calendar.EventFilter{})
	if err != nil {
		t.Fatalf("ListEvents: %v", err)
	}
	if len(events) != 1 || events[0].Title != "iCloud Synced Meeting" {
		t.Fatalf("unexpected events after sync: %+v", events)
	}

	// Deleting source cascades synced events.
	if err := e.svc.DeleteSource(e.ctx, e.ws, e.user, src.ID); err != nil {
		t.Fatalf("DeleteSource: %v", err)
	}
	eventsAfter, err := e.svc.ListEvents(e.ctx, e.ws, e.user, calendar.EventFilter{})
	if err != nil {
		t.Fatalf("ListEvents after delete: %v", err)
	}
	if len(eventsAfter) != 0 {
		t.Fatalf("expected 0 events after source delete, got %d", len(eventsAfter))
	}
}

func TestIngestEventKitSync_IdempotentPruningAndWriteback(t *testing.T) {
	e := newTestEnv(t)

	winStart := time.Date(2026, 12, 1, 0, 0, 0, 0, time.UTC)
	winEnd := time.Date(2026, 12, 31, 23, 59, 59, 0, time.UTC)

	// Batch 1: 2 events, 2 reminders.
	r1, err := e.svc.IngestEventKitSync(e.ctx, e.ws, e.user, calendar.EventKitSyncInput{
		WindowStart: &winStart,
		WindowEnd:   &winEnd,
		Events: []calendar.EventKitEventInput{
			{
				ExternalID:   "ek-ev-1",
				CalendarName: "Personal",
				Title:        "Dentist",
				StartAt:      time.Date(2026, 12, 10, 14, 0, 0, 0, time.UTC),
				EndAt:        time.Date(2026, 12, 10, 15, 0, 0, 0, time.UTC),
			},
			{
				ExternalID:   "ek-ev-2",
				CalendarName: "Personal",
				Title:        "Deleted Later",
				StartAt:      time.Date(2026, 12, 11, 14, 0, 0, 0, time.UTC),
				EndAt:        time.Date(2026, 12, 11, 15, 0, 0, 0, time.UTC),
			},
		},
		Reminders: []calendar.EventKitReminderInput{
			{ExternalID: "ek-rem-1", Title: "Call Mom", Priority: 1},
			{ExternalID: "ek-rem-2", Title: "Old Task", Priority: 5},
		},
	})
	if err != nil {
		t.Fatalf("IngestEventKitSync batch 1: %v", err)
	}
	if r1.EventsUpserted != 2 || r1.RemindersUpserted != 2 {
		t.Fatalf("unexpected batch 1 result: %+v", r1)
	}
	if len(r1.Writebacks) != 0 {
		t.Fatalf("nothing should wait for Apple yet: %+v", r1.Writebacks)
	}
	// With Apple connected, an approved proposal is queued for Apple Calendar.
	payload, _ := json.Marshal(calendar.CreateEventInput{
		Title:   "Persona Scheduled Sync",
		StartAt: time.Date(2026, 12, 5, 10, 0, 0, 0, time.UTC),
		EndAt:   time.Date(2026, 12, 5, 10, 30, 0, 0, time.UTC),
	})
	prop, err := e.svc.CreateProposal(e.ctx, e.ws, e.user, calendar.CreateProposalInput{
		Kind:    "create_event",
		Payload: payload,
		Reason:  "User asked to book sync",
	})
	if err != nil {
		t.Fatalf("CreateProposal: %v", err)
	}
	if _, err := e.svc.ApproveProposal(e.ctx, e.ws, e.user, prop.ID); err != nil {
		t.Fatalf("ApproveProposal: %v", err)
	}

	// Batch 2: updates ek-ev-1, drops ek-ev-2 (in window) and ek-rem-2 (pruned).
	r2, err := e.svc.IngestEventKitSync(e.ctx, e.ws, e.user, calendar.EventKitSyncInput{
		WindowStart:           &winStart,
		WindowEnd:             &winEnd,
		PruneMissingReminders: true,
		Events: []calendar.EventKitEventInput{
			{
				ExternalID:   "ek-ev-1",
				CalendarName: "Personal",
				Title:        "Dentist (Rescheduled)",
				StartAt:      time.Date(2026, 12, 10, 16, 0, 0, 0, time.UTC),
				EndAt:        time.Date(2026, 12, 10, 17, 0, 0, 0, time.UTC),
			},
		},
		Reminders: []calendar.EventKitReminderInput{
			{ExternalID: "ek-rem-1", Title: "Call Mom", Completed: true},
		},
	})
	if err != nil {
		t.Fatalf("IngestEventKitSync batch 2: %v", err)
	}
	if r2.SourceID != r1.SourceID {
		t.Fatalf("expected EventKit source reuse: got %s, want %s", r2.SourceID, r1.SourceID)
	}
	if r2.EventsUpserted != 1 || r2.EventsDeleted != 1 || r2.RemindersUpserted != 1 || r2.RemindersDeleted != 1 {
		t.Fatalf("unexpected batch 2 result: %+v", r2)
	}
	if len(r2.Writebacks) != 1 || r2.Writebacks[0].Op != "create" || r2.Writebacks[0].Event == nil ||
		r2.Writebacks[0].Event.Title != "Persona Scheduled Sync" {
		t.Fatalf("expected the approved event queued for Apple, got %+v (proposal %s)", r2.Writebacks, prop.ID)
	}

	rems, err := e.svc.ListReminders(e.ctx, e.ws, e.user, calendar.ReminderFilter{})
	if err != nil {
		t.Fatalf("ListReminders: %v", err)
	}
	if len(rems) != 1 || !rems[0].Completed || rems[0].CompletedAt == nil {
		t.Fatalf("unexpected reminders after batch 2: %+v", rems)
	}
}

func TestFindFreeSlots(t *testing.T) {
	e := newTestEnv(t)

	// Day: 2026-12-07 (UTC), working hours 09:00-17:00.
	// Busy:
	//  - 10:00-11:00 confirmed
	//  - 13:00-14:00 tentative
	//  - 15:00-16:00 cancelled (should be IGNORED)
	day := time.Date(2026, 12, 7, 0, 0, 0, 0, time.UTC)
	_, err := e.svc.CreateEvent(e.ctx, e.ws, e.user, calendar.CreateEventInput{
		Title:   "Confirmed Meeting",
		StartAt: day.Add(10 * time.Hour),
		EndAt:   day.Add(11 * time.Hour),
		Status:  "confirmed",
	})
	if err != nil {
		t.Fatalf("create confirmed: %v", err)
	}
	_, err = e.svc.CreateEvent(e.ctx, e.ws, e.user, calendar.CreateEventInput{
		Title:   "Tentative Hold",
		StartAt: day.Add(13 * time.Hour),
		EndAt:   day.Add(14 * time.Hour),
		Status:  "tentative",
	})
	if err != nil {
		t.Fatalf("create tentative: %v", err)
	}
	_, err = e.svc.CreateEvent(e.ctx, e.ws, e.user, calendar.CreateEventInput{
		Title:   "Cancelled Meeting",
		StartAt: day.Add(15 * time.Hour),
		EndAt:   day.Add(16 * time.Hour),
		Status:  "cancelled",
	})
	if err != nil {
		t.Fatalf("create cancelled: %v", err)
	}

	slots, err := e.svc.FindFreeSlots(e.ctx, e.ws, e.user, calendar.FreeSlotsInput{
		Start:         day,
		End:           day.Add(24 * time.Hour),
		DurationMins:  45,
		WorkStartHour: 9,
		WorkEndHour:   17,
		BufferMins:    15,
		Timezone:      "UTC",
	})
	if err != nil {
		t.Fatalf("FindFreeSlots: %v", err)
	}
	// With 15m buffer:
	// Busy: 09:45-11:15 and 12:45-14:15
	// Free gaps:
	//  - 09:00-09:45 (45m) -> included
	//  - 11:15-12:45 (90m) -> included
	//  - 14:15-17:00 (165m) -> included (cancelled 15-16 ignored)
	if len(slots) != 3 {
		t.Fatalf("expected 3 slots, got %d: %+v", len(slots), slots)
	}
	if slots[0].DurationMins != 45 || slots[1].DurationMins != 90 || slots[2].DurationMins != 165 {
		t.Fatalf("unexpected slot durations: %+v", slots)
	}
}

func TestProposalsLifecycleAndDailyBriefing(t *testing.T) {
	e := newTestEnv(t)

	day := time.Date(2026, 12, 8, 0, 0, 0, 0, time.UTC)

	// 1. Create + approve create_event proposal
	evPayload, _ := json.Marshal(calendar.CreateEventInput{
		Title:   "Product Demo",
		StartAt: day.Add(11 * time.Hour),
		EndAt:   day.Add(12 * time.Hour),
	})
	p1, err := e.svc.CreateProposal(e.ctx, e.ws, e.user, calendar.CreateProposalInput{
		Kind:    "create_event",
		Payload: evPayload,
		Reason:  "Schedule weekly demo",
	})
	if err != nil {
		t.Fatalf("CreateProposal create_event: %v", err)
	}
	res1, err := e.svc.ApproveProposal(e.ctx, e.ws, e.user, p1.ID)
	if err != nil {
		t.Fatalf("ApproveProposal create_event: %v", err)
	}
	if res1.Event == nil || res1.Event.Title != "Product Demo" || res1.Proposal.Status != "approved" {
		t.Fatalf("unexpected approve result: %+v", res1)
	}

	// Double-approving must return Conflict.
	if _, err := e.svc.ApproveProposal(e.ctx, e.ws, e.user, p1.ID); err == nil {
		t.Fatal("expected conflict on double approve")
	} else {
		var ce *apperr.ConflictError
		if !errors.As(err, &ce) {
			t.Fatalf("expected ConflictError, got %v", err)
		}
	}

	// 2. Create + approve update_event proposal
	newTitle := "Product Demo (Updated)"
	updPayload, _ := json.Marshal(map[string]any{
		"event_id": res1.Event.ID,
		"title":    newTitle,
	})
	pUpd, err := e.svc.CreateProposal(e.ctx, e.ws, e.user, calendar.CreateProposalInput{
		Kind:    "update_event",
		Payload: updPayload,
	})
	if err != nil {
		t.Fatalf("CreateProposal update_event: %v", err)
	}
	resUpd, err := e.svc.ApproveProposal(e.ctx, e.ws, e.user, pUpd.ID)
	if err != nil {
		t.Fatalf("ApproveProposal update_event: %v", err)
	}
	if resUpd.Event == nil || resUpd.Event.Title != newTitle {
		t.Fatalf("unexpected update_event result: %+v", resUpd)
	}

	// 3. Create + approve create_reminder and complete_reminder proposals
	dueToday := day.Add(15 * time.Hour)
	remPayload, _ := json.Marshal(calendar.CreateReminderInput{
		Title:    "Prepare slides",
		DueAt:    &dueToday,
		Priority: 2,
	})
	pRem, err := e.svc.CreateProposal(e.ctx, e.ws, e.user, calendar.CreateProposalInput{
		Kind:    "create_reminder",
		Payload: remPayload,
	})
	if err != nil {
		t.Fatalf("CreateProposal create_reminder: %v", err)
	}
	resRem, err := e.svc.ApproveProposal(e.ctx, e.ws, e.user, pRem.ID)
	if err != nil {
		t.Fatalf("ApproveProposal create_reminder: %v", err)
	}
	if resRem.Reminder == nil || resRem.Reminder.Title != "Prepare slides" {
		t.Fatalf("unexpected create_reminder result: %+v", resRem)
	}

	// Create an overdue reminder directly.
	overdueTime := day.Add(-24 * time.Hour)
	if _, err := e.svc.CreateReminder(e.ctx, e.ws, e.user, calendar.CreateReminderInput{
		Title: "Overdue Bill",
		DueAt: &overdueTime,
	}); err != nil {
		t.Fatalf("CreateReminder overdue: %v", err)
	}

	// 4. Create one pending proposal and one rejected proposal.
	pPending, err := e.svc.CreateProposal(e.ctx, e.ws, e.user, calendar.CreateProposalInput{
		Kind:    "delete_event",
		Payload: json.RawMessage(`{"event_id":"` + res1.Event.ID.String() + `"}`),
		Reason:  "Cancel demo?",
	})
	if err != nil {
		t.Fatalf("CreateProposal pending: %v", err)
	}
	pRej, err := e.svc.CreateProposal(e.ctx, e.ws, e.user, calendar.CreateProposalInput{
		Kind:    "complete_reminder",
		Payload: json.RawMessage(`{"reminder_id":"` + resRem.Reminder.ID.String() + `"}`),
	})
	if err != nil {
		t.Fatalf("CreateProposal reject target: %v", err)
	}
	rejected, err := e.svc.RejectProposal(e.ctx, e.ws, e.user, pRej.ID)
	if err != nil {
		t.Fatalf("RejectProposal: %v", err)
	}
	if rejected.Status != "rejected" || rejected.DecidedAt == nil {
		t.Fatalf("unexpected rejected proposal: %+v", rejected)
	}

	// 5. Focus state
	fsDefault, err := e.svc.GetFocusState(e.ctx, e.ws, e.user)
	if err != nil {
		t.Fatalf("GetFocusState default: %v", err)
	}
	if fsDefault.Active || fsDefault.Mode != "" {
		t.Fatalf("expected inactive default focus state, got %+v", fsDefault)
	}
	fs, err := e.svc.SetFocusState(e.ctx, e.ws, e.user, calendar.SetFocusStateInput{
		Mode:                  "Deep Work",
		Active:                true,
		SuppressNotifications: true,
	})
	if err != nil {
		t.Fatalf("SetFocusState: %v", err)
	}
	if !fs.Active || fs.Mode != "Deep Work" || !fs.SuppressNotifications {
		t.Fatalf("unexpected focus state: %+v", fs)
	}

	// 6. DailyBriefing
	brief, err := e.svc.DailyBriefing(e.ctx, e.ws, e.user, day)
	if err != nil {
		t.Fatalf("DailyBriefing: %v", err)
	}
	if brief.Date != "2026-12-08" {
		t.Fatalf("brief.Date = %q, want 2026-12-08", brief.Date)
	}
	if len(brief.Events) != 1 || brief.Events[0].Title != newTitle {
		t.Fatalf("unexpected briefing events: %+v", brief.Events)
	}
	if len(brief.OverdueReminders) != 1 || brief.OverdueReminders[0].Title != "Overdue Bill" {
		t.Fatalf("unexpected overdue reminders: %+v", brief.OverdueReminders)
	}
	if len(brief.DueTodayReminders) != 1 || brief.DueTodayReminders[0].Title != "Prepare slides" {
		t.Fatalf("unexpected due-today reminders: %+v", brief.DueTodayReminders)
	}
	if brief.PendingProposalsCount != 1 {
		t.Fatalf("PendingProposalsCount = %d, want 1", brief.PendingProposalsCount)
	}
	if !brief.Focus.Active || brief.Focus.Mode != "Deep Work" {
		t.Fatalf("unexpected briefing focus: %+v", brief.Focus)
	}

	// Complete reminder via proposal and delete event via pending proposal.
	pComp, err := e.svc.CreateProposal(e.ctx, e.ws, e.user, calendar.CreateProposalInput{
		Kind:    "complete_reminder",
		Payload: json.RawMessage(`{"reminder_id":"` + resRem.Reminder.ID.String() + `"}`),
	})
	if err != nil {
		t.Fatalf("CreateProposal complete_reminder: %v", err)
	}
	resComp, err := e.svc.ApproveProposal(e.ctx, e.ws, e.user, pComp.ID)
	if err != nil {
		t.Fatalf("ApproveProposal complete_reminder: %v", err)
	}
	if resComp.Reminder == nil || !resComp.Reminder.Completed {
		t.Fatalf("expected completed reminder: %+v", resComp)
	}

	if _, err := e.svc.ApproveProposal(e.ctx, e.ws, e.user, pPending.ID); err != nil {
		t.Fatalf("ApproveProposal delete_event: %v", err)
	}
	evs, err := e.svc.ListEvents(e.ctx, e.ws, e.user, calendar.EventFilter{})
	if err != nil {
		t.Fatalf("ListEvents after delete proposal: %v", err)
	}
	if len(evs) != 0 {
		t.Fatalf("expected 0 events after delete_event proposal, got %d", len(evs))
	}
}

func TestSyncCalDAVSourcePrunesExternallyDeleted(t *testing.T) {
	e := newTestEnv(t)

	winStart := time.Date(2026, 12, 10, 0, 0, 0, 0, time.UTC)
	winEnd := time.Date(2026, 12, 20, 23, 59, 59, 0, time.UTC)

	initialXML := `<?xml version="1.0" encoding="utf-8"?>
<D:multistatus xmlns:D="DAV:" xmlns:C="urn:ietf:params:xml:ns:caldav">
  <D:response><D:propstat><D:prop>
    <C:calendar-data>BEGIN:VCALENDAR
VERSION:2.0
BEGIN:VEVENT
UID:ev-keep
DTSTART:20261212T100000Z
DTEND:20261212T110000Z
SUMMARY:Kept Meeting
END:VEVENT
BEGIN:VEVENT
UID:ev-delete
DTSTART:20261214T100000Z
DTEND:20261214T110000Z
SUMMARY:Deleted Externally
END:VEVENT
BEGIN:VEVENT
UID:ev-outside
DTSTART:20261228T100000Z
DTEND:20261228T110000Z
SUMMARY:Outside Window
END:VEVENT
BEGIN:VTODO
UID:todo-keep
DUE:20261213T120000Z
SUMMARY:Kept Todo
END:VTODO
BEGIN:VTODO
UID:todo-delete
DUE:20261215T120000Z
SUMMARY:Deleted Todo
END:VTODO
BEGIN:VTODO
UID:todo-outside
DUE:20261229T120000Z
SUMMARY:Outside Window Todo
END:VTODO
END:VCALENDAR</C:calendar-data>
  </D:prop></D:propstat></D:response>
</D:multistatus>`

	afterDeleteXML := `<?xml version="1.0" encoding="utf-8"?>
<D:multistatus xmlns:D="DAV:" xmlns:C="urn:ietf:params:xml:ns:caldav">
  <D:response><D:propstat><D:prop>
    <C:calendar-data>BEGIN:VCALENDAR
VERSION:2.0
BEGIN:VEVENT
UID:ev-keep
DTSTART:20261212T100000Z
DTEND:20261212T110000Z
SUMMARY:Kept Meeting
END:VEVENT
BEGIN:VTODO
UID:todo-keep
DUE:20261213T120000Z
SUMMARY:Kept Todo
END:VTODO
END:VCALENDAR</C:calendar-data>
  </D:prop></D:propstat></D:response>
</D:multistatus>`

	phase := 1
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		switch phase {
		case 1:
			w.Header().Set("Content-Type", "application/xml")
			w.WriteHeader(http.StatusMultiStatus)
			_, _ = io.WriteString(w, initialXML)
		case 2:
			w.WriteHeader(http.StatusInternalServerError)
			_, _ = io.WriteString(w, "upstream failure")
		case 3:
			w.Header().Set("Content-Type", "application/xml")
			w.WriteHeader(http.StatusMultiStatus)
			_, _ = io.WriteString(w, afterDeleteXML)
		}
	}))
	defer srv.Close()
	e.svc.HTTPClient = srv.Client()

	src, err := e.svc.UpsertSource(e.ctx, e.ws, e.user, calendar.UpsertSourceInput{
		Kind:      "caldav",
		Name:      "CalDAV Prune Test",
		CalDAVURL: srv.URL + "/calendars/main/",
		Username:  "user@example.com",
		Password:  "pw",
	})
	if err != nil {
		t.Fatalf("UpsertSource: %v", err)
	}

	// Phase 1: initial sync populates all 3 events and 3 reminders.
	r1, err := e.svc.SyncCalDAVSource(e.ctx, e.ws, e.user, src.ID, winStart, winEnd)
	if err != nil {
		t.Fatalf("SyncCalDAVSource phase 1: %v", err)
	}
	if r1.EventsUpserted != 3 || r1.RemindersUpserted != 3 || r1.EventsDeleted != 0 || r1.RemindersDeleted != 0 {
		t.Fatalf("unexpected phase 1 result: %+v", r1)
	}

	// Phase 2: fetch error must NOT prune anything.
	phase = 2
	if _, err := e.svc.SyncCalDAVSource(e.ctx, e.ws, e.user, src.ID, winStart, winEnd); err == nil {
		t.Fatalf("expected error on phase 2 HTTP 500")
	}
	evsAfterErr, err := e.svc.ListEvents(e.ctx, e.ws, e.user, calendar.EventFilter{})
	if err != nil {
		t.Fatalf("ListEvents after error: %v", err)
	}
	if len(evsAfterErr) != 3 {
		t.Fatalf("expected all 3 events preserved after failed fetch, got %d", len(evsAfterErr))
	}

	// Phase 3: server no longer returns ev-delete or todo-delete inside [winStart, winEnd].
	// Only in-window missing items should be pruned; ev-keep, ev-outside, todo-keep, todo-outside stay intact.
	phase = 3
	r3, err := e.svc.SyncCalDAVSource(e.ctx, e.ws, e.user, src.ID, winStart, winEnd)
	if err != nil {
		t.Fatalf("SyncCalDAVSource phase 3: %v", err)
	}
	if r3.EventsUpserted != 1 || r3.EventsDeleted != 1 || r3.RemindersUpserted != 1 || r3.RemindersDeleted != 1 {
		t.Fatalf("unexpected phase 3 result: %+v", r3)
	}

	evs, err := e.svc.ListEvents(e.ctx, e.ws, e.user, calendar.EventFilter{})
	if err != nil {
		t.Fatalf("ListEvents phase 3: %v", err)
	}
	gotEvIDs := map[string]bool{}
	for _, ev := range evs {
		gotEvIDs[ev.ExternalID] = true
	}
	if len(evs) != 2 || !gotEvIDs["ev-keep"] || !gotEvIDs["ev-outside"] || gotEvIDs["ev-delete"] {
		t.Fatalf("unexpected remaining events: %+v", gotEvIDs)
	}

	rems, err := e.svc.ListReminders(e.ctx, e.ws, e.user, calendar.ReminderFilter{})
	if err != nil {
		t.Fatalf("ListReminders phase 3: %v", err)
	}
	gotRemIDs := map[string]bool{}
	for _, r := range rems {
		gotRemIDs[r.ExternalID] = true
	}
	if len(rems) != 2 || !gotRemIDs["todo-keep"] || !gotRemIDs["todo-outside"] || gotRemIDs["todo-delete"] {
		t.Fatalf("unexpected remaining reminders: %+v", gotRemIDs)
	}
}
