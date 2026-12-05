package runner

import (
	"context"
	"encoding/json"
	"errors"
	"strings"
	"time"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"

	"github.com/liamphmurphy/vesper/server/internal/agentdef"
	"github.com/liamphmurphy/vesper/server/internal/memory"
	"github.com/liamphmurphy/vesper/server/internal/runs"
	"github.com/liamphmurphy/vesper/server/internal/semantic"
	"github.com/liamphmurphy/vesper/server/internal/store"
)

// autoRAGTimeout bounds the local semantic pre-pass so a cold-mmap or busy
// embedder can never noticeably delay turn startup (typical local recall is <15ms).
const autoRAGTimeout = 500 * time.Millisecond

// chatAutoRAGPrompt runs a local on-device semantic recall pre-pass for a
// non-temporary chat turn, emits a `context_recalled` lifecycle event so the
// UI renders clickable provenance pills, and returns the compact per-turn
// `<relevant_context>` suffix to append to the turn's prompt.
func (r *Runner) chatAutoRAGPrompt(ctx context.Context, q *store.Queries, c runCtx, turn store.RunTurn) string {
	if r.Semantic == nil || !runs.IsChatPurpose(c.run.Purpose) || turn.Trigger == runs.TriggerImageFollowup || turn.Trigger == runs.TriggerPRGateRemediation {
		return ""
	}
	chat, err := q.ChatSessionForRun(ctx, &c.run.ID)
	if err != nil || chat.Temporary {
		return ""
	}

	rctx, cancel := context.WithTimeout(ctx, autoRAGTimeout)
	defer cancel()

	space, err := runs.ChatMemorySpace(rctx, q, chat)
	if err != nil {
		space = nil
	}
	// Collect IDs already present in the 50-item always-loaded index so Auto-RAG
	// prioritizes long-tail memories beyond the static cap.
	var indexedIDs map[uuid.UUID]bool
	if entries, _, ierr := memory.New(q).Index(rctx, memory.Owner{
		WorkspaceID: chat.WorkspaceID,
		UserID:      chat.CreatedBy,
		SpaceID:     space,
	}); ierr == nil && len(entries) > 0 {
		indexedIDs = make(map[uuid.UUID]bool, len(entries))
		for _, e := range entries {
			indexedIDs[e.ID] = true
		}
	}

	// Embed only the clean human-authored chat message for this turn — never
	// turn.InputMessage, which includes Vesper scaffolding (firstTurnNote,
	// capability/tool notices, interrupt quotes, compacted handoff transcripts,
	// or dock context markers). System-generated turns without a user message
	// (persona relays, intros, ticket news, approval resumes) pass an empty
	// prompt so explicit pins still apply without triggering semantic recall.
	var prompt string
	if msg, merr := q.ChatMessageForTurn(rctx, &turn.ID); merr == nil {
		prompt = strings.TrimSpace(runs.ChatRequestText(msg.BodyMd))
	} else if !errors.Is(merr, pgx.ErrNoRows) {
		r.Log.Debug("auto-rag message lookup failed", "run", c.run.ID, "turn", turn.ID, "err", merr)
		return ""
	}

	res, err := r.Semantic.RecallForTurn(rctx, semantic.RecallQuery{
		WorkspaceID:             chat.WorkspaceID,
		UserID:                  chat.CreatedBy,
		ChatID:                  chat.ID,
		PersonaID:               chatSpeaker(chat),
		SpaceID:                 space,
		Prompt:                  prompt,
		AlreadyIndexedMemoryIDs: indexedIDs,
		IsLocalModel:            c.run.Harness == agentdef.HarnessLocal,
	})
	if err != nil {
		r.Log.Debug("auto-rag recall skipped", "run", c.run.ID, "err", err)
		return ""
	}
	if len(res.Items) == 0 {
		return ""
	}

	payload := map[string]any{
		"state":      "context_recalled",
		"items":      res.Items,
		"elapsed_ms": res.ElapsedMS,
		"model":      res.Model,
	}
	if b, merr := json.Marshal(payload); merr == nil {
		r.eventJSON(ctx, c.run.ID, "lifecycle", b)
		r.publishRunEvent(c, "lifecycle", b)
	}
	return semantic.FormatAutoRAGPrompt(res)
}
