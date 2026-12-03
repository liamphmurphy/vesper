package heartbeat

import (
	"context"
	"encoding/json"
	"fmt"
	"strings"
	"time"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"
	"github.com/jackc/pgx/v5/pgxpool"

	"github.com/liamphmurphy/vesper/server/internal/msgbridge"
)

// Config controls how the Heartbeat Digest aggregates signals and decides
// whether urgency is high enough to interrupt the person.
type Config struct {
	WorkspaceID       uuid.UUID `json:"workspace_id"`
	Enabled           bool      `json:"enabled"`
	IntervalMinutes   int       `json:"interval_minutes"`
	UrgencyThreshold  int       `json:"urgency_threshold"`
	IncludeNeedsYou   bool      `json:"include_needs_you"`
	IncludeMail       bool      `json:"include_mail"`
	IncludePRChecks   bool      `json:"include_pr_checks"`
	IncludeFSRS       bool      `json:"include_fsrs"`
	IncludeCalendar   bool      `json:"include_calendar"`
	NotifyBridge      bool      `json:"notify_bridge"`
	QuietHoursEnabled bool      `json:"quiet_hours_enabled"`
	QuietHoursStart   string    `json:"quiet_hours_start"`
	QuietHoursEnd     string    `json:"quiet_hours_end"`
	UpdatedAt         time.Time `json:"updated_at"`
}

// DefaultConfig returns sensible low-noise defaults.
func DefaultConfig(wsID uuid.UUID) Config {
	return Config{
		WorkspaceID:       wsID,
		Enabled:           true,
		IntervalMinutes:   60,
		UrgencyThreshold:  60,
		IncludeNeedsYou:   true,
		IncludeMail:       true,
		IncludePRChecks:   true,
		IncludeFSRS:       true,
		IncludeCalendar:   true,
		NotifyBridge:      true,
		QuietHoursEnabled: true,
		QuietHoursStart:   "22:00",
		QuietHoursEnd:     "07:00",
	}
}

// Signal represents one actionable feed item included in a Heartbeat pass.
type Signal struct {
	Source    string `json:"source"` // "needs_you" | "mail" | "pr_checks" | "fsrs" | "calendar"
	Title     string `json:"title"`
	Detail    string `json:"detail"`
	Urgency   int    `json:"urgency"` // 0-100 contribution
	Count     int    `json:"count"`
	ActionURL string `json:"action_url,omitempty"`
}

// Digest is the persisted output of a single Heartbeat evaluation pass.
type Digest struct {
	ID           uuid.UUID `json:"id"`
	WorkspaceID  uuid.UUID `json:"workspace_id"`
	UrgencyScore int       `json:"urgency_score"`
	Threshold    int       `json:"threshold"`
	Interrupted  bool      `json:"interrupted"`
	Summary      string    `json:"summary"`
	Signals      []Signal  `json:"signals"`
	CreatedAt    time.Time `json:"created_at"`
}

// ScoreSignals computes a bounded 0-100 composite urgency score and concise
// human summary from a slice of feed signals.
func ScoreSignals(signals []Signal) (int, string) {
	if len(signals) == 0 {
		return 0, "All quiet — nothing crosses the urgency threshold."
	}
	total := 0
	parts := make([]string, 0, len(signals))
	for _, s := range signals {
		total += s.Urgency
		parts = append(parts, s.Title)
	}
	if total > 100 {
		total = 100
	}
	return total, strings.Join(parts, " · ")
}

// ShouldInterrupt decides whether a digest should alert the person based on
// score, threshold, and quiet hours.
func ShouldInterrupt(score int, cfg Config, now time.Time) bool {
	if score < cfg.UrgencyThreshold {
		return false
	}
	if cfg.QuietHoursEnabled && msgbridge.InQuietHours(now, cfg.QuietHoursStart, cfg.QuietHoursEnd) {
		return false
	}
	return true
}

// Service evaluates threshold-driven Heartbeat digests and persists history.
type Service struct {
	pool   *pgxpool.Pool
	bridge *msgbridge.Service
	nowFn  func() time.Time
}

func NewService(pool *pgxpool.Pool, bridge *msgbridge.Service) *Service {
	return &Service{
		pool:   pool,
		bridge: bridge,
		nowFn:  func() time.Time { return time.Now().UTC() },
	}
}

func (s *Service) GetConfig(ctx context.Context, wsID uuid.UUID) (Config, error) {
	cfg := DefaultConfig(wsID)
	if s.pool == nil {
		return cfg, nil
	}
	err := s.pool.QueryRow(ctx, `
		SELECT workspace_id, enabled, interval_minutes, urgency_threshold,
		       include_needs_you, include_mail, include_pr_checks, include_fsrs,
		       include_calendar, notify_bridge, quiet_hours_enabled,
		       quiet_hours_start, quiet_hours_end, updated_at
		FROM heartbeat_configs
		WHERE workspace_id = $1
	`, wsID).Scan(
		&cfg.WorkspaceID, &cfg.Enabled, &cfg.IntervalMinutes, &cfg.UrgencyThreshold,
		&cfg.IncludeNeedsYou, &cfg.IncludeMail, &cfg.IncludePRChecks, &cfg.IncludeFSRS,
		&cfg.IncludeCalendar, &cfg.NotifyBridge, &cfg.QuietHoursEnabled,
		&cfg.QuietHoursStart, &cfg.QuietHoursEnd, &cfg.UpdatedAt,
	)
	if err == pgx.ErrNoRows {
		return cfg, nil
	}
	return cfg, err
}

func (s *Service) UpdateConfig(ctx context.Context, cfg Config) (Config, error) {
	if cfg.IntervalMinutes < 5 {
		cfg.IntervalMinutes = 5
	}
	if cfg.IntervalMinutes > 1440 {
		cfg.IntervalMinutes = 1440
	}
	if cfg.UrgencyThreshold < 1 {
		cfg.UrgencyThreshold = 1
	}
	if cfg.UrgencyThreshold > 100 {
		cfg.UrgencyThreshold = 100
	}
	if strings.TrimSpace(cfg.QuietHoursStart) == "" {
		cfg.QuietHoursStart = "22:00"
	}
	if strings.TrimSpace(cfg.QuietHoursEnd) == "" {
		cfg.QuietHoursEnd = "07:00"
	}
	if s.pool == nil {
		return cfg, nil
	}
	err := s.pool.QueryRow(ctx, `
		INSERT INTO heartbeat_configs (
			workspace_id, enabled, interval_minutes, urgency_threshold,
			include_needs_you, include_mail, include_pr_checks, include_fsrs,
			include_calendar, notify_bridge, quiet_hours_enabled,
			quiet_hours_start, quiet_hours_end, updated_at
		) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,now())
		ON CONFLICT (workspace_id) DO UPDATE SET
			enabled             = EXCLUDED.enabled,
			interval_minutes    = EXCLUDED.interval_minutes,
			urgency_threshold   = EXCLUDED.urgency_threshold,
			include_needs_you   = EXCLUDED.include_needs_you,
			include_mail        = EXCLUDED.include_mail,
			include_pr_checks   = EXCLUDED.include_pr_checks,
			include_fsrs        = EXCLUDED.include_fsrs,
			include_calendar    = EXCLUDED.include_calendar,
			notify_bridge       = EXCLUDED.notify_bridge,
			quiet_hours_enabled = EXCLUDED.quiet_hours_enabled,
			quiet_hours_start   = EXCLUDED.quiet_hours_start,
			quiet_hours_end     = EXCLUDED.quiet_hours_end,
			updated_at          = now()
		RETURNING updated_at
	`,
		cfg.WorkspaceID, cfg.Enabled, cfg.IntervalMinutes, cfg.UrgencyThreshold,
		cfg.IncludeNeedsYou, cfg.IncludeMail, cfg.IncludePRChecks, cfg.IncludeFSRS,
		cfg.IncludeCalendar, cfg.NotifyBridge, cfg.QuietHoursEnabled,
		cfg.QuietHoursStart, cfg.QuietHoursEnd,
	).Scan(&cfg.UpdatedAt)
	return cfg, err
}

// RunCheck collects live signals across configured feeds, scores them, persists
// the digest, and optionally sends a low-noise bridge notification if the
// urgency score crosses the threshold.
func (s *Service) RunCheck(ctx context.Context, wsID uuid.UUID) (Digest, error) {
	cfg, err := s.GetConfig(ctx, wsID)
	if err != nil {
		return Digest{}, err
	}
	now := s.nowFn()
	signals, err := s.collectSignals(ctx, wsID, cfg, now)
	if err != nil {
		return Digest{}, err
	}
	score, summary := ScoreSignals(signals)
	interrupted := ShouldInterrupt(score, cfg, now)

	digest := Digest{
		ID:           uuid.New(),
		WorkspaceID:  wsID,
		UrgencyScore: score,
		Threshold:    cfg.UrgencyThreshold,
		Interrupted:  interrupted,
		Summary:      summary,
		Signals:      signals,
		CreatedAt:    now,
	}

	if s.pool != nil {
		rawSignals, err := json.Marshal(signals)
		if err != nil {
			return Digest{}, fmt.Errorf("marshal heartbeat signals: %w", err)
		}
		if err := s.pool.QueryRow(ctx, `
			INSERT INTO heartbeat_digests (
				id, workspace_id, urgency_score, threshold, interrupted, summary, signals_json
			) VALUES ($1,$2,$3,$4,$5,$6,$7)
			RETURNING created_at
		`, digest.ID, digest.WorkspaceID, digest.UrgencyScore, digest.Threshold,
			digest.Interrupted, digest.Summary, rawSignals,
		).Scan(&digest.CreatedAt); err != nil {
			return Digest{}, fmt.Errorf("persist heartbeat digest: %w", err)
		}
	}

	if interrupted && cfg.NotifyBridge && s.bridge != nil {
		_, _ = s.bridge.SendNotification(ctx, wsID, "", fmt.Sprintf("Heartbeat (%d/%d): %s", score, cfg.UrgencyThreshold, summary), false)
	}

	return digest, nil
}

func (s *Service) ListDigests(ctx context.Context, wsID uuid.UUID, limit int) ([]Digest, error) {
	if limit <= 0 || limit > 50 {
		limit = 20
	}
	if s.pool == nil {
		return []Digest{}, nil
	}
	rows, err := s.pool.Query(ctx, `
		SELECT id, workspace_id, urgency_score, threshold, interrupted, summary, signals_json, created_at
		FROM heartbeat_digests
		WHERE workspace_id = $1
		ORDER BY created_at DESC
		LIMIT $2
	`, wsID, limit)
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	out := []Digest{}
	for rows.Next() {
		var d Digest
		var raw []byte
		if err := rows.Scan(&d.ID, &d.WorkspaceID, &d.UrgencyScore, &d.Threshold, &d.Interrupted, &d.Summary, &raw, &d.CreatedAt); err != nil {
			return nil, err
		}
		_ = json.Unmarshal(raw, &d.Signals)
		if d.Signals == nil {
			d.Signals = []Signal{}
		}
		out = append(out, d)
	}
	return out, rows.Err()
}

func (s *Service) collectSignals(ctx context.Context, wsID uuid.UUID, cfg Config, now time.Time) ([]Signal, error) {
	signals := []Signal{}
	if s.pool == nil {
		return signals, nil
	}

	if cfg.IncludeNeedsYou {
		var count int
		if err := s.pool.QueryRow(ctx, `
			SELECT (
				SELECT count(*) FROM approval_requests WHERE workspace_id = $1 AND state = 'pending'
			) + (
				SELECT count(*) FROM skill_proposals WHERE workspace_id = $1 AND status = 'pending'
			)
		`, wsID).Scan(&count); err != nil {
			return nil, fmt.Errorf("query needs_you signal: %w", err)
		}
		if count > 0 {
			urg := minInt(65, 35+(count-1)*15)
			signals = append(signals, Signal{
				Source:    "needs_you",
				Title:     fmt.Sprintf("%d Needs You item(s) waiting", count),
				Detail:    "Pending approvals or skill proposals awaiting review.",
				Urgency:   urg,
				Count:     count,
				ActionURL: "/inbox",
			})
		}
	}

	if cfg.IncludeCalendar {
		var count int
		if err := s.pool.QueryRow(ctx, `
			SELECT count(*) FROM calendar_events
			WHERE workspace_id = $1
			  AND status <> 'cancelled'
			  AND start_at >= $2
			  AND start_at <= $3
		`, wsID, now, now.Add(90*time.Minute)).Scan(&count); err != nil {
			return nil, fmt.Errorf("query calendar signal: %w", err)
		}
		if count > 0 {
			signals = append(signals, Signal{
				Source:    "calendar",
				Title:     fmt.Sprintf("%d upcoming meeting(s) within 90m", count),
				Detail:    "Calendar prep window active.",
				Urgency:   40,
				Count:     count,
				ActionURL: "/calendar",
			})
		}
	}

	if cfg.IncludePRChecks {
		var count int
		if err := s.pool.QueryRow(ctx, `
			SELECT count(*) FROM pr_reviews
			WHERE workspace_id = $1 AND status IN ('draft', 'pending_approval')
		`, wsID).Scan(&count); err != nil {
			return nil, fmt.Errorf("query pr_checks signal: %w", err)
		}
		if count > 0 {
			signals = append(signals, Signal{
				Source:    "pr_checks",
				Title:     fmt.Sprintf("%d open PR review(s)", count),
				Detail:    "Pull requests waiting in PR Workbench.",
				Urgency:   minInt(35, 15+count*5),
				Count:     count,
				ActionURL: "/code",
			})
		}
	}

	if cfg.IncludeMail {
		var count int
		if err := s.pool.QueryRow(ctx, `
			SELECT count(*) FROM mail_messages
			WHERE workspace_id = $1 AND seen = FALSE AND archived = FALSE
		`, wsID).Scan(&count); err != nil {
			return nil, fmt.Errorf("query mail signal: %w", err)
		}
		if count > 0 {
			signals = append(signals, Signal{
				Source:    "mail",
				Title:     fmt.Sprintf("%d unread mail message(s)", count),
				Detail:    "Unread items in Mail Radar.",
				Urgency:   minInt(30, 10+count*2),
				Count:     count,
				ActionURL: "/mail",
			})
		}
	}

	if cfg.IncludeFSRS {
		var count int
		if err := s.pool.QueryRow(ctx, `
			SELECT count(*) FROM retention_cards
			WHERE workspace_id = $1 AND suspended = FALSE AND due_at <= $2
		`, wsID, now).Scan(&count); err != nil {
			return nil, fmt.Errorf("query fsrs signal: %w", err)
		}
		if count > 0 {
			signals = append(signals, Signal{
				Source:    "fsrs",
				Title:     fmt.Sprintf("%d due FSRS card(s)", count),
				Detail:    "Spaced-repetition review queue ready.",
				Urgency:   minInt(25, 8+count),
				Count:     count,
				ActionURL: "/learn",
			})
		}
	}

	return signals, nil
}

func minInt(a, b int) int {
	if a < b {
		return a
	}
	return b
}
