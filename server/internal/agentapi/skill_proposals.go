package agentapi

import (
	"context"

	"github.com/liamphmurphy/vesper/server/internal/agents"
	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/skillproposals"
)

type ProposeSkillIn struct {
	Scope              string `json:"scope" jsonschema:"Target scope: 'global' (agent/persona) or 'project' (project override)"`
	TargetID           string `json:"target_id" jsonschema:"Target agent/persona handle"`
	ProjectKey         string `json:"project_key,omitempty" jsonschema:"Project key when scope is 'project'"`
	Name               string `json:"name" jsonschema:"Lowercase slug skill name matching ^[a-z0-9][a-z0-9-]{0,63}$"`
	Description        string `json:"description" jsonschema:"Short description matched against future turns (max 1024 chars)"`
	Body               string `json:"body" jsonschema:"Markdown SKILL.md playbook body (max 64 KB)"`
	Rationale          string `json:"rationale,omitempty" jsonschema:"Why this reusable skill should be added or updated"`
	ReplacesSkill      string `json:"replaces_skill,omitempty" jsonschema:"Optional existing skill name this proposal replaces"`
	ResolvedSkillCount int    `json:"resolved_skill_count,omitempty" jsonschema:"Current active Resolved.Skills count for MaxSkills capacity display"`
}

func proposeSkillTool(ctx context.Context, d Deps, c agents.Caller, in ProposeSkillIn) (any, error) {
	if d.SkillProposals == nil {
		return nil, apperr.Conflict("Skill proposals service is not configured on this server.")
	}
	prop, err := d.SkillProposals.Propose(ctx, skillproposals.ProposeRequest{
		WorkspaceID:        c.Agent.WorkspaceID,
		Scope:              in.Scope,
		TargetID:           in.TargetID,
		ProjectKey:         in.ProjectKey,
		Name:               in.Name,
		Description:        in.Description,
		Body:               in.Body,
		Rationale:          in.Rationale,
		ReplacesSkill:      in.ReplacesSkill,
		ResolvedSkillCount: in.ResolvedSkillCount,
	})
	if err != nil {
		return nil, apperr.Invalid("proposal", "%s", err.Error())
	}
	return map[string]any{
		"staged":   true,
		"proposal": prop,
		"note":     "Staged for human approval in Needs You; never written directly to active agentdef or Override.",
	}, nil
}

type ListSkillProposalsIn struct {
	Status string `json:"status,omitempty" jsonschema:"Filter by status: 'pending' (default), 'approved', or 'rejected'"`
}

func listSkillProposalsTool(ctx context.Context, d Deps, c agents.Caller, in ListSkillProposalsIn) (any, error) {
	if d.SkillProposals == nil {
		return map[string]any{"proposals": []any{}}, nil
	}
	items, err := d.SkillProposals.List(ctx, c.Agent.WorkspaceID, in.Status)
	if err != nil {
		return nil, err
	}
	return map[string]any{"proposals": items}, nil
}
