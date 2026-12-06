package runs

import (
	"context"
	"errors"
	"regexp"
	"slices"
	"strings"
	"time"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/store"
)

func (s *Service) poll() time.Duration {
	if s.Poll > 0 {
		return s.Poll
	}
	return 500 * time.Millisecond
}

// MaxWait bounds long-polls below typical MCP tool-call timeouts; agents
// call again on timeout.
const MaxWait = 50 * time.Second

// ---------------------------------------------------------------- people

// Decide approves or denies a pending approval request.
func (s *Service) Decide(ctx context.Context, ws, userID uuid.UUID, approvalID uuid.UUID, approve bool, note string) (store.ApprovalRequest, error) {
	var ap store.ApprovalRequest
	var chatBump *uuid.UUID
	err := s.tx(ctx, func(q *store.Queries) error {
		cur, err := q.LockApproval(ctx, store.LockApprovalParams{ID: approvalID, WorkspaceID: ws})
		if errors.Is(err, pgx.ErrNoRows) {
			return apperr.ErrNotFound
		} else if err != nil {
			return err
		}
		if cur.State != "pending" {
			return apperr.Conflict("this request was already %s", cur.State)
		}
		if cur.ChatID != nil {
			chat, err := q.GetChatSession(ctx, store.GetChatSessionParams{ID: *cur.ChatID, WorkspaceID: ws})
			if errors.Is(err, pgx.ErrNoRows) || (err == nil && chat.CreatedBy != userID) {
				return apperr.ErrNotFound
			}
			if err != nil {
				return err
			}
			chatBump = &chat.ID
		}
		state := "denied"
		if approve {
			state = "approved"
		}
		note = strings.TrimSpace(note)
		ap, err = q.DecideApproval(ctx, store.DecideApprovalParams{ID: cur.ID, State: state, DecidedByUserID: &userID, DecisionNote: note})
		return err
	})
	if err == nil && chatBump != nil {
		// Bump after releasing the approval lock so chat_sessions and approval_requests
		// locks never invert with deleteChat (chat_sessions -> approval_requests).
		_, _ = store.New(s.Pool).BumpChatRevision(ctx, *chatBump)
	}
	return ap, err
}

func resume(ctx context.Context, q *store.Queries, run store.Run, trigger, msg string) error {
	if _, err := q.SetRunState(ctx, store.SetRunStateParams{ID: run.ID, State: "running"}); err != nil {
		return err
	}
	if _, err := q.StartTurn(ctx, store.StartTurnParams{RunID: run.ID, Trigger: trigger, InputMessage: msg}); err != nil {
		return err
	}
	if err := event(ctx, q, run.ID, "lifecycle", map[string]any{"state": "running", "trigger": trigger, "message": msg}); err != nil {
		return err
	}
	return RecomputeAgentStatus(ctx, q, run.AgentID)
}

// SetRunControl handles Pause, Resume and Cancel from people.
func (s *Service) SetRunControl(ctx context.Context, ws, userID, runID uuid.UUID, action string) (store.Run, error) {
	// Chat cancellation is turn-scoped and uses session-before-run lock order.
	run, err := store.New(s.Pool).GetRun(ctx, store.GetRunParams{ID: runID, WorkspaceID: ws})
	if err != nil {
		if errors.Is(err, pgx.ErrNoRows) {
			return store.Run{}, apperr.ErrNotFound
		}
		return store.Run{}, err
	}
	if IsChatPurpose(run.Purpose) {
		if action != "cancel" {
			return store.Run{}, apperr.Conflict("chat runs resume through messages; only cancel is supported")
		}
		chat, err := store.New(s.Pool).ChatSessionForRun(ctx, &runID)
		if err != nil {
			return store.Run{}, err
		}
		if _, err = s.CancelChat(ctx, ws, userID, chat.ID); err != nil {
			return store.Run{}, err
		}
		return store.New(s.Pool).GetRun(ctx, store.GetRunParams{ID: runID, WorkspaceID: ws})
	}
	var out store.Run
	err = s.tx(ctx, func(q *store.Queries) error {
		run, err := q.LockRun(ctx, runID)
		if err != nil || run.WorkspaceID != ws {
			return apperr.ErrNotFound
		}
		switch action {
		case "pause":
			if run.State != "running" && run.State != "waiting" {
				return apperr.Conflict("only a running or waiting run can be paused")
			}
			wait := "pause"
			if out, err = q.SetRunState(ctx, store.SetRunStateParams{ID: run.ID, State: "paused", WaitReason: &wait}); err != nil {
				return err
			}
			_ = q.EndOpenTurn(ctx, store.EndOpenTurnParams{RunID: run.ID, ExitCode: ptr[int32](130)})
			return RecomputeAgentStatus(ctx, q, run.AgentID)
		case "resume":
			if run.State == "waiting_for_quota" {
				if err := q.RequestHoldResume(ctx, run.ID); err != nil {
					return err
				}
				if err := event(ctx, q, run.ID, "lifecycle", map[string]any{"state": "quota_resume_requested", "user_id": userID}); err != nil {
					return err
				}
				out, err = q.GetRun(ctx, store.GetRunParams{ID: run.ID, WorkspaceID: ws})
				return err
			}
			if run.State != "paused" {
				return apperr.Conflict("only a paused run can be resumed")
			}
			if err := resume(ctx, q, run, "resume", "You were paused; continue."); err != nil {
				return err
			}
			out, err = q.GetRun(ctx, store.GetRunParams{ID: run.ID, WorkspaceID: ws})
			return err
		case "cancel":
			if slices.Contains(Terminal, run.State) {
				return apperr.Conflict("the run already ended")
			}
			reason := "Cancelled by a person."
			if u, err := q.GetUser(ctx, store.GetUserParams{ID: userID, WorkspaceID: ws}); err == nil && u.Name != "" {
				reason = "Cancelled by " + u.Name + "."
			}
			if run.State == "queued" || run.State == "starting" {
				reason = strings.TrimSuffix(reason, ".") + " before it started."
			}
			if out, err = q.SetRunState(ctx, store.SetRunStateParams{ID: run.ID, State: "cancelled", Outcome: &reason}); err != nil {
				return err
			}
			_ = q.EndOpenTurn(ctx, store.EndOpenTurnParams{RunID: run.ID, ExitCode: ptr[int32](143)})
			if err := q.ExpireRunApprovals(ctx, run.ID); err != nil {
				return err
			}
			if err := event(ctx, q, run.ID, "lifecycle", map[string]any{"state": "cancelled", "reason": reason, "user_id": userID}); err != nil {
				return err
			}
			return RecomputeAgentStatus(ctx, q, run.AgentID)
		}
		return apperr.Invalid("action", "must be pause, resume or cancel")
	})
	return out, err
}

// Mentions reports whether text @-mentions handle as a whole word.
func Mentions(text, handle string) bool {
	re := regexp.MustCompile(`(?i)(^|[^\w@])@` + regexp.QuoteMeta(handle) + `\b`)
	return re.MatchString(text)
}
