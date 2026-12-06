package agentapi

import (
	"context"
	"strings"
	"time"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/agents"
	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/skillproposals"
	"github.com/liamphmurphy/vesper/server/internal/store"
)

type ProposeSkillIn struct {
	Scope              string `json:"scope,omitempty" jsonschema:"Target scope: 'space' (default when in a Space), 'persona' (default otherwise), 'workspace', 'project', or 'global'"`
	TargetID           string `json:"target_id,omitempty" jsonschema:"Target space UUID, persona UUID/name, or agent handle (auto-filled from current chat when omitted)"`
	ProjectKey         string `json:"project_key,omitempty" jsonschema:"Project key when scope is 'project'"`
	Name               string `json:"name" jsonschema:"Lowercase slug skill name matching ^[a-z0-9][a-z0-9-]{0,63}$"`
	Description        string `json:"description" jsonschema:"Short description matched against future turns (max 1024 chars)"`
	Body               string `json:"body" jsonschema:"Markdown SKILL.md playbook body (max 64 KB)"`
	Rationale          string `json:"rationale,omitempty" jsonschema:"Why this reusable skill should be added or updated"`
	ReplacesSkill      string `json:"replaces_skill,omitempty" jsonschema:"Optional existing skill name this proposal replaces"`
	EvidenceSummary    string `json:"evidence_summary,omitempty" jsonschema:"Short 'what broke -> what fixed it' summary shown on the approval card"`
	ResolvedSkillCount int    `json:"resolved_skill_count,omitempty" jsonschema:"Current active Resolved.Skills count for MaxSkills capacity display"`
}

func proposeSkillTool(ctx context.Context, d Deps, c agents.Caller, in ProposeSkillIn) (any, error) {
	if d.SkillProposals == nil {
		return nil, apperr.Conflict("Skill proposals service is not configured on this server.")
	}
	scope := strings.ToLower(strings.TrimSpace(in.Scope))
	targetID := strings.TrimSpace(in.TargetID)
	var chatID *uuid.UUID
	var runID *uuid.UUID
	if c.RunID != nil {
		rid := *c.RunID
		runID = &rid
	}
	if d.Q != nil && c.RunID != nil {
		if chat, err := d.Q.ChatSessionForRun(ctx, c.RunID); err == nil {
			cid := chat.ID
			chatID = &cid
			if scope == "" {
				if chat.SpaceID != nil && *chat.SpaceID != uuid.Nil {
					scope = "space"
					if targetID == "" {
						targetID = chat.SpaceID.String()
					}
				} else if pid := chatSpeakerPersonaID(chat); pid != nil {
					scope = "persona"
					if targetID == "" {
						targetID = pid.String()
					}
				} else {
					scope = "workspace"
					targetID = ""
				}
			} else if targetID == "" {
				switch scope {
				case "space":
					if chat.SpaceID != nil && *chat.SpaceID != uuid.Nil {
						targetID = chat.SpaceID.String()
					}
				case "persona", "global":
					if pid := chatSpeakerPersonaID(chat); pid != nil {
						targetID = pid.String()
					}
				}
			}
		}
	}
	if scope == "" {
		scope = "workspace"
	}
	resolvedCount := in.ResolvedSkillCount
	if resolvedCount == 0 {
		if active, err := d.SkillProposals.ListActiveSkills(ctx, c.Agent.WorkspaceID, "", ""); err == nil {
			resolvedCount = len(active)
		}
	}

	prop, err := d.SkillProposals.Propose(ctx, skillproposals.ProposeRequest{
		WorkspaceID:        c.Agent.WorkspaceID,
		ChatID:             chatID,
		Scope:              scope,
		TargetID:           targetID,
		ProjectKey:         in.ProjectKey,
		Name:               in.Name,
		Description:        in.Description,
		Body:               in.Body,
		Rationale:          in.Rationale,
		ReplacesSkill:      in.ReplacesSkill,
		EvidenceSummary:    in.EvidenceSummary,
		ResolvedSkillCount: resolvedCount,
		SourceKind:         "agent",
		SourceRunID:        runID,
	})
	if err != nil {
		return nil, apperr.Invalid("proposal", "%s", err.Error())
	}
	return map[string]any{
		"staged":   true,
		"proposal": prop,
		"note":     "Staged for human approval in Needs You and this chat; never activates until approved.",
	}, nil
}

type ListSkillProposalsIn struct {
	Status        string `json:"status,omitempty" jsonschema:"Filter by status: 'pending' (default), 'approved', or 'rejected'"`
	IncludeActive bool   `json:"include_active,omitempty" jsonschema:"Also return active learned skills so you can check whether a playbook already exists"`
}

func listSkillProposalsTool(ctx context.Context, d Deps, c agents.Caller, in ListSkillProposalsIn) (any, error) {
	if d.SkillProposals == nil {
		return map[string]any{"proposals": []any{}}, nil
	}
	items, err := d.SkillProposals.List(ctx, c.Agent.WorkspaceID, in.Status)
	if err != nil {
		return nil, err
	}
	resp := map[string]any{"proposals": items}
	if in.IncludeActive {
		active, aerr := d.SkillProposals.ListActiveSkills(ctx, c.Agent.WorkspaceID, "", "")
		if aerr != nil {
			return nil, aerr
		}
		resp["active_skills"] = active
	}
	return resp, nil
}

type ListSkillMiningJobsIn struct {
	ChatID string `json:"chat_id,omitempty" jsonschema:"Optional chat UUID filter; defaults to the current chat unless all is true"`
	All    bool   `json:"all,omitempty" jsonschema:"List recent mining jobs across the entire workspace instead of only this chat"`
	Limit  int    `json:"limit,omitempty" jsonschema:"Max jobs to return (default 20, max 100)"`
}

func listSkillMiningJobsTool(ctx context.Context, d Deps, c agents.Caller, in ListSkillMiningJobsIn) (any, error) {
	if d.SkillProposals == nil {
		return map[string]any{"jobs": []any{}}, nil
	}
	var chatID *uuid.UUID
	if raw := strings.TrimSpace(in.ChatID); raw != "" {
		parsed, err := uuid.Parse(raw)
		if err != nil {
			return nil, apperr.Invalid("chat_id", "must be a valid UUID")
		}
		chatID = &parsed
	} else if !in.All && d.Q != nil && c.RunID != nil {
		if chat, err := d.Q.ChatSessionForRun(ctx, c.RunID); err == nil {
			cid := chat.ID
			chatID = &cid
		}
	}
	jobs, err := d.SkillProposals.ListMiningJobs(ctx, c.Agent.WorkspaceID, chatID, in.Limit)
	if err != nil {
		return nil, err
	}
	return map[string]any{"jobs": jobs}, nil
}

type TriggerSkillMiningIn struct {
	Note string `json:"note,omitempty" jsonschema:"Optional focus hint describing what recurring workflow or fix to extract from this chat"`
}

func triggerSkillMiningTool(ctx context.Context, d Deps, c agents.Caller, in TriggerSkillMiningIn) (any, error) {
	if d.SkillProposals == nil || d.Q == nil || c.RunID == nil {
		return nil, apperr.Conflict("Skill mining is only available inside an active chat session.")
	}
	chat, err := d.Q.ChatSessionForRun(ctx, c.RunID)
	if err != nil {
		return nil, err
	}
	if chat.Temporary {
		return nil, apperr.Conflict("Temporary chats cannot be mined for skills.")
	}
	personaID := chatSpeakerPersonaID(chat)
	var personaName, spaceName string
	localOnly := chat.LocalOnly
	if personaID != nil {
		if p, perr := d.Q.GetPersona(ctx, store.GetPersonaParams{ID: *personaID, WorkspaceID: chat.WorkspaceID, UserID: chat.CreatedBy}); perr == nil {
			personaName = p.Name
			if p.LocalOnly {
				localOnly = true
			}
		}
	}
	if chat.SpaceID != nil {
		if sp, serr := d.Q.GetChatSpace(ctx, store.GetChatSpaceParams{ID: *chat.SpaceID, WorkspaceID: chat.WorkspaceID, UserID: chat.CreatedBy}); serr == nil {
			spaceName = sp.Name
		}
	}
	harnessName := strings.TrimSpace(chat.Harness)
	modelName := strings.TrimSpace(chat.Model)
	if run, rerr := d.Q.GetRun(ctx, store.GetRunParams{ID: *c.RunID, WorkspaceID: chat.WorkspaceID}); rerr == nil {
		if run.Harness != "" {
			harnessName = run.Harness
		}
		if run.Model != "" {
			modelName = run.Model
		}
	}

	msgs, err := d.Q.ListChatMessages(ctx, store.ListChatMessagesParams{SessionID: chat.ID, Seq: 0, Limit: 40})
	if err != nil {
		return nil, err
	}
	if len(msgs) > 6 {
		msgs = msgs[len(msgs)-6:]
	}
	excerpts := make([]string, 0, len(msgs))
	for _, m := range msgs {
		if m.Role == "user" || m.Role == "assistant" {
			excerpts = append(excerpts, strings.ToUpper(m.Role)+": "+m.BodyMd)
		}
	}

	cid := chat.ID
	rid := *c.RunID
	triggerSummary := "Manual skill extraction from chat"
	if n := strings.TrimSpace(in.Note); n != "" {
		triggerSummary = "Manual extraction: " + n
	}
	job, created, err := d.SkillProposals.EnqueueMiningJob(ctx, skillproposals.EnqueueMiningJobRequest{
		WorkspaceID:   chat.WorkspaceID,
		ChatID:        &cid,
		RunID:         &rid,
		PersonaID:     personaID,
		SpaceID:       chat.SpaceID,
		Harness:       harnessName,
		Model:         modelName,
		LocalOnly:     localOnly,
		SourceKind:    "manual",
		SourceEventID: "manual:" + chat.ID.String() + ":" + uuid.NewString(),
		RunAfter:      time.Now().UTC(),
		Payload: skillproposals.MiningPayload{
			TriggerSummary:    triggerSummary,
			UserCorrection:    in.Note,
			ResolutionSummary: strings.Join(excerpts, "\n\n"),
			ChatTitle:         chat.Title,
			SpaceName:         spaceName,
			PersonaName:       personaName,
		},
	})
	if err != nil {
		return nil, err
	}
	return map[string]any{
		"queued": created,
		"job":    job,
		"note":   "Queued background skill extraction; any extracted skill will appear as an approval card once ready.",
	}, nil
}

func chatSpeakerPersonaID(chat store.ChatSession) *uuid.UUID {
	if chat.SpeakerPersonaID != nil && *chat.SpeakerPersonaID != uuid.Nil {
		id := *chat.SpeakerPersonaID
		return &id
	}
	if chat.PersonaID != nil && *chat.PersonaID != uuid.Nil {
		id := *chat.PersonaID
		return &id
	}
	return nil
}
