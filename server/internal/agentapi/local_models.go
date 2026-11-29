package agentapi

import (
	"context"

	"github.com/liamphmurphy/vesper/server/internal/agents"
	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/localmodel"
)

func requireLocalModels(d Deps) (*localmodel.Service, error) {
	if d.LocalModels == nil {
		return nil, apperr.Conflict("Local models service is not configured")
	}
	return d.LocalModels, nil
}

func listLocalModelsTool(ctx context.Context, d Deps, c agents.Caller, _ Empty) (any, error) {
	s, err := personChatScope(ctx, d, c, "list_local_models")
	if err != nil {
		return nil, err
	}
	svc, err := requireLocalModels(d)
	if err != nil {
		return nil, err
	}
	providers, err := svc.ListProviders(ctx, c.Agent.WorkspaceID)
	if err != nil {
		return nil, err
	}
	models, err := svc.LocalModelsForCatalog(ctx, c.Agent.WorkspaceID)
	if err != nil {
		return nil, err
	}
	localOnly, reason, err := svc.EffectiveLocalOnly(ctx, c.Agent.WorkspaceID, s.SpaceID, s.PersonaID, &s.ChatID)
	if err != nil {
		return nil, err
	}
	return map[string]any{
		"providers":         providers,
		"models":            models,
		"chat_local_only":   localOnly,
		"local_only_source": reason,
	}, nil
}
