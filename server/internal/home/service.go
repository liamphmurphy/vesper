// Package home powers Vesper's native Home Screen (/home), consolidating
// deterministic daily briefings, Waiting-for-you summaries, Today's calendar
// and reminders, active coding runs, Custom App declarative native cards, and
// ephemeral Persona MCP cards filtered by activity-adaptive lenses.
package home

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"sort"
	"strings"
	"time"
	"unicode/utf8"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"
	"github.com/jackc/pgx/v5/pgxpool"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/calendar"
	"github.com/liamphmurphy/vesper/server/internal/customapps"
	"github.com/liamphmurphy/vesper/server/internal/mail"
	"github.com/liamphmurphy/vesper/server/internal/store"
)

const (
	LensAll         = "all"
	LensPersonal    = "personal"
	LensEngineering = "engineering"
)

// NormalizeLens coerces an arbitrary query parameter into one of all|personal|engineering.
func NormalizeLens(raw string) string {
	switch strings.ToLower(strings.TrimSpace(raw)) {
	case LensPersonal:
		return LensPersonal
	case LensEngineering:
		return LensEngineering
	default:
		return LensAll
	}
}

// Service aggregates local Postgres state for /api/v1/home/* and Persona MCP tools.
type Service struct {
	Pool       *pgxpool.Pool
	Q          *store.Queries
	CustomApps *customapps.Service
	Calendar   *calendar.Service
	Mail       *mail.Service
}

// CardItem is a single row inside a native Home card (list, checklist, timeline).
type CardItem struct {
	Label  string `json:"label"`
	Detail string `json:"detail,omitempty"`
	Done   *bool  `json:"done,omitempty"`
	Tone   string `json:"tone,omitempty"`
	Href   string `json:"href,omitempty"`
}

// CardAction is an optional native button on a Home card.
type CardAction struct {
	Label string `json:"label"`
	Href  string `json:"href,omitempty"`
	Kind  string `json:"kind,omitempty"`
}

// CardView is one toggleable sub-view inside a native Home card (e.g. Net Worth vs Budget Health).
type CardView struct {
	ID          string       `json:"id,omitempty"`
	Label       string       `json:"label"`
	Kind        string       `json:"kind,omitempty"`
	Title       string       `json:"title,omitempty"`
	Subtitle    string       `json:"subtitle,omitempty"`
	MetricValue string       `json:"metric_value,omitempty"`
	MetricDelta string       `json:"metric_delta,omitempty"`
	Items       []CardItem   `json:"items,omitempty"`
	Sparkline   []float64    `json:"sparkline,omitempty"`
	Accent      string       `json:"accent,omitempty"`
	Href        string       `json:"href,omitempty"`
	Actions     []CardAction `json:"actions,omitempty"`
}

// Card is the unified native SwiftUI card representation for both stored
// home_cards (Persona MCP / pushed Custom App cards) and live-evaluated
// Custom App manifest.home_feed cards.
type Card struct {
	ID          string       `json:"id"`
	Source      string       `json:"source"` // "persona" | "custom_app" | "system"
	SourceID    string       `json:"source_id,omitempty"`
	SourceLabel string       `json:"source_label"`
	SourceSlug  string       `json:"source_slug,omitempty"`
	Category    string       `json:"category"` // "personal" | "engineering" | "general"
	Kind        string       `json:"kind"`     // "metric" | "list" | "timeline" | "alert" | "checklist"
	Title       string       `json:"title"`
	Subtitle    string       `json:"subtitle,omitempty"`
	MetricValue string       `json:"metric_value,omitempty"`
	MetricDelta string       `json:"metric_delta,omitempty"`
	Items       []CardItem   `json:"items,omitempty"`
	Sparkline   []float64    `json:"sparkline,omitempty"`
	Accent      string       `json:"accent,omitempty"`
	Href        string       `json:"href,omitempty"`
	Actions     []CardAction `json:"actions,omitempty"`
	Views       []CardView   `json:"views,omitempty"`
	Priority    int          `json:"priority"`
	Dismissible bool         `json:"dismissible"`
	ExpiresAt   *time.Time   `json:"expires_at,omitempty"`
	CreatedAt   time.Time    `json:"created_at"`
	UpdatedAt   time.Time    `json:"updated_at"`
}

// PostCardInput creates or updates an ephemeral native card on Home.
type PostCardInput struct {
	Source      string       `json:"source,omitempty"`
	SourceID    string       `json:"source_id,omitempty"`
	SourceLabel string       `json:"source_label,omitempty"`
	SourceSlug  string       `json:"source_slug,omitempty"`
	Category    string       `json:"category,omitempty"`
	Kind        string       `json:"kind,omitempty"`
	Title       string       `json:"title"`
	Subtitle    string       `json:"subtitle,omitempty"`
	MetricValue string       `json:"metric_value,omitempty"`
	MetricDelta string       `json:"metric_delta,omitempty"`
	Items       []CardItem   `json:"items,omitempty"`
	Sparkline   []float64    `json:"sparkline,omitempty"`
	Accent      string       `json:"accent,omitempty"`
	Href        string       `json:"href,omitempty"`
	Actions     []CardAction `json:"actions,omitempty"`
	Views       []CardView   `json:"views,omitempty"`
	Priority    int          `json:"priority,omitempty"`
	TTLHours    *float64     `json:"ttl_hours,omitempty"`
	ExpiresAt   *time.Time   `json:"expires_at,omitempty"`
}

type Greeting struct {
	DateKicker string `json:"date_kicker"`
	Headline   string `json:"headline"`
	Tail       string `json:"tail"`
	TailTone   string `json:"tail_tone"` // "neutral" | "accent" | "warning"
}

type FocusSummary struct {
	Active bool   `json:"active"`
	Name   string `json:"name,omitempty"`
}

type Counts struct {
	Approvals         int `json:"approvals"`
	MailFollowups     int `json:"mail_followups"`
	OverdueReminders  int `json:"overdue_reminders"`
	TodayReminders    int `json:"today_reminders"`
	KnowledgeReviews  int `json:"knowledge_reviews"`
	CalendarProposals int `json:"calendar_proposals"`
	ActiveRuns        int `json:"active_runs"`
	PendingPushes     int `json:"pending_pushes"`
	TotalWaiting      int `json:"total_waiting"`
}

type ActiveRun struct {
	ChatID               uuid.UUID `json:"chat_id"`
	Title                string    `json:"title"`
	Branch               string    `json:"branch,omitempty"`
	RepoURL              string    `json:"repo_url,omitempty"`
	PersonaName          string    `json:"persona_name,omitempty"`
	Harness              string    `json:"harness,omitempty"`
	State                string    `json:"state"`
	StepIntoRunAvailable bool      `json:"step_into_run_available"`
	UpdatedAt            time.Time `json:"updated_at"`
}

type PendingPush struct {
	ID        uuid.UUID `json:"id"`
	ChatID    uuid.UUID `json:"chat_id"`
	ChatTitle string    `json:"chat_title"`
	Title     string    `json:"title"`
	Branch    string    `json:"branch"`
	Draft     bool      `json:"draft"`
	PRNumber  *int32    `json:"pr_number,omitempty"`
	PRURL     *string   `json:"pr_url,omitempty"`
	CreatedAt time.Time `json:"created_at"`
}

type WaitingItem struct {
	ID          string `json:"id"`
	Kind        string `json:"kind"`     // "push_request" | "knowledge_review" | "reminder" | "mail_followup" | "calendar_proposal" | "inbox"
	Category    string `json:"category"` // "personal" | "engineering" | "general"
	Title       string `json:"title"`
	Subtitle    string `json:"subtitle"`
	Tone        string `json:"tone"` // "warning" | "danger" | "accent" | "info" | "neutral"
	Href        string `json:"href"`
	ActionLabel string `json:"action_label,omitempty"`
	ActionKind  string `json:"action_kind,omitempty"` // "open" | "complete_reminder"
	TargetID    string `json:"target_id,omitempty"`
}

type EventSummary struct {
	ID            uuid.UUID `json:"id"`
	Title         string    `json:"title"`
	StartAt       time.Time `json:"start_at"`
	EndAt         time.Time `json:"end_at"`
	AllDay        bool      `json:"all_day"`
	Location      string    `json:"location,omitempty"`
	CalendarName  string    `json:"calendar_name,omitempty"`
	CalendarColor string    `json:"calendar_color,omitempty"`
	IsNext        bool      `json:"is_next"`
}

type ReminderSummary struct {
	ID       uuid.UUID  `json:"id"`
	Title    string     `json:"title"`
	DueAt    *time.Time `json:"due_at,omitempty"`
	Overdue  bool       `json:"overdue"`
	ListName string     `json:"list_name,omitempty"`
	Priority int        `json:"priority"`
}

type RecentChat struct {
	ChatID      uuid.UUID `json:"chat_id"`
	Title       string    `json:"title"`
	PersonaName string    `json:"persona_name,omitempty"`
	RepoLabel   string    `json:"repo_label,omitempty"`
	UpdatedAt   time.Time `json:"updated_at"`
}

type HomeAppSummary struct {
	Slug     string `json:"slug"`
	Name     string `json:"name"`
	Category string `json:"category"`
	Accent   string `json:"accent,omitempty"`
	Href     string `json:"href"`
}

type Summary struct {
	Lens              string            `json:"lens"`
	GeneratedAt       time.Time         `json:"generated_at"`
	Greeting          Greeting          `json:"greeting"`
	Focus             FocusSummary      `json:"focus"`
	NextEvent         *EventSummary     `json:"next_event,omitempty"`
	Counts            Counts            `json:"counts"`
	ActiveRuns        []ActiveRun       `json:"active_runs"`
	PendingPushes     []PendingPush     `json:"pending_pushes"`
	WaitingItems      []WaitingItem     `json:"waiting_items"`
	TodayEvents       []EventSummary    `json:"today_events"`
	TodayReminders    []ReminderSummary `json:"today_reminders"`
	Cards             []Card            `json:"cards"`
	RecentCodingChats []RecentChat      `json:"recent_coding_chats"`
	HomeApps          []HomeAppSummary  `json:"home_apps"`
}

// PostCard inserts (or updates by source+source_id) an active native Home card.
func (s *Service) PostCard(ctx context.Context, ws, userID uuid.UUID, in PostCardInput) (Card, error) {
	if s == nil || s.Pool == nil {
		return Card{}, apperr.Conflict("home service not configured")
	}
	source := strings.ToLower(strings.TrimSpace(in.Source))
	if source == "" {
		source = "persona"
	}
	switch source {
	case "persona", "custom_app", "system":
	default:
		return Card{}, apperr.Invalid("source", "must be persona, custom_app, or system")
	}

	category := strings.ToLower(strings.TrimSpace(in.Category))
	if category == "" {
		category = "general"
	}
	switch category {
	case "personal", "engineering", "general":
	default:
		return Card{}, apperr.Invalid("category", "must be personal, engineering, or general")
	}

	kind := strings.ToLower(strings.TrimSpace(in.Kind))
	if kind == "" {
		if len(in.Items) > 0 {
			kind = "list"
		} else {
			kind = "metric"
		}
	}
	switch kind {
	case "metric", "list", "timeline", "alert", "checklist":
	default:
		return Card{}, apperr.Invalid("kind", "must be metric, list, timeline, alert, or checklist")
	}

	title := strings.TrimSpace(in.Title)
	if title == "" {
		return Card{}, apperr.Invalid("title", "title is required")
	}
	if utf8.RuneCountInString(title) > 160 {
		return Card{}, apperr.Invalid("title", "title exceeds 160 characters")
	}
	subtitle := strings.TrimSpace(in.Subtitle)
	if utf8.RuneCountInString(subtitle) > 320 {
		return Card{}, apperr.Invalid("subtitle", "subtitle exceeds 320 characters")
	}

	accent := strings.ToLower(strings.TrimSpace(in.Accent))
	if accent != "" {
		switch accent {
		case "accent", "green", "blue", "amber", "orange", "pink", "teal", "red":
		default:
			return Card{}, apperr.Invalid("accent", "invalid accent color")
		}
	}

	href := strings.TrimSpace(in.Href)
	if href != "" && !strings.HasPrefix(href, "/") {
		return Card{}, apperr.Invalid("href", "href must be an internal path starting with /")
	}

	priority := in.Priority
	if priority == 0 {
		priority = 50
	}
	if priority < 0 || priority > 100 {
		return Card{}, apperr.Invalid("priority", "priority must be between 0 and 100")
	}

	items := in.Items
	if len(items) > 8 {
		items = items[:8]
	}
	if items == nil {
		items = []CardItem{}
	}
	sparkline := in.Sparkline
	if len(sparkline) > 24 {
		sparkline = sparkline[len(sparkline)-24:]
	}
	if sparkline == nil {
		sparkline = []float64{}
	}
	actions := in.Actions
	if len(actions) > 3 {
		actions = actions[:3]
	}
	if actions == nil {
		actions = []CardAction{}
	}

	views, err := normalizeCardViews(in.Views)
	if err != nil {
		return Card{}, err
	}

	var expiresAt *time.Time
	if in.ExpiresAt != nil {
		t := in.ExpiresAt.UTC()
		expiresAt = &t
	} else if in.TTLHours != nil {
		if *in.TTLHours > 0 {
			t := time.Now().UTC().Add(time.Duration(*in.TTLHours * float64(time.Hour)))
			expiresAt = &t
		}
	} else if source == "persona" {
		// Default 24h TTL on persona-posted cards so Home stays fresh and never rots.
		t := time.Now().UTC().Add(24 * time.Hour)
		expiresAt = &t
	}

	itemsJSON, err := json.Marshal(items)
	if err != nil {
		return Card{}, err
	}
	sparkJSON, err := json.Marshal(sparkline)
	if err != nil {
		return Card{}, err
	}
	actionsJSON, err := json.Marshal(actions)
	if err != nil {
		return Card{}, err
	}
	viewsJSON, err := json.Marshal(views)
	if err != nil {
		return Card{}, err
	}

	sourceID := strings.TrimSpace(in.SourceID)
	sourceLabel := strings.TrimSpace(in.SourceLabel)
	sourceSlug := strings.TrimSpace(in.SourceSlug)

	// If a stable source_id is given, update the existing active card in place
	// rather than piling up duplicates across recurring runs.
	if sourceID != "" {
		var existingID uuid.UUID
		err := s.Pool.QueryRow(ctx, `
			SELECT id FROM home_cards
			WHERE workspace_id = $1 AND user_id = $2 AND source = $3 AND source_id = $4 AND dismissed_at IS NULL
			ORDER BY updated_at DESC LIMIT 1
		`, ws, userID, source, sourceID).Scan(&existingID)
		if err != nil && !errors.Is(err, pgx.ErrNoRows) {
			return Card{}, err
		}
		if err == nil {
			row := s.Pool.QueryRow(ctx, `
				UPDATE home_cards
				SET source_label = $2,
				    source_slug = $3,
				    category = $4,
				    kind = $5,
				    title = $6,
				    subtitle = $7,
				    metric_value = $8,
				    metric_delta = $9,
				    items_json = $10,
				    sparkline_json = $11,
				    accent = $12,
				    href = $13,
				    actions_json = $14,
				    views_json = $15,
				    priority = $16,
				    expires_at = $17,
				    updated_at = now()
				WHERE id = $1
				RETURNING id, source, source_id, source_label, source_slug, category, kind,
				          title, subtitle, metric_value, metric_delta, items_json, sparkline_json,
				          accent, href, actions_json, views_json, priority, expires_at, created_at, updated_at
			`, existingID, sourceLabel, sourceSlug, category, kind, title, subtitle,
				strings.TrimSpace(in.MetricValue), strings.TrimSpace(in.MetricDelta),
				itemsJSON, sparkJSON, accent, href, actionsJSON, viewsJSON, priority, expiresAt)
			return scanStoredCard(row)
		}
	}

	row := s.Pool.QueryRow(ctx, `
		INSERT INTO home_cards (
			workspace_id, user_id, source, source_id, source_label, source_slug,
			category, kind, title, subtitle, metric_value, metric_delta,
			items_json, sparkline_json, accent, href, actions_json, views_json, priority, expires_at
		) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18,$19,$20)
		RETURNING id, source, source_id, source_label, source_slug, category, kind,
		          title, subtitle, metric_value, metric_delta, items_json, sparkline_json,
		          accent, href, actions_json, views_json, priority, expires_at, created_at, updated_at
	`, ws, userID, source, sourceID, sourceLabel, sourceSlug,
		category, kind, title, subtitle, strings.TrimSpace(in.MetricValue), strings.TrimSpace(in.MetricDelta),
		itemsJSON, sparkJSON, accent, href, actionsJSON, viewsJSON, priority, expiresAt)
	return scanStoredCard(row)
}

func normalizeCardViews(in []CardView) ([]CardView, error) {
	if len(in) == 0 {
		return []CardView{}, nil
	}
	if len(in) > 5 {
		return nil, apperr.Invalid("views", "at most 5 views are supported per card")
	}
	seenIDs := make(map[string]struct{}, len(in))
	out := make([]CardView, 0, len(in))
	for i, v := range in {
		label := strings.TrimSpace(v.Label)
		if label == "" {
			return nil, apperr.Invalid("views", "views[%d].label is required", i)
		}
		if utf8.RuneCountInString(label) > 32 {
			return nil, apperr.Invalid("views", "views[%d].label exceeds 32 characters", i)
		}
		id := strings.TrimSpace(v.ID)
		if id == "" {
			id = slugifyViewID(label, i)
		}
		if utf8.RuneCountInString(id) > 48 {
			return nil, apperr.Invalid("views", "views[%d].id exceeds 48 characters", i)
		}
		if _, dup := seenIDs[id]; dup {
			return nil, apperr.Invalid("views", "views[%d].id %q is duplicated", i, id)
		}
		seenIDs[id] = struct{}{}

		vKind := strings.ToLower(strings.TrimSpace(v.Kind))
		if vKind != "" {
			switch vKind {
			case "metric", "list", "timeline", "alert", "checklist":
			default:
				return nil, apperr.Invalid("views", "views[%d].kind must be metric, list, timeline, alert, or checklist", i)
			}
		}
		vTitle := strings.TrimSpace(v.Title)
		if utf8.RuneCountInString(vTitle) > 160 {
			return nil, apperr.Invalid("views", "views[%d].title exceeds 160 characters", i)
		}
		vSubtitle := strings.TrimSpace(v.Subtitle)
		if utf8.RuneCountInString(vSubtitle) > 320 {
			return nil, apperr.Invalid("views", "views[%d].subtitle exceeds 320 characters", i)
		}
		vAccent := strings.ToLower(strings.TrimSpace(v.Accent))
		if vAccent != "" {
			switch vAccent {
			case "accent", "green", "blue", "amber", "orange", "pink", "teal", "red":
			default:
				return nil, apperr.Invalid("views", "views[%d].accent is invalid", i)
			}
		}
		vHref := strings.TrimSpace(v.Href)
		if vHref != "" && !strings.HasPrefix(vHref, "/") {
			return nil, apperr.Invalid("views", "views[%d].href must be an internal path starting with /", i)
		}
		vItems := v.Items
		if len(vItems) > 8 {
			vItems = vItems[:8]
		}
		vSpark := v.Sparkline
		if len(vSpark) > 24 {
			vSpark = vSpark[len(vSpark)-24:]
		}
		vActions := v.Actions
		if len(vActions) > 3 {
			vActions = vActions[:3]
		}
		out = append(out, CardView{
			ID:          id,
			Label:       label,
			Kind:        vKind,
			Title:       vTitle,
			Subtitle:    vSubtitle,
			MetricValue: strings.TrimSpace(v.MetricValue),
			MetricDelta: strings.TrimSpace(v.MetricDelta),
			Items:       vItems,
			Sparkline:   vSpark,
			Accent:      vAccent,
			Href:        vHref,
			Actions:     vActions,
		})
	}
	return out, nil
}

func slugifyViewID(label string, idx int) string {
	var b strings.Builder
	prevDash := false
	for _, r := range strings.ToLower(label) {
		switch {
		case (r >= 'a' && r <= 'z') || (r >= '0' && r <= '9'):
			b.WriteRune(r)
			prevDash = false
		case !prevDash && b.Len() > 0:
			b.WriteByte('-')
			prevDash = true
		}
	}
	out := strings.Trim(b.String(), "-")
	if out == "" {
		return fmt.Sprintf("view-%d", idx+1)
	}
	if len(out) > 48 {
		out = out[:48]
	}
	return out
}

// DismissCard marks a stored Home card dismissed so it no longer appears on /home.
func (s *Service) DismissCard(ctx context.Context, ws, userID, cardID uuid.UUID) error {
	if s == nil || s.Pool == nil {
		return apperr.Conflict("home service not configured")
	}
	tag, err := s.Pool.Exec(ctx, `
		UPDATE home_cards
		SET dismissed_at = now(), updated_at = now()
		WHERE id = $1 AND workspace_id = $2 AND user_id = $3 AND dismissed_at IS NULL
	`, cardID, ws, userID)
	if err != nil {
		return err
	}
	if tag.RowsAffected() == 0 {
		return apperr.ErrNotFound
	}
	return nil
}

// ListCards returns active (non-dismissed, non-expired) stored Home cards merged
// with live-evaluated Custom App manifest.home_feed cards, filtered by lens.
func (s *Service) ListCards(ctx context.Context, ws, userID uuid.UUID, lens string) ([]Card, []HomeAppSummary, error) {
	lens = NormalizeLens(lens)
	stored, err := s.listStoredCards(ctx, ws, userID)
	if err != nil {
		return nil, nil, err
	}

	var homeApps []HomeAppSummary
	liveBySlug := make(map[string]Card)
	if s.CustomApps != nil {
		appCards, enabledApps, err := s.CustomApps.EvaluateHomeFeed(ctx, ws, userID)
		if err != nil {
			return nil, nil, err
		}
		for _, app := range enabledApps {
			cat := "general"
			accent := ""
			if app.Manifest.HomeFeed != nil {
				if app.Manifest.HomeFeed.Category != "" {
					cat = app.Manifest.HomeFeed.Category
				}
				accent = app.Manifest.HomeFeed.Accent
			}
			homeApps = append(homeApps, HomeAppSummary{
				Slug:     app.Slug,
				Name:     app.Name,
				Category: cat,
				Accent:   accent,
				Href:     "/apps/" + app.Slug,
			})
		}
		for _, ac := range appCards {
			items := make([]CardItem, len(ac.Items))
			for i, it := range ac.Items {
				items[i] = CardItem{
					Label:  it.Label,
					Detail: it.Detail,
					Done:   it.Done,
					Tone:   it.Tone,
					Href:   it.Href,
				}
			}
			actions := make([]CardAction, len(ac.Actions))
			for i, a := range ac.Actions {
				actions[i] = CardAction{Label: a.Label, Href: a.Href, Kind: a.Kind}
			}
			var views []CardView
			if len(ac.Views) > 0 {
				views = make([]CardView, len(ac.Views))
				for i, v := range ac.Views {
					vItems := make([]CardItem, len(v.Items))
					for j, it := range v.Items {
						vItems[j] = CardItem{
							Label:  it.Label,
							Detail: it.Detail,
							Done:   it.Done,
							Tone:   it.Tone,
							Href:   it.Href,
						}
					}
					vActions := make([]CardAction, len(v.Actions))
					for j, a := range v.Actions {
						vActions[j] = CardAction{Label: a.Label, Href: a.Href, Kind: a.Kind}
					}
					views[i] = CardView{
						ID:          v.ID,
						Label:       v.Label,
						Kind:        v.Kind,
						Title:       v.Title,
						Subtitle:    v.Subtitle,
						MetricValue: v.MetricValue,
						MetricDelta: v.MetricDelta,
						Items:       vItems,
						Sparkline:   v.Sparkline,
						Accent:      v.Accent,
						Href:        v.Href,
						Actions:     vActions,
					}
				}
			}
			liveBySlug[ac.Slug] = Card{
				ID:          ac.ID,
				Source:      "custom_app",
				SourceID:    ac.AppID.String(),
				SourceLabel: ac.AppName,
				SourceSlug:  ac.Slug,
				Category:    ac.Category,
				Kind:        ac.Kind,
				Title:       ac.Title,
				Subtitle:    ac.Subtitle,
				MetricValue: ac.MetricValue,
				MetricDelta: ac.MetricDelta,
				Items:       items,
				Sparkline:   ac.Sparkline,
				Accent:      ac.Accent,
				Href:        ac.Href,
				Actions:     actions,
				Views:       views,
				Priority:    ac.Priority,
				Dismissible: false,
				CreatedAt:   ac.UpdatedAt,
				UpdatedAt:   ac.UpdatedAt,
			}
		}
	}

	merged := make([]Card, 0, len(stored)+len(liveBySlug))
	for _, c := range stored {
		if CategoryMatchesLens(c.Category, lens) {
			merged = append(merged, c)
		}
	}
	for _, c := range liveBySlug {
		if CategoryMatchesLens(c.Category, lens) {
			merged = append(merged, c)
		}
	}
	sort.SliceStable(merged, func(i, j int) bool {
		if merged[i].Priority != merged[j].Priority {
			return merged[i].Priority > merged[j].Priority
		}
		return merged[i].UpdatedAt.After(merged[j].UpdatedAt)
	})
	if homeApps == nil {
		homeApps = []HomeAppSummary{}
	}
	return merged, homeApps, nil
}

// CategoryMatchesLens decides whether a card/item category belongs in the given lens.
func CategoryMatchesLens(category, lens string) bool {
	lens = NormalizeLens(lens)
	if lens == LensAll {
		return true
	}
	category = strings.ToLower(strings.TrimSpace(category))
	if category == "" || category == "general" {
		return true
	}
	return category == lens
}

// Summary builds the full instant-paint /api/v1/home/summary payload from local Postgres.
func (s *Service) Summary(ctx context.Context, ws, userID uuid.UUID, userName, lens string, now time.Time) (Summary, error) {
	if s == nil || s.Pool == nil || s.Q == nil {
		return Summary{}, apperr.Conflict("home service not configured")
	}
	lens = NormalizeLens(lens)
	if now.IsZero() {
		now = time.Now()
	}

	out := Summary{
		Lens:              lens,
		GeneratedAt:       now.UTC(),
		ActiveRuns:        []ActiveRun{},
		PendingPushes:     []PendingPush{},
		WaitingItems:      []WaitingItem{},
		TodayEvents:       []EventSummary{},
		TodayReminders:    []ReminderSummary{},
		Cards:             []Card{},
		RecentCodingChats: []RecentChat{},
		HomeApps:          []HomeAppSummary{},
	}

	// 1. Active runs + recent coding chats
	activeRuns, recentChats, err := s.loadChats(ctx, ws, userID)
	if err != nil {
		return Summary{}, err
	}
	out.Counts.ActiveRuns = len(activeRuns)
	if lens != LensPersonal {
		out.ActiveRuns = activeRuns
		out.RecentCodingChats = recentChats
	}

	// 2. Pending PR push requests
	pushes, err := s.Q.ListPendingPushRequests(ctx, store.ListPendingPushRequestsParams{
		WorkspaceID: ws,
		UserID:      userID,
	})
	if err != nil {
		return Summary{}, err
	}
	out.Counts.PendingPushes = len(pushes)
	if lens != LensPersonal {
		for _, p := range pushes {
			out.PendingPushes = append(out.PendingPushes, PendingPush{
				ID:        p.ID,
				ChatID:    p.ChatID,
				ChatTitle: p.ChatTitle,
				Title:     p.Title,
				Branch:    p.Branch,
				Draft:     p.Draft,
				PRNumber:  p.PrNumber,
				PRURL:     p.PrUrl,
				CreatedAt: p.CreatedAt,
			})
			out.WaitingItems = append(out.WaitingItems, WaitingItem{
				ID:          "push:" + p.ID.String(),
				Kind:        "push_request",
				Category:    "engineering",
				Title:       fmt.Sprintf("Approve push: %s", p.Title),
				Subtitle:    fmt.Sprintf("Branch %s · %s", p.Branch, p.ChatTitle),
				Tone:        "warning",
				Href:        fmt.Sprintf("/chat/%s", p.ChatID),
				ActionLabel: "Review",
				ActionKind:  "open",
				TargetID:    p.ID.String(),
			})
		}
	}

	// 3. Open Inbox items (approvals, failures, coordinator pauses, mentions)
	inboxRows, err := s.Q.ListInbox(ctx, store.ListInboxParams{
		UserID:      userID,
		WorkspaceID: ws,
	})
	if err != nil {
		return Summary{}, err
	}
	for _, row := range inboxRows {
		if row.Resolved {
			continue
		}
		cat := classifyInboxCategory(row.Kind)
		if isApprovalKind(row.Kind) {
			out.Counts.Approvals++
		}
		if !CategoryMatchesLens(cat, lens) {
			continue
		}
		href := strings.TrimSpace(row.Href)
		if href == "" {
			href = "/mission"
		}
		out.WaitingItems = append(out.WaitingItems, WaitingItem{
			ID:          "inbox:" + row.ID,
			Kind:        "inbox",
			Category:    cat,
			Title:       row.Title,
			Subtitle:    row.Summary,
			Tone:        inboxTone(row.Kind),
			Href:        href,
			ActionLabel: "Open",
			ActionKind:  "open",
			TargetID:    row.ID,
		})
	}
	out.Counts.Approvals += len(pushes)

	// 4. Pending Knowledge reviews
	reviews, err := s.Q.ListPendingKnowledgeReviews(ctx, store.ListPendingKnowledgeReviewsParams{
		WorkspaceID: ws,
		Viewer:      &userID,
	})
	if err != nil {
		return Summary{}, err
	}
	out.Counts.KnowledgeReviews = len(reviews)
	for _, rv := range reviews {
		if !CategoryMatchesLens("general", lens) {
			continue
		}
		title := strings.TrimSpace(rv.PageTitle)
		if title == "" {
			title = "Knowledge review"
		}
		sub := strings.TrimSpace(rv.Note)
		if sub == "" {
			sub = "Pending Knowledge review"
		}
		out.WaitingItems = append(out.WaitingItems, WaitingItem{
			ID:          "review:" + rv.ID.String(),
			Kind:        "knowledge_review",
			Category:    "general",
			Title:       title,
			Subtitle:    sub,
			Tone:        "accent",
			Href:        fmt.Sprintf("/knowledge/%s", rv.ArtifactID),
			ActionLabel: "Review",
			ActionKind:  "open",
			TargetID:    rv.ID.String(),
		})
	}

	// 5. Due Mail follow-ups
	if s.Mail != nil {
		followups, err := s.Mail.ListDueFollowups(ctx, ws, userID, 20)
		if err != nil {
			return Summary{}, err
		}
		out.Counts.MailFollowups = len(followups)
		if lens != LensEngineering {
			for _, fu := range followups {
				subj := strings.TrimSpace(fu.Subject)
				if subj == "" {
					subj = "Mail follow-up due"
				}
				out.WaitingItems = append(out.WaitingItems, WaitingItem{
					ID:          "mail:" + fu.ID.String(),
					Kind:        "mail_followup",
					Category:    "personal",
					Title:       subj,
					Subtitle:    "Mail Butler follow-up due",
					Tone:        "info",
					Href:        "/mail",
					ActionLabel: "Reply",
					ActionKind:  "open",
					TargetID:    fu.ID.String(),
				})
			}
		}
	}

	// 6. Calendar: Today's events, Reminders, Proposals, and Focus state
	if s.Calendar != nil {
		dayStart := time.Date(now.Year(), now.Month(), now.Day(), 0, 0, 0, 0, now.Location())
		dayEnd := dayStart.Add(24 * time.Hour)

		events, err := s.Calendar.ListEvents(ctx, ws, userID, calendar.EventFilter{
			Start: &dayStart,
			End:   &dayEnd,
			Limit: 30,
		})
		if err != nil {
			return Summary{}, err
		}
		var nextIdx = -1
		for i, ev := range events {
			if !ev.AllDay && ev.EndAt.After(now) && nextIdx == -1 {
				nextIdx = i
			}
		}
		for i, ev := range events {
			es := EventSummary{
				ID:            ev.ID,
				Title:         ev.Title,
				StartAt:       ev.StartAt,
				EndAt:         ev.EndAt,
				AllDay:        ev.AllDay,
				Location:      ev.Location,
				CalendarName:  ev.CalendarName,
				CalendarColor: ev.CalendarColor,
				IsNext:        i == nextIdx,
			}
			out.TodayEvents = append(out.TodayEvents, es)
			if es.IsNext {
				copyEv := es
				out.NextEvent = &copyEv
			}
		}

		completedFalse := false
		reminders, err := s.Calendar.ListReminders(ctx, ws, userID, calendar.ReminderFilter{
			Completed: &completedFalse,
			Limit:     50,
		})
		if err != nil {
			return Summary{}, err
		}
		for _, rem := range reminders {
			overdue := rem.DueAt != nil && rem.DueAt.Before(dayStart)
			dueToday := rem.DueAt != nil && !rem.DueAt.Before(dayStart) && rem.DueAt.Before(dayEnd)
			if overdue {
				out.Counts.OverdueReminders++
			}
			if dueToday {
				out.Counts.TodayReminders++
			}
			if overdue || dueToday || rem.DueAt == nil {
				out.TodayReminders = append(out.TodayReminders, ReminderSummary{
					ID:       rem.ID,
					Title:    rem.Title,
					DueAt:    rem.DueAt,
					Overdue:  overdue,
					ListName: rem.ListName,
					Priority: rem.Priority,
				})
			}
			if (overdue || dueToday) && lens != LensEngineering {
				sub := "Reminder · Due today"
				tone := "warning"
				if overdue {
					sub = "Reminder · Overdue"
					tone = "danger"
				}
				if rem.ListName != "" {
					sub += " · " + rem.ListName
				}
				out.WaitingItems = append(out.WaitingItems, WaitingItem{
					ID:          "reminder:" + rem.ID.String(),
					Kind:        "reminder",
					Category:    "personal",
					Title:       rem.Title,
					Subtitle:    sub,
					Tone:        tone,
					Href:        "/calendar",
					ActionLabel: "Done",
					ActionKind:  "complete_reminder",
					TargetID:    rem.ID.String(),
				})
			}
		}

		proposals, err := s.Calendar.ListProposals(ctx, ws, userID, "pending", 20)
		if err != nil {
			return Summary{}, err
		}
		out.Counts.CalendarProposals = len(proposals)
		if lens != LensEngineering {
			for _, prop := range proposals {
				title := proposalTitle(prop)
				out.WaitingItems = append(out.WaitingItems, WaitingItem{
					ID:          "calprop:" + prop.ID.String(),
					Kind:        "calendar_proposal",
					Category:    "personal",
					Title:       title,
					Subtitle:    "Calendar proposal",
					Tone:        "info",
					Href:        "/calendar",
					ActionLabel: "Review",
					ActionKind:  "open",
					TargetID:    prop.ID.String(),
				})
			}
		}

		focus, err := s.Calendar.GetFocusState(ctx, ws, userID)
		if err != nil {
			return Summary{}, err
		}
		out.Focus = FocusSummary{
			Active: focus.Active,
			Name:   focus.Mode,
		}
	}

	// Cap waiting items for glanceable Home (full list lives in Mission Control)
	out.Counts.TotalWaiting = len(out.WaitingItems)
	if len(out.WaitingItems) > 8 {
		out.WaitingItems = out.WaitingItems[:8]
	}

	// 7. Native cards (stored persona/custom_app cards + live-evaluated Custom App home_feed)
	cards, homeApps, err := s.ListCards(ctx, ws, userID, lens)
	if err != nil {
		return Summary{}, err
	}
	out.Cards = cards
	out.HomeApps = homeApps

	// 8. Instant deterministic editorial greeting
	out.Greeting = BuildGreeting(userName, now, lens, out.NextEvent, out.Counts)
	return out, nil
}

// BuildGreeting crafts the calm 2-line Athena-inspired editorial headline
// deterministically from local Postgres state (zero LLM latency on Home paint).
func BuildGreeting(userName string, now time.Time, lens string, nextEvent *EventSummary, counts Counts) Greeting {
	firstName := firstWord(userName)
	salutation := "Good morning"
	switch h := now.Hour(); {
	case h >= 12 && h < 17:
		salutation = "Good afternoon"
	case h >= 17 || h < 4:
		salutation = "Good evening"
	}
	if firstName != "" {
		salutation += ", " + firstName
	}

	dateKicker := strings.ToUpper(now.Format("Monday, 2 January  ·  15:04"))
	switch lens {
	case LensPersonal:
		dateKicker += "  ·  PERSONAL"
	case LensEngineering:
		dateKicker += "  ·  SHIP MODE"
	}

	switch lens {
	case LensEngineering:
		headline := "Ready to ship"
		if firstName != "" {
			headline += ", " + firstName
		}
		headline += "."
		if counts.ActiveRuns > 0 {
			headline += fmt.Sprintf(" %s active,", pluralize(counts.ActiveRuns, "run", "runs"))
		} else {
			headline += " Queue is clear,"
		}
		var parts []string
		tone := "neutral"
		if counts.PendingPushes > 0 {
			parts = append(parts, fmt.Sprintf("%s awaiting push", pluralize(counts.PendingPushes, "PR", "PRs")))
			tone = "warning"
		}
		if counts.Approvals > counts.PendingPushes {
			parts = append(parts, fmt.Sprintf("%s waiting", pluralize(counts.Approvals-counts.PendingPushes, "approval", "approvals")))
		}
		tail := "all clear for your next branch."
		if len(parts) > 0 {
			tail = strings.Join(parts, ", and ") + "."
		}
		return Greeting{DateKicker: dateKicker, Headline: headline, Tail: tail, TailTone: tone}

	case LensPersonal:
		headline := salutation + "."
		if nextEvent != nil {
			headline += fmt.Sprintf(" %s at %s", nextEvent.Title, nextEvent.StartAt.Format("15:04"))
			tail := "is next"
			if rem := counts.OverdueReminders + counts.TodayReminders; rem > 0 {
				tail += fmt.Sprintf(", with %s due.", pluralize(rem, "reminder", "reminders"))
			} else {
				tail += ", and the rest is clear."
			}
			return Greeting{DateKicker: dateKicker, Headline: headline, Tail: tail, TailTone: "neutral"}
		}
		rem := counts.OverdueReminders + counts.TodayReminders
		if rem > 0 {
			return Greeting{
				DateKicker: dateKicker,
				Headline:   headline + " Clear schedule ahead,",
				Tail:       fmt.Sprintf("%s due today.", pluralize(rem, "reminder", "reminders")),
				TailTone:   "neutral",
			}
		}
		return Greeting{
			DateKicker: dateKicker,
			Headline:   headline + " Clear schedule ahead,",
			Tail:       "nothing urgent waiting on you.",
			TailTone:   "neutral",
		}

	default: // All (activity-adaptive)
		headline := salutation + "."
		if nextEvent != nil {
			headline += fmt.Sprintf(" %s at %s", nextEvent.Title, nextEvent.StartAt.Format("15:04"))
		}
		var tailParts []string
		tone := "neutral"
		if nextEvent != nil {
			tailParts = append(tailParts, "is next")
		}
		if counts.ActiveRuns > 0 {
			tailParts = append(tailParts, fmt.Sprintf("%s active", pluralize(counts.ActiveRuns, "run is", "runs are")))
			tone = "accent"
		}
		if counts.TotalWaiting > 0 {
			tailParts = append(tailParts, fmt.Sprintf("%s need you", pluralize(counts.TotalWaiting, "item", "items")))
			if counts.PendingPushes > 0 || counts.OverdueReminders > 0 {
				tone = "warning"
			}
		}
		tail := "Everything looks calm today."
		if len(tailParts) == 1 {
			tail = tailParts[0] + "."
		} else if len(tailParts) == 2 {
			tail = tailParts[0] + ", and " + tailParts[1] + "."
		} else if len(tailParts) >= 3 {
			tail = strings.Join(tailParts[:len(tailParts)-1], ", ") + ", and " + tailParts[len(tailParts)-1] + "."
		}
		return Greeting{DateKicker: dateKicker, Headline: headline, Tail: tail, TailTone: tone}
	}
}

func (s *Service) listStoredCards(ctx context.Context, ws, userID uuid.UUID) ([]Card, error) {
	rows, err := s.Pool.Query(ctx, `
		SELECT id, source, source_id, source_label, source_slug, category, kind,
		       title, subtitle, metric_value, metric_delta, items_json, sparkline_json,
		       accent, href, actions_json, views_json, priority, expires_at, created_at, updated_at
		FROM home_cards
		WHERE workspace_id = $1 AND user_id = $2
		  AND dismissed_at IS NULL
		  AND (expires_at IS NULL OR expires_at > now())
		ORDER BY priority DESC, updated_at DESC
		LIMIT 40
	`, ws, userID)
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	out := []Card{}
	for rows.Next() {
		c, err := scanStoredCard(rows)
		if err != nil {
			return nil, err
		}
		out = append(out, c)
	}
	return out, rows.Err()
}

type rowScanner interface {
	Scan(dest ...any) error
}

func scanStoredCard(r rowScanner) (Card, error) {
	var (
		id         uuid.UUID
		c          Card
		itemsRaw   []byte
		sparkRaw   []byte
		actionsRaw []byte
		viewsRaw   []byte
	)
	if err := r.Scan(
		&id, &c.Source, &c.SourceID, &c.SourceLabel, &c.SourceSlug,
		&c.Category, &c.Kind, &c.Title, &c.Subtitle, &c.MetricValue, &c.MetricDelta,
		&itemsRaw, &sparkRaw, &c.Accent, &c.Href, &actionsRaw, &viewsRaw,
		&c.Priority, &c.ExpiresAt, &c.CreatedAt, &c.UpdatedAt,
	); err != nil {
		return Card{}, err
	}
	c.ID = id.String()
	c.Dismissible = true
	if len(itemsRaw) > 0 {
		_ = json.Unmarshal(itemsRaw, &c.Items)
	}
	if len(sparkRaw) > 0 {
		_ = json.Unmarshal(sparkRaw, &c.Sparkline)
	}
	if len(actionsRaw) > 0 {
		_ = json.Unmarshal(actionsRaw, &c.Actions)
	}
	if len(viewsRaw) > 0 {
		_ = json.Unmarshal(viewsRaw, &c.Views)
	}
	return c, nil
}

func (s *Service) loadChats(ctx context.Context, ws, userID uuid.UUID) ([]ActiveRun, []RecentChat, error) {
	rows, err := s.Pool.Query(ctx, `
		SELECT c.id, c.title, COALESCE(c.repo_url, ''), COALESCE(c.harness, ''),
		       c.state, c.current_run_id IS NOT NULL,
		       COALESCE(p.name, ''), COALESCE(c.last_message_at, c.updated_at),
		       COALESCE(c.work_branches, ARRAY[]::text[])
		FROM chat_sessions c
		LEFT JOIN personas p ON p.id = c.persona_id
		WHERE c.workspace_id = $1 AND c.created_by = $2
		  AND NOT c.archived AND NOT c.hidden
		  AND (c.state = 'running' OR COALESCE(c.repo_url, '') <> '' OR c.current_run_id IS NOT NULL)
		ORDER BY (c.state = 'running') DESC, COALESCE(c.last_message_at, c.updated_at) DESC
		LIMIT 12
	`, ws, userID)
	if err != nil {
		return nil, nil, err
	}
	defer rows.Close()

	active := []ActiveRun{}
	recent := []RecentChat{}
	for rows.Next() {
		var (
			chatID      uuid.UUID
			title       string
			repoURL     string
			harness     string
			state       string
			hasRun      bool
			personaName string
			updatedAt   time.Time
			branches    []string
		)
		if err := rows.Scan(&chatID, &title, &repoURL, &harness, &state, &hasRun, &personaName, &updatedAt, &branches); err != nil {
			return nil, nil, err
		}
		branch := firstWorkBranch(branches)
		if title == "" {
			title = "Untitled chat"
		}
		if state == "running" {
			active = append(active, ActiveRun{
				ChatID:               chatID,
				Title:                title,
				Branch:               branch,
				RepoURL:              repoURL,
				PersonaName:          personaName,
				Harness:              harness,
				State:                state,
				StepIntoRunAvailable: repoURL != "" || hasRun,
				UpdatedAt:            updatedAt,
			})
		}
		if len(recent) < 6 {
			recent = append(recent, RecentChat{
				ChatID:      chatID,
				Title:       title,
				PersonaName: personaName,
				RepoLabel:   shortRepoLabel(repoURL, branch),
				UpdatedAt:   updatedAt,
			})
		}
	}
	return active, recent, rows.Err()
}

func proposalTitle(p calendar.Proposal) string {
	if len(p.Payload) > 0 {
		var obj struct {
			Title string `json:"title"`
		}
		if json.Unmarshal(p.Payload, &obj) == nil && strings.TrimSpace(obj.Title) != "" {
			return strings.TrimSpace(obj.Title)
		}
	}
	if strings.TrimSpace(p.Reason) != "" {
		return strings.TrimSpace(p.Reason)
	}
	return "Calendar proposal"
}

func firstWorkBranch(branches []string) string {
	for _, b := range branches {
		if s := strings.TrimSpace(b); s != "" {
			return s
		}
	}
	return ""
}

func shortRepoLabel(repoURL, branch string) string {
	if branch != "" {
		return branch
	}
	s := strings.TrimSuffix(strings.TrimSpace(repoURL), ".git")
	if idx := strings.LastIndex(s, "/"); idx >= 0 && idx+1 < len(s) {
		return s[idx+1:]
	}
	return ""
}

func firstWord(name string) string {
	fields := strings.Fields(strings.TrimSpace(name))
	if len(fields) == 0 {
		return ""
	}
	if strings.EqualFold(fields[0], "Local") && len(fields) == 2 && strings.EqualFold(fields[1], "user") {
		return ""
	}
	return fields[0]
}

func pluralize(n int, singular, plural string) string {
	if n == 1 {
		return fmt.Sprintf("%d %s", n, singular)
	}
	return fmt.Sprintf("%d %s", n, plural)
}

func classifyInboxCategory(kind string) string {
	k := strings.ToLower(strings.TrimSpace(kind))
	switch {
	case strings.Contains(k, "push"),
		strings.Contains(k, "pr"),
		strings.Contains(k, "run"),
		strings.Contains(k, "tool"),
		strings.Contains(k, "vm"),
		strings.Contains(k, "coordinator"),
		strings.Contains(k, "gate"),
		strings.Contains(k, "ticket"),
		strings.Contains(k, "workflow"):
		return "engineering"
	case strings.Contains(k, "mail"),
		strings.Contains(k, "calendar"),
		strings.Contains(k, "reminder"):
		return "personal"
	default:
		return "general"
	}
}

func isApprovalKind(kind string) bool {
	k := strings.ToLower(strings.TrimSpace(kind))
	return strings.Contains(k, "approval") || strings.Contains(k, "push") || strings.Contains(k, "proposal") || strings.Contains(k, "review")
}

func inboxTone(kind string) string {
	k := strings.ToLower(strings.TrimSpace(kind))
	switch {
	case strings.Contains(k, "fail"), strings.Contains(k, "error"), strings.Contains(k, "block"):
		return "danger"
	case strings.Contains(k, "approval"), strings.Contains(k, "push"), strings.Contains(k, "pause"):
		return "warning"
	default:
		return "accent"
	}
}
