package httpapi

import (
	"context"

	"github.com/liamphmurphy/vesper/server/internal/api"
	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/secrets"
	"github.com/liamphmurphy/vesper/server/internal/store"
)

var knownSecrets = []struct{ name, grants, desc string }{
	{"git:pat", "repo:write", "GitHub personal access token for clone, push and PRs"},
	{"git:ssh", "repo:write", "SSH private key for cloning and pushing over git@github.com"},
	{"harness:anthropic", "", "API key for Claude Code runs"},
	{"harness:openai", "", "API key for Codex runs"},
	{"harness:google", "", "Antigravity login bundle for Antigravity runs"},
	{"db:staging", "db:migrate", "Staging database URL, used by the db:migrate broker"},
	{"db:staging-readonly", "db:read-staging", "Read-only staging database URL"},
	{"deploy:staging", "deploy:staging", "Token for triggering staging deploys"},
}

func (s *Server) ListSecrets(ctx context.Context, _ api.ListSecretsRequestObject) (api.ListSecretsResponseObject, error) {
	_, _, ws := me(ctx)
	rows, err := s.Q.ListSecrets(ctx, ws)
	if err != nil {
		return nil, err
	}
	live, err := s.Q.LiveIsolatingRunnerExists(ctx)
	if err != nil {
		return nil, err
	}
	out := api.ListSecrets200JSONResponse{Secrets: make([]api.SecretInfo, 0, len(rows)), KeyConfigured: s.Secrets.Box != nil,
		SignInAvailable: live && s.Secrets.Box != nil}
	keys := s.Runs != nil && s.Runs.RequireHarnessKey
	out.HarnessKeysRequired = &keys
	for _, r := range rows {
		si := api.SecretInfo{Id: r.ID, Name: r.Name, GrantsScope: r.GrantsScope, CreatedAt: r.CreatedAt, UpdatedAt: r.UpdatedAt, LastUsedAt: r.LastUsedAt}
		if r.ProjectID != nil {
			si.Project = &api.Project{Id: *r.ProjectID, Key: deref(r.ProjectKey), Name: deref(r.ProjectName), Color: deref(r.ProjectColor)}
		}
		out.Secrets = append(out.Secrets, si)
	}
	for _, k := range knownSecrets {
		item := struct {
			Description string  `json:"description"`
			GrantsScope *string `json:"grants_scope,omitempty"`
			Name        string  `json:"name"`
		}{Description: k.desc, Name: k.name}
		if k.grants != "" {
			g := k.grants
			item.GrantsScope = &g
		}
		out.Known = append(out.Known, item)
	}
	return out, nil
}

func (s *Server) SetSecret(ctx context.Context, req api.SetSecretRequestObject) (api.SetSecretResponseObject, error) {
	u, _, ws := me(ctx)
	b := req.Body
	in := secrets.SetInput{Name: b.Name, Value: b.Value, GrantsScope: deref(b.GrantsScope)}
	var project *api.Project
	if k := deref(b.ProjectKey); k != "" {
		p, err := s.Q.GetProjectByKey(ctx, store.GetProjectByKeyParams{WorkspaceID: ws, Key: k})
		if err != nil {
			return nil, apperr.Invalid("project_key", "unknown project")
		}
		in.ProjectID = &p.ID
		ap := toProject(p)
		project = &ap
	}
	r, err := s.Secrets.Set(ctx, ws, u.ID, in)
	if err != nil {
		return nil, err
	}
	return api.SetSecret200JSONResponse{Id: r.ID, Name: r.Name, Project: project, GrantsScope: r.GrantsScope,
		CreatedAt: r.CreatedAt, UpdatedAt: r.UpdatedAt, LastUsedAt: r.LastUsedAt}, nil
}

func (s *Server) DeleteSecret(ctx context.Context, req api.DeleteSecretRequestObject) (api.DeleteSecretResponseObject, error) {
	_, _, ws := me(ctx)
	n, err := s.Q.DeleteSecret(ctx, store.DeleteSecretParams{ID: req.Id, WorkspaceID: ws})
	if err != nil {
		return nil, err
	}
	if n == 0 {
		return nil, apperr.ErrNotFound
	}
	return api.DeleteSecret204Response{}, nil
}
