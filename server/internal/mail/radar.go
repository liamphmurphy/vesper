package mail

import (
	"context"
	"errors"
	"fmt"
	"strings"
	"time"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
)

const (
	FollowupKindWaitingFor = "waiting_for"
	FollowupKindSnooze     = "snooze"

	FollowupStatusActive    = "active"
	FollowupStatusDue       = "due"
	FollowupStatusReplied   = "replied"
	FollowupStatusDismissed = "dismissed"
)

// Followup represents a durable Waiting-For or Snooze Radar tracker.
type Followup struct {
	ID                uuid.UUID  `json:"id"`
	WorkspaceID       uuid.UUID  `json:"workspace_id"`
	UserID            uuid.UUID  `json:"user_id"`
	AccountID         *uuid.UUID `json:"account_id,omitempty"`
	Kind              string     `json:"kind"`
	Folder            string     `json:"folder"`
	IMAPUID           uint32     `json:"imap_uid"`
	MessageID         string     `json:"message_id"`
	ThreadKey         string     `json:"thread_key"`
	Subject           string     `json:"subject"`
	CounterpartyEmail string     `json:"counterparty_email"`
	CounterpartyName  string     `json:"counterparty_name"`
	Note              string     `json:"note"`
	DueAt             time.Time  `json:"due_at"`
	Status            string     `json:"status"`
	CalendarEventID   *uuid.UUID `json:"calendar_event_id,omitempty"`
	ResolvedAt        *time.Time `json:"resolved_at,omitempty"`
	CreatedAt         time.Time  `json:"created_at"`
	UpdatedAt         time.Time  `json:"updated_at"`
}

// CreateFollowupInput holds the parameters for creating a Waiting-For or Snooze
// radar tracker.
type CreateFollowupInput struct {
	AccountID         *uuid.UUID `json:"account_id,omitempty"`
	Kind              string     `json:"kind"`
	DueAt             time.Time  `json:"due_at"`
	Subject           string     `json:"subject"`
	CounterpartyEmail string     `json:"counterparty_email"`
	CounterpartyName  string     `json:"counterparty_name"`
	Folder            string     `json:"folder"`
	IMAPUID           uint32     `json:"imap_uid"`
	MessageID         string     `json:"message_id"`
	ThreadKey         string     `json:"thread_key"`
	Note              string     `json:"note"`
}

// UpdateFollowupInput holds partial updates for a follow-up tracker.
type UpdateFollowupInput struct {
	DueAt  *time.Time `json:"due_at,omitempty"`
	Note   *string    `json:"note,omitempty"`
	Status *string    `json:"status,omitempty"`
}

// NormalizeMessageID trims whitespace and surrounding angle brackets from an
// RFC 5322 Message-ID or In-Reply-To token for reliable comparison.
func NormalizeMessageID(raw string) string {
	s := strings.TrimSpace(raw)
	// Some headers contain multiple tokens; take the first angle-bracketed one if present.
	if start := strings.IndexByte(s, '<'); start >= 0 {
		if end := strings.IndexByte(s[start+1:], '>'); end >= 0 {
			s = s[start+1 : start+1+end]
		}
	}
	s = strings.Trim(strings.TrimSpace(s), "<>")
	return strings.ToLower(s)
}

// NormalizeSubject strips repeated Re:/Fwd:/Fw: prefixes and collapses
// whitespace for thread and reply matching.
func NormalizeSubject(subj string) string {
	s := strings.TrimSpace(subj)
	for {
		lower := strings.ToLower(s)
		trimmed := false
		for _, pfx := range []string{"re:", "fwd:", "fw:", "aw:", "sv:"} {
			if strings.HasPrefix(lower, pfx) {
				s = strings.TrimSpace(s[len(pfx):])
				trimmed = true
				break
			}
		}
		if !trimmed {
			break
		}
	}
	return strings.ToLower(strings.Join(strings.Fields(s), " "))
}

// ComputeThreadKey produces a stable thread grouping key from In-Reply-To,
// Message-ID, or normalized subject.
func ComputeThreadKey(subject, messageID, inReplyTo string) string {
	if norm := NormalizeSubject(subject); norm != "" {
		return "subj:" + norm
	}
	if id := NormalizeMessageID(inReplyTo); id != "" {
		return "mid:" + id
	}
	if id := NormalizeMessageID(messageID); id != "" {
		return "mid:" + id
	}
	return ""
}

func scanFollowup(row pgx.Row) (Followup, error) {
	var f Followup
	var uid int64
	err := row.Scan(
		&f.ID,
		&f.WorkspaceID,
		&f.UserID,
		&f.AccountID,
		&f.Kind,
		&f.Folder,
		&uid,
		&f.MessageID,
		&f.ThreadKey,
		&f.Subject,
		&f.CounterpartyEmail,
		&f.CounterpartyName,
		&f.Note,
		&f.DueAt,
		&f.Status,
		&f.CalendarEventID,
		&f.ResolvedAt,
		&f.CreatedAt,
		&f.UpdatedAt,
	)
	if err != nil {
		return Followup{}, err
	}
	if uid > 0 {
		f.IMAPUID = uint32(uid)
	}
	return f, nil
}

const followupSelectCols = `
	id, workspace_id, user_id, account_id, kind, folder, imap_uid,
	message_id, thread_key, subject, counterparty_email, counterparty_name,
	note, due_at, status, calendar_event_id, resolved_at, created_at, updated_at`

// CreateFollowup creates a Waiting-For or Snooze radar tracker. When kind is
// "snooze", it also sets snoozed_until on any matching cached mail_messages row.
func (s *Service) CreateFollowup(ctx context.Context, ws, user uuid.UUID, in CreateFollowupInput) (Followup, error) {
	kind := strings.ToLower(strings.TrimSpace(in.Kind))
	if kind != FollowupKindWaitingFor && kind != FollowupKindSnooze {
		return Followup{}, apperr.Invalid("kind", "must be 'waiting_for' or 'snooze'")
	}
	if in.DueAt.IsZero() {
		return Followup{}, apperr.Invalid("due_at", "due_at timestamp is required")
	}
	folder := strings.TrimSpace(in.Folder)
	if folder == "" {
		folder = "INBOX"
	}
	subject := strings.TrimSpace(in.Subject)
	msgID := strings.TrimSpace(in.MessageID)
	threadKey := strings.TrimSpace(in.ThreadKey)
	if threadKey == "" {
		threadKey = ComputeThreadKey(subject, msgID, "")
	}
	counterpartyEmail := NormalizeEmail(in.CounterpartyEmail)
	counterpartyName := strings.TrimSpace(in.CounterpartyName)
	note := strings.TrimSpace(in.Note)

	// Verify account ownership if AccountID is specified.
	if in.AccountID != nil {
		var exists bool
		err := s.Pool.QueryRow(ctx,
			`SELECT EXISTS(SELECT 1 FROM mail_accounts WHERE id = $1 AND workspace_id = $2 AND user_id = $3)`,
			*in.AccountID, ws, user,
		).Scan(&exists)
		if err != nil {
			return Followup{}, err
		}
		if !exists {
			return Followup{}, fmt.Errorf("mail account: %w", apperr.ErrNotFound)
		}
	}

	status := FollowupStatusActive
	if !in.DueAt.After(time.Now()) {
		status = FollowupStatusDue
	}

	f, err := scanFollowup(s.Pool.QueryRow(ctx,
		`INSERT INTO mail_followups (
			workspace_id, user_id, account_id, kind, folder, imap_uid,
			message_id, thread_key, subject, counterparty_email, counterparty_name,
			note, due_at, status
		) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14)
		RETURNING `+followupSelectCols,
		ws, user, in.AccountID, kind, folder, int64(in.IMAPUID),
		msgID, threadKey, subject, counterpartyEmail, counterpartyName,
		note, in.DueAt.UTC(), status,
	))
	if err != nil {
		return Followup{}, err
	}

	if kind == FollowupKindSnooze {
		s.applyMessageSnooze(ctx, ws, user, f.AccountID, f.Folder, f.IMAPUID, f.MessageID, f.ThreadKey, &f.DueAt)
	}
	return f, nil
}

func (s *Service) applyMessageSnooze(ctx context.Context, ws, user uuid.UUID, accountID *uuid.UUID, folder string, uid uint32, messageID, threadKey string, until *time.Time) {
	if uid > 0 && accountID != nil {
		_, _ = s.Pool.Exec(ctx,
			`UPDATE mail_messages SET snoozed_until = $1
			 WHERE workspace_id = $2 AND user_id = $3 AND account_id = $4 AND folder = $5 AND imap_uid = $6`,
			until, ws, user, *accountID, folder, int64(uid),
		)
		return
	}
	if uid > 0 {
		_, _ = s.Pool.Exec(ctx,
			`UPDATE mail_messages SET snoozed_until = $1
			 WHERE workspace_id = $2 AND user_id = $3 AND folder = $4 AND imap_uid = $5`,
			until, ws, user, folder, int64(uid),
		)
		return
	}
	if messageID != "" {
		_, _ = s.Pool.Exec(ctx,
			`UPDATE mail_messages SET snoozed_until = $1
			 WHERE workspace_id = $2 AND user_id = $3 AND message_id = $4`,
			until, ws, user, messageID,
		)
		return
	}
	if threadKey != "" {
		_, _ = s.Pool.Exec(ctx,
			`UPDATE mail_messages SET snoozed_until = $1
			 WHERE workspace_id = $2 AND user_id = $3 AND thread_key = $4`,
			until, ws, user, threadKey,
		)
	}
}

// RefreshDueFollowups transitions any past-due active follow-ups to "due".
func (s *Service) RefreshDueFollowups(ctx context.Context, ws, user uuid.UUID) (int64, error) {
	tag, err := s.Pool.Exec(ctx,
		`UPDATE mail_followups
		 SET status = 'due', updated_at = now()
		 WHERE workspace_id = $1 AND user_id = $2 AND status = 'active' AND due_at <= now()`,
		ws, user,
	)
	if err != nil {
		return 0, err
	}
	return tag.RowsAffected(), nil
}

// ListFollowups refreshes due states and returns follow-up trackers matching
// optional status and kind filters.
func (s *Service) ListFollowups(ctx context.Context, ws, user uuid.UUID, statusFilter, kindFilter string, limit int) ([]Followup, error) {
	if _, err := s.RefreshDueFollowups(ctx, ws, user); err != nil {
		return nil, err
	}
	if limit <= 0 {
		limit = 50
	}
	if limit > 200 {
		limit = 200
	}
	statusFilter = strings.ToLower(strings.TrimSpace(statusFilter))
	kindFilter = strings.ToLower(strings.TrimSpace(kindFilter))

	args := []any{ws, user}
	where := []string{"workspace_id = $1", "user_id = $2"}
	if statusFilter != "" && statusFilter != "all" {
		args = append(args, statusFilter)
		where = append(where, fmt.Sprintf("status = $%d", len(args)))
	}
	if kindFilter != "" && kindFilter != "all" {
		args = append(args, kindFilter)
		where = append(where, fmt.Sprintf("kind = $%d", len(args)))
	}
	args = append(args, limit)
	query := fmt.Sprintf(
		`SELECT %s FROM mail_followups WHERE %s ORDER BY due_at ASC, created_at DESC LIMIT $%d`,
		followupSelectCols, strings.Join(where, " AND "), len(args),
	)
	rows, err := s.Pool.Query(ctx, query, args...)
	if err != nil {
		return nil, err
	}
	defer rows.Close()

	out := []Followup{}
	for rows.Next() {
		f, err := scanFollowup(rows)
		if err != nil {
			return nil, err
		}
		out = append(out, f)
	}
	return out, rows.Err()
}

// UpdateFollowup reschedules due_at, edits note, or transitions status
// (active, due, replied, dismissed) on a follow-up tracker.
func (s *Service) UpdateFollowup(ctx context.Context, ws, user, id uuid.UUID, in UpdateFollowupInput) (Followup, error) {
	existing, err := scanFollowup(s.Pool.QueryRow(ctx,
		`SELECT `+followupSelectCols+` FROM mail_followups WHERE id = $1 AND workspace_id = $2 AND user_id = $3`,
		id, ws, user,
	))
	if errors.Is(err, pgx.ErrNoRows) {
		return Followup{}, fmt.Errorf("mail followup: %w", apperr.ErrNotFound)
	}
	if err != nil {
		return Followup{}, err
	}

	dueAt := existing.DueAt
	if in.DueAt != nil {
		if in.DueAt.IsZero() {
			return Followup{}, apperr.Invalid("due_at", "must be a valid timestamp")
		}
		dueAt = in.DueAt.UTC()
	}
	note := existing.Note
	if in.Note != nil {
		note = strings.TrimSpace(*in.Note)
	}
	status := existing.Status
	resolvedAt := existing.ResolvedAt
	if in.Status != nil {
		st := strings.ToLower(strings.TrimSpace(*in.Status))
		switch st {
		case FollowupStatusActive, FollowupStatusDue:
			status = st
			resolvedAt = nil
		case FollowupStatusReplied, FollowupStatusDismissed:
			status = st
			now := time.Now().UTC()
			resolvedAt = &now
		default:
			return Followup{}, apperr.Invalid("status", "must be active, due, replied, or dismissed")
		}
	} else if in.DueAt != nil && status == FollowupStatusDue && dueAt.After(time.Now()) {
		// Rescheduling a due item into the future reactivates it.
		status = FollowupStatusActive
	}

	updated, err := scanFollowup(s.Pool.QueryRow(ctx,
		`UPDATE mail_followups
		 SET due_at = $1, note = $2, status = $3, resolved_at = $4, updated_at = now()
		 WHERE id = $5 AND workspace_id = $6 AND user_id = $7
		 RETURNING `+followupSelectCols,
		dueAt, note, status, resolvedAt, id, ws, user,
	))
	if err != nil {
		return Followup{}, err
	}

	if updated.Kind == FollowupKindSnooze {
		if updated.Status == FollowupStatusDismissed || updated.Status == FollowupStatusReplied {
			s.applyMessageSnooze(ctx, ws, user, updated.AccountID, updated.Folder, updated.IMAPUID, updated.MessageID, updated.ThreadKey, nil)
		} else if in.DueAt != nil {
			s.applyMessageSnooze(ctx, ws, user, updated.AccountID, updated.Folder, updated.IMAPUID, updated.MessageID, updated.ThreadKey, &updated.DueAt)
		}
	}
	return updated, nil
}

// DetectRepliesForMessages checks incoming messages against active/due
// waiting_for follow-ups and automatically resolves matched ones as replied.
func (s *Service) DetectRepliesForMessages(ctx context.Context, ws, user, accountID uuid.UUID, msgs []MessageSummary) (int, error) {
	if len(msgs) == 0 {
		return 0, nil
	}

	// Look up the account's own email so outbound messages don't self-resolve.
	var ownEmail string
	if accountID != uuid.Nil {
		_ = s.Pool.QueryRow(ctx,
			`SELECT email FROM mail_accounts WHERE id = $1 AND workspace_id = $2 AND user_id = $3`,
			accountID, ws, user,
		).Scan(&ownEmail)
		ownEmail = NormalizeEmail(ownEmail)
	}

	rows, err := s.Pool.Query(ctx,
		`SELECT `+followupSelectCols+`
		 FROM mail_followups
		 WHERE workspace_id = $1 AND user_id = $2
		   AND kind = 'waiting_for'
		   AND status IN ('active', 'due')`,
		ws, user,
	)
	if err != nil {
		return 0, err
	}
	var open []Followup
	for rows.Next() {
		f, err := scanFollowup(rows)
		if err != nil {
			rows.Close()
			return 0, err
		}
		open = append(open, f)
	}
	rows.Close()
	if err := rows.Err(); err != nil {
		return 0, err
	}
	if len(open) == 0 {
		return 0, nil
	}

	resolved := map[uuid.UUID]struct{}{}
	for _, m := range msgs {
		fromEmail := NormalizeEmail(m.FromEmail)
		if ownEmail != "" && fromEmail == ownEmail {
			continue
		}
		msgID := NormalizeMessageID(m.MessageID)
		inReplyTo := NormalizeMessageID(m.InReplyTo)
		normSubj := NormalizeSubject(m.Subject)
		msgThreadKey := ComputeThreadKey(m.Subject, m.MessageID, m.InReplyTo)

		for _, f := range open {
			if _, done := resolved[f.ID]; done {
				continue
			}
			fMsgID := NormalizeMessageID(f.MessageID)
			// Never let the tracked message itself resolve its own tracker.
			if fMsgID != "" && msgID != "" && fMsgID == msgID {
				continue
			}
			matched := false
			// 1. Direct In-Reply-To match on tracked Message-ID.
			if fMsgID != "" && inReplyTo != "" && inReplyTo == fMsgID {
				matched = true
			}
			// 2. Thread key match (from counterparty or any non-self sender if counterparty unset).
			if !matched && f.ThreadKey != "" && msgThreadKey != "" && f.ThreadKey == msgThreadKey {
				if f.CounterpartyEmail == "" || fromEmail == NormalizeEmail(f.CounterpartyEmail) {
					matched = true
				}
			}
			// 3. Normalized subject + counterparty email match.
			if !matched && f.CounterpartyEmail != "" && fromEmail == NormalizeEmail(f.CounterpartyEmail) {
				fSubj := NormalizeSubject(f.Subject)
				if fSubj != "" && normSubj != "" && fSubj == normSubj {
					matched = true
				}
			}
			if matched {
				tag, err := s.Pool.Exec(ctx,
					`UPDATE mail_followups
					 SET status = 'replied', resolved_at = now(), updated_at = now()
					 WHERE id = $1 AND workspace_id = $2 AND user_id = $3 AND status IN ('active', 'due')`,
					f.ID, ws, user,
				)
				if err != nil {
					return len(resolved), err
				}
				if tag.RowsAffected() > 0 {
					resolved[f.ID] = struct{}{}
				}
			}
		}
	}
	return len(resolved), nil
}

// ListDueFollowups refreshes due states and returns Waiting-For and Snooze
// trackers that are currently due (for Mission Control and Calendar surfacing).
func (s *Service) ListDueFollowups(ctx context.Context, ws, user uuid.UUID, limit int) ([]Followup, error) {
	return s.ListFollowups(ctx, ws, user, FollowupStatusDue, "", limit)
}
