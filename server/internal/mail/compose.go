package mail

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"slices"
	"sort"
	"strings"
	"time"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
)

const (
	DraftStatusPendingApproval = "pending_approval"
	DraftStatusSavedToIMAP     = "saved_to_imap"
	DraftStatusSent            = "sent"
	DraftStatusRejected        = "rejected"

	maxThreadMessages = 20
)

// SMTPConfig represents the stored and effective outbound SMTP settings for a
// user's Mail Butler account.
type SMTPConfig struct {
	SMTPHost      string `json:"smtp_host"`
	SMTPPort      int    `json:"smtp_port"`
	EffectiveHost string `json:"effective_host"`
	EffectivePort int    `json:"effective_port"`
}

// Draft is a human-gated outbound email draft or reply.
type Draft struct {
	ID            uuid.UUID  `json:"id"`
	WorkspaceID   uuid.UUID  `json:"workspace_id"`
	UserID        uuid.UUID  `json:"user_id"`
	SessionID     *uuid.UUID `json:"session_id,omitempty"`
	PersonaID     *uuid.UUID `json:"persona_id,omitempty"`
	To            []string   `json:"to"`
	Cc            []string   `json:"cc"`
	Bcc           []string   `json:"bcc"`
	Subject       string     `json:"subject"`
	BodyText      string     `json:"body_text"`
	InReplyTo     string     `json:"in_reply_to"`
	ReferencesHdr string     `json:"references_hdr"`
	ThreadFolder  string     `json:"thread_folder"`
	ThreadUID     uint32     `json:"thread_uid"`
	Status        string     `json:"status"`
	Reason        string     `json:"reason"`
	IMAPDraftUID  *uint32    `json:"imap_draft_uid,omitempty"`
	SentAt        *time.Time `json:"sent_at,omitempty"`
	CreatedAt     time.Time  `json:"created_at"`
	UpdatedAt     time.Time  `json:"updated_at"`
}

// DraftInput carries the editable fields when creating, proposing, or updating
// an outbound email draft.
type DraftInput struct {
	SessionID     *uuid.UUID `json:"session_id,omitempty"`
	PersonaID     *uuid.UUID `json:"persona_id,omitempty"`
	To            []string   `json:"to"`
	Cc            []string   `json:"cc"`
	Bcc           []string   `json:"bcc"`
	Subject       string     `json:"subject"`
	BodyText      string     `json:"body_text"`
	InReplyTo     string     `json:"in_reply_to"`
	ReferencesHdr string     `json:"references_hdr"`
	ThreadFolder  string     `json:"thread_folder"`
	ThreadUID     uint32     `json:"thread_uid"`
	Reason        string     `json:"reason"`
}

// GetSMTPConfig returns the stored and effective SMTP settings for the user's
// mail account.
func (s *Service) GetSMTPConfig(ctx context.Context, ws, user uuid.UUID) (SMTPConfig, error) {
	var imapHost, smtpHost string
	var smtpPort int
	err := s.Pool.QueryRow(ctx,
		`SELECT imap_host, smtp_host, smtp_port FROM mail_accounts WHERE workspace_id = $1 AND user_id = $2`,
		ws, user,
	).Scan(&imapHost, &smtpHost, &smtpPort)
	if errors.Is(err, pgx.ErrNoRows) {
		return SMTPConfig{}, fmt.Errorf("mail account: %w", apperr.ErrNotFound)
	}
	if err != nil {
		return SMTPConfig{}, err
	}
	effHost, effPort := resolveSMTP(imapHost, smtpHost, smtpPort)
	return SMTPConfig{
		SMTPHost:      smtpHost,
		SMTPPort:      smtpPort,
		EffectiveHost: effHost,
		EffectivePort: effPort,
	}, nil
}

// UpdateSMTPConfig updates smtp_host and smtp_port on the user's mail account.
func (s *Service) UpdateSMTPConfig(ctx context.Context, ws, user uuid.UUID, smtpHost string, smtpPort int) (SMTPConfig, error) {
	smtpHost = strings.TrimSpace(smtpHost)
	if len(smtpHost) > 255 || strings.ContainsAny(smtpHost, " \t\r\n") {
		return SMTPConfig{}, apperr.Invalid("smtp_host", "invalid SMTP hostname")
	}
	if smtpPort == 0 {
		smtpPort = DefaultSMTPPort
	}
	if smtpPort < 1 || smtpPort > 65535 {
		return SMTPConfig{}, apperr.Invalid("smtp_port", "must be between 1 and 65535")
	}
	var imapHost string
	err := s.Pool.QueryRow(ctx,
		`UPDATE mail_accounts
		 SET smtp_host = $1, smtp_port = $2, updated_at = now()
		 WHERE workspace_id = $3 AND user_id = $4
		 RETURNING imap_host`,
		smtpHost, smtpPort, ws, user,
	).Scan(&imapHost)
	if errors.Is(err, pgx.ErrNoRows) {
		return SMTPConfig{}, fmt.Errorf("mail account: %w", apperr.ErrNotFound)
	}
	if err != nil {
		return SMTPConfig{}, err
	}
	effHost, effPort := resolveSMTP(imapHost, smtpHost, smtpPort)
	return SMTPConfig{
		SMTPHost:      smtpHost,
		SMTPPort:      smtpPort,
		EffectiveHost: effHost,
		EffectivePort: effPort,
	}, nil
}

func resolveSMTP(imapHost, smtpHost string, smtpPort int) (string, int) {
	defHost, defPort := DefaultSMTPForIMAP(imapHost)
	host := strings.TrimSpace(smtpHost)
	port := smtpPort
	if host == "" {
		host = defHost
		if port <= 0 {
			port = defPort
		}
	}
	if port <= 0 {
		port = DefaultSMTPPort
	}
	return host, port
}

// ReadThread fetches the target message by folder/UID, parses its MIME content
// and attachments, and gathers up to 20 related thread messages from the same
// folder using Message-ID / In-Reply-To / References or normalized Subject.
// Raw attachment bytes are stripped from the returned ThreadView.
func (s *Service) ReadThread(ctx context.Context, ws, user uuid.UUID, folder string, uid uint32) (ThreadView, error) {
	folder = strings.TrimSpace(folder)
	if folder == "" {
		folder = "INBOX"
	}
	if uid == 0 {
		return ThreadView{}, apperr.Invalid("uid", "must be a positive message UID")
	}
	_, creds, err := s.requireEnabledAccount(ctx, ws, user)
	if err != nil {
		return ThreadView{}, err
	}
	ic, err := s.dialIMAP(ctx, creds)
	if err != nil {
		return ThreadView{}, err
	}
	defer ic.Close()

	raw, err := ic.FetchMessage(ctx, folder, uid)
	if err != nil {
		return ThreadView{}, err
	}
	target, err := ParseMessage(raw)
	if err != nil {
		return ThreadView{}, err
	}

	targetMsg := toThreadMessage(folder, uid, target)
	messages := []ThreadMessage{targetMsg}

	threadIDs := map[string]struct{}{}
	addIDs := func(m ParsedMessage) {
		if id := normalizeMsgID(m.MessageID); id != "" {
			threadIDs[id] = struct{}{}
		}
		if id := normalizeMsgID(m.InReplyTo); id != "" {
			threadIDs[id] = struct{}{}
		}
		for _, r := range m.References {
			if id := normalizeMsgID(r); id != "" {
				threadIDs[id] = struct{}{}
			}
		}
	}
	addIDs(target)

	normSubj := normalizeSubject(target.Subject)
	if normSubj != "" {
		candidates, err := ic.Search(ctx, SearchQuery{
			Mailbox: folder,
			Subject: normSubj,
			Limit:   maxThreadMessages * 2,
		})
		if err == nil {
			seenUIDs := map[uint32]struct{}{uid: {}}
			for _, cand := range candidates {
				if len(messages) >= maxThreadMessages {
					break
				}
				if cand.UID == 0 {
					continue
				}
				if _, seen := seenUIDs[cand.UID]; seen {
					continue
				}
				seenUIDs[cand.UID] = struct{}{}

				candRaw, err := ic.FetchMessage(ctx, folder, cand.UID)
				if err != nil {
					continue
				}
				parsed, err := ParseMessage(candRaw)
				if err != nil {
					continue
				}
				if !belongsToThread(parsed, threadIDs, normSubj) {
					continue
				}
				addIDs(parsed)
				messages = append(messages, toThreadMessage(folder, cand.UID, parsed))
			}
		}
	}

	sort.Slice(messages, func(i, j int) bool {
		di, dj := messages[i].Date, messages[j].Date
		if !di.Equal(dj) {
			if di.IsZero() {
				return false
			}
			if dj.IsZero() {
				return true
			}
			return di.Before(dj)
		}
		return messages[i].UID < messages[j].UID
	})

	return ThreadView{
		Folder:    folder,
		TargetUID: uid,
		Subject:   target.Subject,
		Messages:  messages,
	}, nil
}

// GetAttachment fetches a message and returns the exact decoded attachment part
// (including raw bytes) matching partID.
func (s *Service) GetAttachment(ctx context.Context, ws, user uuid.UUID, folder string, uid uint32, partID string) (AttachmentPart, error) {
	folder = strings.TrimSpace(folder)
	if folder == "" {
		folder = "INBOX"
	}
	partID = strings.TrimSpace(partID)
	if uid == 0 || partID == "" {
		return AttachmentPart{}, apperr.Invalid("part", "message UID and attachment part ID are required")
	}
	_, creds, err := s.requireEnabledAccount(ctx, ws, user)
	if err != nil {
		return AttachmentPart{}, err
	}
	ic, err := s.dialIMAP(ctx, creds)
	if err != nil {
		return AttachmentPart{}, err
	}
	defer ic.Close()

	raw, err := ic.FetchMessage(ctx, folder, uid)
	if err != nil {
		return AttachmentPart{}, err
	}
	parsed, err := ParseMessage(raw)
	if err != nil {
		return AttachmentPart{}, err
	}
	for _, att := range parsed.Attachments {
		if att.PartID == partID {
			return att, nil
		}
	}
	return AttachmentPart{}, fmt.Errorf("attachment %q: %w", partID, apperr.ErrNotFound)
}

func toThreadMessage(folder string, uid uint32, p ParsedMessage) ThreadMessage {
	atts := make([]AttachmentPart, len(p.Attachments))
	for i, a := range p.Attachments {
		atts[i] = AttachmentPart{
			PartID:      a.PartID,
			Filename:    a.Filename,
			ContentType: a.ContentType,
			Size:        a.Size,
		}
	}
	return ThreadMessage{
		UID:         uid,
		Folder:      folder,
		From:        p.From,
		To:          p.To,
		Cc:          p.Cc,
		Subject:     p.Subject,
		Date:        p.Date,
		MessageID:   p.MessageID,
		InReplyTo:   p.InReplyTo,
		References:  p.References,
		TextBody:    p.TextBody,
		HTMLBody:    p.HTMLBody,
		Attachments: atts,
	}
}

func normalizeMsgID(id string) string {
	id = strings.TrimSpace(id)
	id = strings.TrimPrefix(id, "<")
	id = strings.TrimSuffix(id, ">")
	return strings.ToLower(strings.TrimSpace(id))
}

func normalizeSubject(subj string) string {
	s := strings.TrimSpace(subj)
	for {
		lower := strings.ToLower(s)
		trimmed := s
		for _, prefix := range []string{"re:", "fwd:", "fw:"} {
			if strings.HasPrefix(lower, prefix) {
				trimmed = strings.TrimSpace(s[len(prefix):])
				break
			}
		}
		if trimmed == s {
			break
		}
		s = trimmed
	}
	return strings.TrimSpace(s)
}

func belongsToThread(m ParsedMessage, threadIDs map[string]struct{}, normSubj string) bool {
	if id := normalizeMsgID(m.MessageID); id != "" {
		if _, ok := threadIDs[id]; ok {
			return true
		}
	}
	if id := normalizeMsgID(m.InReplyTo); id != "" {
		if _, ok := threadIDs[id]; ok {
			return true
		}
	}
	for _, r := range m.References {
		if id := normalizeMsgID(r); id != "" {
			if _, ok := threadIDs[id]; ok {
				return true
			}
		}
	}
	return normSubj != "" && strings.EqualFold(normalizeSubject(m.Subject), normSubj)
}

func cleanAddressSlice(in []string) ([]string, error) {
	out := make([]string, 0, len(in))
	for _, raw := range in {
		raw = strings.TrimSpace(raw)
		if raw == "" {
			continue
		}
		if _, _, err := validateAddress(raw); err != nil {
			return nil, err
		}
		out = append(out, raw)
	}
	return out, nil
}

func marshalStringSlice(in []string) ([]byte, error) {
	if in == nil {
		in = []string{}
	}
	return json.Marshal(in)
}

func unmarshalStringSlice(raw []byte) []string {
	var out []string
	if len(raw) > 0 {
		_ = json.Unmarshal(raw, &out)
	}
	if out == nil {
		out = []string{}
	}
	return out
}

func scanDraft(row pgx.Row) (Draft, error) {
	var d Draft
	var toRaw, ccRaw, bccRaw []byte
	var threadUID int64
	var imapDraftUID *int64
	err := row.Scan(
		&d.ID, &d.WorkspaceID, &d.UserID, &d.SessionID, &d.PersonaID,
		&toRaw, &ccRaw, &bccRaw,
		&d.Subject, &d.BodyText, &d.InReplyTo, &d.ReferencesHdr,
		&d.ThreadFolder, &threadUID,
		&d.Status, &d.Reason, &imapDraftUID, &d.SentAt,
		&d.CreatedAt, &d.UpdatedAt,
	)
	if err != nil {
		return Draft{}, err
	}
	d.To = unmarshalStringSlice(toRaw)
	d.Cc = unmarshalStringSlice(ccRaw)
	d.Bcc = unmarshalStringSlice(bccRaw)
	if threadUID > 0 {
		d.ThreadUID = uint32(threadUID)
	}
	if imapDraftUID != nil && *imapDraftUID > 0 {
		u := uint32(*imapDraftUID)
		d.IMAPDraftUID = &u
	}
	return d, nil
}

const draftSelectCols = `
	id, workspace_id, user_id, session_id, persona_id,
	to_addrs, cc_addrs, bcc_addrs,
	subject, body_text, in_reply_to, references_hdr,
	thread_folder, thread_uid,
	status, reason, imap_draft_uid, sent_at,
	created_at, updated_at`

// ListDrafts returns drafts for the user, optionally filtered by status.
func (s *Service) ListDrafts(ctx context.Context, ws, user uuid.UUID, status string, limit int) ([]Draft, error) {
	if limit <= 0 {
		limit = 50
	}
	if limit > 200 {
		limit = 200
	}
	status = strings.TrimSpace(status)
	var (
		rows pgx.Rows
		err  error
	)
	if status != "" {
		rows, err = s.Pool.Query(ctx,
			`SELECT `+draftSelectCols+`
			 FROM mail_drafts
			 WHERE workspace_id = $1 AND user_id = $2 AND status = $3
			 ORDER BY created_at DESC
			 LIMIT $4`,
			ws, user, status, limit,
		)
	} else {
		rows, err = s.Pool.Query(ctx,
			`SELECT `+draftSelectCols+`
			 FROM mail_drafts
			 WHERE workspace_id = $1 AND user_id = $2
			 ORDER BY created_at DESC
			 LIMIT $3`,
			ws, user, limit,
		)
	}
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	out := make([]Draft, 0)
	for rows.Next() {
		d, err := scanDraft(rows)
		if err != nil {
			return nil, err
		}
		out = append(out, d)
	}
	return out, rows.Err()
}

// GetDraft fetches a single draft owned by the user.
func (s *Service) GetDraft(ctx context.Context, ws, user, draftID uuid.UUID) (Draft, error) {
	d, err := scanDraft(s.Pool.QueryRow(ctx,
		`SELECT `+draftSelectCols+`
		 FROM mail_drafts
		 WHERE id = $1 AND workspace_id = $2 AND user_id = $3`,
		draftID, ws, user,
	))
	if errors.Is(err, pgx.ErrNoRows) {
		return Draft{}, fmt.Errorf("mail draft: %w", apperr.ErrNotFound)
	}
	return d, err
}

// ProposeDraft creates a new pending_approval draft. It NEVER sends email
// directly or touches SMTP/IMAP.
func (s *Service) ProposeDraft(ctx context.Context, ws, user uuid.UUID, in DraftInput) (Draft, error) {
	return s.CreateDraft(ctx, ws, user, in)
}

// CreateDraft creates a new pending_approval outbound email draft.
func (s *Service) CreateDraft(ctx context.Context, ws, user uuid.UUID, in DraftInput) (Draft, error) {
	to, err := cleanAddressSlice(in.To)
	if err != nil {
		return Draft{}, apperr.Invalid("to", "%s", err.Error())
	}
	cc, err := cleanAddressSlice(in.Cc)
	if err != nil {
		return Draft{}, apperr.Invalid("cc", "%s", err.Error())
	}
	bcc, err := cleanAddressSlice(in.Bcc)
	if err != nil {
		return Draft{}, apperr.Invalid("bcc", "%s", err.Error())
	}
	toJSON, _ := marshalStringSlice(to)
	ccJSON, _ := marshalStringSlice(cc)
	bccJSON, _ := marshalStringSlice(bcc)

	d, err := scanDraft(s.Pool.QueryRow(ctx,
		`INSERT INTO mail_drafts (
			workspace_id, user_id, session_id, persona_id,
			to_addrs, cc_addrs, bcc_addrs,
			subject, body_text, in_reply_to, references_hdr,
			thread_folder, thread_uid, status, reason
		) VALUES (
			$1, $2, $3, $4,
			$5, $6, $7,
			$8, $9, $10, $11,
			$12, $13, 'pending_approval', $14
		) RETURNING `+draftSelectCols,
		ws, user, in.SessionID, in.PersonaID,
		toJSON, ccJSON, bccJSON,
		sanitizeHeaderLine(in.Subject), in.BodyText,
		sanitizeHeaderLine(in.InReplyTo), sanitizeHeaderLine(in.ReferencesHdr),
		strings.TrimSpace(in.ThreadFolder), int64(in.ThreadUID),
		strings.TrimSpace(in.Reason),
	))
	return d, err
}

// UpdateDraft edits a draft while it is still pending_approval.
func (s *Service) UpdateDraft(ctx context.Context, ws, user, draftID uuid.UUID, in DraftInput) (Draft, error) {
	existing, err := s.GetDraft(ctx, ws, user, draftID)
	if err != nil {
		return Draft{}, err
	}
	if existing.Status != DraftStatusPendingApproval {
		return Draft{}, apperr.Conflict("only pending_approval drafts can be edited")
	}
	to, err := cleanAddressSlice(in.To)
	if err != nil {
		return Draft{}, apperr.Invalid("to", "%s", err.Error())
	}
	cc, err := cleanAddressSlice(in.Cc)
	if err != nil {
		return Draft{}, apperr.Invalid("cc", "%s", err.Error())
	}
	bcc, err := cleanAddressSlice(in.Bcc)
	if err != nil {
		return Draft{}, apperr.Invalid("bcc", "%s", err.Error())
	}
	toJSON, _ := marshalStringSlice(to)
	ccJSON, _ := marshalStringSlice(cc)
	bccJSON, _ := marshalStringSlice(bcc)

	d, err := scanDraft(s.Pool.QueryRow(ctx,
		`UPDATE mail_drafts
		 SET to_addrs = $1, cc_addrs = $2, bcc_addrs = $3,
		     subject = $4, body_text = $5,
		     in_reply_to = $6, references_hdr = $7,
		     reason = $8, updated_at = now()
		 WHERE id = $9 AND workspace_id = $10 AND user_id = $11 AND status = 'pending_approval'
		 RETURNING `+draftSelectCols,
		toJSON, ccJSON, bccJSON,
		sanitizeHeaderLine(in.Subject), in.BodyText,
		sanitizeHeaderLine(in.InReplyTo), sanitizeHeaderLine(in.ReferencesHdr),
		strings.TrimSpace(in.Reason),
		draftID, ws, user,
	))
	if errors.Is(err, pgx.ErrNoRows) {
		return Draft{}, apperr.Conflict("draft is no longer pending approval")
	}
	return d, err
}

// DeleteDraft deletes a draft owned by the user.
func (s *Service) DeleteDraft(ctx context.Context, ws, user, draftID uuid.UUID) error {
	tag, err := s.Pool.Exec(ctx,
		`DELETE FROM mail_drafts WHERE id = $1 AND workspace_id = $2 AND user_id = $3`,
		draftID, ws, user,
	)
	if err != nil {
		return err
	}
	if tag.RowsAffected() == 0 {
		return fmt.Errorf("mail draft: %w", apperr.ErrNotFound)
	}
	return nil
}

// RejectDraft marks a pending_approval draft as rejected so it can never be sent.
func (s *Service) RejectDraft(ctx context.Context, ws, user, draftID uuid.UUID, reason string) (Draft, error) {
	existing, err := s.GetDraft(ctx, ws, user, draftID)
	if err != nil {
		return Draft{}, err
	}
	if existing.Status == DraftStatusRejected {
		return existing, nil
	}
	if existing.Status != DraftStatusPendingApproval {
		return Draft{}, apperr.Conflict("only pending_approval drafts can be rejected")
	}
	reason = strings.TrimSpace(reason)
	if reason == "" {
		reason = existing.Reason
	}
	d, err := scanDraft(s.Pool.QueryRow(ctx,
		`UPDATE mail_drafts
		 SET status = 'rejected', reason = $1, updated_at = now()
		 WHERE id = $2 AND workspace_id = $3 AND user_id = $4 AND status = 'pending_approval'
		 RETURNING `+draftSelectCols,
		reason, draftID, ws, user,
	))
	if errors.Is(err, pgx.ErrNoRows) {
		return Draft{}, apperr.Conflict("draft is no longer pending approval")
	}
	return d, err
}

// ApproveDraft executes a human-approved draft in one of two modes:
//   - "imap_draft": appends the RFC 822 message to the account's Drafts mailbox
//     and marks the draft status='saved_to_imap'.
//   - "send": submits the message via SMTP and marks status='sent', sent_at=now().
func (s *Service) ApproveDraft(ctx context.Context, ws, user, draftID uuid.UUID, mode string) (Draft, error) {
	mode = strings.ToLower(strings.TrimSpace(mode))
	if mode != "imap_draft" && mode != "send" {
		return Draft{}, apperr.Invalid("mode", "must be imap_draft or send")
	}

	draft, err := s.GetDraft(ctx, ws, user, draftID)
	if err != nil {
		return Draft{}, err
	}
	if draft.Status != DraftStatusPendingApproval {
		return Draft{}, apperr.Conflict("draft cannot be approved from status %q", draft.Status)
	}

	acct, creds, err := s.requireEnabledAccount(ctx, ws, user)
	if err != nil {
		return Draft{}, err
	}
	// Populate SMTP config from mail_accounts (defaults derived from IMAP host).
	if cfg, err := s.GetSMTPConfig(ctx, ws, user); err == nil {
		creds.SMTPHost = cfg.EffectiveHost
		creds.SMTPPort = cfg.EffectivePort
	}

	raw, err := BuildRFC822(acct.Email, DraftMessage{
		To:         draft.To,
		Cc:         draft.Cc,
		Bcc:        draft.Bcc,
		Subject:    draft.Subject,
		BodyText:   draft.BodyText,
		InReplyTo:  draft.InReplyTo,
		References: draft.ReferencesHdr,
	})
	if err != nil {
		return Draft{}, apperr.Invalid("draft", "%s", err.Error())
	}

	switch mode {
	case "imap_draft":
		ic, err := s.dialIMAP(ctx, creds)
		if err != nil {
			return Draft{}, err
		}
		defer ic.Close()

		draftsFolder := "Drafts"
		if boxes, err := ic.ListMailboxes(ctx); err == nil {
			found := false
			for _, b := range boxes {
				if strings.EqualFold(b.Name, "Drafts") {
					draftsFolder = b.Name
					found = true
					break
				}
			}
			if !found {
				_ = ic.CreateMailbox(ctx, draftsFolder)
			}
		}

		uid, err := ic.AppendDraft(ctx, draftsFolder, raw)
		if err != nil {
			return Draft{}, err
		}
		var uidPtr *int64
		if uid > 0 {
			v := int64(uid)
			uidPtr = &v
		}
		return scanDraft(s.Pool.QueryRow(ctx,
			`UPDATE mail_drafts
			 SET status = 'saved_to_imap', imap_draft_uid = $1, updated_at = now()
			 WHERE id = $2 AND workspace_id = $3 AND user_id = $4 AND status = 'pending_approval'
			 RETURNING `+draftSelectCols,
			uidPtr, draftID, ws, user,
		))

	case "send":
		recipients := slices.Concat(draft.To, draft.Cc, draft.Bcc)
		if len(recipients) == 0 {
			return Draft{}, apperr.Invalid("to", "at least one recipient is required to send")
		}
		if err := s.sender().Send(ctx, creds, acct.Email, recipients, raw); err != nil {
			return Draft{}, err
		}
		return scanDraft(s.Pool.QueryRow(ctx,
			`UPDATE mail_drafts
			 SET status = 'sent', sent_at = now(), updated_at = now()
			 WHERE id = $1 AND workspace_id = $2 AND user_id = $3 AND status = 'pending_approval'
			 RETURNING `+draftSelectCols,
			draftID, ws, user,
		))
	}
	return Draft{}, apperr.Invalid("mode", "must be imap_draft or send")
}
