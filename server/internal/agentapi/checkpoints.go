package agentapi

import (
	"context"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/agents"
	"github.com/liamphmurphy/vesper/server/internal/apperr"
)

type ListTurnCheckpointsIn struct {
	ChatID uuid.UUID `json:"chat_id" jsonschema:"Chat session UUID to inspect pre-turn rollback checkpoints for"`
}

func listTurnCheckpointsTool(ctx context.Context, d Deps, c agents.Caller, in ListTurnCheckpointsIn) (any, error) {
	if d.Checkpoints == nil {
		return map[string]any{"checkpoints": []any{}}, nil
	}
	if in.ChatID == uuid.Nil {
		return nil, apperr.Invalid("chat_id", "chat_id is required")
	}
	items, err := d.Checkpoints.ListByChat(ctx, c.Agent.WorkspaceID, in.ChatID)
	if err != nil {
		return nil, err
	}
	return map[string]any{"checkpoints": items}, nil
}
