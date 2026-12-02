package msgbridge

import (
	"context"
	"errors"
	"fmt"
	"strings"
	"sync"
	"time"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"
	"github.com/jackc/pgx/v5/pgxpool"
)

// Config is the per-workspace Messaging Bridge configuration.
type Config struct {
	WorkspaceID       uuid.UUID  `json:"workspace_id"`
	Enabled           bool       `json:"enabled"`
	Transport         string     `json:"transport"`
	AllowlistedSender []string   `json:"allowlisted_senders"`
	DefaultSpaceID    *uuid.UUID `json:"default_space_id,omitempty"`
	QuietHoursEnabled bool       `json:"quiet_hours_enabled"`
	QuietHoursStart   string     `json:"quiet_hours_start"`
	QuietHoursEnd     string     `json:"quiet_hours_end"`
	CoalesceWindowSec int        `json:"coalesce_window_sec"`
	HighRiskConfirm   bool       `json:"high_risk_confirm"`
	UpdatedAt         time.Time  `json:"updated_at"`
}

// TriageItem represents a Needs You item assigned a short Crockford code.
type TriageItem struct {
	ID             uuid.UUID  `json:"id"`
	WorkspaceID    uuid.UUID  `json:"workspace_id"`
	Code           string     `json:"code"`
	ItemKind       string     `json:"item_kind"`
	ItemID         string     `json:"item_id"`
	Title          string     `json:"title"`
	HighRisk       bool       `json:"high_risk"`
	PendingConfirm bool       `json:"pending_confirm"`
	SnoozedUntil   *time.Time `json:"snoozed_until,omitempty"`
	ResolvedAt     *time.Time `json:"resolved_at,omitempty"`
	CreatedAt      time.Time  `json:"created_at"`
}

// TriageActionFunc executes an approval or rejection against Vesper's domain API.
type TriageActionFunc func(ctx context.Context, workspaceID uuid.UUID, item TriageItem, approve bool) error

// ChatRouteFunc routes a free-form inbound message into a Space/Persona chat turn.
type ChatRouteFunc func(ctx context.Context, workspaceID uuid.UUID, defaultSpaceID *uuid.UUID, spaceSlug, persona, prompt string) (string, error)

// InboundResult is returned by HandleInbound.
type InboundResult struct {
	Accepted bool          `json:"accepted"`
	Command  ParsedCommand `json:"command,omitempty"`
	Reply    string        `json:"reply,omitempty"`
}

// Service manages Messaging Bridge config, triage codes, security boundaries,
// rate limiting, and pluggable transports.
type Service struct {
	pool       *pgxpool.Pool
	transports map[string]Transport
	now        func() time.Time
	onTriage   TriageActionFunc
	onChat     ChatRouteFunc

	rateMu    sync.Mutex
	sentTimes map[uuid.UUID][]time.Time
}

const maxNotificationsPerHour = 30

func NewService(pool *pgxpool.Pool, transports ...Transport) *Service {
	tm := map[string]Transport{}
	for _, t := range transports {
		if t != nil {
			tm[t.Name()] = t
		}
	}
	if _, ok := tm["imessage"]; !ok {
		tm["imessage"] = &IMessageAdapter{}
	}
	if _, ok := tm["signal"]; !ok {
		tm["signal"] = &SignalAdapter{}
	}
	return &Service{
		pool:       pool,
		transports: tm,
		now:        time.Now,
		sentTimes:  map[uuid.UUID][]time.Time{},
	}
}

func (s *Service) SetCallbacks(onTriage TriageActionFunc, onChat ChatRouteFunc) {
	s.onTriage = onTriage
	s.onChat = onChat
}

func (s *Service) Transport(name string) Transport {
	if t, ok := s.transports[name]; ok {
		return t
	}
	return s.transports["imessage"]
}

func (s *Service) Health(ctx context.Context) []TransportHealth {
	out := make([]TransportHealth, 0, len(s.transports))
	for _, name := range []string{"imessage", "signal"} {
		if t, ok := s.transports[name]; ok {
			out = append(out, t.Health(ctx))
		}
	}
	return out
}

func (s *Service) GetConfig(ctx context.Context, wsID uuid.UUID) (Config, error) {
	cfg := Config{
		WorkspaceID:       wsID,
		Enabled:           false,
		Transport:         "imessage",
		AllowlistedSender: []string{},
		QuietHoursEnabled: true,
		QuietHoursStart:   "22:00",
		QuietHoursEnd:     "07:00",
		CoalesceWindowSec: 45,
		HighRiskConfirm:   true,
	}
	if s.pool == nil {
		return cfg, nil
	}
	err := s.pool.QueryRow(ctx, `
		SELECT workspace_id, enabled, transport, allowlisted_senders, default_space_id,
		       quiet_hours_enabled, quiet_hours_start, quiet_hours_end,
		       coalesce_window_sec, high_risk_confirm, updated_at
		FROM messaging_bridge_configs
		WHERE workspace_id = $1
	`, wsID).Scan(
		&cfg.WorkspaceID, &cfg.Enabled, &cfg.Transport, &cfg.AllowlistedSender, &cfg.DefaultSpaceID,
		&cfg.QuietHoursEnabled, &cfg.QuietHoursStart, &cfg.QuietHoursEnd,
		&cfg.CoalesceWindowSec, &cfg.HighRiskConfirm, &cfg.UpdatedAt,
	)
	if errors.Is(err, pgx.ErrNoRows) {
		return cfg, nil
	}
	if err != nil {
		return Config{}, err
	}
	if cfg.AllowlistedSender == nil {
		cfg.AllowlistedSender = []string{}
	}
	return cfg, nil
}

func (s *Service) UpdateConfig(ctx context.Context, cfg Config) (Config, error) {
	if cfg.Transport == "" {
		cfg.Transport = "imessage"
	}
	if cfg.Transport != "imessage" && cfg.Transport != "signal" {
		return Config{}, fmt.Errorf("unsupported transport %q", cfg.Transport)
	}
	if cfg.CoalesceWindowSec <= 0 {
		cfg.CoalesceWindowSec = 45
	}
	if cfg.QuietHoursStart == "" {
		cfg.QuietHoursStart = "22:00"
	}
	if cfg.QuietHoursEnd == "" {
		cfg.QuietHoursEnd = "07:00"
	}
	cleaned := make([]string, 0, len(cfg.AllowlistedSender))
	for _, raw := range cfg.AllowlistedSender {
		if norm := NormalizeSender(raw); norm != "" {
			cleaned = append(cleaned, norm)
		}
	}
	cfg.AllowlistedSender = cleaned
	if s.pool == nil {
		cfg.UpdatedAt = s.now()
		return cfg, nil
	}
	err := s.pool.QueryRow(ctx, `
		INSERT INTO messaging_bridge_configs (
			workspace_id, enabled, transport, allowlisted_senders, default_space_id,
			quiet_hours_enabled, quiet_hours_start, quiet_hours_end,
			coalesce_window_sec, high_risk_confirm, updated_at
		) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,now())
		ON CONFLICT (workspace_id) DO UPDATE SET
			enabled = EXCLUDED.enabled,
			transport = EXCLUDED.transport,
			allowlisted_senders = EXCLUDED.allowlisted_senders,
			default_space_id = EXCLUDED.default_space_id,
			quiet_hours_enabled = EXCLUDED.quiet_hours_enabled,
			quiet_hours_start = EXCLUDED.quiet_hours_start,
			quiet_hours_end = EXCLUDED.quiet_hours_end,
			coalesce_window_sec = EXCLUDED.coalesce_window_sec,
			high_risk_confirm = EXCLUDED.high_risk_confirm,
			updated_at = now()
		RETURNING updated_at
	`, cfg.WorkspaceID, cfg.Enabled, cfg.Transport, cfg.AllowlistedSender, cfg.DefaultSpaceID,
		cfg.QuietHoursEnabled, cfg.QuietHoursStart, cfg.QuietHoursEnd,
		cfg.CoalesceWindowSec, cfg.HighRiskConfirm).Scan(&cfg.UpdatedAt)
	if err != nil {
		return Config{}, err
	}
	return cfg, nil
}

func (s *Service) AssignTriageCode(ctx context.Context, wsID uuid.UUID, itemKind, itemID, title string, highRisk bool) (TriageItem, error) {
	code := GenerateTriageCode()
	item := TriageItem{
		ID:          uuid.New(),
		WorkspaceID: wsID,
		Code:        code,
		ItemKind:    itemKind,
		ItemID:      itemID,
		Title:       ScrubSecrets(title),
		HighRisk:    highRisk,
		CreatedAt:   s.now(),
	}
	if s.pool == nil {
		return item, nil
	}
	err := s.pool.QueryRow(ctx, `
		INSERT INTO messaging_bridge_triage_codes (id, workspace_id, code, item_kind, item_id, title, high_risk)
		VALUES ($1,$2,$3,$4,$5,$6,$7)
		RETURNING created_at
	`, item.ID, item.WorkspaceID, item.Code, item.ItemKind, item.ItemID, item.Title, item.HighRisk).Scan(&item.CreatedAt)
	if err != nil {
		return TriageItem{}, err
	}
	return item, nil
}

func (s *Service) ListPendingTriage(ctx context.Context, wsID uuid.UUID) ([]TriageItem, error) {
	if s.pool == nil {
		return []TriageItem{}, nil
	}
	rows, err := s.pool.Query(ctx, `
		SELECT id, workspace_id, code, item_kind, item_id, title, high_risk, pending_confirm, snoozed_until, resolved_at, created_at
		FROM messaging_bridge_triage_codes
		WHERE workspace_id = $1 AND resolved_at IS NULL
		ORDER BY created_at DESC
		LIMIT 50
	`, wsID)
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	out := []TriageItem{}
	for rows.Next() {
		var it TriageItem
		if err := rows.Scan(&it.ID, &it.WorkspaceID, &it.Code, &it.ItemKind, &it.ItemID, &it.Title,
			&it.HighRisk, &it.PendingConfirm, &it.SnoozedUntil, &it.ResolvedAt, &it.CreatedAt); err != nil {
			return nil, err
		}
		out = append(out, it)
	}
	return out, rows.Err()
}

// HandleInbound enforces the strict sender allowlist BEFORE persistence or LLM
// invocation, executes deterministic triage commands with 0 LLM tokens, and
// routes free-form text to the configured default Space (or #space/@persona).
func (s *Service) HandleInbound(ctx context.Context, wsID uuid.UUID, msg InboundMessage) (InboundResult, error) {
	cfg, err := s.GetConfig(ctx, wsID)
	if err != nil {
		return InboundResult{}, err
	}
	if !cfg.Enabled || !IsAllowlisted(msg.Sender, cfg.AllowlistedSender) {
		// Drop silently before persistence or LLM invocation.
		return InboundResult{Accepted: false}, nil
	}

	if s.pool != nil {
		_, _ = s.pool.Exec(ctx, `
			INSERT INTO messaging_bridge_messages (workspace_id, direction, transport, sender, body, external_id, status)
			VALUES ($1, 'inbound', $2, $3, $4, $5, 'received')
		`, wsID, msg.Transport, NormalizeSender(msg.Sender), ScrubSecrets(msg.Body), string(msg.ExternalID))
	}

	cmd := ParseInbound(msg.Body)
	switch cmd.Kind {
	case CommandPending:
		items, err := s.ListPendingTriage(ctx, wsID)
		if err != nil {
			return InboundResult{Accepted: true, Command: cmd}, err
		}
		if len(items) == 0 {
			return InboundResult{Accepted: true, Command: cmd, Reply: "No pending Needs You items."}, nil
		}
		var lines []string
		for i, it := range items {
			tag := ""
			if it.HighRisk {
				tag = " [high-risk]"
			}
			lines = append(lines, fmt.Sprintf("%d. [%s] %s%s", i+1, it.Code, it.Title, tag))
		}
		return InboundResult{Accepted: true, Command: cmd, Reply: strings.Join(lines, "\n")}, nil

	case CommandApprove, CommandConfirm, CommandReject, CommandSnooze:
		return s.handleTriageCommand(ctx, wsID, cfg, cmd)

	default:
		if s.onChat != nil {
			reply, err := s.onChat(ctx, wsID, cfg.DefaultSpaceID, cmd.SpaceSlug, cmd.Persona, cmd.PromptText)
			if err != nil {
				return InboundResult{Accepted: true, Command: cmd}, err
			}
			return InboundResult{Accepted: true, Command: cmd, Reply: ScrubSecrets(reply)}, nil
		}
		return InboundResult{
			Accepted: true,
			Command:  cmd,
			Reply:    "Routed to Space chat.",
		}, nil
	}
}

func (s *Service) handleTriageCommand(ctx context.Context, wsID uuid.UUID, cfg Config, cmd ParsedCommand) (InboundResult, error) {
	if s.pool == nil {
		return InboundResult{Accepted: true, Command: cmd, Reply: fmt.Sprintf("Processed %s %s.", cmd.Kind, cmd.Code)}, nil
	}
	var item TriageItem
	err := s.pool.QueryRow(ctx, `
		SELECT id, workspace_id, code, item_kind, item_id, title, high_risk, pending_confirm, snoozed_until, resolved_at, created_at
		FROM messaging_bridge_triage_codes
		WHERE workspace_id = $1 AND code = $2 AND resolved_at IS NULL
	`, wsID, cmd.Code).Scan(
		&item.ID, &item.WorkspaceID, &item.Code, &item.ItemKind, &item.ItemID, &item.Title,
		&item.HighRisk, &item.PendingConfirm, &item.SnoozedUntil, &item.ResolvedAt, &item.CreatedAt,
	)
	if errors.Is(err, pgx.ErrNoRows) {
		return InboundResult{Accepted: true, Command: cmd, Reply: fmt.Sprintf("No open item for code %s.", cmd.Code)}, nil
	}
	if err != nil {
		return InboundResult{Accepted: true, Command: cmd}, err
	}

	switch cmd.Kind {
	case CommandApprove:
		if item.HighRisk && cfg.HighRiskConfirm && !item.PendingConfirm {
			_, _ = s.pool.Exec(ctx, `UPDATE messaging_bridge_triage_codes SET pending_confirm = TRUE WHERE id = $1`, item.ID)
			return InboundResult{
				Accepted: true,
				Command:  cmd,
				Reply:    fmt.Sprintf("[%s] High-risk action (%s): %s. Reply `confirm %s` to proceed.", item.Code, item.ItemKind, item.Title, item.Code),
			}, nil
		}
		if s.onTriage != nil {
			if err := s.onTriage(ctx, wsID, item, true); err != nil {
				return InboundResult{Accepted: true, Command: cmd}, err
			}
		}
		_, _ = s.pool.Exec(ctx, `UPDATE messaging_bridge_triage_codes SET resolved_at = now() WHERE id = $1`, item.ID)
		return InboundResult{Accepted: true, Command: cmd, Reply: fmt.Sprintf("Approved [%s]: %s.", item.Code, item.Title)}, nil

	case CommandConfirm:
		if s.onTriage != nil {
			if err := s.onTriage(ctx, wsID, item, true); err != nil {
				return InboundResult{Accepted: true, Command: cmd}, err
			}
		}
		_, _ = s.pool.Exec(ctx, `UPDATE messaging_bridge_triage_codes SET resolved_at = now(), pending_confirm = FALSE WHERE id = $1`, item.ID)
		return InboundResult{Accepted: true, Command: cmd, Reply: fmt.Sprintf("Confirmed & approved [%s]: %s.", item.Code, item.Title)}, nil

	case CommandReject:
		if s.onTriage != nil {
			if err := s.onTriage(ctx, wsID, item, false); err != nil {
				return InboundResult{Accepted: true, Command: cmd}, err
			}
		}
		_, _ = s.pool.Exec(ctx, `UPDATE messaging_bridge_triage_codes SET resolved_at = now() WHERE id = $1`, item.ID)
		return InboundResult{Accepted: true, Command: cmd, Reply: fmt.Sprintf("Rejected [%s]: %s.", item.Code, item.Title)}, nil

	case CommandSnooze:
		until := s.now().Add(cmd.Duration)
		_, _ = s.pool.Exec(ctx, `UPDATE messaging_bridge_triage_codes SET snoozed_until = $2 WHERE id = $1`, item.ID, until)
		return InboundResult{Accepted: true, Command: cmd, Reply: fmt.Sprintf("Snoozed [%s] until %s.", item.Code, until.Format(time.RFC822))}, nil
	}
	return InboundResult{Accepted: true, Command: cmd}, nil
}

// SendNotification sends a secret-scrubbed, rate-limited alert to the first
// allowlisted recipient on the configured transport.
func (s *Service) SendNotification(ctx context.Context, wsID uuid.UUID, title, body string, bypassQuietHours bool) (ExternalMessageID, error) {
	cfg, err := s.GetConfig(ctx, wsID)
	if err != nil {
		return "", err
	}
	if !cfg.Enabled {
		return "", errors.New("messaging bridge is disabled")
	}
	if len(cfg.AllowlistedSender) == 0 {
		return "", errors.New("no allowlisted recipient configured")
	}
	now := s.now()
	if !bypassQuietHours && cfg.QuietHoursEnabled && InQuietHours(now, cfg.QuietHoursStart, cfg.QuietHoursEnd) {
		return "", errors.New("suppressed by quiet hours")
	}
	if !s.allowRate(wsID, now) {
		return "", errors.New("rate limit exceeded for channel notifications")
	}

	payload := AlertPayload{
		Recipient: cfg.AllowlistedSender[0],
		Title:     ScrubSecrets(title),
		Body:      ScrubSecrets(body),
	}
	tr := s.Transport(cfg.Transport)
	extID, err := tr.SendAlert(ctx, payload)
	status := "sent"
	if err != nil {
		status = "failed"
	}
	if s.pool != nil {
		_, _ = s.pool.Exec(ctx, `
			INSERT INTO messaging_bridge_messages (workspace_id, direction, transport, sender, body, external_id, status)
			VALUES ($1, 'outbound', $2, $3, $4, $5, $6)
		`, wsID, tr.Name(), payload.Recipient, formatAlertText(payload), string(extID), status)
	}
	return extID, err
}

func (s *Service) SendTestAlert(ctx context.Context, wsID uuid.UUID) (ExternalMessageID, error) {
	return s.SendNotification(ctx, wsID, "Vesper Test Alert", "Messaging Bridge is connected and ready for Needs You triage.", true)
}

func (s *Service) allowRate(wsID uuid.UUID, now time.Time) bool {
	s.rateMu.Lock()
	defer s.rateMu.Unlock()
	cutoff := now.Add(-time.Hour)
	prev := s.sentTimes[wsID]
	kept := prev[:0]
	for _, ts := range prev {
		if ts.After(cutoff) {
			kept = append(kept, ts)
		}
	}
	if len(kept) >= maxNotificationsPerHour {
		s.sentTimes[wsID] = kept
		return false
	}
	s.sentTimes[wsID] = append(kept, now)
	return true
}
