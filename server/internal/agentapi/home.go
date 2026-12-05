package agentapi

import (
	"context"
	"strings"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/agents"
	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/home"
	"github.com/liamphmurphy/vesper/server/internal/store"
)

type listHomeFeedIn struct {
	Lens string `json:"lens,omitempty" jsonschema:"Optional Home lens filter: all (default), personal, or engineering"`
}

type postHomeCardIn struct {
	SourceID    string            `json:"source_id,omitempty" jsonschema:"Optional stable key so repeated runs update the same card instead of duplicating"`
	Category    string            `json:"category,omitempty" jsonschema:"Lens category: personal, engineering, or general (default general)"`
	Kind        string            `json:"kind,omitempty" jsonschema:"Native SwiftUI layout: metric, list, timeline, alert, or checklist"`
	Title       string            `json:"title" jsonschema:"Short card title (<= 160 chars)"`
	Subtitle    string            `json:"subtitle,omitempty" jsonschema:"Supporting detail (<= 320 chars)"`
	MetricValue string            `json:"metric_value,omitempty" jsonschema:"Primary stat value for metric cards (e.g. '$2,000' or '94.2%')"`
	MetricDelta string            `json:"metric_delta,omitempty" jsonschema:"Delta or trend note (e.g. '+3.1% vs last week')"`
	Items       []home.CardItem   `json:"items,omitempty" jsonschema:"Up to 8 list/checklist/timeline items"`
	Sparkline   []float64         `json:"sparkline,omitempty" jsonschema:"Up to 24 numeric points for an inline native SwiftUI sparkline"`
	Accent      string            `json:"accent,omitempty" jsonschema:"Optional accent color hint: accent, green, blue, amber, orange, pink, teal, red"`
	Href        string            `json:"href,omitempty" jsonschema:"Optional internal Vesper path starting with / (e.g. /knowledge/..., /apps/..., /chat/...)"`
	Actions     []home.CardAction `json:"actions,omitempty" jsonschema:"Up to 3 quick-action buttons with label and internal href"`
	Views       []home.CardView   `json:"views,omitempty" jsonschema:"Optional 2-5 toggleable sub-views (e.g. Net Worth / Budget Health) rendered as a segmented pill inside the card"`
	Priority    int               `json:"priority,omitempty" jsonschema:"Sort priority 0-100 (default 50)"`
	TTLHours    *float64          `json:"ttl_hours,omitempty" jsonschema:"Hours until card auto-expires from Home (default 24h; keeps Home clean)"`
}

type dismissHomeCardIn struct {
	ID string `json:"id" jsonschema:"UUID of the stored Home card to dismiss"`
}

func resolveHomeCallerUser(ctx context.Context, d Deps, c agents.Caller) (uuid.UUID, uuid.UUID, string, error) {
	if c.RunID == nil {
		return uuid.Nil, uuid.Nil, "", apperr.Conflict("home tools require an active user chat context")
	}
	chat, err := d.Q.ChatSessionForRun(ctx, c.RunID)
	if err != nil {
		return uuid.Nil, uuid.Nil, "", err
	}
	label := strings.TrimSpace(c.Agent.Name)
	if chat.PersonaID != nil {
		if p, perr := d.Q.GetPersona(ctx, store.GetPersonaParams{
			ID:          *chat.PersonaID,
			WorkspaceID: chat.WorkspaceID,
		}); perr == nil && strings.TrimSpace(p.Name) != "" {
			label = strings.TrimSpace(p.Name)
		}
	}
	if label == "" {
		label = "Persona"
	}
	return chat.WorkspaceID, chat.CreatedBy, label, nil
}

func listHomeFeedTool(ctx context.Context, d Deps, c agents.Caller, in listHomeFeedIn) (any, error) {
	if d.Home == nil {
		return nil, apperr.Conflict("home feed is unavailable")
	}
	wsID, userID, _, err := resolveHomeCallerUser(ctx, d, c)
	if err != nil {
		return nil, err
	}
	lens := home.NormalizeLens(in.Lens)
	cards, apps, err := d.Home.ListCards(ctx, wsID, userID, lens)
	if err != nil {
		return nil, err
	}
	return map[string]any{
		"lens":      lens,
		"cards":     cards,
		"home_apps": apps,
	}, nil
}

func postHomeCardTool(ctx context.Context, d Deps, c agents.Caller, in postHomeCardIn) (any, error) {
	if d.Home == nil {
		return nil, apperr.Conflict("home feed is unavailable")
	}
	wsID, userID, personaName, err := resolveHomeCallerUser(ctx, d, c)
	if err != nil {
		return nil, err
	}
	card, err := d.Home.PostCard(ctx, wsID, userID, home.PostCardInput{
		Source:      "persona",
		SourceID:    in.SourceID,
		SourceLabel: personaName,
		Category:    in.Category,
		Kind:        in.Kind,
		Title:       in.Title,
		Subtitle:    in.Subtitle,
		MetricValue: in.MetricValue,
		MetricDelta: in.MetricDelta,
		Items:       in.Items,
		Sparkline:   in.Sparkline,
		Accent:      in.Accent,
		Href:        in.Href,
		Actions:     in.Actions,
		Views:       in.Views,
		Priority:    in.Priority,
		TTLHours:    in.TTLHours,
	})
	if err != nil {
		return nil, err
	}
	return map[string]any{"card": card}, nil
}

func dismissHomeCardTool(ctx context.Context, d Deps, c agents.Caller, in dismissHomeCardIn) (any, error) {
	if d.Home == nil {
		return nil, apperr.Conflict("home feed is unavailable")
	}
	wsID, userID, _, err := resolveHomeCallerUser(ctx, d, c)
	if err != nil {
		return nil, err
	}
	cardID, err := uuid.Parse(strings.TrimSpace(in.ID))
	if err != nil {
		return nil, apperr.Invalid("id", "invalid home card id")
	}
	if err := d.Home.DismissCard(ctx, wsID, userID, cardID); err != nil {
		return nil, err
	}
	return map[string]any{"dismissed": true, "id": cardID.String()}, nil
}
