package runner

import (
	"context"
	"os"

	"github.com/google/uuid"
	"github.com/liamphmurphy/vesper/server/internal/checkpoints"
	"github.com/liamphmurphy/vesper/server/internal/store"
)

func (r *Runner) checkpointsService() *checkpoints.Service {
	if r.Checkpoints != nil {
		return r.Checkpoints
	}
	if r.Pool == nil {
		return nil
	}
	return checkpoints.NewService(r.Pool, "")
}

// capturePreTurnCheckpoint lazily records a pre-turn snapshot for chat turns
// before the harness executes. For host-accessible workspaces it captures a
// git tree (zero stash pollution) or a <=100 MB folder snapshot; for isolated
// microVM workspaces where the directory lives inside the guest, it records a
// knowledge_only checkpoint so /rollback stays wired without failing the turn.
func (r *Runner) capturePreTurnCheckpoint(ctx context.Context, q *store.Queries, c runCtx, turn store.RunTurn, wsDir string) {
	if c.run.Purpose != "chat" || q == nil {
		return
	}
	chat, err := q.ChatSessionForRun(ctx, &c.run.ID)
	if err != nil {
		return
	}
	r.capturePreTurnCheckpointForChat(ctx, c.run.WorkspaceID, chat.ID, int(turn.Seq), wsDir)
}

func (r *Runner) capturePreTurnCheckpointForChat(ctx context.Context, workspaceID, chatID uuid.UUID, turnIndex int, wsDir string) {
	svc := r.checkpointsService()
	if svc == nil {
		return
	}
	hostPath := ""
	if wsDir != "" && (r.Backend == nil || !r.Backend.Isolates()) {
		if st, err := os.Stat(wsDir); err == nil && st.IsDir() {
			hostPath = wsDir
		}
	}
	if _, err := svc.CapturePreTurn(ctx, checkpoints.CaptureRequest{
		WorkspaceID:   workspaceID,
		ChatID:        chatID,
		TurnIndex:     turnIndex,
		WorkspacePath: hostPath,
	}); err != nil && r.Log != nil {
		r.Log.Warn("pre-turn checkpoint capture failed", "chat", chatID, "turn", turnIndex, "err", err)
	}
}
