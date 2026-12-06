package agentapi

import (
	"context"
	"strings"
	"time"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/agents"
	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/runs"
	"github.com/liamphmurphy/vesper/server/internal/store"
)

// The person's Inbox from a chat: a persona can inspect what needs the person
// (list_inbox) and mark open items read/done when asked (clear_inbox), while
// actual approvals, push requests, and Knowledge review decisions stay on the
// person's own cards.

const (
	listInboxDefault = 30
	listInboxMax     = 100
	clearInboxMax    = 500
)

type ListInboxIn struct {
	Project         string `json:"project,omitempty" jsonschema:"Only items in this project key, e.g. PAY"`
	SpaceID         string `json:"space_id,omitempty" jsonschema:"Only items belonging to this Space UUID"`
	Kind            string `json:"kind,omitempty" jsonschema:"Only one kind, e.g. approval, question, review, blocked, mockup, suggestion, scheduled, workflow_gate, budget_paused, space_memory_proposal, or skill_proposal"`
	IncludeResolved bool   `json:"include_resolved,omitempty" jsonschema:"Also list items already decided or done"`
	Limit           int    `json:"limit,omitempty" jsonschema:"Up to 100, default 30"`
}

type inboxItem struct {
	ID       string `json:"id"`
	Kind     string `json:"kind"`
	NeedsYou bool   `json:"needs_you"`
	Title    string `json:"title"`
	Summary  string `json:"summary,omitempty"`
	Href     string `json:"href"`
	Project  string `json:"project,omitempty"`
	Ticket   string `json:"ticket,omitempty"`
	Agent    string `json:"agent,omitempty"`
	ChatID   string `json:"chat_id,omitempty"`
	SpaceID  string `json:"space_id,omitempty"`
	At       string `json:"at"`
	Read     bool   `json:"read"`
	Resolved bool   `json:"resolved,omitempty"`
}

func listInbox(ctx context.Context, d Deps, c agents.Caller, in ListInboxIn) (any, error) {
	s, err := personChatScope(ctx, d, c, "list_inbox")
	if err != nil {
		return nil, err
	}
	if in.Limit > listInboxMax {
		return nil, apperr.Invalid("limit", "at most %d", listInboxMax)
	}
	if in.Limit <= 0 {
		in.Limit = listInboxDefault
	}
	arg := store.ListInboxParams{WorkspaceID: c.Agent.WorkspaceID, UserID: s.UserID}
	if key := strings.ToUpper(strings.TrimSpace(in.Project)); key != "" {
		if _, err := projectFilter(ctx, d, c.Agent.WorkspaceID, key); err != nil {
			return nil, err
		}
		arg.Project = &key
	}
	if rawSpace := strings.TrimSpace(in.SpaceID); rawSpace != "" {
		spID, err := uuid.Parse(rawSpace)
		if err != nil {
			return nil, apperr.Invalid("space_id", "must be a valid UUID")
		}
		arg.SpaceID = &spID
	}
	rows, err := d.Q.ListInbox(ctx, arg)
	if err != nil {
		return nil, err
	}
	kind := strings.ToLower(strings.TrimSpace(in.Kind))
	out := []inboxItem{}
	unread := 0
	for _, r := range rows {
		unread = int(r.UnreadCount)
		if ((r.Resolved || r.Read) && !in.IncludeResolved) || (kind != "" && r.Kind != kind) {
			continue
		}
		if len(out) == in.Limit {
			break
		}
		item := inboxItem{
			ID: r.ID, Kind: r.Kind, NeedsYou: runs.InboxNeedsYou(r.Kind, r.Summary),
			Title: r.Title, Summary: r.Summary, Href: r.Href, Project: r.Project, Ticket: r.TicketKey,
			Agent: r.AgentHandle, At: r.CreatedAt.Format(time.RFC3339), Read: r.Read, Resolved: r.Resolved,
		}
		if r.ChatID != nil {
			item.ChatID = r.ChatID.String()
		}
		if r.SpaceID != nil {
			item.SpaceID = r.SpaceID.String()
		}
		out = append(out, item)
	}
	return map[string]any{"items": out, "unread": unread, "href": "/inbox"}, nil
}

type ClearInboxIn struct {
	Scope   string   `json:"scope,omitempty" jsonschema:"Which open items to mark read when ids is omitted: needs_you, updates, or all (default needs_you)"`
	Project string   `json:"project,omitempty" jsonschema:"Only clear items in this project key, e.g. PAY"`
	SpaceID string   `json:"space_id,omitempty" jsonschema:"Only clear items belonging to this Space UUID"`
	IDs     []string `json:"ids,omitempty" jsonschema:"Optional explicit inbox item IDs from list_inbox to mark read/done (up to 500)"`
}

func clearInbox(ctx context.Context, d Deps, c agents.Caller, in ClearInboxIn) (any, error) {
	s, err := personChatScope(ctx, d, c, "clear_inbox")
	if err != nil {
		return nil, err
	}
	var ids []string
	if len(in.IDs) > 0 {
		if len(in.IDs) > clearInboxMax {
			return nil, apperr.Invalid("ids", "at most %d item ids", clearInboxMax)
		}
		seen := make(map[string]struct{}, len(in.IDs))
		ids = make([]string, 0, len(in.IDs))
		for _, raw := range in.IDs {
			id := strings.TrimSpace(raw)
			if len(id) == 0 || len(id) > 200 {
				return nil, apperr.Invalid("ids", "invalid item id")
			}
			if _, dup := seen[id]; dup {
				continue
			}
			seen[id] = struct{}{}
			ids = append(ids, id)
		}
	} else {
		scope := strings.ToLower(strings.TrimSpace(in.Scope))
		if scope == "" {
			scope = "needs_you"
		}
		switch scope {
		case "all", "needs_you", "updates":
		default:
			return nil, apperr.Invalid("scope", "must be needs_you, updates, or all")
		}
		arg := store.ListInboxParams{WorkspaceID: c.Agent.WorkspaceID, UserID: s.UserID}
		if key := strings.ToUpper(strings.TrimSpace(in.Project)); key != "" {
			if _, err := projectFilter(ctx, d, c.Agent.WorkspaceID, key); err != nil {
				return nil, err
			}
			arg.Project = &key
		}
		if rawSpace := strings.TrimSpace(in.SpaceID); rawSpace != "" {
			spID, err := uuid.Parse(rawSpace)
			if err != nil {
				return nil, apperr.Invalid("space_id", "must be a valid UUID")
			}
			arg.SpaceID = &spID
		}
		rows, err := d.Q.ListInbox(ctx, arg)
		if err != nil {
			return nil, err
		}
		ids = make([]string, 0, len(rows))
		for _, r := range rows {
			if r.Resolved || r.Read {
				continue
			}
			needsYou := runs.InboxNeedsYou(r.Kind, r.Summary)
			if scope == "needs_you" && !needsYou {
				continue
			}
			if scope == "updates" && needsYou {
				continue
			}
			ids = append(ids, r.ID)
		}
	}
	if len(ids) == 0 {
		return map[string]any{"cleared_count": 0, "cleared_ids": []string{}}, nil
	}
	if err := d.Q.ReadInboxItems(ctx, store.ReadInboxItemsParams{UserID: s.UserID, ItemIds: ids}); err != nil {
		return nil, err
	}
	return map[string]any{"cleared_count": len(ids), "cleared_ids": ids}, nil
}
