package runs

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"log/slog"
	"math"
	"slices"
	"strings"
	"time"
	"unicode/utf8"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/customapps"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/usersecrets"
)

const (
	scheduledTriggerSchedule = "schedule"
	scheduledTriggerManual   = "manual"
	scheduledTriggerCatchUp  = "catchup"
	// A task this late was missed while Vesper was off, not just picked up by the poll.
	scheduledLateAfter = 2 * time.Minute
	// A run with no chat this long means the process died while starting it.
	scheduledStartGrace = 5 * time.Minute
	// maxScheduledCustomAppTimeout bounds one direct Custom App MCP tool run.
	maxScheduledCustomAppTimeout = 10 * time.Minute
	maxScheduledToolSummaryRunes = 2000

	scheduledPromptNote = "\n\n(Vesper: this is a scheduled task and nobody is watching it run. Don't ask questions: do the work and end with the result, which goes to the person's Inbox.)"
)

// ScheduledTaskInput creates or replaces a task.
type ScheduledTaskInput struct {
	Revision           int32
	Name               string
	Kind               string
	Instructions       string
	WorkflowID         *uuid.UUID
	PersonaID          *uuid.UUID
	Project            string
	SpaceID            *uuid.UUID
	ChatID             *uuid.UUID
	ConnectorIDs       []uuid.UUID
	CustomAppSlug      string
	CustomAppTool      string
	CustomAppArgs      map[string]any
	Schedule           Schedule
	Enabled            bool
	FreshChatPerRun    bool
	FreshContextPerRun *bool
	MaxMinutes         *int32
	MaxCostMicros      *int64
}

func (in ScheduledTaskInput) effectiveFreshContext() bool {
	if in.FreshContextPerRun == nil {
		return true
	}
	return *in.FreshContextPerRun
}

func (s *Service) customApps() *customapps.Service {
	if s.CustomApps != nil {
		return s.CustomApps
	}
	var sec *usersecrets.Service
	if s.Secrets != nil {
		sec = &usersecrets.Service{Q: store.New(s.Pool), Box: s.Secrets.Box}
	}
	return &customapps.Service{Pool: s.Pool, Secrets: sec}
}

type resolvedScheduledFields struct {
	project       *uuid.UUID
	projectKey    string
	spaceID       *uuid.UUID
	customAppID   *uuid.UUID
	customAppTool string
	customAppArgs []byte
	next          *time.Time
	freshChat     bool
	freshContext  bool
}

func (s *Service) scheduledFields(ctx context.Context, q *store.Queries, ws, user uuid.UUID, in *ScheduledTaskInput) (resolvedScheduledFields, error) {
	out := resolvedScheduledFields{
		customAppArgs: []byte("{}"),
		freshChat:     in.FreshChatPerRun,
		freshContext:  in.effectiveFreshContext(),
	}
	in.Name = strings.TrimSpace(in.Name)
	if in.Name == "" || utf8.RuneCountInString(in.Name) > 120 {
		return out, apperr.Invalid("name", "must be 1–120 characters")
	}
	if in.MaxMinutes != nil && (*in.MaxMinutes < 1 || *in.MaxMinutes > 240) {
		return out, apperr.Invalid("max_minutes", "must be 1–240")
	}
	if in.MaxCostMicros != nil && *in.MaxCostMicros < 1 {
		return out, apperr.Invalid("max_cost_micros", "must be positive")
	}
	switch in.Kind {
	case "prompt":
		in.Instructions = strings.TrimSpace(in.Instructions)
		if in.Instructions == "" || utf8.RuneCountInString(in.Instructions) > 20000 {
			return out, apperr.Invalid("instructions", "provide 1–20000 characters")
		}
		in.WorkflowID = nil
		in.CustomAppSlug = ""
		in.CustomAppTool = ""
		in.CustomAppArgs = nil
	case "workflow":
		if in.WorkflowID == nil {
			return out, apperr.Invalid("workflow_id", "choose a workflow")
		}
		w, err := q.GetWorkflow(ctx, store.GetWorkflowParams{ID: *in.WorkflowID, WorkspaceID: ws, UserID: user})
		if errors.Is(err, pgx.ErrNoRows) {
			return out, apperr.Invalid("workflow_id", "no such workflow")
		}
		if err != nil {
			return out, err
		}
		if w.Published == nil {
			return out, apperr.Invalid("workflow_id", "publish this workflow first")
		}
		in.ConnectorIDs = nil // Workflow steps don't use connectors yet.
		in.CustomAppSlug = ""
		in.CustomAppTool = ""
		in.CustomAppArgs = nil
		out.freshChat = true
		out.freshContext = true
	case "custom_app":
		slug, err := customapps.ValidSlug(in.CustomAppSlug)
		if err != nil {
			return out, apperr.Invalid("custom_app_slug", "choose a custom app with an MCP server")
		}
		app, err := q.GetCustomAppWithMCPBySlug(ctx, store.GetCustomAppWithMCPBySlugParams{WorkspaceID: ws, UserID: user, Slug: slug})
		if errors.Is(err, pgx.ErrNoRows) || (err == nil && strings.TrimSpace(app.BundleMcpJs) == "") {
			return out, apperr.Invalid("custom_app_slug", "choose a custom app with an MCP server")
		}
		if err != nil {
			return out, err
		}
		var tools []customapps.MCPToolSpec
		_ = json.Unmarshal(app.McpTools, &tools)
		toolName := strings.TrimSpace(in.CustomAppTool)
		if toolName == "" || !slices.ContainsFunc(tools, func(t customapps.MCPToolSpec) bool { return t.Name == toolName }) {
			return out, apperr.Invalid("custom_app_tool", "choose one of this app's MCP tools")
		}
		if in.CustomAppArgs != nil {
			raw, err := json.Marshal(in.CustomAppArgs)
			if err != nil {
				return out, apperr.Invalid("custom_app_args", "arguments must be valid JSON")
			}
			if len(raw) > 16<<10 {
				return out, apperr.Invalid("custom_app_args", "arguments must be at most 16 KB")
			}
			out.customAppArgs = raw
		}
		in.Instructions = ""
		in.WorkflowID = nil
		in.PersonaID = nil
		in.Project = ""
		in.SpaceID = nil
		in.ChatID = nil
		in.ConnectorIDs = nil
		in.MaxCostMicros = nil
		out.freshChat = false
		out.freshContext = true
		out.customAppID = &app.ID
		out.customAppTool = toolName
	default:
		return out, apperr.Invalid("kind", "must be prompt, workflow, or custom_app")
	}
	if in.ConnectorIDs == nil {
		in.ConnectorIDs = []uuid.UUID{}
	}
	if in.PersonaID != nil {
		if _, err := q.GetPersona(ctx, store.GetPersonaParams{ID: *in.PersonaID, WorkspaceID: ws, UserID: user}); errors.Is(err, pgx.ErrNoRows) {
			return out, apperr.Invalid("persona_id", "unknown persona")
		} else if err != nil {
			return out, err
		}
	}
	for _, id := range in.ConnectorIDs {
		if _, err := q.GetConnector(ctx, store.GetConnectorParams{ID: id, WorkspaceID: ws, UserID: user}); errors.Is(err, pgx.ErrNoRows) {
			return out, apperr.Invalid("connector_ids", "unknown connector")
		} else if err != nil {
			return out, err
		}
	}
	// Resolve Space and Project cleanly: any Space (personal or work-tracking) may own a task.
	if in.SpaceID != nil {
		sp, err := q.GetChatSpace(ctx, store.GetChatSpaceParams{ID: *in.SpaceID, WorkspaceID: ws, UserID: user})
		if errors.Is(err, pgx.ErrNoRows) || (err == nil && sp.App != nil) {
			return out, apperr.Invalid("space_id", "unknown space")
		}
		if err != nil {
			return out, err
		}
		out.spaceID = &sp.ID
		if in.Project == "" {
			if p, err := q.GetProjectBySpace(ctx, &sp.ID); err == nil && !p.Archived {
				out.project = &p.ID
				out.projectKey = p.Key
			} else if err != nil && !errors.Is(err, pgx.ErrNoRows) {
				return out, err
			} else if sp.ProjectID != nil {
				p, err := OptionalProject(ctx, q, ws, sp.ProjectID)
				if err != nil {
					return out, err
				}
				if p.Key != "" && !p.Archived {
					out.project = &p.ID
					out.projectKey = p.Key
				}
			}
		}
	}
	if in.Project != "" {
		p, err := lockAttachableProject(ctx, q, ws, in.Project)
		if err != nil {
			return out, err
		}
		out.project = &p.ID
		out.projectKey = p.Key
		if out.spaceID == nil && p.SpaceID != nil {
			if sp, err := q.GetChatSpace(ctx, store.GetChatSpaceParams{ID: *p.SpaceID, WorkspaceID: ws, UserID: user}); err == nil && sp.App == nil {
				out.spaceID = p.SpaceID
			} else if err != nil && !errors.Is(err, pgx.ErrNoRows) {
				return out, err
			}
		}
	}
	nextAt, err := in.Schedule.Next(time.Now())
	if err != nil {
		return out, err
	}
	if in.Enabled {
		out.next = &nextAt
	}
	return out, nil
}

func (s *Service) CreateScheduledTask(ctx context.Context, ws, user uuid.UUID, in ScheduledTaskInput) (store.ScheduledTask, error) {
	var out store.ScheduledTask
	err := s.tx(ctx, func(q *store.Queries) error {
		f, err := s.scheduledFields(ctx, q, ws, user, &in)
		if err != nil {
			return err
		}
		var chatID *uuid.UUID
		if in.Kind == "prompt" && !f.freshChat {
			if in.ChatID != nil {
				chat, err := lockChat(ctx, q, ws, user, *in.ChatID)
				if err != nil {
					return apperr.Invalid("chat_id", "unknown conversation")
				}
				if chat.Archived || chat.Temporary || chat.Hidden || chat.ParentChatID != nil {
					return apperr.Invalid("chat_id", "choose an active, non-temporary conversation")
				}
				if _, err := q.GetScheduledTaskByChat(ctx, store.GetScheduledTaskByChatParams{ChatID: &chat.ID, WorkspaceID: ws, UserID: user}); err == nil {
					return apperr.Conflict("this conversation already has a schedule")
				} else if !errors.Is(err, pgx.ErrNoRows) {
					return err
				}
				if in.PersonaID == nil {
					in.PersonaID = chat.PersonaID
				}
				if f.spaceID == nil && chat.SpaceID != nil {
					f.spaceID = chat.SpaceID
				}
				if f.project == nil && chat.ProjectID != nil {
					f.project = chat.ProjectID
				}
				chatID = &chat.ID
			} else {
				chat, err := s.startChat(ctx, q, ws, user, ChatInput{
					Project:      f.projectKey,
					SpaceID:      f.spaceID,
					Title:        in.Name,
					PersonaID:    in.PersonaID,
					ConnectorIDs: in.ConnectorIDs,
					Hidden:       false,
				})
				if err != nil {
					return err
				}
				chatID = &chat.ID
			}
		}
		out, err = q.CreateScheduledTask(ctx, store.CreateScheduledTaskParams{
			WorkspaceID:        ws,
			UserID:             user,
			Name:               in.Name,
			Kind:               in.Kind,
			Instructions:       in.Instructions,
			WorkflowID:         in.WorkflowID,
			PersonaID:          in.PersonaID,
			ProjectID:          f.project,
			SpaceID:            f.spaceID,
			ChatID:             chatID,
			ConnectorIds:       in.ConnectorIDs,
			CustomAppID:        f.customAppID,
			CustomAppTool:      f.customAppTool,
			CustomAppArgs:      f.customAppArgs,
			Frequency:          in.Schedule.Frequency,
			Weekdays:           in.Schedule.Weekdays,
			MonthDay:           in.Schedule.MonthDay,
			AtTime:             in.Schedule.AtTime,
			Timezone:           in.Schedule.Timezone,
			Cron:               in.Schedule.Cron,
			Enabled:            in.Enabled,
			FreshChatPerRun:    f.freshChat,
			FreshContextPerRun: f.freshContext,
			MaxMinutes:         in.MaxMinutes,
			MaxCostMicros:      in.MaxCostMicros,
			NextRunAt:          f.next,
		})
		return err
	})
	return out, err
}

func (s *Service) UpdateScheduledTask(ctx context.Context, ws, user, id uuid.UUID, in ScheduledTaskInput) (store.ScheduledTask, error) {
	var out store.ScheduledTask
	err := s.tx(ctx, func(q *store.Queries) error {
		existing, err := q.GetScheduledTask(ctx, store.GetScheduledTaskParams{ID: id, WorkspaceID: ws, UserID: user})
		if errors.Is(err, pgx.ErrNoRows) {
			return apperr.ErrNotFound
		} else if err != nil {
			return err
		}
		f, err := s.scheduledFields(ctx, q, ws, user, &in)
		if err != nil {
			return err
		}
		chatID := existing.ChatID
		if in.Kind != "prompt" || f.freshChat {
			// Switching away from persistent mode detaches the chat without deleting its history.
			chatID = nil
		} else if chatID == nil {
			chat, err := s.startChat(ctx, q, ws, user, ChatInput{
				Project:      f.projectKey,
				SpaceID:      f.spaceID,
				Title:        in.Name,
				PersonaID:    in.PersonaID,
				ConnectorIDs: in.ConnectorIDs,
				Hidden:       false,
			})
			if err != nil {
				return err
			}
			chatID = &chat.ID
		} else {
			// Keep the persistent chat's title, space, project, and connectors in step.
			if chat, err := q.LockChatSession(ctx, store.LockChatSessionParams{ID: *chatID, WorkspaceID: ws}); err == nil {
				if chat.Title == existing.Name && in.Name != existing.Name {
					if chat, err = q.SetChatTitle(ctx, store.SetChatTitleParams{ID: chat.ID, Title: in.Name}); err != nil {
						return err
					}
				}
				if !slices.Equal(chat.ConnectorIds, in.ConnectorIDs) {
					if chat, err = q.SetChatConnectors(ctx, store.SetChatConnectorsParams{ID: chat.ID, ConnectorIds: in.ConnectorIDs}); err != nil {
						return err
					}
				}
				if chat.State != "running" {
					if !uuidPtrEqual(chat.SpaceID, f.spaceID) {
						if chat, err = q.SetChatSpace(ctx, store.SetChatSpaceParams{ID: chat.ID, SpaceID: f.spaceID}); err != nil {
							return err
						}
					}
					if !uuidPtrEqual(chat.ProjectID, f.project) {
						if _, err = q.SetChatProject(ctx, store.SetChatProjectParams{ID: chat.ID, WorkspaceID: ws, ProjectID: f.project, Revision: chat.Revision}); err != nil && !errors.Is(err, pgx.ErrNoRows) {
							return err
						}
					}
				}
			} else if !errors.Is(err, pgx.ErrNoRows) {
				return err
			}
		}
		out, err = q.UpdateScheduledTask(ctx, store.UpdateScheduledTaskParams{
			ID:                 id,
			WorkspaceID:        ws,
			Revision:           in.Revision,
			Name:               in.Name,
			Kind:               in.Kind,
			Instructions:       in.Instructions,
			WorkflowID:         in.WorkflowID,
			PersonaID:          in.PersonaID,
			ProjectID:          f.project,
			SpaceID:            f.spaceID,
			ChatID:             chatID,
			ConnectorIds:       in.ConnectorIDs,
			CustomAppID:        f.customAppID,
			CustomAppTool:      f.customAppTool,
			CustomAppArgs:      f.customAppArgs,
			Frequency:          in.Schedule.Frequency,
			Weekdays:           in.Schedule.Weekdays,
			MonthDay:           in.Schedule.MonthDay,
			AtTime:             in.Schedule.AtTime,
			Timezone:           in.Schedule.Timezone,
			Cron:               in.Schedule.Cron,
			Enabled:            in.Enabled,
			FreshChatPerRun:    f.freshChat,
			FreshContextPerRun: f.freshContext,
			MaxMinutes:         in.MaxMinutes,
			MaxCostMicros:      in.MaxCostMicros,
			NextRunAt:          f.next,
		})
		if errors.Is(err, pgx.ErrNoRows) {
			return apperr.Conflict("the task changed; reload and try again")
		}
		return err
	})
	return out, err
}

func uuidPtrEqual(a, b *uuid.UUID) bool {
	if a == nil && b == nil {
		return true
	}
	if a == nil || b == nil {
		return false
	}
	return *a == *b
}

func (s *Service) resolveTaskSpaceAndProject(ctx context.Context, q *store.Queries, t store.ScheduledTask) (projectKey string, spaceID *uuid.UUID, err error) {
	p, err := OptionalProject(ctx, q, t.WorkspaceID, t.ProjectID)
	if err != nil {
		return "", nil, err
	}
	projectKey = p.Key
	if t.SpaceID != nil {
		if sp, err := q.GetChatSpace(ctx, store.GetChatSpaceParams{ID: *t.SpaceID, WorkspaceID: t.WorkspaceID, UserID: t.UserID}); err == nil && sp.App == nil {
			spaceID = t.SpaceID
		} else if err != nil && !errors.Is(err, pgx.ErrNoRows) {
			return "", nil, err
		}
	}
	if spaceID == nil && p.SpaceID != nil {
		// Only attach the project's space when this user owns it; chatSpace rejects
		// spaces belonging to another user.
		if sp, err := q.GetChatSpace(ctx, store.GetChatSpaceParams{ID: *p.SpaceID, WorkspaceID: t.WorkspaceID, UserID: t.UserID}); err == nil && sp.App == nil {
			spaceID = p.SpaceID
		} else if err != nil && !errors.Is(err, pgx.ErrNoRows) {
			return "", nil, err
		}
	}
	return projectKey, spaceID, nil
}

// launchScheduled triggers a scheduled run:
//   - prompt (persistent thread, default): appends a fresh-context (or continuous) turn
//     onto the task's visible recurring chat so all briefings live in one native Chat thread.
//   - prompt (fresh_chat_per_run): spawns a hidden one-off chat (unhidden automatically if
//     the person replies to it).
//   - workflow: spawns a hidden container chat and starts the workflow run.
func (s *Service) launchScheduled(ctx context.Context, t store.ScheduledTask, run store.ScheduledTaskRun) error {
	return s.tx(ctx, func(q *store.Queries) error {
		projectKey, spaceID, err := s.resolveTaskSpaceAndProject(ctx, q, t)
		if err != nil {
			return err
		}
		if t.Kind == "prompt" && !t.FreshChatPerRun {
			return s.launchPersistentPromptScheduled(ctx, q, t, run, projectKey, spaceID)
		}
		in := ChatInput{Project: projectKey, SpaceID: spaceID, Title: t.Name, PersonaID: t.PersonaID, Hidden: true}
		if t.Kind == "prompt" {
			in.ConnectorIDs = t.ConnectorIds
			in.Message = &ChatMessageInput{
				Body:              t.Instructions,
				suffix:            scheduledPromptNote,
				freshContext:      true,
				skipFirstTurnNote: true,
			}
		}
		chat, triggerMsg, err := s.startChatWithMessage(ctx, q, t.WorkspaceID, t.UserID, in)
		if err != nil {
			return err
		}
		var workflowRun *uuid.UUID
		if t.Kind == "workflow" {
			wf, err := s.StartWorkflow(ctx, t.WorkspaceID, t.UserID, chat.ID, WorkflowStart{WorkflowID: *t.WorkflowID, Input: t.Instructions})
			if err != nil {
				return err
			}
			workflowRun = &wf.ID
		}
		var triggerMsgID *uuid.UUID
		if triggerMsg != nil {
			triggerMsgID = &triggerMsg.ID
		}
		return q.AttachScheduledRun(ctx, store.AttachScheduledRunParams{
			ID:               run.ID,
			ChatID:           &chat.ID,
			WorkflowRunID:    workflowRun,
			TriggerMessageID: triggerMsgID,
			FreshContext:     true,
		})
	})
}

func (s *Service) launchPersistentPromptScheduled(ctx context.Context, q *store.Queries, t store.ScheduledTask, run store.ScheduledTaskRun, projectKey string, spaceID *uuid.UUID) error {
	var chat store.ChatSession
	var found bool
	if t.ChatID != nil {
		if existing, err := q.LockChatSession(ctx, store.LockChatSessionParams{ID: *t.ChatID, WorkspaceID: t.WorkspaceID}); err == nil && existing.CreatedBy == t.UserID {
			chat = existing
			found = true
		} else if err != nil && !errors.Is(err, pgx.ErrNoRows) {
			return err
		}
	}
	msgIn := ChatMessageInput{
		Body:              t.Instructions,
		suffix:            scheduledPromptNote,
		freshContext:      t.FreshContextPerRun,
		skipFirstTurnNote: true,
	}
	if !found {
		var triggerMsg *store.ChatMessage
		var err error
		chat, triggerMsg, err = s.startChatWithMessage(ctx, q, t.WorkspaceID, t.UserID, ChatInput{
			Project:      projectKey,
			SpaceID:      spaceID,
			Title:        t.Name,
			PersonaID:    t.PersonaID,
			ConnectorIDs: t.ConnectorIds,
			Hidden:       false,
			Message:      &msgIn,
		})
		if err != nil {
			return err
		}
		if _, err := q.SetScheduledTaskChat(ctx, store.SetScheduledTaskChatParams{ID: t.ID, ChatID: &chat.ID}); err != nil {
			return err
		}
		var triggerMsgID *uuid.UUID
		if triggerMsg != nil {
			triggerMsgID = &triggerMsg.ID
		}
		return q.AttachScheduledRun(ctx, store.AttachScheduledRunParams{
			ID:               run.ID,
			ChatID:           &chat.ID,
			TriggerMessageID: triggerMsgID,
			FreshContext:     t.FreshContextPerRun,
		})
	}
	if chat.State == "running" {
		return apperr.Conflict("the scheduled conversation is currently busy")
	}
	var err error
	if chat.Archived {
		if chat, err = q.UnarchiveChatSession(ctx, chat.ID); err != nil {
			return err
		}
	}
	if chat.Hidden {
		if chat, err = q.UnhideChatSession(ctx, chat.ID); err != nil {
			return err
		}
	}
	if !slices.Equal(chat.ConnectorIds, t.ConnectorIds) {
		if chat, err = q.SetChatConnectors(ctx, store.SetChatConnectorsParams{ID: chat.ID, ConnectorIds: t.ConnectorIds}); err != nil {
			return err
		}
	}
	// If continuous context is enabled but the previous run ended terminally (e.g. failed),
	// detach it so the next turn starts cleanly instead of conflicting on run.State != waiting.
	if !t.FreshContextPerRun && chat.CurrentRunID != nil {
		if prevRun, rerr := q.LockRun(ctx, *chat.CurrentRunID); rerr == nil && slices.Contains(Terminal, prevRun.State) {
			if chat, err = endChatSegment(ctx, q, chat, "Scheduled run resumed after ended segment."); err != nil {
				return err
			}
		} else if rerr != nil && !errors.Is(rerr, pgx.ErrNoRows) {
			return rerr
		}
	}
	chat, triggerMsg, err := postChatMessageWithRollover(ctx, q, s.ChatCatalog(), chat, msgIn, s.HandoffChars, s.RolloverContextTokens)
	if err != nil {
		return err
	}
	return q.AttachScheduledRun(ctx, store.AttachScheduledRunParams{
		ID:               run.ID,
		ChatID:           &chat.ID,
		TriggerMessageID: &triggerMsg.ID,
		FreshContext:     t.FreshContextPerRun,
	})
}

func (s *Service) startScheduled(ctx context.Context, t store.ScheduledTask, run store.ScheduledTaskRun) {
	q := store.New(s.Pool)
	if t.Kind == "custom_app" {
		s.runCustomAppScheduled(ctx, q, t, run)
		return
	}
	if err := s.launchScheduled(ctx, t, run); err != nil {
		slog.Warn("scheduled task didn't start", "task", t.ID, "err", err)
		_ = q.FinishScheduledRun(context.WithoutCancel(ctx), store.FinishScheduledRunParams{ID: run.ID, State: "failed", Error: "It couldn't start: " + err.Error()})
	}
}

func (s *Service) runCustomAppScheduled(ctx context.Context, q *store.Queries, t store.ScheduledTask, run store.ScheduledTaskRun) {
	finish := func(state, summary, msg string) {
		_ = q.FinishScheduledRun(context.WithoutCancel(ctx), store.FinishScheduledRunParams{
			ID:         run.ID,
			State:      state,
			Summary:    summary,
			Error:      msg,
			CostMicros: 0,
		})
	}
	if t.CustomAppID == nil || strings.TrimSpace(t.CustomAppTool) == "" {
		finish("failed", "", "Custom app or tool is not configured.")
		return
	}
	app, err := s.customApps().GetMCPServerByID(ctx, t.WorkspaceID, t.UserID, *t.CustomAppID)
	if err != nil {
		finish("failed", "", "Custom app unavailable: "+err.Error())
		return
	}
	if strings.TrimSpace(app.BundleMCPJS) == "" {
		finish("failed", "", fmt.Sprintf("Custom app %q has no MCP server.", app.Slug))
		return
	}
	args := map[string]any{}
	if len(t.CustomAppArgs) > 0 {
		if err := json.Unmarshal(t.CustomAppArgs, &args); err != nil {
			finish("failed", "", "Invalid tool arguments JSON: "+err.Error())
			return
		}
	}
	timeout := maxScheduledCustomAppTimeout
	if t.MaxMinutes != nil && *t.MaxMinutes > 0 {
		timeout = min(time.Duration(*t.MaxMinutes)*time.Minute, maxScheduledCustomAppTimeout)
	}
	tctx, cancel := context.WithTimeout(ctx, timeout)
	defer cancel()
	res, err := s.customApps().CallMCPTool(tctx, app, t.CustomAppTool, args, customapps.MCPCallContext{
		Interactive: false,
		Q:           q,
	})
	if err != nil {
		slog.Warn("scheduled custom app tool failed", "task", t.ID, "app", app.Slug, "tool", t.CustomAppTool, "err", err)
		finish("failed", "", err.Error())
		return
	}
	finish("done", formatScheduledToolSummary(res), "")
}

func formatScheduledToolSummary(res any) string {
	if res == nil {
		return "Completed."
	}
	var raw string
	if s, ok := res.(string); ok {
		raw = strings.TrimSpace(s)
	} else if b, err := json.Marshal(res); err == nil {
		raw = string(b)
	}
	if raw == "" {
		return "Completed."
	}
	if runes := []rune(raw); len(runes) > maxScheduledToolSummaryRunes {
		return string(runes[:maxScheduledToolSummaryRunes-1]) + "…"
	}
	return raw
}

// RunScheduledTaskNow starts a task outside its schedule, leaving the schedule alone.
func (s *Service) RunScheduledTaskNow(ctx context.Context, ws, user, id uuid.UUID) error {
	var t store.ScheduledTask
	var run store.ScheduledTaskRun
	err := s.tx(ctx, func(q *store.Queries) error {
		var err error
		if t, err = q.GetScheduledTask(ctx, store.GetScheduledTaskParams{ID: id, WorkspaceID: ws, UserID: user}); errors.Is(err, pgx.ErrNoRows) {
			return apperr.ErrNotFound
		} else if err != nil {
			return err
		}
		busy, err := q.HasActiveScheduledRun(ctx, id)
		if err != nil {
			return err
		}
		if busy {
			return apperr.Conflict("this task is already running")
		}
		run, err = q.CreateScheduledRun(ctx, store.CreateScheduledRunParams{TaskID: id, Trigger: scheduledTriggerManual})
		return err
	})
	if err != nil {
		return err
	}
	s.startScheduled(ctx, t, run)
	return nil
}

// RunDueScheduled starts every task that has come due. Each is claimed once
// and moved past now, so downtime costs one catch-up run however many times
// were missed. A task still running skips this turn instead of stacking.
func (s *Service) RunDueScheduled(ctx context.Context) error {
	for ctx.Err() == nil {
		var t store.ScheduledTask
		var run *store.ScheduledTaskRun
		err := s.tx(ctx, func(q *store.Queries) error {
			var err error
			if t, err = q.NextDueScheduledTask(ctx); err != nil {
				return err
			}
			now := time.Now()
			late := t.NextRunAt != nil && now.Sub(*t.NextRunAt) > scheduledLateAfter
			sc := Schedule{Frequency: t.Frequency, Weekdays: t.Weekdays, MonthDay: t.MonthDay, AtTime: t.AtTime, Timezone: t.Timezone, Cron: t.Cron}
			next, err := sc.Next(now)
			if err != nil {
				// Can't be scheduled any more (say, a removed time zone): stop trying.
				return q.AdvanceScheduledTask(ctx, store.AdvanceScheduledTaskParams{ID: t.ID})
			}
			if err := q.AdvanceScheduledTask(ctx, store.AdvanceScheduledTaskParams{ID: t.ID, NextRunAt: &next}); err != nil {
				return err
			}
			busy, err := q.HasActiveScheduledRun(ctx, t.ID)
			if err != nil || busy {
				return err
			}
			trigger := scheduledTriggerSchedule
			if late {
				trigger = scheduledTriggerCatchUp
			}
			r, err := q.CreateScheduledRun(ctx, store.CreateScheduledRunParams{TaskID: t.ID, Trigger: trigger})
			run = &r
			return err
		})
		if errors.Is(err, pgx.ErrNoRows) {
			return nil
		}
		if err != nil {
			return err
		}
		if run != nil {
			s.startScheduled(ctx, t, *run)
		}
	}
	return ctx.Err()
}

// SettleScheduled records runs that ended and stops any over its limits. Time
// spent waiting on the person's approval doesn't count against a run's minutes.
func (s *Service) SettleScheduled(ctx context.Context) error {
	q := store.New(s.Pool)
	active, err := q.ActiveScheduledRuns(ctx)
	if err != nil {
		return err
	}
	for _, r := range active {
		if err := s.settleScheduled(ctx, q, r); err != nil && ctx.Err() == nil {
			slog.Warn("settle scheduled run", "run", r.ID, "err", err)
		}
	}
	return nil
}

func (s *Service) settleScheduled(ctx context.Context, q *store.Queries, r store.ActiveScheduledRunsRow) error {
	finish := func(state, summary, msg string, cost int64) error {
		return q.FinishScheduledRun(ctx, store.FinishScheduledRunParams{ID: r.ID, State: state, Summary: summary, Error: msg, CostMicros: cost})
	}
	if r.Kind == "custom_app" {
		timeout := maxScheduledCustomAppTimeout
		if r.MaxMinutes != nil && *r.MaxMinutes > 0 {
			timeout = min(time.Duration(*r.MaxMinutes)*time.Minute, maxScheduledCustomAppTimeout)
		}
		grace := max(timeout+time.Minute, scheduledStartGrace)
		if time.Since(r.StartedAt) > grace {
			return finish("failed", "", "It stopped before finishing.", 0)
		}
		return nil
	}
	if r.ChatID == nil {
		if time.Since(r.StartedAt) > scheduledStartGrace {
			return finish("failed", "", "It never started.", 0)
		}
		return nil
	}
	if r.WorkflowRunID != nil {
		wf, err := q.GetWorkflowRunByID(ctx, *r.WorkflowRunID)
		if err != nil {
			return err
		}
		switch wf.State {
		case "done":
			return finish("done", "The workflow finished.", "", 0)
		case "failed", "stopped":
			return finish("failed", "", firstNonEmpty(wf.Error, "The workflow stopped."), 0)
		case "waiting":
			return q.SetScheduledRunState(ctx, store.SetScheduledRunStateParams{ID: r.ID, State: "waiting"})
		}
		return q.SetScheduledRunState(ctx, store.SetScheduledRunStateParams{ID: r.ID, State: "running"})
	}
	chat, err := q.GetChatSession(ctx, store.GetChatSessionParams{ID: *r.ChatID, WorkspaceID: r.WorkspaceID})
	if errors.Is(err, pgx.ErrNoRows) {
		return finish("failed", "", "Its conversation was deleted.", 0)
	}
	if err != nil {
		return err
	}
	var cost int64
	if chat.CurrentRunID != nil {
		run, err := q.GetRun(ctx, store.GetRunParams{ID: *chat.CurrentRunID, WorkspaceID: r.WorkspaceID})
		if err != nil {
			return err
		}
		cost = run.CostUsdMicros
	}
	// If this run is anchored to a trigger message and the assistant already replied to it
	// (even if the person immediately sent a follow-up that set chat.State back to running),
	// settle this scheduled run cleanly against its own reply.
	if r.TriggerMessageID != nil {
		reply, rerr := q.LastAssistantReplyAfterMessage(ctx, store.LastAssistantReplyAfterMessageParams{
			SessionID:        chat.ID,
			TriggerMessageID: *r.TriggerMessageID,
		})
		if rerr == nil {
			replyCost := cost
			if !r.FreshContext && len(reply.Usage) > 0 {
				var u struct {
					CostUSD float64 `json:"cost_usd"`
				}
				if json.Unmarshal(reply.Usage, &u) == nil && u.CostUSD > 0 {
					replyCost = int64(math.Round(u.CostUSD * 1e6))
				}
			}
			return finish("done", reply.BodyMd, "", replyCost)
		} else if !errors.Is(rerr, pgx.ErrNoRows) {
			return rerr
		}
	}
	switch chat.State {
	case "failed":
		return finish("failed", "", "The reply failed. Open the conversation for details.", cost)
	case "idle":
		if r.TriggerMessageID != nil {
			return finish("failed", "", "It ended without a result.", cost)
		}
		body, err := q.LastAssistantBody(ctx, chat.ID)
		if errors.Is(err, pgx.ErrNoRows) {
			return finish("failed", "", "It ended without a result.", cost)
		}
		if err != nil {
			return err
		}
		return finish("done", body, "", cost)
	}
	waiting, err := q.HasPendingConnectorApproval(ctx, chat.ID)
	if err != nil {
		return err
	}
	if !waiting {
		if waiting, err = q.HasPendingUserSecretApproval(ctx, chat.ID); err != nil {
			return err
		}
	}
	if waiting {
		return q.SetScheduledRunState(ctx, store.SetScheduledRunStateParams{ID: r.ID, State: "waiting"})
	}
	if err := q.SetScheduledRunState(ctx, store.SetScheduledRunStateParams{ID: r.ID, State: "running"}); err != nil {
		return err
	}
	limit := ""
	if r.MaxMinutes != nil && time.Since(r.StartedAt) > time.Duration(*r.MaxMinutes)*time.Minute {
		limit = "It reached its time limit and was stopped."
	} else if r.MaxCostMicros != nil && cost > *r.MaxCostMicros {
		limit = "It reached its cost limit and was stopped."
	}
	if limit == "" {
		return nil
	}
	if _, err := s.CancelChat(ctx, r.WorkspaceID, r.UserID, chat.ID); err != nil {
		return err
	}
	return finish("failed", "", limit, cost)
}

func firstNonEmpty(a, b string) string {
	if a != "" {
		return a
	}
	return b
}
