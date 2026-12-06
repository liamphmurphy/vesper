// Package agents manages agent identities and their versioned definitions
// (docs/dev/plan.md §6.1). The merge rules live in agentdef.
package agents

import (
	"context"
	"encoding/json"
	"errors"
	"strings"
	"time"
	"unicode/utf8"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"
	"github.com/jackc/pgx/v5/pgxpool"

	"github.com/liamphmurphy/vesper/server/internal/agentdef"
	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/store"
)

type Service struct {
	Pool *pgxpool.Pool
}

// Identity is the part of an agent that isn't versioned with the definition.
type Identity struct {
	Name       string
	Role       string
	Specialty  string
	ColorIndex int
}

// KindMain is a persona's work record: it takes tickets.
const KindMain = "main"

func (id *Identity) normalize() error {
	id.Name = strings.TrimSpace(id.Name)
	id.Role = strings.TrimSpace(id.Role)
	id.Specialty = strings.TrimSpace(id.Specialty)
	if id.Name == "" || utf8.RuneCountInString(id.Name) > 40 {
		return apperr.Invalid("name", "is required (at most 40 characters)")
	}
	if id.ColorIndex < 0 || id.ColorIndex > 7 {
		return apperr.Invalid("color_index", "must be 0–7 (the fixed identity palette)")
	}
	return nil
}

// toAppErr maps agentdef validation onto the API's error type.
func toAppErr(err error) error {
	if ve, ok := errors.AsType[*agentdef.ValidationError](err); ok {
		return &apperr.ValidationError{Field: ve.Field, Msg: ve.Msg}
	}
	return err
}

func notFound(err error) error {
	if errors.Is(err, pgx.ErrNoRows) {
		return apperr.ErrNotFound
	}
	return err
}

// DecodeSpec reads a stored definition. Stored specs were normalized on save.
func DecodeSpec(raw []byte) (agentdef.Spec, error) {
	var s agentdef.Spec
	err := json.Unmarshal(raw, &s)
	return s, err
}

// DefaultSpec is what a new agent starts with: read and write the repo, run
// tests, anything touching shared environments needs a person.
func DefaultSpec() agentdef.Spec {
	s := agentdef.Spec{
		Harness: agentdef.HarnessClaudeCode, Model: "sonnet-5.5",
		Instructions: "Post a plan with vesper.post_plan before editing anything.\n",
		Scopes: map[string]agentdef.Mode{
			"repo:read": agentdef.Allowed, "repo:write": agentdef.Allowed, "tests:run": agentdef.Allowed,
			"db:migrate": agentdef.RequiresApproval, "deploy:staging": agentdef.Denied,
		},
		Budget: agentdef.Budget{MaxRuntime: "2h", MaxTurns: 20},
	}
	_ = s.Normalize()
	return s
}

// WriteVersion appends a definition version and makes it current. at
// backdates it (seeding only).
func WriteVersion(ctx context.Context, q *store.Queries, a store.Agent, id Identity, spec agentdef.Spec, note string, by *uuid.UUID, at *time.Time) (store.Agent, error) {
	raw, err := json.Marshal(spec)
	if err != nil {
		return a, err
	}
	v, err := q.CreateDefinitionVersion(ctx, store.CreateDefinitionVersionParams{
		AgentID: a.ID, Spec: raw, Note: strings.TrimSpace(note), CreatedByUserID: by, CreatedAt: at,
	})
	if err != nil {
		return a, err
	}
	return q.UpdateAgentFromDefinition(ctx, store.UpdateAgentFromDefinitionParams{
		ID: a.ID, Name: id.Name, Role: id.Role, Specialty: id.Specialty, ColorIndex: int32(id.ColorIndex),
		Model: spec.Model, MaxConcurrency: int32(spec.MaxConcurrency), CurrentDefinitionVersionID: &v.ID,
	})
}

// SaveDefinition writes a new immutable version (the "Save as v8" button).
// Runs already in progress keep their snapshot (§6.4).
func (s *Service) SaveDefinition(ctx context.Context, ws uuid.UUID, by uuid.UUID, handle string, id Identity, spec agentdef.Spec, note string) (store.Agent, error) {
	if err := id.normalize(); err != nil {
		return store.Agent{}, err
	}
	if err := spec.Normalize(); err != nil {
		return store.Agent{}, toAppErr(err)
	}
	var a store.Agent
	err := pgx.BeginFunc(ctx, s.Pool, func(tx pgx.Tx) error {
		q := store.New(tx)
		cur, err := q.LockAgentByHandle(ctx, store.LockAgentByHandleParams{WorkspaceID: ws, Handle: handle})
		if err != nil {
			return notFound(err)
		}
		if cur.Kind == KindAssistant {
			return apperr.Conflict("the Personal Assistant's definition is managed by Vesper")
		}
		// The persona owns the name: its profile renames both.
		var ownerPersona *store.Persona
		if p, err := q.PersonaOwnerOf(ctx, store.PersonaOwnerOfParams{ID: cur.ID, WorkspaceID: ws}); err == nil {
			id.Name = p.Name
			ownerPersona = &p
		} else if !errors.Is(err, pgx.ErrNoRows) {
			return err
		}
		a, err = WriteVersion(ctx, q, cur, id, spec, note, &by, nil)
		if err != nil {
			return err
		}
		if ownerPersona != nil {
			effort := spec.Effort()
			if ownerPersona.DefaultHarness != spec.Harness || ownerPersona.DefaultModel != spec.Model || ownerPersona.DefaultEffort != effort {
				if _, err := q.SyncPersonaDefaultModel(ctx, store.SyncPersonaDefaultModelParams{
					ID: ownerPersona.ID, WorkspaceID: ws,
					DefaultHarness: spec.Harness, DefaultModel: spec.Model, DefaultEffort: effort,
				}); err != nil {
					return err
				}
			}
		}
		return nil
	})
	return a, err
}

// Delete archives an agent: it disappears from lists and can't be assigned or
// delegated to, but its runs and chats stay intact. It is refused while the
// agent has a run in progress.
func (s *Service) Delete(ctx context.Context, ws uuid.UUID, handle string) error {
	return pgx.BeginFunc(ctx, s.Pool, func(tx pgx.Tx) error {
		q := store.New(tx)
		a, err := q.LockAgentByHandle(ctx, store.LockAgentByHandleParams{WorkspaceID: ws, Handle: handle})
		if err != nil {
			return notFound(err)
		}
		if a.Kind == KindAssistant {
			return apperr.Conflict("the Personal Assistant can't be deleted")
		}
		runs, err := q.CountActiveRunsForAgent(ctx, a.ID)
		if err != nil {
			return err
		}
		if runs > 0 {
			return apperr.Conflict("@%s has %d run(s) in progress; wait for them to finish or cancel them before deleting it", a.Handle, runs)
		}
		if err := q.RevokeAgentTokensForAgent(ctx, a.ID); err != nil {
			return err
		}
		return q.ArchiveAgent(ctx, a.ID)
	})
}

// CurrentSpec loads the agent's current definition.
func CurrentSpec(ctx context.Context, q *store.Queries, a store.Agent) (agentdef.Spec, store.AgentDefinitionVersion, error) {
	if a.CurrentDefinitionVersionID == nil {
		return DefaultSpec(), store.AgentDefinitionVersion{}, nil
	}
	v, err := q.GetDefinitionVersion(ctx, *a.CurrentDefinitionVersionID)
	if err != nil {
		return agentdef.Spec{}, v, err
	}
	sp, err := DecodeSpec(v.Spec)
	return sp, v, err
}

// Resolve resolves the agent's current definition.
func Resolve(ctx context.Context, q *store.Queries, _ uuid.UUID, a store.Agent, _ string) (agentdef.Resolved, error) {
	sp, _, err := CurrentSpec(ctx, q, a)
	if err != nil {
		return agentdef.Resolved{}, err
	}
	return agentdef.Resolve(sp, nil), nil
}

// ResolveRunnable is Resolve for callers that are about to start work: a
// target the runner cannot execute fails here with a field error instead of
// in the queue.
func ResolveRunnable(ctx context.Context, q *store.Queries, ws uuid.UUID, a store.Agent, projectKey string) (agentdef.Resolved, error) {
	r, err := Resolve(ctx, q, ws, a, projectKey)
	if err != nil {
		return r, err
	}
	if err := r.Validate(); err != nil {
		return r, apperr.Invalid("model", "%s", err.Error())
	}
	return r, nil
}
