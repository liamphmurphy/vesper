package agentapi

import (
	"context"
	"encoding/json"
	"errors"
	"strings"
	"time"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"

	"github.com/liamphmurphy/vesper/server/internal/agents"
	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/runs"
	"github.com/liamphmurphy/vesper/server/internal/store"
)

// A chat that can schedule a task for the person can also find, change, pause
// and remove one: otherwise a wrong time or a task they've outgrown meant
// sending them to the Scheduled page to fix what the persona set up.

type chatScheduledTask struct {
	ID            uuid.UUID  `json:"task_id"`
	Name          string     `json:"name"`
	Kind          string     `json:"kind"`
	Instructions  string     `json:"instructions,omitempty"`
	CustomAppSlug string     `json:"custom_app_slug,omitempty"`
	CustomAppTool string     `json:"custom_app_tool,omitempty"`
	Frequency     string     `json:"frequency"`
	AtTime        string     `json:"at_time,omitempty"`
	Timezone      string     `json:"timezone"`
	Weekdays      []int32    `json:"weekdays,omitempty"`
	MonthDay      int32      `json:"month_day,omitempty"`
	Cron          string     `json:"cron,omitempty"`
	Enabled       bool       `json:"enabled"`
	NextRunAt     *time.Time `json:"next_run_at,omitempty"`
	SpaceID       *uuid.UUID `json:"space_id,omitempty"`
	Space         string     `json:"space,omitempty"`
	ChatID        *uuid.UUID `json:"chat_id,omitempty"`
	Href          string     `json:"href,omitempty"`
	Revision      int32      `json:"revision"`
	LastRun       *lastRun   `json:"last_run,omitempty"`
}

type lastRun struct {
	State     string    `json:"state"`
	StartedAt time.Time `json:"started_at"`
	Error     string    `json:"error,omitempty"`
}

func toChatScheduledTask(t store.ScheduledTask, space, customAppSlug string) chatScheduledTask {
	href := "/scheduled"
	if t.ChatID != nil {
		href = "/chat/" + t.ChatID.String()
	}
	out := chatScheduledTask{
		ID: t.ID, Name: t.Name, Kind: t.Kind, Instructions: t.Instructions, CustomAppSlug: customAppSlug,
		Frequency: t.Frequency, Timezone: t.Timezone, Enabled: t.Enabled,
		NextRunAt: t.NextRunAt, SpaceID: t.SpaceID, Space: space, ChatID: t.ChatID, Href: href,
		Revision: t.Revision,
	}
	if t.Kind == "custom_app" {
		out.CustomAppTool = t.CustomAppTool
	}
	switch t.Frequency {
	case "cron":
		out.Cron = t.Cron
	case "weekly":
		out.AtTime, out.Weekdays = t.AtTime, t.Weekdays
	case "monthly":
		out.AtTime, out.MonthDay = t.AtTime, t.MonthDay
	default:
		out.AtTime = t.AtTime
	}
	return out
}

// resolveScheduledSpace maps a space name or space UUID to (spaceID, displayName).
// An empty string explicitly clears the space.
func resolveScheduledSpace(ctx context.Context, d Deps, ws, user uuid.UUID, raw string) (spaceID *uuid.UUID, name string, err error) {
	ref := strings.TrimSpace(raw)
	if ref == "" {
		return nil, "", nil
	}
	spaces, err := d.Q.ListChatSpaces(ctx, store.ListChatSpacesParams{WorkspaceID: ws, UserID: user})
	if err != nil {
		return nil, "", err
	}
	refID, isUUID := uuid.Parse(ref)
	var matchedSpaces []store.ChatSpace
	for _, sp := range spaces {
		if isUUID == nil && sp.ID == refID {
			matchedSpaces = []store.ChatSpace{sp}
			break
		}
		if strings.EqualFold(sp.Name, ref) {
			matchedSpaces = append(matchedSpaces, sp)
		}
	}
	if len(matchedSpaces) > 1 {
		return nil, "", apperr.Invalid("space", "ambiguous space %q; pass its space id instead", ref)
	}
	if len(matchedSpaces) == 1 {
		sp := matchedSpaces[0]
		sid := sp.ID
		return &sid, sp.Name, nil
	}
	return nil, "", apperr.Invalid("space", "no space %q", ref)
}

// defaultScheduledSpace picks the chat's active space when
// create_scheduled_task omits space.
func defaultScheduledSpace(ctx context.Context, d Deps, ws uuid.UUID, s *chatScope) (spaceID *uuid.UUID, name string, err error) {
	if s.SpaceID != nil {
		sp, err := d.Q.GetChatSpace(ctx, store.GetChatSpaceParams{ID: *s.SpaceID, WorkspaceID: ws, UserID: s.UserID})
		if err != nil && !errors.Is(err, pgx.ErrNoRows) {
			return nil, "", err
		}
		if err == nil && sp.App == nil {
			sid := sp.ID
			return &sid, sp.Name, nil
		}
	}
	return nil, "", nil
}

func listScheduledTasks(ctx context.Context, d Deps, c agents.Caller, _ Empty) (any, error) {
	s, err := personChatScope(ctx, d, c, "list_scheduled_tasks")
	if err != nil {
		return nil, err
	}
	ws := c.Agent.WorkspaceID
	rows, err := d.Q.ListScheduledTasks(ctx, store.ListScheduledTasksParams{WorkspaceID: ws, UserID: s.UserID})
	if err != nil {
		return nil, err
	}
	recent, err := d.Q.RecentScheduledRuns(ctx, store.RecentScheduledRunsParams{WorkspaceID: ws, UserID: s.UserID})
	if err != nil {
		return nil, err
	}
	spaces, err := d.Q.ListChatSpaces(ctx, store.ListChatSpacesParams{WorkspaceID: ws, UserID: s.UserID})
	if err != nil {
		return nil, err
	}
	spaceByID := make(map[uuid.UUID]store.ChatSpace, len(spaces))
	for _, sp := range spaces {
		spaceByID[sp.ID] = sp
	}
	apps, err := d.Q.ListCustomApps(ctx, store.ListCustomAppsParams{WorkspaceID: ws, UserID: s.UserID})
	if err != nil {
		return nil, err
	}
	appSlugs := make(map[uuid.UUID]string, len(apps))
	for _, a := range apps {
		appSlugs[a.ID] = a.Slug
	}
	out := make([]chatScheduledTask, len(rows))
	for i, t := range rows {
		space := ""
		if t.SpaceID != nil {
			if sp, ok := spaceByID[*t.SpaceID]; ok {
				space = sp.Name
			}
		}
		appSlug := ""
		if t.CustomAppID != nil {
			appSlug = appSlugs[*t.CustomAppID]
		}
		out[i] = toChatScheduledTask(t, space, appSlug)
		// Newest first, so the first run of this task is its latest.
		for _, r := range recent {
			if r.TaskID == t.ID {
				out[i].LastRun = &lastRun{State: r.State, StartedAt: r.StartedAt, Error: r.Error}
				break
			}
		}
	}
	return map[string]any{"tasks": out, "href": "/scheduled"}, nil
}

type UpdateScheduledTaskIn struct {
	TaskID       uuid.UUID `json:"task_id" jsonschema:"Task id from list_scheduled_tasks"`
	Revision     int32     `json:"revision" jsonschema:"The revision from your latest list_scheduled_tasks. A stale one is refused: list again and redo your change"`
	Name         *string   `json:"name,omitempty" jsonschema:"A new name, 1–120 characters"`
	Instructions *string   `json:"instructions,omitempty" jsonschema:"New instructions, for a prompt task: what to do each time, written as the message you'll get"`
	Space        *string   `json:"space,omitempty" jsonschema:"Space name (from list_spaces), or empty string to clear"`
	Enabled      *bool     `json:"enabled,omitempty" jsonschema:"false pauses the task, true resumes it"`
	Frequency    *string   `json:"frequency,omitempty" jsonschema:"daily, weekly, monthly or cron"`
	AtTime       *string   `json:"at_time,omitempty" jsonschema:"Local time as HH:MM, 24-hour; not for cron"`
	Timezone     *string   `json:"timezone,omitempty" jsonschema:"IANA time zone, e.g. America/Los_Angeles"`
	Weekdays     *[]int32  `json:"weekdays,omitempty" jsonschema:"For weekly: days to run, 0 is Sunday"`
	MonthDay     *int32    `json:"month_day,omitempty" jsonschema:"For monthly: day of the month, 1–31"`
	Cron         *string   `json:"cron,omitempty" jsonschema:"For cron: a five-field cron expression"`
}

// updateScheduledTask changes what's given and keeps the rest, including the
// limits and connectors only the person sets in the app.
func updateScheduledTask(ctx context.Context, d Deps, c agents.Caller, in UpdateScheduledTaskIn) (any, error) {
	s, err := personChatScope(ctx, d, c, "update_scheduled_task")
	if err != nil {
		return nil, err
	}
	ws := c.Agent.WorkspaceID
	t, err := d.Q.GetScheduledTask(ctx, store.GetScheduledTaskParams{ID: in.TaskID, WorkspaceID: ws, UserID: s.UserID})
	if errors.Is(err, pgx.ErrNoRows) {
		return nil, apperr.Invalid("task_id", "no scheduled task %s", in.TaskID)
	} else if err != nil {
		return nil, err
	}
	if in.Instructions != nil && t.Kind != "prompt" {
		if t.Kind == "custom_app" {
			return nil, apperr.Invalid("instructions", "this task runs a Custom App tool; change the app instead")
		}
		return nil, apperr.Invalid("instructions", "this task runs a workflow; change the workflow instead")
	}
	spaceName := ""
	spaceID := t.SpaceID
	if spaceID != nil {
		if sp, serr := d.Q.GetChatSpace(ctx, store.GetChatSpaceParams{ID: *spaceID, WorkspaceID: ws, UserID: s.UserID}); serr == nil {
			spaceName = sp.Name
		}
	}
	if in.Space != nil {
		if t.Kind == "custom_app" && strings.TrimSpace(*in.Space) != "" {
			return nil, apperr.Invalid("space", "custom_app tasks do not run in a space")
		}
		spaceID, spaceName, err = resolveScheduledSpace(ctx, d, ws, s.UserID, *in.Space)
		if err != nil {
			return nil, err
		}
	}
	var appSlug string
	var appArgs map[string]any
	if t.Kind == "custom_app" {
		if t.CustomAppID != nil {
			app, err := d.Q.GetCustomAppWithMCPByID(ctx, store.GetCustomAppWithMCPByIDParams{WorkspaceID: ws, UserID: s.UserID, ID: *t.CustomAppID})
			if err != nil && !errors.Is(err, pgx.ErrNoRows) {
				return nil, err
			}
			appSlug = app.Slug
		}
		if len(t.CustomAppArgs) > 0 {
			_ = json.Unmarshal(t.CustomAppArgs, &appArgs)
		}
	}
	freshCtx := t.FreshContextPerRun
	next := runs.ScheduledTaskInput{
		Revision: in.Revision, Name: t.Name, Kind: t.Kind, Instructions: t.Instructions,
		WorkflowID: t.WorkflowID, PersonaID: t.PersonaID, SpaceID: spaceID,
		ConnectorIDs: t.ConnectorIds, CustomAppSlug: appSlug, CustomAppTool: t.CustomAppTool, CustomAppArgs: appArgs,
		Enabled: t.Enabled, FreshChatPerRun: t.FreshChatPerRun, FreshContextPerRun: &freshCtx,
		MaxMinutes: t.MaxMinutes, MaxCostMicros: t.MaxCostMicros,
		Schedule: runs.Schedule{Frequency: t.Frequency, Weekdays: t.Weekdays, MonthDay: t.MonthDay, AtTime: t.AtTime, Timezone: t.Timezone, Cron: t.Cron},
	}
	set := func(dst *string, v *string) {
		if v != nil {
			*dst = *v
		}
	}
	set(&next.Name, in.Name)
	set(&next.Instructions, in.Instructions)
	set(&next.Schedule.Frequency, in.Frequency)
	set(&next.Schedule.AtTime, in.AtTime)
	set(&next.Schedule.Timezone, in.Timezone)
	set(&next.Schedule.Cron, in.Cron)
	if in.Enabled != nil {
		next.Enabled = *in.Enabled
	}
	if in.Weekdays != nil {
		next.Schedule.Weekdays = *in.Weekdays
	}
	if in.MonthDay != nil {
		next.Schedule.MonthDay = *in.MonthDay
	}
	updated, err := d.Runs.UpdateScheduledTask(ctx, ws, s.UserID, t.ID, next)
	if err != nil {
		return nil, err
	}
	href := "/scheduled"
	if updated.ChatID != nil {
		href = "/chat/" + updated.ChatID.String()
	}
	return map[string]any{
		"task":            toChatScheduledTask(updated, spaceName, appSlug),
		"href":            href,
		"tell_the_person": "Changed. Say what's different and when it next runs; they can review it in [Scheduled](/scheduled).",
	}, nil
}

type DeleteScheduledTaskIn struct {
	TaskID uuid.UUID `json:"task_id" jsonschema:"Task id from list_scheduled_tasks"`
}

func deleteScheduledTask(ctx context.Context, d Deps, c agents.Caller, in DeleteScheduledTaskIn) (any, error) {
	s, err := personChatScope(ctx, d, c, "delete_scheduled_task")
	if err != nil {
		return nil, err
	}
	n, err := d.Q.DeleteScheduledTask(ctx, store.DeleteScheduledTaskParams{ID: in.TaskID, WorkspaceID: c.Agent.WorkspaceID, UserID: s.UserID})
	if err != nil {
		return nil, err
	}
	if n == 0 {
		return nil, apperr.Invalid("task_id", "no scheduled task %s", in.TaskID)
	}
	return map[string]any{"task_id": in.TaskID, "state": "deleted", "tell_the_person": "Deleted: it won't run again."}, nil
}
