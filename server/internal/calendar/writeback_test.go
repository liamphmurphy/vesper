package calendar_test

import (
	"testing"
	"time"

	"github.com/liamphmurphy/vesper/server/internal/calendar"
)

func ptr[T any](v T) *T { return &v }

// TestEventKitTwoWaySync drives the Apple round trip the Mac bridge performs:
// sync, apply the returned writebacks, acknowledge, sync again.
func TestEventKitTwoWaySync(t *testing.T) {
	e := newTestEnv(t)
	winStart := time.Now().UTC().Add(-24 * time.Hour)
	winEnd := winStart.Add(30 * 24 * time.Hour)
	lunchStart := winStart.Add(48 * time.Hour)
	longAgo := time.Now().UTC().Add(-time.Hour)

	lunch := calendar.EventKitEventInput{
		ExternalID: "ek-lunch", CalendarName: "Personal", Title: "Lunch",
		StartAt: lunchStart, EndAt: lunchStart.Add(time.Hour), LastModifiedAt: &longAgo,
	}
	milk := calendar.EventKitReminderInput{ExternalID: "ek-milk", Title: "Buy milk", LastModifiedAt: &longAgo}
	sync := func(events []calendar.EventKitEventInput, reminders []calendar.EventKitReminderInput) calendar.EventKitSyncResult {
		t.Helper()
		res, err := e.svc.IngestEventKitSync(e.ctx, e.ws, e.user, calendar.EventKitSyncInput{
			WindowStart: &winStart, WindowEnd: &winEnd, PruneMissingReminders: true,
			Events: events, Reminders: reminders,
		})
		if err != nil {
			t.Fatalf("IngestEventKitSync: %v", err)
		}
		return res
	}
	ack := func(acks ...calendar.WritebackAck) {
		t.Helper()
		if _, err := e.svc.AckEventKitWritebacks(e.ctx, e.ws, e.user, calendar.WritebackAckInput{Results: acks}); err != nil {
			t.Fatalf("AckEventKitWritebacks: %v", err)
		}
	}
	eventTitled := func(title string) []calendar.Event {
		t.Helper()
		all, err := e.svc.ListEvents(e.ctx, e.ws, e.user, calendar.EventFilter{})
		if err != nil {
			t.Fatal(err)
		}
		var out []calendar.Event
		for _, ev := range all {
			if ev.Title == title {
				out = append(out, ev)
			}
		}
		return out
	}

	first := sync([]calendar.EventKitEventInput{lunch}, []calendar.EventKitReminderInput{milk})
	if len(first.Writebacks) != 0 {
		t.Fatalf("first sync: nothing should wait for Apple, got %+v", first.Writebacks)
	}

	// Vesper-own items are created in Apple, then linked to Apple's IDs so
	// their Apple copies don't come back as duplicates.
	standup, err := e.svc.CreateEvent(e.ctx, e.ws, e.user, calendar.CreateEventInput{
		Title: "Standup", StartAt: lunchStart.Add(24 * time.Hour),
	})
	if err != nil {
		t.Fatal(err)
	}
	rent, err := e.svc.CreateReminder(e.ctx, e.ws, e.user, calendar.CreateReminderInput{Title: "Pay rent"})
	if err != nil {
		t.Fatal(err)
	}
	res := sync([]calendar.EventKitEventInput{lunch}, []calendar.EventKitReminderInput{milk})
	if len(res.Writebacks) != 2 {
		t.Fatalf("want creates for Standup and Pay rent, got %+v", res.Writebacks)
	}
	for _, w := range res.Writebacks {
		switch {
		case w.Op == "create" && w.Event != nil && w.Event.ID == standup.ID:
			ack(calendar.WritebackAck{ID: w.ID, OK: true, QueuedAt: w.QueuedAt, ExternalID: "ek-standup", CalendarName: "Work"})
		case w.Op == "create" && w.Reminder != nil && w.Reminder.ID == rent.ID:
			ack(calendar.WritebackAck{ID: w.ID, OK: true, QueuedAt: w.QueuedAt, ExternalID: "ek-rent"})
		default:
			t.Fatalf("unexpected writeback %+v", w)
		}
	}
	appleStandup := calendar.EventKitEventInput{
		ExternalID: "ek-standup", CalendarName: "Work", Title: "Standup",
		StartAt: standup.StartAt, EndAt: standup.EndAt, LastModifiedAt: &longAgo,
	}
	appleRent := calendar.EventKitReminderInput{ExternalID: "ek-rent", Title: "Pay rent", LastModifiedAt: &longAgo}
	res = sync([]calendar.EventKitEventInput{lunch, appleStandup}, []calendar.EventKitReminderInput{milk, appleRent})
	if len(res.Writebacks) != 0 {
		t.Fatalf("acknowledged creates were redelivered: %+v", res.Writebacks)
	}
	if got := eventTitled("Standup"); len(got) != 1 || got[0].ID != standup.ID || got[0].ExternalID != "ek-standup" || got[0].CalendarName != "Work" {
		t.Fatalf("Standup after its Apple copy synced = %+v, want the one linked row", got)
	}

	// A Vesper edit to an Apple event survives an older Apple version and is
	// sent to Apple.
	lunchRow := eventTitled("Lunch")[0]
	if _, err := e.svc.UpdateEvent(e.ctx, e.ws, e.user, lunchRow.ID, calendar.UpdateEventInput{Title: ptr("Lunch with Sam")}); err != nil {
		t.Fatal(err)
	}
	res = sync([]calendar.EventKitEventInput{lunch, appleStandup}, []calendar.EventKitReminderInput{milk, appleRent})
	if len(eventTitled("Lunch with Sam")) != 1 {
		t.Fatal("an older Apple version overwrote the Vesper edit")
	}
	if len(res.Writebacks) != 1 || res.Writebacks[0].Op != "update" || res.Writebacks[0].ExternalID != "ek-lunch" ||
		res.Writebacks[0].Event.Title != "Lunch with Sam" {
		t.Fatalf("want the Lunch update for Apple, got %+v", res.Writebacks)
	}
	ack(calendar.WritebackAck{ID: res.Writebacks[0].ID, OK: true, QueuedAt: res.Writebacks[0].QueuedAt})
	lunch.Title = "Lunch with Sam"

	// An Apple change made after a Vesper edit wins and drops the Vesper edit.
	if _, err := e.svc.UpdateEvent(e.ctx, e.ws, e.user, lunchRow.ID, calendar.UpdateEventInput{Title: ptr("Lunch (Vesper)")}); err != nil {
		t.Fatal(err)
	}
	time.Sleep(50 * time.Millisecond)
	appleEdited := time.Now().UTC()
	time.Sleep(50 * time.Millisecond)
	appleLunch := lunch
	appleLunch.Title, appleLunch.LastModifiedAt = "Lunch (Apple)", &appleEdited
	res = sync([]calendar.EventKitEventInput{appleLunch, appleStandup}, []calendar.EventKitReminderInput{milk, appleRent})
	if len(eventTitled("Lunch (Apple)")) != 1 || len(res.Writebacks) != 0 {
		t.Fatalf("newer Apple version should win: writebacks %+v", res.Writebacks)
	}
	lunch = appleLunch

	// Completing an Apple reminder in Vesper completes it in Apple.
	rems, err := e.svc.ListReminders(e.ctx, e.ws, e.user, calendar.ReminderFilter{})
	if err != nil {
		t.Fatal(err)
	}
	for _, r := range rems {
		if r.ExternalID == "ek-milk" {
			if _, err := e.svc.CompleteReminder(e.ctx, e.ws, e.user, r.ID, true); err != nil {
				t.Fatal(err)
			}
		}
	}
	res = sync([]calendar.EventKitEventInput{lunch, appleStandup}, []calendar.EventKitReminderInput{milk, appleRent})
	if len(res.Writebacks) != 1 || res.Writebacks[0].Reminder == nil || !res.Writebacks[0].Reminder.Completed || res.Writebacks[0].ExternalID != "ek-milk" {
		t.Fatalf("want the completed reminder for Apple, got %+v", res.Writebacks)
	}
	ack(calendar.WritebackAck{ID: res.Writebacks[0].ID, OK: true, QueuedAt: res.Writebacks[0].QueuedAt})
	milk.Completed = true

	// Deleting an Apple event in Vesper deletes it in Apple, and the Apple
	// copy doesn't reappear while the delete is on its way.
	if err := e.svc.DeleteEvent(e.ctx, e.ws, e.user, lunchRow.ID); err != nil {
		t.Fatal(err)
	}
	res = sync([]calendar.EventKitEventInput{lunch, appleStandup}, []calendar.EventKitReminderInput{milk, appleRent})
	if len(eventTitled(lunch.Title)) != 0 {
		t.Fatal("the deleted event came back from Apple before the delete reached it")
	}
	if len(res.Writebacks) != 1 || res.Writebacks[0].Op != "delete" || res.Writebacks[0].ExternalID != "ek-lunch" {
		t.Fatalf("want the Lunch delete for Apple, got %+v", res.Writebacks)
	}
	ack(calendar.WritebackAck{ID: res.Writebacks[0].ID, OK: true, QueuedAt: res.Writebacks[0].QueuedAt})

	// An edit made while Apple was creating the item stays queued as an update.
	review, err := e.svc.CreateEvent(e.ctx, e.ws, e.user, calendar.CreateEventInput{Title: "Review", StartAt: lunchStart})
	if err != nil {
		t.Fatal(err)
	}
	res = sync([]calendar.EventKitEventInput{appleStandup}, []calendar.EventKitReminderInput{milk, appleRent})
	if len(res.Writebacks) != 1 || res.Writebacks[0].Op != "create" {
		t.Fatalf("want the Review create, got %+v", res.Writebacks)
	}
	delivered := res.Writebacks[0]
	time.Sleep(50 * time.Millisecond)
	if _, err := e.svc.UpdateEvent(e.ctx, e.ws, e.user, review.ID, calendar.UpdateEventInput{Title: ptr("Design review")}); err != nil {
		t.Fatal(err)
	}
	ack(calendar.WritebackAck{ID: delivered.ID, OK: true, QueuedAt: delivered.QueuedAt, ExternalID: "ek-review"})
	appleReview := calendar.EventKitEventInput{
		ExternalID: "ek-review", Title: "Review", StartAt: review.StartAt, EndAt: review.EndAt, LastModifiedAt: &longAgo,
	}
	res = sync([]calendar.EventKitEventInput{appleStandup, appleReview}, []calendar.EventKitReminderInput{milk, appleRent})
	if len(res.Writebacks) != 1 || res.Writebacks[0].Op != "update" || res.Writebacks[0].ExternalID != "ek-review" ||
		res.Writebacks[0].Event.Title != "Design review" {
		t.Fatalf("want the later edit as an update to ek-review, got %+v", res.Writebacks)
	}
	ack(calendar.WritebackAck{ID: res.Writebacks[0].ID, OK: true, QueuedAt: res.Writebacks[0].QueuedAt})

	// A change Apple keeps refusing stops being retried and is reported.
	if _, err := e.svc.CreateReminder(e.ctx, e.ws, e.user, calendar.CreateReminderInput{Title: "Refused"}); err != nil {
		t.Fatal(err)
	}
	for attempt := 0; attempt < 5; attempt++ {
		res = sync([]calendar.EventKitEventInput{appleStandup}, []calendar.EventKitReminderInput{milk, appleRent})
		if len(res.Writebacks) != 1 {
			t.Fatalf("attempt %d: want the refused create, got %+v", attempt, res.Writebacks)
		}
		ack(calendar.WritebackAck{ID: res.Writebacks[0].ID, OK: false, QueuedAt: res.Writebacks[0].QueuedAt, Error: "list is read-only"})
	}
	res = sync([]calendar.EventKitEventInput{appleStandup}, []calendar.EventKitReminderInput{milk, appleRent})
	if len(res.Writebacks) != 0 || res.WritebacksFailed != 1 {
		t.Fatalf("after 5 refusals: writebacks %+v failed %d, want none and 1", res.Writebacks, res.WritebacksFailed)
	}
}

// TestNoWritebacksWithoutApple keeps Vesper-only setups out of the outbox.
func TestNoWritebacksWithoutApple(t *testing.T) {
	e := newTestEnv(t)
	if _, err := e.svc.CreateEvent(e.ctx, e.ws, e.user, calendar.CreateEventInput{Title: "Local only", StartAt: time.Now().UTC()}); err != nil {
		t.Fatal(err)
	}
	if _, err := e.svc.CreateReminder(e.ctx, e.ws, e.user, calendar.CreateReminderInput{Title: "Local only"}); err != nil {
		t.Fatal(err)
	}
	res, err := e.svc.IngestEventKitSync(e.ctx, e.ws, e.user, calendar.EventKitSyncInput{})
	if err != nil {
		t.Fatal(err)
	}
	if len(res.Writebacks) != 0 {
		t.Fatalf("items made before Apple was connected were queued: %+v", res.Writebacks)
	}
}

// TestEventKitSyncDoesNotPrunePendingWritebacks verifies that an Apple event
// moved from outside the sync window into [WindowStart, WindowEnd] in Vesper
// (or a reminder with a pending writeback) is not pruned before writeback runs.
func TestEventKitSyncDoesNotPrunePendingWritebacks(t *testing.T) {
	e := newTestEnv(t)
	now := time.Now().UTC().Truncate(time.Second)
	winStart := now.Add(-7 * 24 * time.Hour)
	winEnd := now.Add(30 * 24 * time.Hour)
	outsideStart := now.Add(60 * 24 * time.Hour)
	insideStart := now.Add(48 * time.Hour)
	longAgo := now.Add(-time.Hour)

	// 1. Sync an Apple event that lives outside [-7d, +30d] (say via a wider initial sync)
	// and an Apple reminder.
	farEvent := calendar.EventKitEventInput{
		ExternalID: "ek-far-event", CalendarName: "Work", Title: "Quarterly Planning",
		StartAt: outsideStart, EndAt: outsideStart.Add(time.Hour), LastModifiedAt: &longAgo,
	}
	rem := calendar.EventKitReminderInput{
		ExternalID: "ek-pending-rem", Title: "Follow up", LastModifiedAt: &longAgo,
	}
	if _, err := e.svc.IngestEventKitSync(e.ctx, e.ws, e.user, calendar.EventKitSyncInput{
		Events:    []calendar.EventKitEventInput{farEvent},
		Reminders: []calendar.EventKitReminderInput{rem},
	}); err != nil {
		t.Fatalf("initial IngestEventKitSync: %v", err)
	}

	// 2. Move the event in Vesper into [winStart, winEnd] and edit the reminder,
	// queueing pending update writebacks.
	events, err := e.svc.ListEvents(e.ctx, e.ws, e.user, calendar.EventFilter{})
	if err != nil || len(events) != 1 {
		t.Fatalf("ListEvents: err=%v len=%d", err, len(events))
	}
	movedEnd := insideStart.Add(time.Hour)
	if _, err := e.svc.UpdateEvent(e.ctx, e.ws, e.user, events[0].ID, calendar.UpdateEventInput{
		StartAt: &insideStart, EndAt: &movedEnd,
	}); err != nil {
		t.Fatalf("UpdateEvent: %v", err)
	}
	rems, err := e.svc.ListReminders(e.ctx, e.ws, e.user, calendar.ReminderFilter{})
	if err != nil || len(rems) != 1 {
		t.Fatalf("ListReminders: err=%v len=%d", err, len(rems))
	}
	if _, err := e.svc.CompleteReminder(e.ctx, e.ws, e.user, rems[0].ID, true); err != nil {
		t.Fatalf("CompleteReminder: %v", err)
	}

	// 3. A concurrent Apple sync runs for [winStart, winEnd] where neither item
	// appears in Apple's payload yet (event is still outside the window in Apple).
	res, err := e.svc.IngestEventKitSync(e.ctx, e.ws, e.user, calendar.EventKitSyncInput{
		WindowStart:           &winStart,
		WindowEnd:             &winEnd,
		PruneMissingReminders: true,
		Events:                nil,
		Reminders:             nil,
	})
	if err != nil {
		t.Fatalf("IngestEventKitSync: %v", err)
	}
	if res.EventsDeleted != 0 || res.RemindersDeleted != 0 {
		t.Fatalf("pending writeback items were pruned: eventsDeleted=%d remindersDeleted=%d", res.EventsDeleted, res.RemindersDeleted)
	}
	if len(res.Writebacks) != 2 {
		t.Fatalf("expected 2 pending writebacks preserved, got %+v", res.Writebacks)
	}

	// Confirm the event and reminder still exist in Vesper.
	events, err = e.svc.ListEvents(e.ctx, e.ws, e.user, calendar.EventFilter{})
	if err != nil || len(events) != 1 || events[0].ExternalID != "ek-far-event" {
		t.Fatalf("expected moved event to survive pruning, err=%v events=%+v", err, events)
	}
	rems, err = e.svc.ListReminders(e.ctx, e.ws, e.user, calendar.ReminderFilter{})
	if err != nil || len(rems) != 1 || rems[0].ExternalID != "ek-pending-rem" {
		t.Fatalf("expected pending reminder to survive pruning, err=%v rems=%+v", err, rems)
	}
}

// TestEventKitWritebackUpdatePersistsNewExternalID verifies that when Apple
// EventKit moves a recurring occurrence and returns a new occurrence-encoded
// external_id on an "update" ack, Vesper persists the new external_id.
func TestEventKitWritebackUpdatePersistsNewExternalID(t *testing.T) {
	e := newTestEnv(t)
	now := time.Now().UTC().Truncate(time.Second)
	winStart := now.Add(-24 * time.Hour)
	winEnd := now.Add(30 * 24 * time.Hour)
	origStart := now.Add(24 * time.Hour)
	newStart := now.Add(26 * time.Hour)
	longAgo := now.Add(-time.Hour)

	const oldExtID = "ek-series-1::2026-12-07T06:00:00Z"
	const newExtID = "ek-series-1::2026-12-07T08:00:00Z"

	// Initial sync imports the recurring occurrence.
	if _, err := e.svc.IngestEventKitSync(e.ctx, e.ws, e.user, calendar.EventKitSyncInput{
		WindowStart: &winStart, WindowEnd: &winEnd,
		Events: []calendar.EventKitEventInput{{
			ExternalID: oldExtID, CalendarName: "Work", Title: "Weekly Sync",
			StartAt: origStart, EndAt: origStart.Add(time.Hour), LastModifiedAt: &longAgo,
		}},
	}); err != nil {
		t.Fatalf("initial sync: %v", err)
	}

	events, err := e.svc.ListEvents(e.ctx, e.ws, e.user, calendar.EventFilter{})
	if err != nil || len(events) != 1 {
		t.Fatalf("ListEvents: err=%v len=%d", err, len(events))
	}
	evID := events[0].ID

	// Move the occurrence in Vesper, queueing an "update" writeback.
	newEnd := newStart.Add(time.Hour)
	if _, err := e.svc.UpdateEvent(e.ctx, e.ws, e.user, evID, calendar.UpdateEventInput{
		StartAt: &newStart, EndAt: &newEnd,
	}); err != nil {
		t.Fatalf("UpdateEvent: %v", err)
	}

	res, err := e.svc.IngestEventKitSync(e.ctx, e.ws, e.user, calendar.EventKitSyncInput{
		WindowStart: &winStart, WindowEnd: &winEnd,
		Events: []calendar.EventKitEventInput{{
			ExternalID: oldExtID, CalendarName: "Work", Title: "Weekly Sync",
			StartAt: origStart, EndAt: origStart.Add(time.Hour), LastModifiedAt: &longAgo,
		}},
	})
	if err != nil {
		t.Fatalf("sync for writebacks: %v", err)
	}
	if len(res.Writebacks) != 1 || res.Writebacks[0].Op != "update" {
		t.Fatalf("expected 1 update writeback, got %+v", res.Writebacks)
	}
	wb := res.Writebacks[0]

	// EventKit applies the move and acks with the new occurrence-encoded ExternalID.
	ackRes, err := e.svc.AckEventKitWritebacks(e.ctx, e.ws, e.user, calendar.WritebackAckInput{
		Results: []calendar.WritebackAck{{
			ID:           wb.ID,
			OK:           true,
			QueuedAt:     wb.QueuedAt,
			ExternalID:   newExtID,
			CalendarName: "Engineering",
		}},
	})
	if err != nil || ackRes.Applied != 1 {
		t.Fatalf("AckEventKitWritebacks: err=%v res=%+v", err, ackRes)
	}

	// Verify the event's external_id and calendar_name were updated in DB.
	events, err = e.svc.ListEvents(e.ctx, e.ws, e.user, calendar.EventFilter{})
	if err != nil || len(events) != 1 {
		t.Fatalf("ListEvents after ack: err=%v len=%d", err, len(events))
	}
	if events[0].ID != evID || events[0].ExternalID != newExtID || events[0].CalendarName != "Engineering" {
		t.Fatalf("expected updated external_id=%q calendar_name=%q on id=%s, got %+v",
			newExtID, "Engineering", evID, events[0])
	}

	// Subsequent Apple sync with the new external_id updates the same row with no duplicate.
	if _, err := e.svc.IngestEventKitSync(e.ctx, e.ws, e.user, calendar.EventKitSyncInput{
		WindowStart: &winStart, WindowEnd: &winEnd,
		Events: []calendar.EventKitEventInput{{
			ExternalID: newExtID, CalendarName: "Engineering", Title: "Weekly Sync",
			StartAt: newStart, EndAt: newEnd, LastModifiedAt: &longAgo,
		}},
	}); err != nil {
		t.Fatalf("follow-up sync: %v", err)
	}
	events, err = e.svc.ListEvents(e.ctx, e.ws, e.user, calendar.EventFilter{})
	if err != nil || len(events) != 1 || events[0].ID != evID || events[0].ExternalID != newExtID {
		t.Fatalf("expected single row with new external_id after follow-up sync, err=%v events=%+v", err, events)
	}
}
