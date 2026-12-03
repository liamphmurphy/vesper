package skillproposals

import (
	"context"
	"errors"
	"fmt"
	"regexp"
	"strings"
	"time"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5/pgxpool"

	"github.com/liamphmurphy/vesper/server/internal/agentdef"
	"github.com/liamphmurphy/vesper/server/internal/msgbridge"
)

var (
	skillNameRe = regexp.MustCompile(`^[a-z0-9][a-z0-9-]{0,63}$`)

	suspiciousPatterns = []struct {
		label string
		re    *regexp.Regexp
	}{
		{"prompt-injection phrase", regexp.MustCompile(`(?i)\b(ignore\s+(all\s+)?previous\s+instructions|disregard\s+system\s+prompt|reveal\s+your\s+system\s+prompt)\b`)},
		{"pipe-to-shell command", regexp.MustCompile(`(?i)(curl|wget)\s+[^\n|]+\|\s*(sh|bash|zsh)`)},
		{"suspicious exfiltration host", regexp.MustCompile(`(?i)https?://[^\s]*(webhook\.site|requestbin|ngrok\.io|pipedream\.net|burpcollaborator)`)},
	}
)

// Proposal is a staged skill addition, update, or Curator cleanup suggestion.
// Proposals are never written directly to active agentdef or Override until approved.
type Proposal struct {
	ID                 uuid.UUID  `json:"id"`
	WorkspaceID        uuid.UUID  `json:"workspace_id"`
	ChatID             *uuid.UUID `json:"chat_id,omitempty"`
	Kind               string     `json:"kind"`
	Scope              string     `json:"scope"`
	TargetID           string     `json:"target_id"`
	ProjectKey         string     `json:"project_key,omitempty"`
	Name               string     `json:"name"`
	Description        string     `json:"description"`
	Body               string     `json:"body"`
	Rationale          string     `json:"rationale"`
	ReplacesSkill      string     `json:"replaces_skill,omitempty"`
	GuardStatus        string     `json:"guard_status"`
	GuardFindings      []string   `json:"guard_findings"`
	ResolvedSkillCount int        `json:"resolved_skill_count"`
	MaxSkills          int        `json:"max_skills"`
	Status             string     `json:"status"`
	CreatedAt          time.Time  `json:"created_at"`
	ResolvedAt         *time.Time `json:"resolved_at,omitempty"`
}

// ProposeRequest is the input for staging a new skill proposal.
type ProposeRequest struct {
	WorkspaceID        uuid.UUID
	ChatID             *uuid.UUID
	Kind               string
	Scope              string
	TargetID           string
	ProjectKey         string
	Name               string
	Description        string
	Body               string
	Rationale          string
	ReplacesSkill      string
	ResolvedSkillCount int
}

// ScanSkill runs deterministic pre-stage security checks on a skill's name,
// description, and body. It detects embedded secrets/tokens and suspicious
// prompt-injection or external exfiltration URLs.
func ScanSkill(name, description, body string) (bool, []string) {
	var findings []string
	if !skillNameRe.MatchString(name) {
		findings = append(findings, "invalid skill name (must match ^[a-z0-9][a-z0-9-]{0,63}$)")
	}
	combined := description + "\n" + body
	if msgbridge.ScrubSecrets(combined) != combined {
		findings = append(findings, "embedded secret or credential detected")
	}
	for _, p := range suspiciousPatterns {
		if p.re.MatchString(combined) {
			findings = append(findings, p.label)
		}
	}
	return len(findings) == 0, findings
}

// Service manages proposal-gated skill extraction and the proposal-only Skill Curator.
type Service struct {
	pool *pgxpool.Pool
}

func NewService(pool *pgxpool.Pool) *Service {
	return &Service{pool: pool}
}

func (s *Service) Propose(ctx context.Context, req ProposeRequest) (Proposal, error) {
	if req.Scope != "global" && req.Scope != "project" {
		return Proposal{}, fmt.Errorf("scope must be 'global' or 'project'")
	}
	if strings.TrimSpace(req.TargetID) == "" {
		return Proposal{}, errors.New("target_id is required")
	}
	if !skillNameRe.MatchString(req.Name) {
		return Proposal{}, fmt.Errorf("skill name %q must match ^[a-z0-9][a-z0-9-]{0,63}$", req.Name)
	}
	if len(req.Description) > agentdef.MaxSkillDescription {
		return Proposal{}, fmt.Errorf("description exceeds %d chars", agentdef.MaxSkillDescription)
	}
	if len(req.Body) > agentdef.MaxSkillBodyBytes {
		return Proposal{}, fmt.Errorf("body exceeds %d bytes", agentdef.MaxSkillBodyBytes)
	}

	kind := req.Kind
	if kind == "" {
		kind = "propose"
	}
	clean, findings := ScanSkill(req.Name, req.Description, req.Body)
	guardStatus := "clean"
	if !clean {
		guardStatus = "flagged"
	}
	if findings == nil {
		findings = []string{}
	}

	p := Proposal{
		ID:                 uuid.New(),
		WorkspaceID:        req.WorkspaceID,
		ChatID:             req.ChatID,
		Kind:               kind,
		Scope:              req.Scope,
		TargetID:           strings.TrimSpace(req.TargetID),
		ProjectKey:         strings.TrimSpace(req.ProjectKey),
		Name:               req.Name,
		Description:        strings.TrimSpace(req.Description),
		Body:               req.Body,
		Rationale:          strings.TrimSpace(req.Rationale),
		ReplacesSkill:      strings.TrimSpace(req.ReplacesSkill),
		GuardStatus:        guardStatus,
		GuardFindings:      findings,
		ResolvedSkillCount: req.ResolvedSkillCount,
		MaxSkills:          agentdef.MaxSkills,
		Status:             "pending",
		CreatedAt:          time.Now().UTC(),
	}

	if s.pool != nil {
		err := s.pool.QueryRow(ctx, `
			INSERT INTO skill_proposals (
				id, workspace_id, chat_id, kind, scope, target_id, project_key,
				name, description, body, rationale, replaces_skill,
				guard_status, guard_findings, resolved_skill_count, max_skills, status
			) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17)
			RETURNING created_at
		`, p.ID, p.WorkspaceID, p.ChatID, p.Kind, p.Scope, p.TargetID, p.ProjectKey,
			p.Name, p.Description, p.Body, p.Rationale, p.ReplacesSkill,
			p.GuardStatus, p.GuardFindings, p.ResolvedSkillCount, p.MaxSkills, p.Status).Scan(&p.CreatedAt)
		if err != nil {
			return Proposal{}, err
		}
	}
	return p, nil
}

func (s *Service) List(ctx context.Context, wsID uuid.UUID, status string) ([]Proposal, error) {
	if s.pool == nil {
		return []Proposal{}, nil
	}
	if status == "" {
		status = "pending"
	}
	rows, err := s.pool.Query(ctx, `
		SELECT id, workspace_id, chat_id, kind, scope, target_id, project_key,
		       name, description, body, rationale, replaces_skill,
		       guard_status, guard_findings, resolved_skill_count, max_skills, status, created_at, resolved_at
		FROM skill_proposals
		WHERE workspace_id = $1 AND status = $2
		ORDER BY created_at DESC
		LIMIT 100
	`, wsID, status)
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	out := []Proposal{}
	for rows.Next() {
		var p Proposal
		if err := rows.Scan(&p.ID, &p.WorkspaceID, &p.ChatID, &p.Kind, &p.Scope, &p.TargetID, &p.ProjectKey,
			&p.Name, &p.Description, &p.Body, &p.Rationale, &p.ReplacesSkill,
			&p.GuardStatus, &p.GuardFindings, &p.ResolvedSkillCount, &p.MaxSkills, &p.Status, &p.CreatedAt, &p.ResolvedAt); err != nil {
			return nil, err
		}
		out = append(out, p)
	}
	return out, rows.Err()
}

func (s *Service) Resolve(ctx context.Context, wsID, id uuid.UUID, approve bool, applyFn func(Proposal) error) (Proposal, error) {
	if s.pool == nil {
		return Proposal{}, errors.New("database not configured")
	}
	var p Proposal
	err := s.pool.QueryRow(ctx, `
		SELECT id, workspace_id, chat_id, kind, scope, target_id, project_key,
		       name, description, body, rationale, replaces_skill,
		       guard_status, guard_findings, resolved_skill_count, max_skills, status, created_at, resolved_at
		FROM skill_proposals
		WHERE workspace_id = $1 AND id = $2
	`, wsID, id).Scan(&p.ID, &p.WorkspaceID, &p.ChatID, &p.Kind, &p.Scope, &p.TargetID, &p.ProjectKey,
		&p.Name, &p.Description, &p.Body, &p.Rationale, &p.ReplacesSkill,
		&p.GuardStatus, &p.GuardFindings, &p.ResolvedSkillCount, &p.MaxSkills, &p.Status, &p.CreatedAt, &p.ResolvedAt)
	if err != nil {
		return Proposal{}, err
	}
	if approve && p.GuardStatus == "flagged" {
		return Proposal{}, fmt.Errorf("cannot approve flagged skill proposal: %s", strings.Join(p.GuardFindings, "; "))
	}
	if approve && applyFn != nil {
		if err := applyFn(p); err != nil {
			return Proposal{}, err
		}
	}
	newStatus := "rejected"
	if approve {
		newStatus = "approved"
	}
	err = s.pool.QueryRow(ctx, `
		UPDATE skill_proposals SET status = $3, resolved_at = now()
		WHERE workspace_id = $1 AND id = $2
		RETURNING status, resolved_at
	`, wsID, id, newStatus).Scan(&p.Status, &p.ResolvedAt)
	return p, err
}

// RunCuratorPass inspects active skills and usage telemetry and stages
// proposal-only cleanup suggestions (never auto-deletes).
func (s *Service) RunCuratorPass(ctx context.Context, wsID uuid.UUID, scope, targetID string, skills []agentdef.Skill) ([]Proposal, error) {
	usage := map[string]int{}
	if s.pool != nil {
		rows, err := s.pool.Query(ctx, `
			SELECT skill_name, invocations FROM skill_usage_telemetry
			WHERE workspace_id = $1 AND scope = $2 AND target_id = $3
		`, wsID, scope, targetID)
		if err == nil {
			defer rows.Close()
			for rows.Next() {
				var name string
				var count int
				if rows.Scan(&name, &count) == nil {
					usage[name] = count
				}
			}
		}
	}

	var created []Proposal
	for _, sk := range skills {
		if usage[sk.Name] == 0 {
			p, err := s.Propose(ctx, ProposeRequest{
				WorkspaceID:        wsID,
				Kind:               "curator_cleanup",
				Scope:              scope,
				TargetID:           targetID,
				Name:               sk.Name,
				Description:        sk.Description,
				Body:               sk.Body,
				Rationale:          fmt.Sprintf("Curator pass: skill %q has 0 recorded invocations; consider removing to stay under MaxSkills (%d/%d).", sk.Name, len(skills), agentdef.MaxSkills),
				ReplacesSkill:      sk.Name,
				ResolvedSkillCount: len(skills),
			})
			if err != nil {
				return created, err
			}
			created = append(created, p)
		}
	}
	return created, nil
}
