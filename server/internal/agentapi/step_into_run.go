package agentapi

import (
	"context"
	"errors"

	"github.com/jackc/pgx/v5"

	"github.com/liamphmurphy/vesper/server/internal/agents"
	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/runs"
)

func syncWorkspaceEditsTool(ctx context.Context, d Deps, c agents.Caller, _ Empty) (any, error) {
	if c.RunID == nil {
		return nil, apperr.Conflict("sync_workspace_edits is only available inside a chat run")
	}
	chat, err := d.Q.ChatSessionForRun(ctx, c.RunID)
	if errors.Is(err, pgx.ErrNoRows) {
		return nil, apperr.Conflict("sync_workspace_edits is only available inside a chat run")
	}
	if err != nil {
		return nil, err
	}
	sess, err := d.Q.GetChatDevSession(ctx, chat.ID)
	if errors.Is(err, pgx.ErrNoRows) {
		return map[string]any{
			"attached":       false,
			"state":          "stopped",
			"base_sha":       "",
			"checkpoint_seq": 0,
			"edited_files":   []runs.DevSessionEditedFile{},
			"diff":           "",
			"note":           "No Step Into Run (/dev) co-editing session has been started for this chat.",
		}, nil
	}
	if err != nil {
		return nil, err
	}
	files := runs.ParseDevSessionEditedFiles(sess.EditedFiles)
	out := map[string]any{
		"attached":       sess.State == "attached",
		"state":          sess.State,
		"repo_url":       sess.RepoUrl,
		"repo_dir":       sess.RepoDir,
		"branch":         sess.Branch,
		"base_sha":       sess.BaseSha,
		"checkpoint_seq": sess.CheckpointSeq,
		"edited_files":   files,
		"diff":           sess.LastHandoffDiff,
	}
	if sess.LastHandoffAt != nil {
		out["last_handoff_at"] = sess.LastHandoffAt
	}
	return out, nil
}
