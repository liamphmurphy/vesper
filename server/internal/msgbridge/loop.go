package msgbridge

import (
	"context"
	"errors"
	"fmt"
	"strings"
	"time"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"
)

const defaultNeedsYouPollInterval = 15 * time.Second

// NotifyNeedsYou idempotently assigns a Crockford triage code for a Needs You
// item and dispatches an outbound alert to the workspace's configured bridge
// transport. If an unresolved triage code already exists for (wsID, itemKind,
// itemID), it returns the existing item without re-alerting.
func (s *Service) NotifyNeedsYou(ctx context.Context, wsID uuid.UUID, itemKind, itemID, title string, highRisk bool) (TriageItem, bool, error) {
	if s.pool != nil {
		var existing TriageItem
		err := s.pool.QueryRow(ctx, `
			SELECT id, workspace_id, code, item_kind, item_id, title, high_risk, pending_confirm, snoozed_until, resolved_at, created_at
			FROM messaging_bridge_triage_codes
			WHERE workspace_id = $1 AND item_kind = $2 AND item_id = $3 AND resolved_at IS NULL
			LIMIT 1
		`, wsID, itemKind, itemID).Scan(
			&existing.ID, &existing.WorkspaceID, &existing.Code, &existing.ItemKind, &existing.ItemID, &existing.Title,
			&existing.HighRisk, &existing.PendingConfirm, &existing.SnoozedUntil, &existing.ResolvedAt, &existing.CreatedAt,
		)
		if err == nil {
			return existing, false, nil
		}
		if !errors.Is(err, pgx.ErrNoRows) {
			return TriageItem{}, false, err
		}
	}

	item, err := s.AssignTriageCode(ctx, wsID, itemKind, itemID, title, highRisk)
	if err != nil {
		return TriageItem{}, false, err
	}

	body := fmt.Sprintf("[%s] %s", item.Code, item.Title)
	if highRisk {
		body += fmt.Sprintf("\nHigh-risk action. Reply `approve %s` then `confirm %s` or `reject %s`.", item.Code, item.Code, item.Code)
	} else {
		body += fmt.Sprintf("\nReply `approve %s`, `reject %s`, or `snooze %s 1h`.", item.Code, item.Code, item.Code)
	}
	_, sendErr := s.SendNotification(ctx, wsID, "Needs You ("+itemKind+")", body, false)
	return item, sendErr == nil, sendErr
}

// Start runs background inbound transport listeners and the Needs You outbound
// dispatcher loop until ctx is cancelled.
func (s *Service) Start(ctx context.Context) {
	for _, tr := range s.transports {
		tr := tr
		ch, err := tr.Receive(ctx)
		if err != nil || ch == nil {
			continue
		}
		go s.consumeInbound(ctx, tr, ch)
	}

	interval := defaultNeedsYouPollInterval
	ticker := time.NewTicker(interval)
	defer ticker.Stop()
	for {
		select {
		case <-ctx.Done():
			return
		case <-ticker.C:
			_ = s.SyncNeedsYou(ctx)
		}
	}
}

func (s *Service) consumeInbound(ctx context.Context, tr Transport, ch <-chan InboundMessage) {
	for {
		select {
		case <-ctx.Done():
			return
		case msg, ok := <-ch:
			if !ok {
				return
			}
			wsIDs, err := s.enabledWorkspacesForTransport(ctx, tr.Name())
			if err != nil {
				continue
			}
			for _, wsID := range wsIDs {
				res, err := s.HandleInbound(ctx, wsID, msg)
				if err != nil || !res.Accepted {
					continue
				}
				if strings.TrimSpace(res.Reply) != "" {
					_, _ = tr.SendAlert(ctx, AlertPayload{
						Recipient: msg.Sender,
						Body:      ScrubSecrets(res.Reply),
					})
				}
			}
		}
	}
}

func (s *Service) enabledWorkspacesForTransport(ctx context.Context, transport string) ([]uuid.UUID, error) {
	if s.pool == nil {
		return nil, nil
	}
	rows, err := s.pool.Query(ctx, `
		SELECT workspace_id FROM messaging_bridge_configs
		WHERE enabled = TRUE AND transport = $1
	`, transport)
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	var ids []uuid.UUID
	for rows.Next() {
		var id uuid.UUID
		if err := rows.Scan(&id); err != nil {
			return nil, err
		}
		ids = append(ids, id)
	}
	return ids, rows.Err()
}

// SyncNeedsYou scans enabled workspaces for pending approvals and skill
// proposals that have not yet been assigned a triage code and dispatches alerts.
func (s *Service) SyncNeedsYou(ctx context.Context) error {
	if s.pool == nil {
		return nil
	}
	rows, err := s.pool.Query(ctx, `
		SELECT workspace_id FROM messaging_bridge_configs
		WHERE enabled = TRUE AND cardinality(allowlisted_senders) > 0
	`)
	if err != nil {
		return err
	}
	defer rows.Close()
	var wsIDs []uuid.UUID
	for rows.Next() {
		var id uuid.UUID
		if err := rows.Scan(&id); err != nil {
			return err
		}
		wsIDs = append(wsIDs, id)
	}
	if err := rows.Err(); err != nil {
		return err
	}

	for _, wsID := range wsIDs {
		if err := s.syncWorkspaceApprovals(ctx, wsID); err != nil {
			return err
		}
		if err := s.syncWorkspaceSkillProposals(ctx, wsID); err != nil {
			return err
		}
	}
	return nil
}

func (s *Service) syncWorkspaceApprovals(ctx context.Context, wsID uuid.UUID) error {
	rows, err := s.pool.Query(ctx, `
		SELECT a.id::text, COALESCE(NULLIF(a.action_summary, ''), 'Approval requested'), a.scope
		FROM approval_requests a
		WHERE a.workspace_id = $1 AND a.state = 'pending'
		  AND NOT EXISTS (
			SELECT 1 FROM messaging_bridge_triage_codes t
			WHERE t.workspace_id = a.workspace_id AND t.item_kind = 'approval' AND t.item_id = a.id::text AND t.resolved_at IS NULL
		  )
		ORDER BY a.created_at ASC
		LIMIT 20
	`, wsID)
	if err != nil {
		return fmt.Errorf("query pending approval_requests: %w", err)
	}
	defer rows.Close()
	type pendingRow struct {
		id, summary, scope string
	}
	var items []pendingRow
	for rows.Next() {
		var r pendingRow
		if err := rows.Scan(&r.id, &r.summary, &r.scope); err != nil {
			return fmt.Errorf("scan pending approval_requests: %w", err)
		}
		items = append(items, r)
	}
	if err := rows.Err(); err != nil {
		return fmt.Errorf("iterate pending approval_requests: %w", err)
	}
	for _, r := range items {
		lowerScope := strings.ToLower(r.scope)
		highRisk := strings.Contains(lowerScope, "push") || strings.Contains(lowerScope, "delete") || strings.Contains(lowerScope, "write")
		_, _, _ = s.NotifyNeedsYou(ctx, wsID, "approval", r.id, r.summary, highRisk)
	}
	return nil
}

func (s *Service) syncWorkspaceSkillProposals(ctx context.Context, wsID uuid.UUID) error {
	rows, err := s.pool.Query(ctx, `
		SELECT p.id::text, p.name, p.scope
		FROM skill_proposals p
		WHERE p.workspace_id = $1 AND p.status = 'pending' AND p.guard_status = 'clean'
		  AND NOT EXISTS (
			SELECT 1 FROM messaging_bridge_triage_codes t
			WHERE t.workspace_id = p.workspace_id AND t.item_kind = 'skill_proposal' AND t.item_id = p.id::text AND t.resolved_at IS NULL
		  )
		ORDER BY p.created_at ASC
		LIMIT 20
	`, wsID)
	if err != nil {
		return fmt.Errorf("query pending skill_proposals: %w", err)
	}
	defer rows.Close()
	type pendingRow struct {
		id, name, scope string
	}
	var items []pendingRow
	for rows.Next() {
		var r pendingRow
		if err := rows.Scan(&r.id, &r.name, &r.scope); err != nil {
			return fmt.Errorf("scan pending skill_proposals: %w", err)
		}
		items = append(items, r)
	}
	if err := rows.Err(); err != nil {
		return fmt.Errorf("iterate pending skill_proposals: %w", err)
	}
	for _, r := range items {
		_, _, _ = s.NotifyNeedsYou(ctx, wsID, "skill_proposal", r.id, fmt.Sprintf("Skill proposal: %s (%s)", r.name, r.scope), false)
	}
	return nil
}
