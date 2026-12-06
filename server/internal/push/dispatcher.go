package push

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"log/slog"
	"strings"
	"sync"
	"time"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5/pgxpool"

	"github.com/liamphmurphy/vesper/server/internal/store"
)

const (
	dispatcherDebounce = 500 * time.Millisecond
)

var kindLabels = map[string]string{
	"approval":           "Approval needed",
	"question":           "Question",
	"blocked":            "Run failed",
	"stalled":            "Run stalled",
	"pr_ci_failed":       "CI failed",
	"pr_review_comments": "Review comments",
	"mockup":             "Mockup review",
	"planning":           "Proposal",
	"review":             "Review ready",
	"dispatch":           "Ready to start",
	"mention":            "Mention",
	"suggestion":         "Wiki edit",
	"workflow_gate":      "Workflow gate",
	"scheduled":          "Scheduled task",
	"connector_approval": "Connector approval",
	"secret_approval":    "Secret approval",
	"secret_expiring":    "Secret expiring",
	"push_request":       "Push request",
}

// Dispatcher listens to Postgres `vesper_changes` notifications and pushes
// newly appearing Needs You items (approvals, questions, push requests, failed runs)
// to registered companion devices via Service.
//
// On startup, it seeds its seen-set silently without sending pushes so restarting
// Vesper never floods the person's iPhone with already-open items.
type Dispatcher struct {
	Pool    *pgxpool.Pool
	Q       *store.Queries
	Service *Service
	Log     *slog.Logger

	mu               sync.Mutex
	initialized      map[uuid.UUID]bool
	seen             map[uuid.UUID]map[string]struct{}
	liveBaselineDone map[uuid.UUID]bool
	trackedRuns      map[uuid.UUID]map[uuid.UUID]*trackedLiveRun
}

// NewDispatcher creates a background APNs dispatcher backed by Service.
func NewDispatcher(pool *pgxpool.Pool, q *store.Queries, svc *Service, log *slog.Logger) *Dispatcher {
	return &Dispatcher{
		Pool:             pool,
		Q:                q,
		Service:          svc,
		Log:              log,
		initialized:      make(map[uuid.UUID]bool),
		seen:             make(map[uuid.UUID]map[string]struct{}),
		liveBaselineDone: make(map[uuid.UUID]bool),
		trackedRuns:      make(map[uuid.UUID]map[uuid.UUID]*trackedLiveRun),
	}
}

func (d *Dispatcher) log() *slog.Logger {
	if d.Log != nil {
		return d.Log
	}
	return slog.Default()
}

// Run listens on `vesper_changes` until ctx is canceled.
func (d *Dispatcher) Run(ctx context.Context) {
	if d.Pool == nil || d.Service == nil {
		return
	}
	// Seed baseline immediately so items already open before startup aren't re-pushed.
	d.SyncAll(ctx)

	for ctx.Err() == nil {
		d.listen(ctx)
		select {
		case <-ctx.Done():
			return
		case <-time.After(time.Second):
		}
	}
}

func (d *Dispatcher) listen(ctx context.Context) {
	conn, err := d.Pool.Acquire(ctx)
	if err != nil {
		return
	}
	defer conn.Release()

	if _, err := conn.Exec(ctx, "LISTEN vesper_changes"); err != nil {
		return
	}

	lctx, cancel := context.WithCancel(ctx)
	wake := make(chan struct{}, 1)
	done := make(chan struct{})
	go func() {
		defer close(done)
		var timer *time.Timer
		for {
			select {
			case <-lctx.Done():
				if timer != nil {
					timer.Stop()
				}
				return
			case <-wake:
				if timer == nil {
					timer = time.NewTimer(dispatcherDebounce)
				} else {
					if !timer.Stop() {
						select {
						case <-timer.C:
						default:
						}
					}
					timer.Reset(dispatcherDebounce)
				}
			case <-timerChan(timer):
				timer = nil
				d.SyncAll(lctx)
			}
		}
	}()
	defer func() {
		cancel()
		<-done
	}()

	for {
		n, err := conn.Conn().WaitForNotification(ctx)
		if err != nil {
			conn.Conn().Close(context.Background())
			return
		}
		if shouldTriggerPushSync(n.Payload) {
			select {
			case wake <- struct{}{}:
			default:
			}
		}
	}
}

func timerChan(t *time.Timer) <-chan time.Time {
	if t == nil {
		return nil
	}
	return t.C
}

// shouldTriggerPushSync filters noisy realtime events (like streaming token deltas)
// so APNs sync only runs when Needs You state can actually change.
func shouldTriggerPushSync(payload string) bool {
	var msg struct {
		Type string `json:"type"`
	}
	if err := json.Unmarshal([]byte(payload), &msg); err != nil {
		return false
	}
	if msg.Type == "reset" {
		return true
	}
	entity, _, _ := strings.Cut(msg.Type, ".")
	switch entity {
	case "inbox", "approval", "run", "plan", "ticket", "workflow", "pr_feedback", "scheduled", "push_request", "chat":
		return true
	default:
		return false
	}
}

type workspaceUserTarget struct {
	WorkspaceID uuid.UUID
	UserID      uuid.UUID
}

// SyncAll scans every (workspace, user) pair that has at least one active APNs-enabled
// companion device and delivers any newly appeared Needs You alerts and Live Activity updates.
func (d *Dispatcher) SyncAll(ctx context.Context) {
	targets, err := d.listActiveTargets(ctx)
	if err != nil {
		if ctx.Err() == nil {
			d.log().Warn("push dispatcher target lookup failed", "err", err)
		}
		return
	}
	for _, t := range targets {
		if ctx.Err() != nil {
			return
		}
		if err := d.SyncUser(ctx, t.WorkspaceID, t.UserID); err != nil &&
			!errors.Is(err, ErrNotConfigured) && !errors.Is(err, ErrDisabled) {
			d.log().Warn("push dispatcher sync failed", "workspace_id", t.WorkspaceID, "user_id", t.UserID, "err", err)
		}
		if err := d.SyncLiveActivitiesUser(ctx, t.WorkspaceID, t.UserID); err != nil &&
			!errors.Is(err, ErrNotConfigured) && !errors.Is(err, ErrDisabled) {
			d.log().Warn("push dispatcher live activity sync failed", "workspace_id", t.WorkspaceID, "user_id", t.UserID, "err", err)
		}
	}
}

func (d *Dispatcher) listActiveTargets(ctx context.Context) ([]workspaceUserTarget, error) {
	rows, err := d.Pool.Query(ctx, `
		SELECT DISTINCT u.workspace_id, cd.user_id
		FROM companion_devices cd
		JOIN users u ON u.id = cd.user_id
		WHERE cd.revoked_at IS NULL
		  AND (
			cd.apns_token <> ''
			OR cd.live_activity_start_token <> ''
			OR EXISTS (
				SELECT 1 FROM companion_live_activity_tokens lat WHERE lat.device_id = cd.id
			)
		  )
	`)
	if err != nil {
		return nil, err
	}
	defer rows.Close()

	var out []workspaceUserTarget
	for rows.Next() {
		var t workspaceUserTarget
		if err := rows.Scan(&t.WorkspaceID, &t.UserID); err != nil {
			return nil, err
		}
		out = append(out, t)
	}
	return out, rows.Err()
}

// SyncUser diffs current open Needs You items + pending push requests for one user
// against the seen-set and dispatches any new items.
func (d *Dispatcher) SyncUser(ctx context.Context, workspaceID, userID uuid.UUID) error {
	inboxRows, err := d.Q.ListInbox(ctx, store.ListInboxParams{
		UserID:      userID,
		WorkspaceID: workspaceID,
	})
	if err != nil {
		return err
	}
	pushRows, err := d.Q.ListPendingPushRequests(ctx, store.ListPendingPushRequestsParams{
		WorkspaceID: workspaceID,
		UserID:      userID,
	})
	if err != nil {
		return err
	}

	alerts := collectAlerts(inboxRows, pushRows)
	activeIDs := make(map[string]struct{}, len(alerts))
	for _, a := range alerts {
		activeIDs[a.ID] = struct{}{}
	}

	d.mu.Lock()
	userSeen, ok := d.seen[userID]
	if !ok {
		userSeen = make(map[string]struct{})
		d.seen[userID] = userSeen
	}
	for id := range userSeen {
		if _, active := activeIDs[id]; !active {
			delete(userSeen, id)
		}
	}
	baselineDone := d.initialized[userID]
	var toSend []Alert
	if !baselineDone {
		for _, a := range alerts {
			userSeen[a.ID] = struct{}{}
		}
		d.initialized[userID] = true
	} else {
		for _, a := range alerts {
			if _, exists := userSeen[a.ID]; exists {
				continue
			}
			toSend = append(toSend, a)
		}
	}
	d.mu.Unlock()

	var errs []error
	for _, a := range toSend {
		results, err := d.Service.SendToUser(ctx, workspaceID, userID, a)
		if err != nil {
			errs = append(errs, err)
			continue
		}
		if len(results) > 0 {
			anySent := false
			for _, r := range results {
				if r.Sent {
					anySent = true
					break
				}
			}
			if !anySent {
				errs = append(errs, fmt.Errorf("apns delivery failed for alert %s: %s", a.ID, results[0].Error))
				continue
			}
		}
		d.mu.Lock()
		if d.seen[userID] == nil {
			d.seen[userID] = make(map[string]struct{})
		}
		d.seen[userID][a.ID] = struct{}{}
		d.mu.Unlock()
	}
	return errors.Join(errs...)
}

func collectAlerts(inboxRows []store.ListInboxRow, pushRows []store.ListPendingPushRequestsRow) []Alert {
	badgeCount := 0
	for _, r := range inboxRows {
		if !r.Resolved && !r.Read && isNeedsYouKind(r.Kind, r.Summary) {
			badgeCount++
		}
	}
	badgeCount += len(pushRows)

	var out []Alert
	for _, r := range inboxRows {
		if r.Resolved || r.Read {
			continue
		}
		if !isNeedsYouKind(r.Kind, r.Summary) {
			continue
		}
		label := kindLabels[r.Kind]
		if label == "" {
			label = "Vesper"
		}
		var parts []string
		if s := strings.TrimSpace(r.AgentName); s != "" {
			parts = append(parts, s)
		}
		if s := strings.TrimSpace(r.TicketKey); s != "" {
			parts = append(parts, s)
		}
		if s := strings.TrimSpace(r.Summary); s != "" {
			parts = append(parts, clipText(s, 180))
		}
		body := "Open in Vesper"
		if len(parts) > 0 {
			body = strings.Join(parts, " · ")
		}

		href := r.Href
		if href == "" {
			href = "/inbox"
		}
		var runID string
		if r.RunID != uuid.Nil {
			runID = r.RunID.String()
		}

		category := CategoryInfo
		if r.Kind == "approval" && strings.HasPrefix(r.ID, "approval:") {
			// Only run approvals are companion-callable; connector/secret approvals stay Mac Touch ID-gated.
			category = CategoryApproval
		} else if r.Kind == "question" && strings.TrimSpace(r.TicketKey) != "" && strings.TrimSpace(r.AgentHandle) != "" {
			category = CategoryQuestion
		}

		threadID := ""
		if strings.TrimSpace(r.TicketKey) != "" {
			threadID = "ticket:" + strings.TrimSpace(r.TicketKey)
		} else if runID != "" {
			threadID = "run:" + runID
		}

		sig := fmt.Sprintf("%s:%d", r.ID, r.CreatedAt.UnixMilli())
		out = append(out, Alert{
			ID:         sig,
			Title:      fmt.Sprintf("%s: %s", label, clipText(r.Title, 90)),
			Body:       body,
			Badge:      badgeCount,
			Category:   category,
			ThreadID:   threadID,
			CollapseID: r.ID,
			Target: ActionTarget{
				ItemID:      r.ID,
				Kind:        r.Kind,
				Href:        href,
				RunID:       runID,
				TicketKey:   r.TicketKey,
				AgentHandle: r.AgentHandle,
			},
			CreatedAt: r.CreatedAt,
		})
	}

	for _, pr := range pushRows {
		title := strings.TrimSpace(pr.Title)
		if title == "" {
			title = pr.Branch
		}
		body := fmt.Sprintf("%s · %s", pr.Branch, pr.RepoUrl)
		if strings.TrimSpace(pr.RepoUrl) == "" {
			body = pr.Branch
		}
		id := "push_request:" + pr.ID.String()
		out = append(out, Alert{
			ID:         fmt.Sprintf("%s:%d", id, pr.CreatedAt.UnixMilli()),
			Title:      fmt.Sprintf("Push request: %s", clipText(title, 90)),
			Body:       clipText(body, 180),
			Badge:      badgeCount,
			Category:   CategoryPushRequest,
			ThreadID:   "chat:" + pr.ChatID.String(),
			CollapseID: id,
			Target: ActionTarget{
				ItemID:        id,
				Kind:          "push_request",
				Href:          "/chat/" + pr.ChatID.String(),
				PushRequestID: pr.ID.String(),
			},
			CreatedAt: pr.CreatedAt,
		})
	}

	return out
}

func isNeedsYouKind(kind, summary string) bool {
	switch kind {
	case "merged", "pr_approved":
		return false
	case "scheduled":
		return strings.HasPrefix(summary, "Failed: ")
	case "mention":
		return strings.Contains(summary, "?")
	default:
		return true
	}
}

func clipText(s string, maxRunes int) string {
	r := []rune(strings.TrimSpace(s))
	if len(r) <= maxRunes {
		return string(r)
	}
	return string(r[:maxRunes-1]) + "…"
}
