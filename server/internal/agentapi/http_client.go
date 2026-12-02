package agentapi

import (
	"context"
	"errors"
	"strings"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"

	"github.com/liamphmurphy/vesper/server/internal/agents"
	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/httpclient"
	"github.com/liamphmurphy/vesper/server/internal/store"
)

func httpClientService(d Deps) *httpclient.Service {
	return &httpclient.Service{Q: d.Q, Secrets: d.Secrets}
}

type HTTPListWorkspacesIn struct{}

func httpListWorkspaces(ctx context.Context, d Deps, c agents.Caller, _ HTTPListWorkspacesIn) (any, error) {
	if _, err := requireChat(ctx, d, c); err != nil {
		return nil, err
	}
	list, err := httpClientService(d).ListWorkspaces(ctx, c.Agent.WorkspaceID)
	if err != nil {
		return nil, err
	}
	redacted := make([]httpclient.Workspace, len(list))
	for i, w := range list {
		redacted[i] = httpclient.RedactWorkspace(w)
	}
	return map[string]any{"workspaces": redacted}, nil
}

type HTTPGetWorkspaceIn struct {
	WorkspaceID string `json:"workspace_id" jsonschema:"HTTP workspace UUID from http_list_workspaces"`
}

func httpGetWorkspace(ctx context.Context, d Deps, c agents.Caller, in HTTPGetWorkspaceIn) (any, error) {
	if _, err := requireChat(ctx, d, c); err != nil {
		return nil, err
	}
	id, err := uuid.Parse(strings.TrimSpace(in.WorkspaceID))
	if err != nil {
		return nil, apperr.Invalid("workspace_id", "must be a UUID")
	}
	bundle, err := httpClientService(d).GetWorkspaceBundle(ctx, c.Agent.WorkspaceID, id)
	if err != nil {
		return nil, err
	}
	return httpclient.RedactWorkspaceBundle(bundle), nil
}

type HTTPSaveRequestIn struct {
	RequestID   string                 `json:"request_id,omitempty" jsonschema:"Existing request UUID to update; omit to create a new request"`
	WorkspaceID string                 `json:"workspace_id" jsonschema:"HTTP workspace UUID"`
	FolderID    string                 `json:"folder_id,omitempty" jsonschema:"Optional folder UUID"`
	Name        string                 `json:"name" jsonschema:"Display name for the request"`
	Method      string                 `json:"method" jsonschema:"HTTP method (GET, POST, PUT, PATCH, DELETE, HEAD, OPTIONS)"`
	URL         string                 `json:"url" jsonschema:"Request URL, supporting {{variable}} placeholders"`
	Params      []httpclient.KeyValue  `json:"params,omitempty" jsonschema:"Optional query parameters"`
	Headers     []httpclient.KeyValue  `json:"headers,omitempty" jsonschema:"Optional request headers"`
	Auth        *httpclient.AuthConfig `json:"auth,omitempty" jsonschema:"Optional auth config (defaults to inherit from folder/workspace)"`
	BodyMode    string                 `json:"body_mode,omitempty" jsonschema:"none, json, raw, form_urlencoded, or multipart"`
	Body        string                 `json:"body,omitempty" jsonschema:"Request body text (for json or raw mode)"`
}

func httpSaveRequest(ctx context.Context, d Deps, c agents.Caller, in HTTPSaveRequestIn) (any, error) {
	if _, err := requireChat(ctx, d, c); err != nil {
		return nil, err
	}
	wsID, err := uuid.Parse(strings.TrimSpace(in.WorkspaceID))
	if err != nil {
		return nil, apperr.Invalid("workspace_id", "must be a UUID")
	}
	var folderID *uuid.UUID
	if strings.TrimSpace(in.FolderID) != "" {
		fid, err := uuid.Parse(strings.TrimSpace(in.FolderID))
		if err != nil {
			return nil, apperr.Invalid("folder_id", "must be a UUID")
		}
		folderID = &fid
	}
	auth := httpclient.AuthConfig{Type: httpclient.AuthInherit}
	if in.Auth != nil {
		auth = *in.Auth
	}
	reqIn := httpclient.RequestInput{
		FolderID: folderID,
		Name:     in.Name,
		Method:   in.Method,
		URL:      in.URL,
		Params:   in.Params,
		Headers:  in.Headers,
		Auth:     auth,
		BodyMode: in.BodyMode,
		Body:     in.Body,
	}
	if httpclient.ContainsSecretRef(reqIn) {
		return nil, apperr.Invalid("request", "agent-saved HTTP requests cannot reference {{secret:...}} placeholders; use vesper_secrets http_request instead")
	}
	svc := httpClientService(d)
	var saved httpclient.Request
	if strings.TrimSpace(in.RequestID) != "" {
		reqID, err := uuid.Parse(strings.TrimSpace(in.RequestID))
		if err != nil {
			return nil, apperr.Invalid("request_id", "must be a UUID")
		}
		saved, err = svc.UpdateRequest(ctx, c.Agent.WorkspaceID, reqID, reqIn)
		if err != nil {
			return nil, err
		}
	} else {
		saved, err = svc.CreateRequest(ctx, c.Agent.WorkspaceID, wsID, reqIn)
		if err != nil {
			return nil, err
		}
	}
	return httpclient.RedactRequest(saved), nil
}

type HTTPRunRequestIn struct {
	RequestID     string `json:"request_id" jsonschema:"Saved HTTP request UUID"`
	EnvironmentID string `json:"environment_id,omitempty" jsonschema:"Optional environment UUID override (defaults to workspace active environment)"`
}

func checkLocalOnlyEgress(ctx context.Context, d Deps, c agents.Caller, s *chatScope) error {
	return checkLocalOnlyEgressFor(ctx, d, c, s, "http_run_request")
}

func checkLocalOnlyEgressFor(ctx context.Context, d Deps, c agents.Caller, s *chatScope, toolName string) error {
	if d.LocalModels != nil {
		localOnly, reason, err := d.LocalModels.EffectiveLocalOnly(ctx, c.Agent.WorkspaceID, s.SpaceID, s.PersonaID, &s.ChatID)
		if err != nil {
			return err
		}
		if localOnly {
			return apperr.Conflict("%s is disabled because this chat is locked to local-only mode (%s)", toolName, reason)
		}
		return nil
	}
	spaceID := s.SpaceID
	personaID := s.PersonaID
	if c.RunID != nil {
		chat, err := d.Q.ChatSessionForRun(ctx, c.RunID)
		if err != nil && !errors.Is(err, pgx.ErrNoRows) {
			return err
		}
		if err == nil {
			if chat.LocalOnly {
				return apperr.Conflict("%s is disabled because this chat is locked to local-only mode (session)", toolName)
			}
			if spaceID == nil {
				spaceID = chat.SpaceID
			}
			if personaID == nil {
				personaID = chat.PersonaID
			}
		}
	}
	if spaceID != nil && *spaceID != uuid.Nil {
		sp, err := d.Q.GetChatSpace(ctx, store.GetChatSpaceParams{ID: *spaceID, WorkspaceID: c.Agent.WorkspaceID})
		if err != nil && !errors.Is(err, pgx.ErrNoRows) {
			return err
		}
		if err == nil {
			if sp.LocalOnly {
				return apperr.Conflict("%s is disabled because this chat is locked to local-only mode (space)", toolName)
			}
			if personaID == nil {
				personaID = sp.PersonaID
			}
		}
	}
	if personaID != nil && *personaID != uuid.Nil {
		p, err := d.Q.GetPersona(ctx, store.GetPersonaParams{ID: *personaID, WorkspaceID: c.Agent.WorkspaceID})
		if err != nil && !errors.Is(err, pgx.ErrNoRows) {
			return err
		}
		if err == nil && p.LocalOnly {
			return apperr.Conflict("%s is disabled because this chat is locked to local-only mode (persona)", toolName)
		}
	}
	return nil
}

func httpRunRequest(ctx context.Context, d Deps, c agents.Caller, in HTTPRunRequestIn) (any, error) {
	s, err := requireChat(ctx, d, c)
	if err != nil {
		return nil, err
	}
	if err := checkLocalOnlyEgress(ctx, d, c, s); err != nil {
		return nil, err
	}
	reqID, err := uuid.Parse(strings.TrimSpace(in.RequestID))
	if err != nil {
		return nil, apperr.Invalid("request_id", "must be a UUID")
	}
	var envID *uuid.UUID
	if strings.TrimSpace(in.EnvironmentID) != "" {
		eid, err := uuid.Parse(strings.TrimSpace(in.EnvironmentID))
		if err != nil {
			return nil, apperr.Invalid("environment_id", "must be a UUID")
		}
		envID = &eid
	}
	return httpClientService(d).RunSavedRequest(ctx, c.Agent.WorkspaceID, s.UserID, reqID, httpclient.RunOptions{
		EnvironmentID: envID,
		DenySecrets:   true,
	})
}
