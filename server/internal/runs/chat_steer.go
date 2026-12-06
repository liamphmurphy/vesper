package runs

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"path"
	"strings"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/store"
)

const (
	maxChatSteerRunes      = 20000
	maxChatSteerFileRunes  = 500
	maxChatSteerHunkRunes  = 2000
	defaultChatSteersLimit = 50
)

// SteerAnchor binds a mid-turn steer to a specific file path and line range
// clicked inside the Live Turn Workbench diff view.
type SteerAnchor struct {
	FilePath      string
	LineNumber    int
	EndLineNumber int
	HunkContext   string
}

func validateSteerAnchor(a *SteerAnchor) (*SteerAnchor, error) {
	if a == nil {
		return nil, nil
	}
	fp := strings.TrimSpace(a.FilePath)
	hunk := strings.TrimSpace(a.HunkContext)
	if fp == "" && a.LineNumber == 0 && a.EndLineNumber == 0 && hunk == "" {
		return nil, nil
	}
	if fp == "" {
		return nil, apperr.Invalid("file_path", "required when anchoring a line steer")
	}
	if len([]rune(fp)) > maxChatSteerFileRunes || strings.ContainsRune(fp, '\x00') || strings.HasPrefix(fp, "/") {
		return nil, apperr.Invalid("file_path", "must be a relative path under 500 characters")
	}
	cleaned := path.Clean(strings.ReplaceAll(fp, "\\", "/"))
	if cleaned == "." || cleaned == ".." || strings.HasPrefix(cleaned, "../") {
		return nil, apperr.Invalid("file_path", "path traversal is not allowed")
	}
	if a.LineNumber < 0 {
		return nil, apperr.Invalid("line_number", "must be a positive line number")
	}
	if a.EndLineNumber > 0 && a.LineNumber == 0 {
		return nil, apperr.Invalid("end_line_number", "requires line_number")
	}
	if a.EndLineNumber > 0 && a.EndLineNumber < a.LineNumber {
		return nil, apperr.Invalid("end_line_number", "must be >= line_number")
	}
	if len([]rune(hunk)) > maxChatSteerHunkRunes {
		hunk = string([]rune(hunk)[:maxChatSteerHunkRunes])
	}
	return &SteerAnchor{
		FilePath:      cleaned,
		LineNumber:    a.LineNumber,
		EndLineNumber: a.EndLineNumber,
		HunkContext:   hunk,
	}, nil
}

// FormatSteerDelivery builds the exact text delivered to any live harness
// session so file:line-anchored steers carry unambiguous provenance identically
// across Claude Code, Codex, and Antigravity.
func FormatSteerDelivery(s store.ChatSteer) string {
	body := strings.TrimSpace(s.Body)
	if s.FilePath == nil || strings.TrimSpace(*s.FilePath) == "" {
		return body
	}
	loc := strings.TrimSpace(*s.FilePath)
	if s.LineNumber != nil && *s.LineNumber > 0 {
		if s.EndLineNumber != nil && *s.EndLineNumber > *s.LineNumber {
			loc = fmt.Sprintf("%s:%d-%d", loc, *s.LineNumber, *s.EndLineNumber)
		} else {
			loc = fmt.Sprintf("%s:%d", loc, *s.LineNumber)
		}
	}
	var b strings.Builder
	fmt.Fprintf(&b, "[Mid-turn line steer at %s]\n", loc)
	if s.HunkContext != nil && strings.TrimSpace(*s.HunkContext) != "" {
		b.WriteString("```\n")
		b.WriteString(strings.TrimSpace(*s.HunkContext))
		b.WriteString("\n```\n")
	}
	b.WriteString(body)
	return b.String()
}

// SteerChat queues an unanchored mid-turn steering message for an active turn.
func (s *Service) SteerChat(ctx context.Context, ws, user, id uuid.UUID, body string) (store.ChatSteer, store.ChatMessage, error) {
	return s.SteerChatAnchored(ctx, ws, user, id, body, nil)
}

// SteerChatAnchored queues a mid-turn steering message for an active chat turn,
// optionally anchored to a diff file path and line range. It records the user
// message once in chat_messages and writes a pending chat_steers row that the
// runner injects into the live session (or falls back to an interrupt/next turn
// if the harness cannot steer mid-turn).
func (s *Service) SteerChatAnchored(ctx context.Context, ws, user, id uuid.UUID, body string, anchor *SteerAnchor) (store.ChatSteer, store.ChatMessage, error) {
	var steer store.ChatSteer
	var msg store.ChatMessage
	body = strings.TrimSpace(body)
	if body == "" || len([]rune(body)) > maxChatSteerRunes {
		return steer, msg, apperr.Invalid("body", "provide 1–20000 characters")
	}
	validAnchor, err := validateSteerAnchor(anchor)
	if err != nil {
		return steer, msg, err
	}
	var filePath, hunkCtx *string
	var lineNum, endLineNum *int32
	msgBody := body
	if validAnchor != nil {
		fp := validAnchor.FilePath
		filePath = &fp
		if validAnchor.LineNumber > 0 {
			ln := int32(validAnchor.LineNumber)
			lineNum = &ln
		}
		if validAnchor.EndLineNumber > 0 {
			eln := int32(validAnchor.EndLineNumber)
			endLineNum = &eln
		}
		if validAnchor.HunkContext != "" {
			hc := validAnchor.HunkContext
			hunkCtx = &hc
		}
		msgBody = FormatSteerDelivery(store.ChatSteer{
			Body:          body,
			FilePath:      filePath,
			LineNumber:    lineNum,
			EndLineNumber: endLineNum,
			HunkContext:   hunkCtx,
		})
	}
	err = s.tx(ctx, func(q *store.Queries) error {
		chat, err := lockChat(ctx, q, ws, user, id)
		if err != nil {
			return err
		}
		if chat.Archived {
			return apperr.Conflict("the chat is archived")
		}
		if chat.ParentChatID != nil {
			return apperr.Conflict("an aside answers one question; ask another aside instead")
		}
		if chat.State != "running" || chat.CurrentRunID == nil {
			return apperr.Conflict("no reply is running to steer; send it as a normal message")
		}
		if chat.InterruptMessageID != nil {
			return apperr.Conflict("still stopping the reply for your last message; send this again in a moment")
		}
		appended, err := q.AppendChatMessage(ctx, store.AppendChatMessageParams{
			SessionID:   chat.ID,
			Role:        "user",
			BodyMd:      msgBody,
			ContextRefs: []byte("[]"),
			Citations:   []byte("[]"),
		})
		if err != nil {
			return err
		}
		msg = store.ChatMessage(appended)
		steer, err = q.CreateChatSteer(ctx, store.CreateChatSteerParams{
			SessionID:     chat.ID,
			RunID:         *chat.CurrentRunID,
			MessageID:     msg.ID,
			Body:          body,
			FilePath:      filePath,
			LineNumber:    lineNum,
			EndLineNumber: endLineNum,
			HunkContext:   hunkCtx,
		})
		if err != nil {
			return err
		}
		_, err = q.BumpChatRevision(ctx, chat.ID)
		return err
	})
	return steer, msg, err
}

// ListChatSteers returns queued and recent mid-turn steers for the caller's chat.
func (s *Service) ListChatSteers(ctx context.Context, ws, user, id uuid.UUID) ([]store.ChatSteer, error) {
	q := store.New(s.Pool)
	chat, err := readOwnChat(ctx, q, ws, user, id)
	if err != nil {
		return nil, err
	}
	return q.ListChatSteers(ctx, store.ListChatSteersParams{
		SessionID: chat.ID,
		RowLimit:  defaultChatSteersLimit,
	})
}

// DeleteChatSteer withdraws a still-pending mid-turn steer and deletes its
// uncommitted chat_messages row before delivery. Returns Conflict if the steer
// has already been delivered or expired.
func (s *Service) DeleteChatSteer(ctx context.Context, ws, user, chatID, steerID uuid.UUID) error {
	return s.tx(ctx, func(q *store.Queries) error {
		chat, err := lockChat(ctx, q, ws, user, chatID)
		if err != nil {
			return err
		}
		existing, err := q.GetChatSteer(ctx, store.GetChatSteerParams{ID: steerID, SessionID: chat.ID})
		if errors.Is(err, pgx.ErrNoRows) {
			return apperr.ErrNotFound
		}
		if err != nil {
			return err
		}
		if existing.State != "pending" {
			return apperr.Conflict("steer has already been delivered or settled")
		}
		deleted, err := q.DeletePendingChatSteer(ctx, store.DeletePendingChatSteerParams{ID: steerID, SessionID: chat.ID})
		if errors.Is(err, pgx.ErrNoRows) {
			return apperr.Conflict("steer has already been delivered or settled")
		}
		if err != nil {
			return err
		}
		if err := q.DeleteChatMessageByID(ctx, store.DeleteChatMessageByIDParams{ID: deleted.MessageID, SessionID: chat.ID}); err != nil {
			return err
		}
		_, err = q.BumpChatRevision(ctx, chat.ID)
		return err
	})
}

// ListPendingChatApprovals returns open live tool approval requests owned by
// the caller's chat.
func (s *Service) ListPendingChatApprovals(ctx context.Context, ws, user, id uuid.UUID) ([]store.ApprovalRequest, error) {
	q := store.New(s.Pool)
	chat, err := readOwnChat(ctx, q, ws, user, id)
	if err != nil {
		return nil, err
	}
	return q.ListPendingApprovalsForChat(ctx, chat.ID)
}

// ClaimedSteer is a pending mid-turn steer atomically claimed for external
// delivery through a harness lifecycle hook or Vesper MCP tool response.
type ClaimedSteer struct {
	ID            uuid.UUID `json:"id"`
	Body          string    `json:"body"`
	Formatted     string    `json:"formatted"`
	FilePath      *string   `json:"file_path,omitempty"`
	LineNumber    *int32    `json:"line_number,omitempty"`
	EndLineNumber *int32    `json:"end_line_number,omitempty"`
}

const maxClaimedSteersPerBatch = 16

// ClaimPendingChatSteers atomically claims pending mid-turn steers for runID,
// marks them delivered, and records chat_steered lifecycle events so hooks and
// MCP tool responses provide identical provenance to native stdio steering.
func (s *Service) ClaimPendingChatSteers(ctx context.Context, runID uuid.UUID, channel string) ([]ClaimedSteer, string, error) {
	if s == nil || s.Pool == nil || runID == uuid.Nil {
		return nil, "", nil
	}
	q := store.New(s.Pool)
	var claimed []ClaimedSteer
	var parts []string
	for len(claimed) < maxClaimedSteersPerBatch {
		st, err := q.ClaimNextChatSteer(ctx, runID)
		if errors.Is(err, pgx.ErrNoRows) {
			break
		}
		if err != nil {
			return claimed, strings.Join(parts, "\n\n---\n\n"), err
		}
		formatted := FormatSteerDelivery(st)
		payload := map[string]any{
			"state":    "chat_steered",
			"steer_id": st.ID,
			"body":     st.Body,
		}
		if channel != "" {
			payload["channel"] = channel
		}
		if st.FilePath != nil && *st.FilePath != "" {
			payload["file_path"] = *st.FilePath
		}
		if st.LineNumber != nil {
			payload["line_number"] = *st.LineNumber
		}
		if raw, merr := json.Marshal(payload); merr == nil {
			if eerr := q.AddRunEvent(ctx, store.AddRunEventParams{RunID: runID, Type: "lifecycle", Payload: raw}); eerr != nil {
				return claimed, strings.Join(parts, "\n\n---\n\n"), eerr
			}
		}
		claimed = append(claimed, ClaimedSteer{
			ID:            st.ID,
			Body:          st.Body,
			Formatted:     formatted,
			FilePath:      st.FilePath,
			LineNumber:    st.LineNumber,
			EndLineNumber: st.EndLineNumber,
		})
		parts = append(parts, formatted)
	}
	return claimed, strings.Join(parts, "\n\n---\n\n"), nil
}

// FallbackChatSteerToInterrupt converts a steer that the active harness session
// could not accept mid-turn into a clean turn interruption while preserving the
// single user message already written by SteerChat. It reports whether a live
// turn was paused so the runner can stop the process immediately. The caller
// must NOT hold chat or run locks; this function acquires chat before run.
func FallbackChatSteerToInterrupt(ctx context.Context, q *store.Queries, chatID, runID, steerID, messageID uuid.UUID, handoffChars int) (bool, error) {
	chat, err := q.LockChatSessionByID(ctx, chatID)
	if err != nil {
		return false, err
	}
	if err := q.MarkChatSteerState(ctx, store.MarkChatSteerStateParams{ID: steerID, State: "fallback"}); err != nil {
		return false, err
	}
	if chat.Archived || chat.CurrentRunID == nil || *chat.CurrentRunID != runID {
		return false, nil
	}
	if chat.State != "running" {
		// The turn already settled while we were failing over; answer the
		// already-saved message on the next turn without duplicating it.
		return false, startTurnForExistingChatMessage(ctx, q, chat, messageID, false, "", handoffChars)
	}
	if chat.InterruptMessageID != nil {
		return false, nil
	}
	var stopped bool
	var dropped *store.RunTurn
	chat, stopped, dropped, err = stopChatTurn(ctx, q, chat)
	if err != nil {
		return false, err
	}
	if !stopped {
		_, err = q.SetChatInterrupt(ctx, store.SetChatInterruptParams{ID: chat.ID, InterruptMessageID: &messageID})
		return true, err
	}
	note := replacedTurnNote(dropped)
	if note == "" {
		if note, err = interruptNote(ctx, q, chat, lastUserSeq, nil, nil); err != nil {
			return false, err
		}
	}
	return false, startTurnForExistingChatMessage(ctx, q, chat, messageID, true, note, handoffChars)
}

// ResumePendingChatSteer runs in the runner's transaction at turn completion:
// if a steer stayed pending (for example because the turn finished right before
// supervise delivered it), it starts a follow-up turn bound to that steer's
// already-saved user message without duplicating it.
func ResumePendingChatSteer(ctx context.Context, q *store.Queries, chatID, runID uuid.UUID, handoffChars int) error {
	chat, err := q.LockChatSessionByID(ctx, chatID)
	if err != nil {
		return err
	}
	if chat.Archived || chat.State != "idle" || chat.InterruptMessageID != nil {
		return nil
	}
	steer, err := q.TakeNextPendingChatSteer(ctx, runID)
	if errors.Is(err, pgx.ErrNoRows) {
		return nil
	}
	if err != nil {
		return err
	}
	return startTurnForExistingChatMessage(ctx, q, chat, steer.MessageID, false, "", handoffChars)
}

func startTurnForExistingChatMessage(ctx context.Context, q *store.Queries, chat store.ChatSession, messageID uuid.UUID, interrupted bool, prefix string, handoffChars int) error {
	if chat.Archived || chat.State != "idle" {
		return nil
	}
	p, err := chatProject(ctx, q, chat)
	if err != nil || p.Archived {
		return err
	}
	msg, err := q.GetChatMessage(ctx, messageID)
	if errors.Is(err, pgx.ErrNoRows) {
		return nil
	}
	if err != nil {
		return err
	}
	speaker, queue, err := routeHumanMessage(ctx, q, chat, msg.BodyMd)
	if err != nil {
		return err
	}
	if chat, err = q.SetChatSpeaker(ctx, store.SetChatSpeakerParams{
		ID: chat.ID, SpeakerPersonaID: speaker, QueuedPersonaIds: queue,
		RelayTurns: 0, RelayLimit: int32(RelayLimitIn(msg.BodyMd)),
	}); err != nil {
		return err
	}
	_, run, turn, err := startClassifiedChatTurn(ctx, q, chat, p.Key, prefix+msg.BodyMd, msg.BodyMd, interrupted, false, handoffChars)
	if err != nil {
		return err
	}
	return q.SetChatMessageTurn(ctx, store.SetChatMessageTurnParams{
		ID: msg.ID, RunID: &run.ID, RunTurnID: &turn.ID, Harness: &run.Harness, Model: &run.Model,
	})
}
