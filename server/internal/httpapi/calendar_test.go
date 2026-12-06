package httpapi

import (
	"net/http"
	"testing"

	"github.com/google/uuid"
)

func TestCalendarRemindersFocusHTTPAndMCPFlow(t *testing.T) {
	t.Parallel()
	e := newChatEnvServer(t, nil, nil)

	// 1. Ingest EventKit sync batch from macOS bridge.
	syncRes := e.want("POST", "/calendar/sync/eventkit", map[string]any{
		"window_start": "2026-12-01T00:00:00Z",
		"window_end":   "2026-12-02T00:00:00Z",
		"events": []map[string]any{
			{
				"external_id":   "ek-standup-1",
				"calendar_name": "Work",
				"title":         "Backend Standup",
				"start_at":      "2026-12-01T10:00:00Z",
				"end_at":        "2026-12-01T10:30:00Z",
				"status":        "confirmed",
			},
		},
		"reminders": []map[string]any{
			{
				"external_id": "ek-rem-1",
				"list_name":   "Personal",
				"title":       "Pack charger for flight",
				"due_at":      "2026-12-01T18:00:00Z",
				"priority":    1,
			},
		},
	}, http.StatusOK)
	if int(syncRes["events_upserted"].(float64)) != 1 || int(syncRes["reminders_upserted"].(float64)) != 1 {
		t.Fatalf("unexpected sync result: %v", syncRes)
	}

	// A reminder made in Vesper goes to Apple with the next sync and stops
	// once the bridge acknowledges it.
	e.want("POST", "/calendar/reminders", map[string]any{"title": "Renew passport"}, http.StatusCreated)
	pending := e.want("POST", "/calendar/sync/eventkit", map[string]any{}, http.StatusOK)["writebacks"].([]any)
	if len(pending) != 1 {
		t.Fatalf("writebacks = %v, want the new reminder", pending)
	}
	wb := pending[0].(map[string]any)
	if wb["op"] != "create" || wb["item_kind"] != "reminder" || wb["reminder"].(map[string]any)["title"] != "Renew passport" {
		t.Fatalf("writeback = %v", wb)
	}
	acked := e.want("POST", "/calendar/sync/eventkit/writebacks/ack", map[string]any{
		"results": []map[string]any{{"id": wb["id"], "ok": true, "queued_at": wb["queued_at"], "external_id": "ek-passport"}},
	}, http.StatusOK)
	if acked["applied"].(float64) != 1 {
		t.Fatalf("ack = %v", acked)
	}
	if again := e.want("POST", "/calendar/sync/eventkit", map[string]any{}, http.StatusOK)["writebacks"].([]any); len(again) != 0 {
		t.Fatalf("acknowledged writeback redelivered: %v", again)
	}

	// 2. Focus state PUT/GET.
	focus := e.want("PUT", "/calendar/focus", map[string]any{
		"mode":                   "Deep Work",
		"active":                 true,
		"suppress_notifications": true,
	}, http.StatusOK)
	if focus["mode"] != "Deep Work" || focus["active"] != true {
		t.Fatalf("unexpected focus state: %v", focus)
	}

	// 3. MCP Persona tools: list_calendar_events, find_free_slots, propose_calendar_event, create_reminder, complete_reminder.
	chat := e.want("POST", "/chats", map[string]any{"title": "Schedule planning"}, http.StatusCreated)
	token := e.canvasToken(uuid.MustParse(chat["id"].(string)))

	code, evOut := e.tool(token, "list_calendar_events", map[string]any{
		"start": "2026-12-01T00:00:00Z",
		"end":   "2026-12-02T00:00:00Z",
	})
	if code != 200 || int(evOut["count"].(float64)) != 1 {
		t.Fatalf("list_calendar_events %d %v", code, evOut)
	}

	code, slotsOut := e.tool(token, "find_free_slots", map[string]any{
		"start":           "2026-12-01T09:00:00Z",
		"end":             "2026-12-01T12:00:00Z",
		"duration_mins":   60,
		"work_start_hour": 9,
		"work_end_hour":   17,
		"timezone":        "UTC",
	})
	if code != 200 || int(slotsOut["count"].(float64)) < 1 {
		t.Fatalf("find_free_slots %d %v", code, slotsOut)
	}

	// Propose event (must wait for approval, not appear in live calendar yet).
	code, propOut := e.tool(token, "propose_calendar_event", map[string]any{
		"title":    "Architecture Pairing",
		"start_at": "2026-12-01T11:00:00Z",
		"end_at":   "2026-12-01T12:00:00Z",
		"reason":   "Fits free slot after standup",
	})
	if code != 200 || propOut["status"] != "pending" {
		t.Fatalf("propose_calendar_event %d %v", code, propOut)
	}
	propID := propOut["proposal_id"].(string)

	// Approve proposal over HTTP -> event appears in live events.
	approved := e.want("POST", "/calendar/proposals/"+propID+"/approve", nil, http.StatusOK)
	if approved["event"] == nil {
		t.Fatalf("expected created event on approve: %v", approved)
	}

	// Create and complete reminder via MCP.
	code, remOut := e.tool(token, "create_reminder", map[string]any{
		"title":     "Buy espresso beans",
		"list_name": "Personal",
	})
	if code != 200 || remOut["id"] == "" {
		t.Fatalf("create_reminder %d %v", code, remOut)
	}
	remID := remOut["id"].(string)

	code, doneOut := e.tool(token, "complete_reminder", map[string]any{
		"reminder_id": remID,
	})
	if code != 200 || doneOut["reminder"].(map[string]any)["completed"] != true {
		t.Fatalf("complete_reminder %d %v", code, doneOut)
	}

	// 4. Structured locations on propose_calendar_event (create + update_event) and saved_places (Home + dated stay).
	code, locPropOut := e.tool(token, "propose_calendar_event", map[string]any{
		"title":          "Coffee with Alex",
		"start_at":       "2026-12-01T14:00:00Z",
		"end_at":         "2026-12-01T14:45:00Z",
		"location":       "537 SW 12th Ave, Portland, OR",
		"location_title": "Heart Coffee Roasters",
		"location_lat":   45.5219,
		"location_lng":   -122.6836,
		"reason":         "6 min drive from prior event",
	})
	if code != 200 || locPropOut["status"] != "pending" {
		t.Fatalf("propose_calendar_event with location: %d %v", code, locPropOut)
	}
	locPropID := locPropOut["proposal_id"].(string)
	locApproved := e.want("POST", "/calendar/proposals/"+locPropID+"/approve", nil, http.StatusOK)
	createdEv := locApproved["event"].(map[string]any)
	if createdEv["location_title"] != "Heart Coffee Roasters" || createdEv["location_lat"].(float64) != 45.5219 {
		t.Fatalf("expected structured location on approved event: %v", createdEv)
	}

	// Propose updating an existing event's location from chat.
	code, updPropOut := e.tool(token, "propose_calendar_event", map[string]any{
		"event_id":       createdEv["id"].(string),
		"location":       "345 SE Taylor St, Portland, OR",
		"location_title": "Guardian Games",
		"location_lat":   45.5150,
		"location_lng":   -122.6623,
		"reason":         "Moved location from chat",
	})
	if code != 200 || updPropOut["status"] != "pending" {
		t.Fatalf("propose_calendar_event update_event: %d %v", code, updPropOut)
	}
	updApproved := e.want("POST", "/calendar/proposals/"+updPropOut["proposal_id"].(string)+"/approve", nil, http.StatusOK)
	updatedEv := updApproved["event"].(map[string]any)
	if updatedEv["location_title"] != "Guardian Games" {
		t.Fatalf("expected updated location_title Guardian Games: %v", updatedEv)
	}

	// Save Home and a dated hotel stay via MCP + verify via HTTP & MCP.
	code, homeOut := e.tool(token, "save_place", map[string]any{
		"label":          "Home",
		"kind":           "home",
		"location_title": "Pearl District",
		"address":        "1100 NW Glisan St, Portland, OR",
		"lat":            45.5267,
		"lng":            -122.6821,
	})
	if code != 200 || homeOut["place"] == nil {
		t.Fatalf("save_place home: %d %v", code, homeOut)
	}
	code, stayOut := e.tool(token, "save_place", map[string]any{
		"label":          "Hotel Monaco Seattle",
		"kind":           "stay",
		"location_title": "Kimpton Hotel Monaco",
		"address":        "1101 4th Ave, Seattle, WA",
		"lat":            47.6069,
		"lng":            -122.3336,
		"active_from":    "2026-12-12",
		"active_to":      "2026-12-15",
	})
	if code != 200 || stayOut["place"] == nil {
		t.Fatalf("save_place stay: %d %v", code, stayOut)
	}
	code, placesOut := e.tool(token, "list_saved_places", map[string]any{})
	if code != 200 || int(placesOut["count"].(float64)) != 2 {
		t.Fatalf("list_saved_places: %d %v", code, placesOut)
	}
	httpPlaces := e.want("GET", "/calendar/places", nil, http.StatusOK)
	if len(httpPlaces["places"].([]any)) != 2 {
		t.Fatalf("GET /calendar/places: %v", httpPlaces)
	}
	stayID := stayOut["place"].(map[string]any)["id"].(string)
	e.want("DELETE", "/calendar/places/"+stayID, nil, http.StatusNoContent)
}

func TestCalendarProposalsSessionFilterAndBatchApprove(t *testing.T) {
	t.Parallel()
	e := newChatEnvServer(t, nil, nil)

	chatA := e.want("POST", "/chats", map[string]any{"title": "Sprint scheduling"}, http.StatusCreated)
	chatAID := chatA["id"].(string)
	tokenA := e.canvasToken(uuid.MustParse(chatAID))

	chatB := e.want("POST", "/chats", map[string]any{"title": "Personal errands"}, http.StatusCreated)
	chatBID := chatB["id"].(string)
	tokenB := e.canvasToken(uuid.MustParse(chatBID))

	// Propose 2 events in chat A and 1 in chat B.
	code, propA1 := e.tool(tokenA, "propose_calendar_event", map[string]any{
		"title":    "Design Review",
		"start_at": "2026-12-06T14:00:00Z",
		"end_at":   "2026-12-06T15:00:00Z",
		"reason":   "Walk through mocks",
	})
	if code != 200 || propA1["status"] != "pending" {
		t.Fatalf("propose_calendar_event A1: %d %v", code, propA1)
	}
	code, propA2 := e.tool(tokenA, "propose_calendar_event", map[string]any{
		"title":    "Release Check-in",
		"start_at": "2026-12-06T16:00:00Z",
		"end_at":   "2026-12-06T16:30:00Z",
		"reason":   "Confirm deploy readiness",
	})
	if code != 200 || propA2["status"] != "pending" {
		t.Fatalf("propose_calendar_event A2: %d %v", code, propA2)
	}
	code, propB1 := e.tool(tokenB, "propose_calendar_event", map[string]any{
		"title":    "Dentist Appointment",
		"start_at": "2026-12-07T09:00:00Z",
		"end_at":   "2026-12-07T10:00:00Z",
		"reason":   "Routine cleaning",
	})
	if code != 200 || propB1["status"] != "pending" {
		t.Fatalf("propose_calendar_event B1: %d %v", code, propB1)
	}

	idA1 := propA1["proposal_id"].(string)
	idA2 := propA2["proposal_id"].(string)
	idB1 := propB1["proposal_id"].(string)

	// Filtering by session_id returns only chat A's proposals.
	listA := e.want("GET", "/calendar/proposals?status=pending&session_id="+chatAID, nil, http.StatusOK)
	propsA := listA["proposals"].([]any)
	if len(propsA) != 2 {
		t.Fatalf("expected 2 pending proposals for chat A, got %d: %v", len(propsA), propsA)
	}

	// Invalid session_id returns 422.
	e.want("GET", "/calendar/proposals?session_id=not-a-uuid", nil, http.StatusUnprocessableEntity)

	// Batch approve both chat A proposals at once.
	batchRes := e.want("POST", "/calendar/proposals/approve-batch", map[string]any{
		"ids": []string{idA1, idA2},
	}, http.StatusOK)
	approved := batchRes["approved"].([]any)
	failed := batchRes["failed"].([]any)
	if len(approved) != 2 || len(failed) != 0 {
		t.Fatalf("expected 2 approved and 0 failed, got approved=%d failed=%d (%v)", len(approved), len(failed), batchRes)
	}

	// Chat A now has 0 pending proposals; chat B still has 1.
	listAAfter := e.want("GET", "/calendar/proposals?status=pending&session_id="+chatAID, nil, http.StatusOK)
	if len(listAAfter["proposals"].([]any)) != 0 {
		t.Fatalf("expected 0 pending proposals for chat A after batch approve, got %v", listAAfter)
	}
	listB := e.want("GET", "/calendar/proposals?status=pending&session_id="+chatBID, nil, http.StatusOK)
	if len(listB["proposals"].([]any)) != 1 {
		t.Fatalf("expected 1 pending proposal for chat B, got %v", listB)
	}

	// Batch approve with one already-approved ID + one pending ID succeeds partially.
	partial := e.want("POST", "/calendar/proposals/approve-batch", map[string]any{
		"ids": []string{idA1, idB1},
	}, http.StatusOK)
	if len(partial["approved"].([]any)) != 1 || len(partial["failed"].([]any)) != 1 {
		t.Fatalf("expected 1 approved and 1 failed on partial batch, got %v", partial)
	}
}

func TestCalendarEventPatchAndClearCoords(t *testing.T) {
	t.Parallel()
	e := newChatEnvServer(t, nil, nil)

	created := e.want("POST", "/calendar/events", map[string]any{
		"title":          "Coffee with Alex",
		"calendar_name":  "Personal",
		"calendar_color": "#10B981",
		"location":       "537 SW 12th Ave, Portland, OR",
		"location_title": "Heart Coffee Roasters",
		"location_lat":   45.5219,
		"location_lng":   -122.6836,
		"notes":          "Bring notebook",
		"url":            "https://example.com/coffee",
		"start_at":       "2026-12-05T17:00:00Z",
		"end_at":         "2026-12-05T18:00:00Z",
	}, http.StatusCreated)
	evID := created["id"].(string)

	updated := e.want("PATCH", "/calendar/events/"+evID, map[string]any{
		"title":          "Remote Sync with Alex",
		"calendar_name":  "Work",
		"location":       "",
		"location_title": "",
		"clear_coords":   true,
		"notes":          "",
		"url":            "",
		"start_at":       "2026-12-05T18:00:00Z",
		"end_at":         "2026-12-05T19:00:00Z",
	}, http.StatusOK)

	if updated["title"] != "Remote Sync with Alex" || updated["calendar_name"] != "Work" {
		t.Fatalf("unexpected updated fields: %v", updated)
	}
	if updated["location"] != "" || (updated["location_title"] != nil && updated["location_title"] != "") || updated["notes"] != "" || updated["url"] != "" {
		t.Fatalf("expected cleared optional fields: %v", updated)
	}
	if updated["location_lat"] != nil || updated["location_lng"] != nil {
		t.Fatalf("expected cleared coordinates: %v", updated)
	}
}
