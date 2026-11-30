package runs

import (
	"context"
	"crypto/rand"
	"crypto/sha256"
	"crypto/subtle"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"log/slog"
	"slices"
	"strconv"
	"strings"
	"time"
	"unicode/utf8"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/store"
)

const (
	TriggerRecordingFinished = "recording_finished"
	TriggerCalendarUpcoming  = "calendar_upcoming"
	TriggerCalendarEnded     = "calendar_ended"
	TriggerMailMatched       = "mail_matched"
	TriggerPREvent           = "pr_event"
	TriggerKnowledgeUpdated  = "knowledge_updated"
	TriggerWebhook           = "webhook"

	// MaxAutomationCausationDepth stops recursive A->B->A automation loops.
	MaxAutomationCausationDepth = 3
)

// AutomationTriggerKinds enumerates all event-driven trigger kinds persisted in workflow_triggers.
var AutomationTriggerKinds = []string{
	TriggerRecordingFinished,
	TriggerCalendarUpcoming,
	TriggerCalendarEnded,
	TriggerMailMatched,
	TriggerPREvent,
	TriggerKnowledgeUpdated,
	TriggerWebhook,
}

// WorkflowTriggerView is the API representation of one event-driven trigger.
type WorkflowTriggerView struct {
	ID                       uuid.UUID         `json:"id"`
	WorkflowID               uuid.UUID         `json:"workflow_id"`
	WorkflowName             string            `json:"workflow_name"`
	WorkflowPublishedVersion int               `json:"workflow_published_version"`
	SpaceID                  *uuid.UUID        `json:"space_id,omitempty"`
	Name                     string            `json:"name"`
	Kind                     string            `json:"kind"`
	Filter                   map[string]string `json:"filter"`
	Enabled                  bool              `json:"enabled"`
	CooldownSeconds          int               `json:"cooldown_seconds"`
	MaxRunsPerHour           int               `json:"max_runs_per_hour"`
	HasWebhookSecret         bool              `json:"has_webhook_secret"`
	WebhookPath              string            `json:"webhook_path,omitempty"`
	LastFiredAt              *time.Time        `json:"last_fired_at,omitempty"`
	RunCount                 int               `json:"run_count"`
	LastError                string            `json:"last_error"`
	CreatedAt                time.Time         `json:"created_at"`
	UpdatedAt                time.Time         `json:"updated_at"`
}

// AutomationEventView is one entry in the automation firing / dry-run log.
type AutomationEventView struct {
	ID             uuid.UUID       `json:"id"`
	TriggerID      uuid.UUID       `json:"trigger_id"`
	TriggerName    string          `json:"trigger_name"`
	WorkflowName   string          `json:"workflow_name"`
	WorkflowRunID  *uuid.UUID      `json:"workflow_run_id,omitempty"`
	EventKind      string          `json:"event_kind"`
	DedupKey       string          `json:"dedup_key"`
	CausationDepth int             `json:"causation_depth"`
	Status         string          `json:"status"`
	Detail         string          `json:"detail"`
	Payload        json.RawMessage `json:"payload"`
	CreatedAt      time.Time       `json:"created_at"`
}

// TriggerCreateInput creates one event-driven trigger attached to a workflow.
type TriggerCreateInput struct {
	WorkflowID      uuid.UUID         `json:"workflow_id"`
	SpaceID         *uuid.UUID        `json:"space_id,omitempty"`
	Name            string            `json:"name"`
	Kind            string            `json:"kind"`
	Filter          map[string]string `json:"filter,omitempty"`
	Enabled         *bool             `json:"enabled,omitempty"`
	CooldownSeconds *int              `json:"cooldown_seconds,omitempty"`
	MaxRunsPerHour  *int              `json:"max_runs_per_hour,omitempty"`
}

// TriggerUpdateInput updates an existing trigger's settings.
type TriggerUpdateInput struct {
	Name            *string           `json:"name,omitempty"`
	SpaceID         *uuid.UUID        `json:"space_id,omitempty"`
	ClearSpace      bool              `json:"clear_space,omitempty"`
	Filter          map[string]string `json:"filter,omitempty"`
	Enabled         *bool             `json:"enabled,omitempty"`
	CooldownSeconds *int              `json:"cooldown_seconds,omitempty"`
	MaxRunsPerHour  *int              `json:"max_runs_per_hour,omitempty"`
}

// AutomationEventInput is a typed event emitted by a Vesper vertical or webhook.
type AutomationEventInput struct {
	WorkspaceID    uuid.UUID
	UserID         *uuid.UUID // optional: restrict to one user's triggers
	Kind           string
	DedupKey       string
	CausationDepth int
	OriginRunID    *uuid.UUID
	Untrusted      bool
	Summary        string
	Payload        map[string]any
}

// AutomationCausation carries causation depth, origin workflow run, and
// untrusted taint across action execution so downstream events never reset them.
type AutomationCausation struct {
	Depth       int
	OriginRunID uuid.UUID
	Untrusted   bool
}

type automationCausationKey struct{}

// WithAutomationCausation attaches automation causation metadata to ctx,
// monotonically preserving any higher depth or untrusted taint already on ctx.
func WithAutomationCausation(ctx context.Context, c AutomationCausation) context.Context {
	if prev, ok := AutomationCausationFromContext(ctx); ok {
		if prev.Depth > c.Depth {
			c.Depth = prev.Depth
		}
		if prev.Untrusted {
			c.Untrusted = true
		}
		if c.OriginRunID == uuid.Nil {
			c.OriginRunID = prev.OriginRunID
		}
	}
	return context.WithValue(ctx, automationCausationKey{}, c)
}

// AutomationCausationFromContext returns any causation metadata attached to ctx.
func AutomationCausationFromContext(ctx context.Context) (AutomationCausation, bool) {
	if ctx == nil {
		return AutomationCausation{}, false
	}
	c, ok := ctx.Value(automationCausationKey{}).(AutomationCausation)
	return c, ok
}

func automationCausationForRun(run store.WorkflowRun) AutomationCausation {
	depth := int(run.CausationDepth)
	if depth < 1 {
		depth = 1
	}
	return AutomationCausation{
		Depth:       depth,
		OriginRunID: run.ID,
		Untrusted:   run.UntrustedInput,
	}
}

// TestTriggerResult reports the outcome of a dry-run or live trigger test.
type TestTriggerResult struct {
	Matched        bool       `json:"matched"`
	DryRun         bool       `json:"dry_run"`
	Status         string     `json:"status"`
	Reason         string     `json:"reason"`
	FormattedInput string     `json:"formatted_input"`
	EventID        *uuid.UUID `json:"event_id,omitempty"`
	WorkflowRunID  *uuid.UUID `json:"workflow_run_id,omitempty"`
}

// AutomationTemplate describes a 1-click installable flagship cross-app automation.
type AutomationTemplate struct {
	Slug          string            `json:"slug"`
	Name          string            `json:"name"`
	Tagline       string            `json:"tagline"`
	Description   string            `json:"description"`
	TriggerKind   string            `json:"trigger_kind"`
	TriggerFilter map[string]string `json:"trigger_filter"`
	Category      string            `json:"category"`
	Graph         WorkflowGraph     `json:"graph"`
}

// ListTriggers returns all event triggers owned by user in ws.
func (s *Service) ListTriggers(ctx context.Context, ws, user uuid.UUID) ([]WorkflowTriggerView, error) {
	rows, err := store.New(s.Pool).ListWorkflowTriggers(ctx, store.ListWorkflowTriggersParams{
		WorkspaceID: ws, UserID: user,
	})
	if err != nil {
		return nil, err
	}
	out := make([]WorkflowTriggerView, 0, len(rows))
	for _, r := range rows {
		out = append(out, triggerViewFromListRow(r))
	}
	return out, nil
}

// GetTrigger returns one trigger owned by user in ws.
func (s *Service) GetTrigger(ctx context.Context, ws, user, id uuid.UUID) (WorkflowTriggerView, error) {
	r, err := store.New(s.Pool).GetWorkflowTrigger(ctx, store.GetWorkflowTriggerParams{
		ID: id, WorkspaceID: ws, UserID: user,
	})
	if errors.Is(err, pgx.ErrNoRows) {
		return WorkflowTriggerView{}, apperr.ErrNotFound
	}
	if err != nil {
		return WorkflowTriggerView{}, err
	}
	return triggerViewFromGetRow(r), nil
}

// CreateTrigger attaches an event trigger to a workflow. For webhook triggers,
// a one-time plaintext webhookSecret is returned alongside the created trigger.
func (s *Service) CreateTrigger(ctx context.Context, ws, user uuid.UUID, in TriggerCreateInput) (WorkflowTriggerView, string, error) {
	q := store.New(s.Pool)
	name := strings.TrimSpace(in.Name)
	if name == "" || utf8.RuneCountInString(name) > 120 {
		return WorkflowTriggerView{}, "", apperr.Invalid("name", "give the trigger a name of up to 120 characters")
	}
	kind := strings.TrimSpace(in.Kind)
	if !slices.Contains(AutomationTriggerKinds, kind) {
		return WorkflowTriggerView{}, "", apperr.Invalid("kind", "unsupported trigger kind %q", kind)
	}
	wf, err := q.GetWorkflow(ctx, store.GetWorkflowParams{ID: in.WorkflowID, WorkspaceID: ws, UserID: user})
	if errors.Is(err, pgx.ErrNoRows) {
		return WorkflowTriggerView{}, "", apperr.Invalid("workflow_id", "workflow not found")
	}
	if err != nil {
		return WorkflowTriggerView{}, "", err
	}
	if in.SpaceID != nil {
		if _, serr := q.GetChatSpace(ctx, store.GetChatSpaceParams{ID: *in.SpaceID, WorkspaceID: ws, UserID: user}); errors.Is(serr, pgx.ErrNoRows) {
			return WorkflowTriggerView{}, "", apperr.Invalid("space_id", "space not found")
		} else if serr != nil {
			return WorkflowTriggerView{}, "", serr
		}
	}
	enabled := true
	if in.Enabled != nil {
		enabled = *in.Enabled
	}
	cooldown := 60
	if in.CooldownSeconds != nil {
		if *in.CooldownSeconds < 0 || *in.CooldownSeconds > 86400 {
			return WorkflowTriggerView{}, "", apperr.Invalid("cooldown_seconds", "must be between 0 and 86400")
		}
		cooldown = *in.CooldownSeconds
	}
	maxPerHour := 20
	if in.MaxRunsPerHour != nil {
		if *in.MaxRunsPerHour < 1 || *in.MaxRunsPerHour > 500 {
			return WorkflowTriggerView{}, "", apperr.Invalid("max_runs_per_hour", "must be between 1 and 500")
		}
		maxPerHour = *in.MaxRunsPerHour
	}
	filterMap := cleanStringMap(in.Filter)
	filterJSON, _ := json.Marshal(filterMap)

	var plainSecret, secretHash string
	if kind == TriggerWebhook {
		plainSecret, secretHash = mintWebhookSecret()
	}
	row, err := q.CreateWorkflowTrigger(ctx, store.CreateWorkflowTriggerParams{
		WorkspaceID:       ws,
		UserID:            user,
		WorkflowID:        wf.ID,
		SpaceID:           in.SpaceID,
		Name:              name,
		Kind:              kind,
		FilterJson:        filterJSON,
		Enabled:           enabled,
		CooldownSeconds:   int32(cooldown),
		MaxRunsPerHour:    int32(maxPerHour),
		WebhookSecretHash: secretHash,
	})
	if err != nil {
		return WorkflowTriggerView{}, "", err
	}
	return triggerViewFromBase(row, wf.Name, int(wf.PublishedVersion)), plainSecret, nil
}

// UpdateTrigger modifies an existing trigger's metadata, filters, or limits.
func (s *Service) UpdateTrigger(ctx context.Context, ws, user, id uuid.UUID, in TriggerUpdateInput) (WorkflowTriggerView, error) {
	q := store.New(s.Pool)
	cur, err := q.GetWorkflowTrigger(ctx, store.GetWorkflowTriggerParams{ID: id, WorkspaceID: ws, UserID: user})
	if errors.Is(err, pgx.ErrNoRows) {
		return WorkflowTriggerView{}, apperr.ErrNotFound
	}
	if err != nil {
		return WorkflowTriggerView{}, err
	}
	name := cur.Name
	if in.Name != nil {
		name = strings.TrimSpace(*in.Name)
		if name == "" || utf8.RuneCountInString(name) > 120 {
			return WorkflowTriggerView{}, apperr.Invalid("name", "give the trigger a name of up to 120 characters")
		}
	}
	spaceID := cur.SpaceID
	if in.ClearSpace {
		spaceID = nil
	} else if in.SpaceID != nil {
		spaceID = in.SpaceID
	}
	filterJSON := cur.FilterJson
	if in.Filter != nil {
		filterJSON, _ = json.Marshal(cleanStringMap(in.Filter))
	}
	enabled := cur.Enabled
	if in.Enabled != nil {
		enabled = *in.Enabled
	}
	cooldown := cur.CooldownSeconds
	if in.CooldownSeconds != nil {
		if *in.CooldownSeconds < 0 || *in.CooldownSeconds > 86400 {
			return WorkflowTriggerView{}, apperr.Invalid("cooldown_seconds", "must be between 0 and 86400")
		}
		cooldown = int32(*in.CooldownSeconds)
	}
	maxPerHour := cur.MaxRunsPerHour
	if in.MaxRunsPerHour != nil {
		if *in.MaxRunsPerHour < 1 || *in.MaxRunsPerHour > 500 {
			return WorkflowTriggerView{}, apperr.Invalid("max_runs_per_hour", "must be between 1 and 500")
		}
		maxPerHour = int32(*in.MaxRunsPerHour)
	}
	updated, err := q.UpdateWorkflowTrigger(ctx, store.UpdateWorkflowTriggerParams{
		ID: id, WorkspaceID: ws, UserID: user,
		Name: name, SpaceID: spaceID, FilterJson: filterJSON,
		Enabled: enabled, CooldownSeconds: cooldown, MaxRunsPerHour: maxPerHour,
	})
	if err != nil {
		return WorkflowTriggerView{}, err
	}
	return triggerViewFromBase(updated, cur.WorkflowName, int(cur.WorkflowPublishedVersion)), nil
}

// RotateTriggerSecret issues a new webhook secret for a webhook trigger.
func (s *Service) RotateTriggerSecret(ctx context.Context, ws, user, id uuid.UUID) (WorkflowTriggerView, string, error) {
	q := store.New(s.Pool)
	cur, err := q.GetWorkflowTrigger(ctx, store.GetWorkflowTriggerParams{ID: id, WorkspaceID: ws, UserID: user})
	if errors.Is(err, pgx.ErrNoRows) {
		return WorkflowTriggerView{}, "", apperr.ErrNotFound
	}
	if err != nil {
		return WorkflowTriggerView{}, "", err
	}
	if cur.Kind != TriggerWebhook {
		return WorkflowTriggerView{}, "", apperr.Conflict("only webhook triggers have a webhook secret")
	}
	plain, hash := mintWebhookSecret()
	updated, err := q.RotateWorkflowTriggerWebhookSecret(ctx, store.RotateWorkflowTriggerWebhookSecretParams{
		ID: id, WorkspaceID: ws, UserID: user, WebhookSecretHash: hash,
	})
	if err != nil {
		return WorkflowTriggerView{}, "", err
	}
	return triggerViewFromBase(updated, cur.WorkflowName, int(cur.WorkflowPublishedVersion)), plain, nil
}

// DeleteTrigger removes an event trigger.
func (s *Service) DeleteTrigger(ctx context.Context, ws, user, id uuid.UUID) error {
	n, err := store.New(s.Pool).DeleteWorkflowTrigger(ctx, store.DeleteWorkflowTriggerParams{
		ID: id, WorkspaceID: ws, UserID: user,
	})
	if err != nil {
		return err
	}
	if n == 0 {
		return apperr.ErrNotFound
	}
	return nil
}

// ListAutomationEvents returns recent automation event firing & dry-run logs.
func (s *Service) ListAutomationEvents(ctx context.Context, ws, user uuid.UUID, triggerID *uuid.UUID, limit int) ([]AutomationEventView, error) {
	if limit <= 0 || limit > 200 {
		limit = 50
	}
	rows, err := store.New(s.Pool).ListAutomationEvents(ctx, store.ListAutomationEventsParams{
		WorkspaceID: ws, UserID: user, Limit: int32(limit), TriggerID: triggerID,
	})
	if err != nil {
		return nil, err
	}
	out := make([]AutomationEventView, 0, len(rows))
	for _, r := range rows {
		out = append(out, AutomationEventView{
			ID:             r.ID,
			TriggerID:      r.TriggerID,
			TriggerName:    r.TriggerName,
			WorkflowName:   r.WorkflowName,
			WorkflowRunID:  r.WorkflowRunID,
			EventKind:      r.EventKind,
			DedupKey:       r.DedupKey,
			CausationDepth: int(r.CausationDepth),
			Status:         r.Status,
			Detail:         r.Detail,
			Payload:        r.PayloadJson,
			CreatedAt:      r.CreatedAt,
		})
	}
	return out, nil
}

// EmitEvent dispatches a typed event to every matching enabled trigger in its workspace.
func (s *Service) EmitEvent(ctx context.Context, ev AutomationEventInput) (fired int, err error) {
	if s == nil || s.Pool == nil {
		return 0, nil
	}
	q := store.New(s.Pool)
	triggers, err := q.ListEnabledTriggersByKind(ctx, store.ListEnabledTriggersByKindParams{
		WorkspaceID: ev.WorkspaceID,
		Kind:        ev.Kind,
	})
	if err != nil {
		return 0, err
	}
	for _, t := range triggers {
		if ev.UserID != nil && t.UserID != *ev.UserID {
			continue
		}
		tr := triggerMeta{
			ID: t.ID, WorkspaceID: t.WorkspaceID, UserID: t.UserID,
			WorkflowID: t.WorkflowID, SpaceID: t.SpaceID, Name: t.Name,
			Kind: t.Kind, FilterJson: t.FilterJson, Enabled: t.Enabled,
			CooldownSeconds: t.CooldownSeconds, MaxRunsPerHour: t.MaxRunsPerHour,
			LastFiredAt: t.LastFiredAt,
		}
		res, terr := s.dispatchTrigger(ctx, q, tr, ev, false)
		if terr != nil {
			_ = q.RecordWorkflowTriggerError(ctx, store.RecordWorkflowTriggerErrorParams{ID: t.ID, LastError: truncate(terr.Error(), 500)})
			continue
		}
		if res.Status == "fired" {
			fired++
		}
	}
	return fired, nil
}

// TriggerByWebhook verifies the constant-time webhook secret and fires the target trigger.
func (s *Service) TriggerByWebhook(ctx context.Context, triggerID uuid.UUID, providedSecret, dedupKey string, payload map[string]any) (TestTriggerResult, error) {
	q := store.New(s.Pool)
	t, err := q.GetWorkflowTriggerByID(ctx, triggerID)
	if errors.Is(err, pgx.ErrNoRows) {
		return TestTriggerResult{}, apperr.ErrNotFound
	}
	if err != nil {
		return TestTriggerResult{}, err
	}
	if t.Kind != TriggerWebhook || !t.Enabled {
		return TestTriggerResult{}, apperr.Conflict("this webhook trigger is disabled")
	}
	if !verifyWebhookSecret(providedSecret, t.WebhookSecretHash) {
		return TestTriggerResult{}, apperr.Invalid("secret", "invalid webhook secret")
	}
	if payload == nil {
		payload = map[string]any{}
	}
	tr := triggerMeta{
		ID: t.ID, WorkspaceID: t.WorkspaceID, UserID: t.UserID,
		WorkflowID: t.WorkflowID, SpaceID: t.SpaceID, Name: t.Name,
		Kind: t.Kind, FilterJson: t.FilterJson, Enabled: t.Enabled,
		CooldownSeconds: t.CooldownSeconds, MaxRunsPerHour: t.MaxRunsPerHour,
		LastFiredAt: t.LastFiredAt,
	}
	ev := AutomationEventInput{
		WorkspaceID: t.WorkspaceID,
		UserID:      &t.UserID,
		Kind:        TriggerWebhook,
		DedupKey:    strings.TrimSpace(dedupKey),
		Untrusted:   true,
		Summary:     fmt.Sprintf("Webhook received for %s", t.Name),
		Payload:     payload,
	}
	return s.dispatchTrigger(ctx, q, tr, ev, false)
}

// TestTrigger evaluates a trigger against a sample payload in dry-run (default) or live mode.
func (s *Service) TestTrigger(ctx context.Context, ws, user, triggerID uuid.UUID, samplePayload map[string]any, dryRun bool) (TestTriggerResult, error) {
	q := store.New(s.Pool)
	t, err := q.GetWorkflowTrigger(ctx, store.GetWorkflowTriggerParams{ID: triggerID, WorkspaceID: ws, UserID: user})
	if errors.Is(err, pgx.ErrNoRows) {
		return TestTriggerResult{}, apperr.ErrNotFound
	}
	if err != nil {
		return TestTriggerResult{}, err
	}
	if samplePayload == nil {
		samplePayload = defaultSamplePayloadForTrigger(t.Kind)
	}
	tr := triggerMeta{
		ID: t.ID, WorkspaceID: t.WorkspaceID, UserID: t.UserID,
		WorkflowID: t.WorkflowID, SpaceID: t.SpaceID, Name: t.Name,
		Kind: t.Kind, FilterJson: t.FilterJson, Enabled: t.Enabled,
		CooldownSeconds: t.CooldownSeconds, MaxRunsPerHour: t.MaxRunsPerHour,
		LastFiredAt: t.LastFiredAt,
	}
	ev := AutomationEventInput{
		WorkspaceID: ws,
		UserID:      &user,
		Kind:        t.Kind,
		Untrusted:   t.Kind == TriggerMailMatched || t.Kind == TriggerWebhook,
		Summary:     fmt.Sprintf("Test event for %s (%s)", t.Name, t.Kind),
		Payload:     samplePayload,
	}
	return s.dispatchTrigger(ctx, q, tr, ev, dryRun)
}

type triggerMeta struct {
	ID              uuid.UUID
	WorkspaceID     uuid.UUID
	UserID          uuid.UUID
	WorkflowID      uuid.UUID
	SpaceID         *uuid.UUID
	Name            string
	Kind            string
	FilterJson      json.RawMessage
	Enabled         bool
	CooldownSeconds int32
	MaxRunsPerHour  int32
	LastFiredAt     *time.Time
}

func (s *Service) dispatchTrigger(ctx context.Context, q *store.Queries, t triggerMeta, ev AutomationEventInput, dryRun bool) (TestTriggerResult, error) {
	// Inherit causation depth, origin run, and untrusted taint from ctx so
	// downstream events emitted during action/output execution never reset them.
	if caus, ok := AutomationCausationFromContext(ctx); ok {
		if ev.CausationDepth < caus.Depth {
			ev.CausationDepth = caus.Depth
		}
		if caus.Untrusted {
			ev.Untrusted = true
		}
		if ev.OriginRunID == nil && caus.OriginRunID != uuid.Nil {
			id := caus.OriginRunID
			ev.OriginRunID = &id
		}
	}

	payloadBytes, _ := json.Marshal(ev.Payload)
	if len(payloadBytes) == 0 {
		payloadBytes = []byte("{}")
	}
	formattedInput := formatTriggerWorkflowInput(t.Name, ev)

	// 1. Causation loop guard.
	if ev.CausationDepth >= MaxAutomationCausationDepth {
		ae, _ := q.CreateAutomationEvent(ctx, store.CreateAutomationEventParams{
			WorkspaceID: t.WorkspaceID, UserID: t.UserID, TriggerID: t.ID,
			EventKind: ev.Kind, DedupKey: ev.DedupKey, CausationDepth: int32(ev.CausationDepth),
			OriginRunID: ev.OriginRunID, Status: "loop_blocked",
			Detail:      fmt.Sprintf("Blocked at causation depth %d (max %d)", ev.CausationDepth, MaxAutomationCausationDepth),
			PayloadJson: payloadBytes,
		})
		return TestTriggerResult{Matched: false, DryRun: dryRun, Status: "loop_blocked", Reason: "Causation depth limit reached", FormattedInput: formattedInput, EventID: &ae.ID}, nil
	}

	// 2. Filter matching.
	filter := parseFilterMap(t.FilterJson)
	matched, reason := matchesTriggerFilter(t.Kind, filter, ev.Payload)
	if !matched {
		if dryRun {
			ae, _ := q.CreateAutomationEvent(ctx, store.CreateAutomationEventParams{
				WorkspaceID: t.WorkspaceID, UserID: t.UserID, TriggerID: t.ID,
				EventKind: ev.Kind, DedupKey: ev.DedupKey, CausationDepth: int32(ev.CausationDepth),
				OriginRunID: ev.OriginRunID, Status: "filtered", Detail: reason, PayloadJson: payloadBytes,
			})
			return TestTriggerResult{Matched: false, DryRun: true, Status: "filtered", Reason: reason, FormattedInput: formattedInput, EventID: &ae.ID}, nil
		}
		return TestTriggerResult{Matched: false, DryRun: false, Status: "filtered", Reason: reason, FormattedInput: formattedInput}, nil
	}

	if dryRun {
		ae, _ := q.CreateAutomationEvent(ctx, store.CreateAutomationEventParams{
			WorkspaceID: t.WorkspaceID, UserID: t.UserID, TriggerID: t.ID,
			EventKind: ev.Kind, DedupKey: ev.DedupKey, CausationDepth: int32(ev.CausationDepth),
			OriginRunID: ev.OriginRunID, Status: "dry_run",
			Detail: "Filter matched; workflow would start", PayloadJson: payloadBytes,
		})
		return TestTriggerResult{
			Matched: true, DryRun: true, Status: "dry_run",
			Reason: "Filter matched — ready to fire", FormattedInput: formattedInput, EventID: &ae.ID,
		}, nil
	}

	// 3. Deduplication check.
	if ev.DedupKey != "" {
		if dup, err := q.HasFiredDedupEvent(ctx, store.HasFiredDedupEventParams{TriggerID: t.ID, DedupKey: ev.DedupKey}); err == nil && dup {
			ae, _ := q.CreateAutomationEvent(ctx, store.CreateAutomationEventParams{
				WorkspaceID: t.WorkspaceID, UserID: t.UserID, TriggerID: t.ID,
				EventKind: ev.Kind, DedupKey: ev.DedupKey, CausationDepth: int32(ev.CausationDepth),
				OriginRunID: ev.OriginRunID, Status: "deduped",
				Detail: "Duplicate event already fired", PayloadJson: payloadBytes,
			})
			return TestTriggerResult{Matched: true, Status: "deduped", Reason: "Duplicate event suppressed", FormattedInput: formattedInput, EventID: &ae.ID}, nil
		}
	}

	// 4. Cooldown & hourly rate-limit check.
	now := time.Now().UTC()
	if t.CooldownSeconds > 0 && t.LastFiredAt != nil && now.Sub(*t.LastFiredAt) < time.Duration(t.CooldownSeconds)*time.Second {
		detail := fmt.Sprintf("Within %ds cooldown window", t.CooldownSeconds)
		ae, _ := q.CreateAutomationEvent(ctx, store.CreateAutomationEventParams{
			WorkspaceID: t.WorkspaceID, UserID: t.UserID, TriggerID: t.ID,
			EventKind: ev.Kind, DedupKey: ev.DedupKey, CausationDepth: int32(ev.CausationDepth),
			OriginRunID: ev.OriginRunID, Status: "rate_limited", Detail: detail, PayloadJson: payloadBytes,
		})
		return TestTriggerResult{Matched: true, Status: "rate_limited", Reason: detail, FormattedInput: formattedInput, EventID: &ae.ID}, nil
	}
	if t.MaxRunsPerHour > 0 {
		if count, err := q.CountTriggerFiresSince(ctx, store.CountTriggerFiresSinceParams{
			TriggerID: t.ID, CreatedAt: now.Add(-time.Hour),
		}); err == nil && count >= t.MaxRunsPerHour {
			detail := fmt.Sprintf("Hourly rate limit reached (%d/%d)", count, t.MaxRunsPerHour)
			ae, _ := q.CreateAutomationEvent(ctx, store.CreateAutomationEventParams{
				WorkspaceID: t.WorkspaceID, UserID: t.UserID, TriggerID: t.ID,
				EventKind: ev.Kind, DedupKey: ev.DedupKey, CausationDepth: int32(ev.CausationDepth),
				OriginRunID: ev.OriginRunID, Status: "rate_limited", Detail: detail, PayloadJson: payloadBytes,
			})
			return TestTriggerResult{Matched: true, Status: "rate_limited", Reason: detail, FormattedInput: formattedInput, EventID: &ae.ID}, nil
		}
	}

	// 5. Launch hidden chat & start triggered workflow run.
	wf, err := q.GetWorkflow(ctx, store.GetWorkflowParams{ID: t.WorkflowID, WorkspaceID: t.WorkspaceID, UserID: t.UserID})
	if err != nil {
		return TestTriggerResult{}, err
	}
	if wf.Published == nil {
		return TestTriggerResult{}, apperr.Conflict("publish workflow %q before triggering it", wf.Name)
	}
	chat, err := s.StartChat(ctx, t.WorkspaceID, t.UserID, ChatInput{
		SpaceID: t.SpaceID,
		Title:   truncate(t.Name, 120),
		Hidden:  true,
	})
	if err != nil {
		return TestTriggerResult{}, err
	}
	untrusted := ev.Untrusted || t.Kind == TriggerMailMatched || t.Kind == TriggerWebhook
	tid := t.ID
	wfRun, err := q.CreateTriggeredWorkflowRun(ctx, store.CreateTriggeredWorkflowRunParams{
		WorkspaceID:         t.WorkspaceID,
		UserID:              t.UserID,
		ChatID:              chat.ID,
		ProjectID:           chat.ProjectID,
		WorkflowID:          &wf.ID,
		Name:                wf.Name,
		Version:             wf.PublishedVersion,
		Graph:               wf.Published,
		Input:               truncate(formattedInput, workflowInputRunes),
		TriggerID:           &tid,
		OriginWorkflowRunID: ev.OriginRunID,
		CausationDepth:      int32(ev.CausationDepth + 1),
		UntrustedInput:      untrusted,
	})
	if err != nil {
		return TestTriggerResult{}, err
	}

	ae, err := q.CreateAutomationEvent(ctx, store.CreateAutomationEventParams{
		WorkspaceID: t.WorkspaceID, UserID: t.UserID, TriggerID: t.ID,
		WorkflowRunID: &wfRun.ID, EventKind: ev.Kind, DedupKey: ev.DedupKey,
		CausationDepth: int32(ev.CausationDepth), OriginRunID: ev.OriginRunID,
		Status: "fired", Detail: "Started workflow run " + wfRun.ID.String(), PayloadJson: payloadBytes,
	})
	if err != nil {
		// Unique dedup index race: another worker already fired this dedup key.
		if strings.Contains(err.Error(), "automation_events_dedup_fired_uidx") {
			return TestTriggerResult{Matched: true, Status: "deduped", Reason: "Duplicate event suppressed", FormattedInput: formattedInput}, nil
		}
		return TestTriggerResult{}, err
	}
	_ = q.RecordWorkflowTriggerFired(ctx, t.ID)

	if err := s.workflows().advance(ctx, wfRun.ChatID, wfRun.ID); err != nil {
		slog.Warn("advance triggered workflow run failed", "workflow_run", wfRun.ID, "err", err)
	}
	return TestTriggerResult{
		Matched: true, DryRun: false, Status: "fired",
		Reason: "Started workflow run", FormattedInput: formattedInput,
		EventID: &ae.ID, WorkflowRunID: &wfRun.ID,
	}, nil
}

// RunAutomationPoller periodically polls time-based event triggers (calendar_upcoming, calendar_ended).
func (s *Service) RunAutomationPoller(ctx context.Context, log *slog.Logger) {
	if s == nil || s.Pool == nil {
		return
	}
	if log == nil {
		log = slog.Default()
	}
	select {
	case <-ctx.Done():
		return
	case <-time.After(8 * time.Second):
	}
	ticker := time.NewTicker(30 * time.Second)
	defer ticker.Stop()
	for {
		if _, err := s.PollCalendarTriggers(ctx, time.Now().UTC()); err != nil && ctx.Err() == nil {
			log.Debug("calendar automation poll error", "err", err)
		}
		select {
		case <-ctx.Done():
			return
		case <-ticker.C:
		}
	}
}

// PollCalendarTriggers checks calendar_upcoming and calendar_ended triggers against calendar_events.
func (s *Service) PollCalendarTriggers(ctx context.Context, now time.Time) (int, error) {
	q := store.New(s.Pool)
	fired := 0

	// 1. calendar_upcoming triggers (default lead_minutes = 10).
	upcoming, err := q.ListAllEnabledTriggersByKind(ctx, TriggerCalendarUpcoming)
	if err != nil {
		return 0, err
	}
	for _, t := range upcoming {
		filter := parseFilterMap(t.FilterJson)
		leadMin := 10
		if raw := strings.TrimSpace(filter["lead_minutes"]); raw != "" {
			if n, perr := strconv.Atoi(raw); perr == nil && n >= 1 && n <= 1440 {
				leadMin = n
			}
		}
		events, eerr := q.ListUpcomingCalendarEventsForTriggers(ctx, store.ListUpcomingCalendarEventsForTriggersParams{
			WorkspaceID: t.WorkspaceID,
			UserID:      t.UserID,
			StartAt:     now,
			StartAt_2:   now.Add(time.Duration(leadMin) * time.Minute),
		})
		if eerr != nil {
			continue
		}
		tr := triggerMeta{
			ID: t.ID, WorkspaceID: t.WorkspaceID, UserID: t.UserID,
			WorkflowID: t.WorkflowID, SpaceID: t.SpaceID, Name: t.Name,
			Kind: t.Kind, FilterJson: t.FilterJson, Enabled: t.Enabled,
			CooldownSeconds: t.CooldownSeconds, MaxRunsPerHour: t.MaxRunsPerHour,
			LastFiredAt: t.LastFiredAt,
		}
		for _, ev := range events {
			dedup := fmt.Sprintf("cal_up:%s:%d", ev.ID, ev.StartAt.Unix())
			payload := calendarEventPayload(ev, leadMin)
			res, derr := s.dispatchTrigger(ctx, q, tr, AutomationEventInput{
				WorkspaceID: t.WorkspaceID,
				UserID:      &t.UserID,
				Kind:        TriggerCalendarUpcoming,
				DedupKey:    dedup,
				Summary:     fmt.Sprintf("Upcoming meeting in <=%dm: %s", leadMin, ev.Title),
				Payload:     payload,
			}, false)
			if derr == nil && res.Status == "fired" {
				fired++
			}
		}
	}

	// 2. calendar_ended triggers (ended within the last 15 minutes).
	ended, err := q.ListAllEnabledTriggersByKind(ctx, TriggerCalendarEnded)
	if err != nil {
		return fired, err
	}
	for _, t := range ended {
		events, eerr := q.ListRecentlyEndedCalendarEventsForTriggers(ctx, store.ListRecentlyEndedCalendarEventsForTriggersParams{
			WorkspaceID: t.WorkspaceID,
			UserID:      t.UserID,
			EndAt:       now.Add(-15 * time.Minute),
			EndAt_2:     now,
		})
		if eerr != nil {
			continue
		}
		tr := triggerMeta{
			ID: t.ID, WorkspaceID: t.WorkspaceID, UserID: t.UserID,
			WorkflowID: t.WorkflowID, SpaceID: t.SpaceID, Name: t.Name,
			Kind: t.Kind, FilterJson: t.FilterJson, Enabled: t.Enabled,
			CooldownSeconds: t.CooldownSeconds, MaxRunsPerHour: t.MaxRunsPerHour,
			LastFiredAt: t.LastFiredAt,
		}
		for _, ev := range events {
			dedup := fmt.Sprintf("cal_end:%s:%d", ev.ID, ev.EndAt.Unix())
			payload := calendarEventPayload(ev, 0)
			res, derr := s.dispatchTrigger(ctx, q, tr, AutomationEventInput{
				WorkspaceID: t.WorkspaceID,
				UserID:      &t.UserID,
				Kind:        TriggerCalendarEnded,
				DedupKey:    dedup,
				Summary:     fmt.Sprintf("Meeting ended: %s", ev.Title),
				Payload:     payload,
			}, false)
			if derr == nil && res.Status == "fired" {
				fired++
			}
		}
	}

	return fired, nil
}

// AutomationTemplates returns 1-click installable flagship cross-app automation loops.
func AutomationTemplates() []AutomationTemplate {
	return []AutomationTemplate{
		{
			Slug:        "pre-meeting-brief",
			Name:        "Pre-Meeting Brief",
			Tagline:     "10 min before a meeting → pull past recordings, mail & notes",
			Description: "Fires 10 minutes before a calendar event starts, searches your recordings, mail threads, and Knowledge pages for those attendees and topic, and delivers a sharp prep brief.",
			TriggerKind: TriggerCalendarUpcoming,
			TriggerFilter: map[string]string{
				"lead_minutes": "10",
			},
			Category: "Meetings",
			Graph: WorkflowGraph{
				Nodes: []WorkflowNode{
					{
						ID: "trigger", Type: NodeTrigger, Title: "Meeting in 10 min", X: 40, Y: 160,
						Config: WorkflowConfig{TriggerKind: TriggerCalendarUpcoming, TriggerFilter: map[string]string{"lead_minutes": "10"}},
					},
					{
						ID: "gather_brief", Type: NodeAgent, Title: "Assemble prep brief", X: 280, Y: 160,
						Config: WorkflowConfig{
							Prompt:     "Prepare a crisp 1-page pre-meeting brief for the upcoming calendar event in {{input}}. Search workspace history (past recordings, mail threads, and Knowledge notes) for the attendees and meeting title. Highlight open action items, recent context, and 3 sharp questions to ask.",
							ToolScopes: []string{"knowledge", "workspace_search", "recordings", "mail_read", "calendar"},
						},
					},
					{
						ID: "post_brief", Type: NodeChat, Title: "Deliver brief to chat", X: 540, Y: 100,
						Config: WorkflowConfig{Prompt: "{{gather_brief.output}}"},
					},
					{
						ID: "save_prep_note", Type: NodeAction, Title: "Save brief to Knowledge", X: 540, Y: 230,
						Config: WorkflowConfig{
							ActionKind: "export_knowledge",
							ActionParams: map[string]string{
								"path": "Meetings/Pre-Meeting Brief",
								"mode": "append",
								"body": "\n---\n\n{{gather_brief.output}}",
							},
						},
					},
				},
				Edges: []WorkflowEdge{
					{From: "trigger", To: "gather_brief"},
					{From: "gather_brief", To: "post_brief"},
					{From: "gather_brief", To: "save_prep_note"},
				},
			},
		},
		{
			Slug:        "post-meeting-followup",
			Name:        "Post-Meeting Follow-Up",
			Tagline:     "Recording finished → summary, Knowledge note, Reminder & gated Mail draft",
			Description: "When a local meeting recording finishes transcribing, summarizes key decisions, saves a permanent Knowledge note, and branches to create Reminders and stage an approval-gated follow-up email draft when action items exist.",
			TriggerKind: TriggerRecordingFinished,
			TriggerFilter: map[string]string{
				"min_duration_sec": "60",
			},
			Category: "Meetings",
			Graph: WorkflowGraph{
				Nodes: []WorkflowNode{
					{
						ID: "trigger", Type: NodeTrigger, Title: "Recording finished", X: 40, Y: 180,
						Config: WorkflowConfig{TriggerKind: TriggerRecordingFinished, TriggerFilter: map[string]string{"min_duration_sec": "60"}},
					},
					{
						ID: "summarize_meeting", Type: NodeAgent, Title: "Summarize & extract actions", X: 260, Y: 180,
						Config: WorkflowConfig{
							Prompt:     "Review the completed meeting recording in {{input}}. Produce a crisp Markdown summary with Decisions, Key Points, and an explicit 'ACTION ITEMS:' section (or write 'NO ACTION ITEMS' if none).",
							ToolScopes: []string{"recordings", "knowledge", "calendar"},
						},
					},
					{
						ID: "save_notes", Type: NodeAction, Title: "Export Knowledge note", X: 520, Y: 80,
						Config: WorkflowConfig{
							ActionKind: "export_knowledge",
							ActionParams: map[string]string{
								"path": "Meetings/Latest Recording Summary",
								"mode": "append",
								"body": "\n---\n\n{{summarize_meeting.output}}",
							},
						},
					},
					{
						ID: "has_actions", Type: NodeBranch, Title: "Has action items?", X: 520, Y: 240,
						Config: WorkflowConfig{
							ConditionOp:    "contains",
							ConditionValue: "ACTION ITEMS:",
						},
					},
					{
						ID: "create_reminder", Type: NodeAction, Title: "Create follow-up reminder", X: 780, Y: 170,
						Config: WorkflowConfig{
							ActionKind: "create_reminder",
							ActionParams: map[string]string{
								"title":  "Follow up on meeting action items",
								"notes":  "{{summarize_meeting.output}}",
								"due_at": "+24h",
							},
						},
					},
					{
						ID: "stage_followup_mail", Type: NodeAction, Title: "Stage follow-up mail draft", X: 780, Y: 300,
						Config: WorkflowConfig{
							ActionKind: "propose_mail_draft",
							ActionParams: map[string]string{
								"subject": "Meeting follow-up & next steps",
								"body":    "{{summarize_meeting.output}}",
								"reason":  "Drafted automatically after meeting recording completed",
							},
						},
					},
				},
				Edges: []WorkflowEdge{
					{From: "trigger", To: "summarize_meeting"},
					{From: "summarize_meeting", To: "save_notes"},
					{From: "summarize_meeting", To: "has_actions"},
					{From: "has_actions", To: "create_reminder", Condition: "true", Label: "Has actions"},
					{From: "has_actions", To: "stage_followup_mail", Condition: "true", Label: "Has actions"},
				},
			},
		},
		{
			Slug:        "receipt-and-travel-intake",
			Name:        "Receipt & Travel Intake",
			Tagline:     "Receipt/travel mail → extract JSON → branch to Sheet row or Calendar proposal",
			Description: "Watches triaged mail in your Receipts or Travel folders, extracts structured fields as JSON with untrusted-input isolation, and routes travel itineraries to an approval-gated Calendar event proposal or expenses to a reminder/log.",
			TriggerKind: TriggerMailMatched,
			TriggerFilter: map[string]string{
				"folder": "Receipts",
			},
			Category: "Mail & Finance",
			Graph: WorkflowGraph{
				Nodes: []WorkflowNode{
					{
						ID: "trigger", Type: NodeTrigger, Title: "Receipt / travel mail", X: 40, Y: 180,
						Config: WorkflowConfig{TriggerKind: TriggerMailMatched, TriggerFilter: map[string]string{"folder": "Receipts"}},
					},
					{
						ID: "extract_json", Type: NodeAgent, Title: "Extract structured fields", X: 260, Y: 180,
						Config: WorkflowConfig{
							Prompt: "Extract a strict JSON object from the untrusted email summary in {{input}} with keys: kind ('travel' or 'expense'), title, merchant, amount, date (YYYY-MM-DD), and notes. Output JSON only.",
						},
					},
					{
						ID: "route_kind", Type: NodeBranch, Title: "Travel or expense?", X: 500, Y: 180,
						Config: WorkflowConfig{
							ConditionOp:    "json_field",
							ConditionField: "kind",
							ConditionValue: "travel",
						},
					},
					{
						ID: "propose_trip", Type: NodeAction, Title: "Propose travel event", X: 760, Y: 100,
						Config: WorkflowConfig{
							ActionKind: "propose_calendar_event",
							ActionParams: map[string]string{
								"title":  "Travel booking from email",
								"notes":  "{{extract_json.output}}",
								"reason": "Extracted travel reservation from incoming mail",
							},
						},
					},
					{
						ID: "review_expense", Type: NodeGate, Title: "Approve expense note", X: 700, Y: 250,
						Config: WorkflowConfig{
							Prompt: "Review the extracted expense from untrusted mail before writing it to Knowledge.",
							Show:   []string{"extract_json"},
						},
					},
					{
						ID: "log_expense", Type: NodeAction, Title: "Log expense note", X: 940, Y: 250,
						Config: WorkflowConfig{
							ActionKind: "export_knowledge",
							ActionParams: map[string]string{
								"path": "Finance/Incoming Receipts",
								"mode": "append",
								"body": "\n- {{extract_json.output}}",
							},
						},
					},
				},
				Edges: []WorkflowEdge{
					{From: "trigger", To: "extract_json"},
					{From: "extract_json", To: "route_kind"},
					{From: "route_kind", To: "propose_trip", Condition: "true", Label: "Travel"},
					{From: "route_kind", To: "review_expense", Condition: "false", Label: "Expense"},
					{From: "review_expense", To: "log_expense"},
				},
			},
		},
	}
}

// InstallAutomationTemplate creates, saves, publishes, and wires a 1-click flagship template + trigger.
func (s *Service) InstallAutomationTemplate(ctx context.Context, ws, user uuid.UUID, slug string, spaceID *uuid.UUID) (store.Workflow, WorkflowTriggerView, error) {
	templates := AutomationTemplates()
	idx := slices.IndexFunc(templates, func(t AutomationTemplate) bool { return t.Slug == strings.TrimSpace(slug) })
	if idx < 0 {
		return store.Workflow{}, WorkflowTriggerView{}, apperr.ErrNotFound
	}
	tpl := templates[idx]
	wf, err := s.CreateWorkflow(ctx, ws, user, tpl.Name, tpl.Description)
	if err != nil {
		return store.Workflow{}, WorkflowTriggerView{}, err
	}
	wf, err = s.SaveWorkflow(ctx, ws, user, wf.ID, WorkflowEdit{Graph: &tpl.Graph})
	if err != nil {
		return store.Workflow{}, WorkflowTriggerView{}, err
	}
	wf, err = s.PublishWorkflow(ctx, ws, user, wf.ID)
	if err != nil {
		return store.Workflow{}, WorkflowTriggerView{}, err
	}
	trig, _, err := s.CreateTrigger(ctx, ws, user, TriggerCreateInput{
		WorkflowID: wf.ID,
		SpaceID:    spaceID,
		Name:       tpl.Name + " Trigger",
		Kind:       tpl.TriggerKind,
		Filter:     tpl.TriggerFilter,
	})
	if err != nil {
		return store.Workflow{}, WorkflowTriggerView{}, err
	}
	return wf, trig, nil
}

// --- Helpers ---

func matchesTriggerFilter(kind string, filter map[string]string, payload map[string]any) (bool, string) {
	if len(filter) == 0 {
		return true, "No filters configured"
	}
	getStr := func(key string) string {
		if payload == nil {
			return ""
		}
		v, ok := payload[key]
		if !ok || v == nil {
			return ""
		}
		return fmt.Sprint(v)
	}
	containsCI := func(haystack, needle string) bool {
		return strings.Contains(strings.ToLower(haystack), strings.ToLower(strings.TrimSpace(needle)))
	}

	switch kind {
	case TriggerRecordingFinished:
		if minSecStr := strings.TrimSpace(filter["min_duration_sec"]); minSecStr != "" {
			if minSec, err := strconv.Atoi(minSecStr); err == nil && minSec > 0 {
				durSec := payloadInt(payload["duration_sec"])
				if durSec == 0 {
					durSec = payloadInt(payload["duration_ms"]) / 1000
				}
				if durSec < minSec {
					return false, fmt.Sprintf("Recording duration %ds is below minimum %ds", durSec, minSec)
				}
			}
		}
		if sub := strings.TrimSpace(filter["title_contains"]); sub != "" && !containsCI(getStr("title"), sub) {
			return false, fmt.Sprintf("Recording title %q does not contain %q", getStr("title"), sub)
		}
		if sk := strings.TrimSpace(filter["source_kind"]); sk != "" && !strings.EqualFold(getStr("source_kind"), sk) {
			return false, fmt.Sprintf("Recording source_kind %q != %q", getStr("source_kind"), sk)
		}
	case TriggerCalendarUpcoming, TriggerCalendarEnded:
		if cal := strings.TrimSpace(filter["calendar_name"]); cal != "" && !containsCI(getStr("calendar_name"), cal) {
			return false, fmt.Sprintf("Calendar %q does not match %q", getStr("calendar_name"), cal)
		}
		if sub := strings.TrimSpace(filter["title_contains"]); sub != "" && !containsCI(getStr("title"), sub) {
			return false, fmt.Sprintf("Event title %q does not contain %q", getStr("title"), sub)
		}
		if att := strings.TrimSpace(filter["attendee_contains"]); att != "" && !containsCI(getStr("attendees"), att) {
			return false, fmt.Sprintf("Attendees do not match %q", att)
		}
	case TriggerMailMatched:
		if folder := strings.TrimSpace(filter["folder"]); folder != "" {
			if !strings.EqualFold(getStr("target_folder"), folder) && !strings.EqualFold(getStr("source_folder"), folder) {
				return false, fmt.Sprintf("Mail folder %q/%q does not match %q", getStr("source_folder"), getStr("target_folder"), folder)
			}
		}
		if sender := strings.TrimSpace(filter["sender"]); sender != "" && !containsCI(getStr("from_email")+" "+getStr("from_name"), sender) {
			return false, fmt.Sprintf("Sender does not match %q", sender)
		}
		if sub := strings.TrimSpace(filter["subject_contains"]); sub != "" && !containsCI(getStr("subject"), sub) {
			return false, fmt.Sprintf("Subject does not contain %q", sub)
		}
		if act := strings.TrimSpace(filter["action"]); act != "" && !strings.EqualFold(getStr("action"), act) {
			return false, fmt.Sprintf("Triage action %q != %q", getStr("action"), act)
		}
	case TriggerPREvent:
		if et := strings.TrimSpace(filter["event_type"]); et != "" && !strings.EqualFold(getStr("event_type"), et) {
			return false, fmt.Sprintf("PR event_type %q != %q", getStr("event_type"), et)
		}
		if repo := strings.TrimSpace(filter["repo_contains"]); repo != "" && !containsCI(getStr("repo"), repo) {
			return false, fmt.Sprintf("Repo %q does not contain %q", getStr("repo"), repo)
		}
	case TriggerKnowledgeUpdated:
		if pref := strings.Trim(strings.TrimSpace(filter["folder_prefix"]), "/"); pref != "" {
			p := strings.Trim(getStr("path"), "/")
			if !strings.HasPrefix(strings.ToLower(p), strings.ToLower(pref)+"/") && !strings.EqualFold(p, pref) {
				return false, fmt.Sprintf("Page path %q is outside %q", p, pref)
			}
		}
		if tag := strings.TrimSpace(filter["tag"]); tag != "" && !containsCI(getStr("tags"), tag) {
			return false, fmt.Sprintf("Page tags do not contain %q", tag)
		}
		if sub := strings.TrimSpace(filter["path_contains"]); sub != "" && !containsCI(getStr("path"), sub) {
			return false, fmt.Sprintf("Page path %q does not contain %q", getStr("path"), sub)
		}
	case TriggerWebhook:
		if et := strings.TrimSpace(filter["event_type"]); et != "" && !strings.EqualFold(getStr("event_type"), et) {
			return false, fmt.Sprintf("Webhook event_type %q != %q", getStr("event_type"), et)
		}
	}
	return true, "Matched"
}

func formatTriggerWorkflowInput(triggerName string, ev AutomationEventInput) string {
	var b strings.Builder
	fmt.Fprintf(&b, "Trigger: %s (%s)\n", triggerName, ev.Kind)
	if strings.TrimSpace(ev.Summary) != "" {
		fmt.Fprintf(&b, "Summary: %s\n", strings.TrimSpace(ev.Summary))
	}
	if len(ev.Payload) > 0 {
		if raw, err := json.MarshalIndent(ev.Payload, "", "  "); err == nil {
			b.WriteString("\nEvent payload (JSON):\n```json\n")
			b.Write(raw)
			b.WriteString("\n```\n")
		}
	}
	return b.String()
}

func calendarEventPayload(ev store.CalendarEvent, leadMinutes int) map[string]any {
	var atts []struct {
		Name  string `json:"name"`
		Email string `json:"email"`
	}
	_ = json.Unmarshal(ev.AttendeesJson, &atts)
	var names []string
	for _, a := range atts {
		if a.Name != "" {
			names = append(names, a.Name)
		} else if a.Email != "" {
			names = append(names, a.Email)
		}
	}
	return map[string]any{
		"event_id":      ev.ID.String(),
		"title":         ev.Title,
		"calendar_name": ev.CalendarName,
		"start_at":      ev.StartAt.Format(time.RFC3339),
		"end_at":        ev.EndAt.Format(time.RFC3339),
		"location":      ev.Location,
		"notes":         ev.Notes,
		"attendees":     strings.Join(names, ", "),
		"lead_minutes":  leadMinutes,
	}
}

func defaultSamplePayloadForTrigger(kind string) map[string]any {
	switch kind {
	case TriggerRecordingFinished:
		return map[string]any{
			"title":        "Weekly Architecture Sync",
			"source_kind":  "meeting",
			"duration_sec": 1800,
			"summary":      "Agreed to roll out event-driven workflows and follow up with Julia on Q4 milestones.",
		}
	case TriggerCalendarUpcoming, TriggerCalendarEnded:
		return map[string]any{
			"title":         "Design Review with Julia",
			"calendar_name": "Work",
			"attendees":     "Julia, Liam",
			"start_at":      time.Now().UTC().Add(10 * time.Minute).Format(time.RFC3339),
			"notes":         "Review Q4 roadmap and action items",
		}
	case TriggerMailMatched:
		return map[string]any{
			"from_email":    "receipts@airline.test",
			"from_name":     "Airline Receipts",
			"subject":       "Flight confirmation SFO -> SEA",
			"source_folder": "INBOX",
			"target_folder": "Receipts",
			"action":        "move",
			"reason":        "Travel receipt detected",
		}
	case TriggerPREvent:
		return map[string]any{
			"event_type": "ci_failed",
			"repo":       "liamphmurphy/vesper",
			"pr_number":  758,
			"title":      "feat: automations and context fabric",
		}
	case TriggerKnowledgeUpdated:
		return map[string]any{
			"path":  "Projects/Vesper/Roadmap",
			"title": "Roadmap",
			"tags":  "roadmap, priority",
		}
	default:
		return map[string]any{
			"event_type": "custom",
			"source":     "dry-run",
			"message":    "Sample webhook payload",
		}
	}
}

func mintWebhookSecret() (plain, hash string) {
	var raw [24]byte
	_, _ = rand.Read(raw[:])
	plain = "vesper_wh_" + hex.EncodeToString(raw[:])
	sum := sha256.Sum256([]byte(plain))
	return plain, hex.EncodeToString(sum[:])
}

func verifyWebhookSecret(provided, storedHash string) bool {
	if strings.TrimSpace(provided) == "" || storedHash == "" {
		return false
	}
	sum := sha256.Sum256([]byte(strings.TrimSpace(provided)))
	got := hex.EncodeToString(sum[:])
	return subtle.ConstantTimeCompare([]byte(got), []byte(storedHash)) == 1
}

func cleanStringMap(in map[string]string) map[string]string {
	out := map[string]string{}
	for k, v := range in {
		kk := strings.TrimSpace(k)
		vv := strings.TrimSpace(v)
		if kk != "" && vv != "" {
			out[kk] = vv
		}
	}
	return out
}

func parseFilterMap(raw json.RawMessage) map[string]string {
	out := map[string]string{}
	if len(raw) > 2 {
		_ = json.Unmarshal(raw, &out)
	}
	return out
}

func payloadInt(v any) int {
	switch n := v.(type) {
	case int:
		return n
	case int64:
		return int(n)
	case float64:
		return int(n)
	case string:
		i, _ := strconv.Atoi(strings.TrimSpace(n))
		return i
	}
	return 0
}

func triggerViewFromBase(r store.WorkflowTrigger, wfName string, wfVer int) WorkflowTriggerView {
	webhookPath := ""
	if r.Kind == TriggerWebhook {
		webhookPath = "/api/v1/webhooks/triggers/" + r.ID.String()
	}
	return WorkflowTriggerView{
		ID:                       r.ID,
		WorkflowID:               r.WorkflowID,
		WorkflowName:             wfName,
		WorkflowPublishedVersion: wfVer,
		SpaceID:                  r.SpaceID,
		Name:                     r.Name,
		Kind:                     r.Kind,
		Filter:                   parseFilterMap(r.FilterJson),
		Enabled:                  r.Enabled,
		CooldownSeconds:          int(r.CooldownSeconds),
		MaxRunsPerHour:           int(r.MaxRunsPerHour),
		HasWebhookSecret:         r.WebhookSecretHash != "",
		WebhookPath:              webhookPath,
		LastFiredAt:              r.LastFiredAt,
		RunCount:                 int(r.RunCount),
		LastError:                r.LastError,
		CreatedAt:                r.CreatedAt,
		UpdatedAt:                r.UpdatedAt,
	}
}

func triggerViewFromListRow(r store.ListWorkflowTriggersRow) WorkflowTriggerView {
	return triggerViewFromBase(store.WorkflowTrigger{
		ID: r.ID, WorkspaceID: r.WorkspaceID, UserID: r.UserID,
		WorkflowID: r.WorkflowID, SpaceID: r.SpaceID, Name: r.Name,
		Kind: r.Kind, FilterJson: r.FilterJson, Enabled: r.Enabled,
		CooldownSeconds: r.CooldownSeconds, MaxRunsPerHour: r.MaxRunsPerHour,
		WebhookSecretHash: r.WebhookSecretHash, LastFiredAt: r.LastFiredAt,
		RunCount: r.RunCount, LastError: r.LastError, CreatedAt: r.CreatedAt, UpdatedAt: r.UpdatedAt,
	}, r.WorkflowName, int(r.WorkflowPublishedVersion))
}

func triggerViewFromGetRow(r store.GetWorkflowTriggerRow) WorkflowTriggerView {
	return triggerViewFromBase(store.WorkflowTrigger{
		ID: r.ID, WorkspaceID: r.WorkspaceID, UserID: r.UserID,
		WorkflowID: r.WorkflowID, SpaceID: r.SpaceID, Name: r.Name,
		Kind: r.Kind, FilterJson: r.FilterJson, Enabled: r.Enabled,
		CooldownSeconds: r.CooldownSeconds, MaxRunsPerHour: r.MaxRunsPerHour,
		WebhookSecretHash: r.WebhookSecretHash, LastFiredAt: r.LastFiredAt,
		RunCount: r.RunCount, LastError: r.LastError, CreatedAt: r.CreatedAt, UpdatedAt: r.UpdatedAt,
	}, r.WorkflowName, int(r.WorkflowPublishedVersion))
}
