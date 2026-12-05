package agentapi

import (
	"context"
	"encoding/json"
	"strings"
	"time"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/agents"
	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/calendar"
)

func requireCalendar(d Deps) (*calendar.Service, error) {
	if d.Calendar == nil {
		return nil, apperr.Conflict("Calendar & Reminders service is not configured")
	}
	return d.Calendar, nil
}

// calendarLocation is the zone a bare YYYY-MM-DD is read in: the tool's
// timezone when given, otherwise UTC, the calendar's own default. Reading a
// date as UTC midnight puts it on the previous afternoon west of Greenwich.
func calendarLocation(name string) (*time.Location, error) {
	name = strings.TrimSpace(name)
	if name == "" {
		return time.UTC, nil
	}
	loc, err := time.LoadLocation(name)
	if err != nil {
		return nil, apperr.Invalid("timezone", "must be an IANA time zone, e.g. America/Los_Angeles")
	}
	return loc, nil
}

// parseFlexibleTime reads an RFC3339 timestamp, or a bare date as midnight
// at the start of that day in loc.
func parseFlexibleTime(field, raw string, loc *time.Location) (*time.Time, error) {
	t, _, err := parseFlexible(field, raw, loc)
	return t, err
}

// parseFlexibleEnd reads the end of a range or event. A bare date runs
// through the end of that day, so an end of "2026-12-11" includes the 11th.
func parseFlexibleEnd(field, raw string, loc *time.Location) (*time.Time, error) {
	t, dateOnly, err := parseFlexible(field, raw, loc)
	if err != nil || t == nil || !dateOnly {
		return t, err
	}
	nextMidnight := t.AddDate(0, 0, 1)
	return &nextMidnight, nil
}

func parseFlexible(field, raw string, loc *time.Location) (t *time.Time, dateOnly bool, err error) {
	raw = strings.TrimSpace(raw)
	if raw == "" {
		return nil, false, nil
	}
	if ts, err := time.Parse(time.RFC3339, raw); err == nil {
		return &ts, false, nil
	}
	if day, err := time.ParseInLocation("2006-01-02", raw, loc); err == nil {
		return &day, true, nil
	}
	return nil, false, apperr.Invalid(field, "must be RFC3339 or YYYY-MM-DD")
}

// startOfToday is midnight today in loc.
func startOfToday(now time.Time, loc *time.Location) time.Time {
	y, m, d := now.In(loc).Date()
	return time.Date(y, m, d, 0, 0, 0, 0, loc)
}

type ListCalendarEventsIn struct {
	Start        string `json:"start,omitempty" jsonschema:"Window start (RFC3339 or YYYY-MM-DD); defaults to today"`
	End          string `json:"end,omitempty" jsonschema:"Window end (RFC3339 or YYYY-MM-DD, which includes that whole day); defaults to 7 days after start"`
	Timezone     string `json:"timezone,omitempty" jsonschema:"IANA time zone that dates and 'today' are read in, e.g. America/Los_Angeles; pass the person's zone, default UTC"`
	CalendarName string `json:"calendar_name,omitempty" jsonschema:"Optional calendar name filter"`
	Query        string `json:"query,omitempty" jsonschema:"Optional substring filter across title, notes, and location"`
	Limit        int    `json:"limit,omitempty" jsonschema:"Up to 500, default 100"`
}

func listCalendarEventsTool(ctx context.Context, d Deps, c agents.Caller, in ListCalendarEventsIn) (any, error) {
	s, err := personChatScope(ctx, d, c, "list_calendar_events")
	if err != nil {
		return nil, err
	}
	svc, err := requireCalendar(d)
	if err != nil {
		return nil, err
	}
	loc, err := calendarLocation(in.Timezone)
	if err != nil {
		return nil, err
	}
	start, err := parseFlexibleTime("start", in.Start, loc)
	if err != nil {
		return nil, err
	}
	end, err := parseFlexibleEnd("end", in.End, loc)
	if err != nil {
		return nil, err
	}
	if start == nil && end == nil {
		today := startOfToday(time.Now(), loc)
		until := today.AddDate(0, 0, 7)
		start, end = &today, &until
	}
	events, err := svc.ListEvents(ctx, c.Agent.WorkspaceID, s.UserID, calendar.EventFilter{
		Start:        start,
		End:          end,
		CalendarName: in.CalendarName,
		Query:        in.Query,
		Limit:        in.Limit,
	})
	if err != nil {
		return nil, err
	}
	focus, _ := svc.GetFocusState(ctx, c.Agent.WorkspaceID, s.UserID)
	return map[string]any{"events": events, "count": len(events), "focus": focus}, nil
}

type FindFreeSlotsIn struct {
	Start         string `json:"start,omitempty" jsonschema:"Range start (RFC3339 or YYYY-MM-DD); defaults to now"`
	End           string `json:"end,omitempty" jsonschema:"Range end (RFC3339 or YYYY-MM-DD, which includes that whole day); defaults to 7 days from start"`
	DurationMins  int    `json:"duration_mins" jsonschema:"Required meeting/block duration in minutes (e.g. 30, 60)"`
	WorkStartHour int    `json:"work_start_hour,omitempty" jsonschema:"Start of day hour 0–23 (default 9)"`
	WorkEndHour   int    `json:"work_end_hour,omitempty" jsonschema:"End of day hour 1–24 (default 17)"`
	BufferMins    int    `json:"buffer_mins,omitempty" jsonschema:"Optional buffer minutes around existing events"`
	Timezone      string `json:"timezone,omitempty" jsonschema:"IANA time zone for working hours and dates, e.g. America/Los_Angeles; pass the person's zone, default UTC"`
	MaxSlots      int    `json:"max_slots,omitempty" jsonschema:"Maximum slots to return (default 20)"`
}

func findFreeSlotsTool(ctx context.Context, d Deps, c agents.Caller, in FindFreeSlotsIn) (any, error) {
	s, err := personChatScope(ctx, d, c, "find_free_slots")
	if err != nil {
		return nil, err
	}
	svc, err := requireCalendar(d)
	if err != nil {
		return nil, err
	}
	loc, err := calendarLocation(in.Timezone)
	if err != nil {
		return nil, err
	}
	startPtr, err := parseFlexibleTime("start", in.Start, loc)
	if err != nil {
		return nil, err
	}
	endPtr, err := parseFlexibleEnd("end", in.End, loc)
	if err != nil {
		return nil, err
	}
	start := time.Now().UTC()
	if startPtr != nil {
		start = *startPtr
	}
	end := start.AddDate(0, 0, 7)
	if endPtr != nil {
		end = *endPtr
	}
	maxSlots := in.MaxSlots
	if maxSlots <= 0 {
		maxSlots = 20
	}
	slots, err := svc.FindFreeSlots(ctx, c.Agent.WorkspaceID, s.UserID, calendar.FreeSlotsInput{
		Start:         start,
		End:           end,
		DurationMins:  in.DurationMins,
		WorkStartHour: in.WorkStartHour,
		WorkEndHour:   in.WorkEndHour,
		BufferMins:    in.BufferMins,
		Timezone:      in.Timezone,
		MaxSlots:      maxSlots,
	})
	if err != nil {
		return nil, err
	}
	return map[string]any{"slots": slots, "count": len(slots)}, nil
}

type ProposeCalendarEventIn struct {
	EventID       string   `json:"event_id,omitempty" jsonschema:"Optional existing event UUID to update (e.g. adding or changing its location) instead of creating a new event"`
	Title         string   `json:"title,omitempty" jsonschema:"Event title (required when creating a new event)"`
	StartAt       string   `json:"start_at,omitempty" jsonschema:"Start timestamp (RFC3339), or a YYYY-MM-DD date for an all-day event (required when creating a new event)"`
	EndAt         string   `json:"end_at,omitempty" jsonschema:"End timestamp (RFC3339), or the event's last YYYY-MM-DD date for an all-day event (required when creating a new event)"`
	AllDay        bool     `json:"all_day,omitempty" jsonschema:"True for an all-day event"`
	CalendarName  string   `json:"calendar_name,omitempty" jsonschema:"Target calendar name (default 'Calendar')"`
	Location      string   `json:"location,omitempty" jsonschema:"Optional address, place description, or meeting link"`
	LocationTitle string   `json:"location_title,omitempty" jsonschema:"Optional short place name (e.g. 'Heart Coffee Roasters')"`
	LocationLat   *float64 `json:"location_lat,omitempty" jsonschema:"Optional WGS84 latitude for structured map pin and driving routes"`
	LocationLng   *float64 `json:"location_lng,omitempty" jsonschema:"Optional WGS84 longitude for structured map pin and driving routes"`
	Notes         string   `json:"notes,omitempty" jsonschema:"Optional event notes or agenda"`
	Timezone      string   `json:"timezone,omitempty" jsonschema:"IANA time zone the event and any dates are in, e.g. America/Los_Angeles; pass the person's zone, default UTC"`
	Reason        string   `json:"reason,omitempty" jsonschema:"Short reason explaining why you are proposing this event or update"`
}

func proposeCalendarEventTool(ctx context.Context, d Deps, c agents.Caller, in ProposeCalendarEventIn) (any, error) {
	s, err := personChatScope(ctx, d, c, "propose_calendar_event")
	if err != nil {
		return nil, err
	}
	svc, err := requireCalendar(d)
	if err != nil {
		return nil, err
	}
	loc, err := calendarLocation(in.Timezone)
	if err != nil {
		return nil, err
	}

	kind := "create_event"
	var payload []byte
	if rawID := strings.TrimSpace(in.EventID); rawID != "" {
		evID, err := uuid.Parse(rawID)
		if err != nil {
			return nil, apperr.Invalid("event_id", "must be a UUID")
		}
		kind = "update_event"
		upd := struct {
			EventID uuid.UUID `json:"event_id"`
			calendar.UpdateEventInput
		}{EventID: evID}
		if t := strings.TrimSpace(in.Title); t != "" {
			upd.Title = &t
		}
		if in.StartAt != "" {
			startAt, err := parseFlexibleTime("start_at", in.StartAt, loc)
			if err != nil {
				return nil, err
			}
			upd.StartAt = startAt
		}
		if in.EndAt != "" {
			endAt, err := parseFlexibleEnd("end_at", in.EndAt, loc)
			if err != nil {
				return nil, err
			}
			upd.EndAt = endAt
		}
		if in.CalendarName != "" {
			cn := in.CalendarName
			upd.CalendarName = &cn
		}
		if in.Location != "" {
			l := in.Location
			upd.Location = &l
		}
		if in.LocationTitle != "" {
			lt := in.LocationTitle
			upd.LocationTitle = &lt
		}
		if in.LocationLat != nil {
			upd.LocationLat = in.LocationLat
		}
		if in.LocationLng != nil {
			upd.LocationLng = in.LocationLng
		}
		if in.Notes != "" {
			n := in.Notes
			upd.Notes = &n
		}
		if in.Timezone != "" {
			tz := in.Timezone
			upd.Timezone = &tz
		}
		payload, err = json.Marshal(upd)
		if err != nil {
			return nil, err
		}
	} else {
		startAt, err := parseFlexibleTime("start_at", in.StartAt, loc)
		if err != nil || startAt == nil {
			return nil, apperr.Invalid("start_at", "valid RFC3339 or YYYY-MM-DD start_at is required")
		}
		endAt, err := parseFlexibleEnd("end_at", in.EndAt, loc)
		if err != nil || endAt == nil {
			return nil, apperr.Invalid("end_at", "valid RFC3339 or YYYY-MM-DD end_at is required")
		}
		payload, err = json.Marshal(calendar.CreateEventInput{
			Title:         strings.TrimSpace(in.Title),
			StartAt:       *startAt,
			EndAt:         *endAt,
			AllDay:        in.AllDay,
			CalendarName:  in.CalendarName,
			Location:      in.Location,
			LocationTitle: in.LocationTitle,
			LocationLat:   in.LocationLat,
			LocationLng:   in.LocationLng,
			Notes:         in.Notes,
			Timezone:      in.Timezone,
		})
		if err != nil {
			return nil, err
		}
	}

	prop, err := svc.CreateProposal(ctx, c.Agent.WorkspaceID, s.UserID, calendar.CreateProposalInput{
		SessionID: &s.ChatID,
		PersonaID: s.PersonaID,
		Kind:      kind,
		Payload:   payload,
		Reason:    in.Reason,
	})
	if err != nil {
		return nil, err
	}
	if _, berr := d.Q.BumpChatRevision(ctx, s.ChatID); berr != nil {
		// Non-fatal: the proposal is saved, and the chat will still load it on next refresh.
		_ = berr
	}
	return map[string]any{
		"proposal_id": prop.ID,
		"status":      prop.Status,
		"proposal":    prop,
		"url":         "/calendar",
		"note":        "Calendar event proposal queued for the person's approval right in this chat (and in Calendar).",
	}, nil
}

type ListSavedPlacesIn struct {
	Kind string `json:"kind,omitempty" jsonschema:"Optional filter: home, work, saved, or stay"`
}

func listSavedPlacesTool(ctx context.Context, d Deps, c agents.Caller, in ListSavedPlacesIn) (any, error) {
	s, err := personChatScope(ctx, d, c, "list_saved_places")
	if err != nil {
		return nil, err
	}
	svc, err := requireCalendar(d)
	if err != nil {
		return nil, err
	}
	places, err := svc.ListSavedPlaces(ctx, c.Agent.WorkspaceID, s.UserID, in.Kind)
	if err != nil {
		return nil, err
	}
	return map[string]any{"places": places, "count": len(places)}, nil
}

type SavePlaceIn struct {
	ID            string  `json:"id,omitempty" jsonschema:"Optional existing saved place UUID to update"`
	Label         string  `json:"label" jsonschema:"Short label (e.g. 'Home', 'Hotel Monaco Seattle')"`
	Kind          string  `json:"kind,omitempty" jsonschema:"home, work, saved (default), or stay (for dated hotels/trips)"`
	LocationTitle string  `json:"location_title,omitempty" jsonschema:"Place name"`
	Address       string  `json:"address,omitempty" jsonschema:"Street address"`
	Lat           float64 `json:"lat" jsonschema:"WGS84 latitude"`
	Lng           float64 `json:"lng" jsonschema:"WGS84 longitude"`
	ActiveFrom    string  `json:"active_from,omitempty" jsonschema:"Optional start date YYYY-MM-DD (for dated hotel/trip stays)"`
	ActiveTo      string  `json:"active_to,omitempty" jsonschema:"Optional end date YYYY-MM-DD (for dated hotel/trip stays)"`
	Notes         string  `json:"notes,omitempty" jsonschema:"Optional notes"`
}

func savePlaceTool(ctx context.Context, d Deps, c agents.Caller, in SavePlaceIn) (any, error) {
	s, err := personChatScope(ctx, d, c, "save_place")
	if err != nil {
		return nil, err
	}
	svc, err := requireCalendar(d)
	if err != nil {
		return nil, err
	}
	var idPtr *uuid.UUID
	if raw := strings.TrimSpace(in.ID); raw != "" {
		parsed, err := uuid.Parse(raw)
		if err != nil {
			return nil, apperr.Invalid("id", "must be a UUID")
		}
		idPtr = &parsed
	}
	var activeFrom, activeTo *string
	if strings.TrimSpace(in.ActiveFrom) != "" {
		v := strings.TrimSpace(in.ActiveFrom)
		activeFrom = &v
	}
	if strings.TrimSpace(in.ActiveTo) != "" {
		v := strings.TrimSpace(in.ActiveTo)
		activeTo = &v
	}
	place, err := svc.UpsertSavedPlace(ctx, c.Agent.WorkspaceID, s.UserID, calendar.UpsertSavedPlaceInput{
		ID:            idPtr,
		Label:         in.Label,
		Kind:          in.Kind,
		LocationTitle: in.LocationTitle,
		Address:       in.Address,
		Lat:           in.Lat,
		Lng:           in.Lng,
		ActiveFrom:    activeFrom,
		ActiveTo:      activeTo,
		Notes:         in.Notes,
	})
	if err != nil {
		return nil, err
	}
	return map[string]any{"place": place, "url": "/maps"}, nil
}

type ListRemindersIn struct {
	IncludeCompleted bool   `json:"include_completed,omitempty" jsonschema:"When false (default), returns only open reminders"`
	ListName         string `json:"list_name,omitempty" jsonschema:"Optional reminder list filter"`
	Query            string `json:"query,omitempty" jsonschema:"Optional substring filter on title/notes"`
	Limit            int    `json:"limit,omitempty" jsonschema:"Up to 500, default 100"`
}

func listRemindersTool(ctx context.Context, d Deps, c agents.Caller, in ListRemindersIn) (any, error) {
	s, err := personChatScope(ctx, d, c, "list_reminders")
	if err != nil {
		return nil, err
	}
	svc, err := requireCalendar(d)
	if err != nil {
		return nil, err
	}
	var completed *bool
	if !in.IncludeCompleted {
		f := false
		completed = &f
	}
	items, err := svc.ListReminders(ctx, c.Agent.WorkspaceID, s.UserID, calendar.ReminderFilter{
		Completed: completed,
		ListName:  in.ListName,
		Query:     in.Query,
		Limit:     in.Limit,
	})
	if err != nil {
		return nil, err
	}
	return map[string]any{"reminders": items, "count": len(items)}, nil
}

type CreateReminderIn struct {
	Title    string `json:"title" jsonschema:"Reminder title"`
	Notes    string `json:"notes,omitempty" jsonschema:"Optional details"`
	ListName string `json:"list_name,omitempty" jsonschema:"Optional list name (default 'Reminders')"`
	DueAt    string `json:"due_at,omitempty" jsonschema:"Optional due timestamp (RFC3339 or YYYY-MM-DD)"`
	Timezone string `json:"timezone,omitempty" jsonschema:"IANA time zone a YYYY-MM-DD due_at is read in, e.g. America/Los_Angeles; pass the person's zone, default UTC"`
	Priority int    `json:"priority,omitempty" jsonschema:"Optional priority 0 (none) to 9 (1=high, 5=medium, 9=low)"`
}

func createReminderTool(ctx context.Context, d Deps, c agents.Caller, in CreateReminderIn) (any, error) {
	s, err := personChatScope(ctx, d, c, "create_reminder")
	if err != nil {
		return nil, err
	}
	svc, err := requireCalendar(d)
	if err != nil {
		return nil, err
	}
	loc, err := calendarLocation(in.Timezone)
	if err != nil {
		return nil, err
	}
	dueAt, err := parseFlexibleTime("due_at", in.DueAt, loc)
	if err != nil {
		return nil, err
	}
	rem, err := svc.CreateReminder(ctx, c.Agent.WorkspaceID, s.UserID, calendar.CreateReminderInput{
		Title:    in.Title,
		Notes:    in.Notes,
		ListName: in.ListName,
		DueAt:    dueAt,
		Priority: in.Priority,
	})
	if err != nil {
		return nil, err
	}
	return map[string]any{"id": rem.ID, "reminder": rem, "url": "/calendar"}, nil
}

type CompleteReminderIn struct {
	ReminderID string `json:"reminder_id" jsonschema:"Reminder UUID from list_reminders"`
	Completed  *bool  `json:"completed,omitempty" jsonschema:"True to mark complete (default true); false to reopen"`
}

func completeReminderTool(ctx context.Context, d Deps, c agents.Caller, in CompleteReminderIn) (any, error) {
	s, err := personChatScope(ctx, d, c, "complete_reminder")
	if err != nil {
		return nil, err
	}
	svc, err := requireCalendar(d)
	if err != nil {
		return nil, err
	}
	id, err := uuid.Parse(strings.TrimSpace(in.ReminderID))
	if err != nil {
		return nil, apperr.Invalid("reminder_id", "must be a UUID")
	}
	done := true
	if in.Completed != nil {
		done = *in.Completed
	}
	rem, err := svc.CompleteReminder(ctx, c.Agent.WorkspaceID, s.UserID, id, done)
	if err != nil {
		return nil, err
	}
	return map[string]any{"reminder": rem}, nil
}
