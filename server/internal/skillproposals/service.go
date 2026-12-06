package skillproposals

import (
	"context"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"regexp"
	"strings"
	"time"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"
	"github.com/jackc/pgx/v5/pgxpool"

	"github.com/liamphmurphy/vesper/server/internal/agentdef"
	"github.com/liamphmurphy/vesper/server/internal/ingestguard"
	"github.com/liamphmurphy/vesper/server/internal/msgbridge"
)

var (
	skillNameRe = regexp.MustCompile(`^[a-z0-9][a-z0-9-]{0,63}$`)
)

// Proposal is a staged skill addition, update, auto-mined learning candidate,
// or Curator cleanup suggestion. Proposals are never written directly to
// active_skills or agentdef.Override until approved.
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
	SourceKind         string     `json:"source_kind"`
	SourceRunID        *uuid.UUID `json:"source_run_id,omitempty"`
	SourceTurnID       *uuid.UUID `json:"source_turn_id,omitempty"`
	SourceEventID      string     `json:"source_event_id,omitempty"`
	EvidenceSummary    string     `json:"evidence_summary,omitempty"`
	Fingerprint        string     `json:"fingerprint,omitempty"`
	ModelUsed          string     `json:"model_used,omitempty"`
	RejectReason       string     `json:"reject_reason,omitempty"`
	CreatedAt          time.Time  `json:"created_at"`
	ResolvedAt         *time.Time `json:"resolved_at,omitempty"`
}

// ActiveSkill is an approved skill loaded into future runs across all harnesses.
type ActiveSkill struct {
	ID               uuid.UUID  `json:"id"`
	WorkspaceID      uuid.UUID  `json:"workspace_id"`
	Scope            string     `json:"scope"`
	TargetID         string     `json:"target_id"`
	Name             string     `json:"name"`
	Description      string     `json:"description"`
	Body             string     `json:"body"`
	Enabled          bool       `json:"enabled"`
	SourceProposalID *uuid.UUID `json:"source_proposal_id,omitempty"`
	CreatedAt        time.Time  `json:"created_at"`
	UpdatedAt        time.Time  `json:"updated_at"`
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
	SourceKind         string
	SourceRunID        *uuid.UUID
	SourceTurnID       *uuid.UUID
	SourceEventID      string
	EvidenceSummary    string
	Fingerprint        string
	ModelUsed          string
}

// NormalizeScope maps legacy "global" scope into canonical active_skills scopes
// ("workspace", "space", "persona", "project").
func NormalizeScope(scope, targetID string) (string, string) {
	s := strings.ToLower(strings.TrimSpace(scope))
	t := strings.TrimSpace(targetID)
	switch s {
	case "global":
		if t == "" {
			return "workspace", ""
		}
		return "persona", t
	case "workspace":
		return "workspace", ""
	case "space", "persona", "project":
		return s, t
	default:
		return s, t
	}
}

// FingerprintOf computes a stable dedupe/suppression key for a skill target.
func FingerprintOf(scope, targetID, name string) string {
	ns, nt := NormalizeScope(scope, targetID)
	sum := sha256.Sum256([]byte(ns + "|" + strings.ToLower(nt) + "|" + strings.ToLower(strings.TrimSpace(name))))
	return hex.EncodeToString(sum[:16])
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
	guardRes := ingestguard.Scan(ingestguard.SurfaceSkill, description, body)
	for _, label := range guardRes.FindingLabels() {
		if strings.Contains(label, "embedded ") && msgbridge.ScrubSecrets(combined) != combined {
			continue
		}
		findings = append(findings, label)
	}
	return len(findings) == 0, findings
}

// Service manages proposal-gated skill extraction, active learned skills,
// usage telemetry, friction-based mining jobs, and the proposal-only Skill Curator.
type Service struct {
	pool *pgxpool.Pool
}

func NewService(pool *pgxpool.Pool) *Service {
	return &Service{pool: pool}
}

func validProposalScope(scope string) bool {
	switch scope {
	case "global", "workspace", "space", "persona", "project":
		return true
	default:
		return false
	}
}

func validProposalKind(kind string) bool {
	switch kind {
	case "propose", "curator_cleanup", "auto_mined":
		return true
	default:
		return false
	}
}

const proposalSelectCols = `
	id, workspace_id, chat_id, kind, scope, target_id, project_key,
	name, description, body, rationale, replaces_skill,
	guard_status, guard_findings, resolved_skill_count, max_skills, status,
	source_kind, source_run_id, source_turn_id, source_event_id,
	evidence_summary, fingerprint, model_used, reject_reason,
	created_at, resolved_at
`

func scanProposal(row pgx.Row) (Proposal, error) {
	var p Proposal
	err := row.Scan(
		&p.ID, &p.WorkspaceID, &p.ChatID, &p.Kind, &p.Scope, &p.TargetID, &p.ProjectKey,
		&p.Name, &p.Description, &p.Body, &p.Rationale, &p.ReplacesSkill,
		&p.GuardStatus, &p.GuardFindings, &p.ResolvedSkillCount, &p.MaxSkills, &p.Status,
		&p.SourceKind, &p.SourceRunID, &p.SourceTurnID, &p.SourceEventID,
		&p.EvidenceSummary, &p.Fingerprint, &p.ModelUsed, &p.RejectReason,
		&p.CreatedAt, &p.ResolvedAt,
	)
	if p.GuardFindings == nil {
		p.GuardFindings = []string{}
	}
	return p, err
}

func (s *Service) notifyChange(ctx context.Context, eventType string, ids ...string) error {
	if s.pool == nil {
		return nil
	}
	if ids == nil {
		ids = []string{}
	}
	payload, err := json.Marshal(map[string]any{
		"type": eventType,
		"ids":  ids,
	})
	if err != nil {
		return err
	}
	_, err = s.pool.Exec(ctx, `SELECT pg_notify('vesper_changes', $1)`, string(payload))
	return err
}

func (s *Service) Propose(ctx context.Context, req ProposeRequest) (Proposal, error) {
	scope := strings.ToLower(strings.TrimSpace(req.Scope))
	if !validProposalScope(scope) {
		return Proposal{}, fmt.Errorf("scope must be 'workspace', 'space', 'persona', 'project', or 'global'")
	}
	targetID := strings.TrimSpace(req.TargetID)
	if scope != "workspace" && targetID == "" {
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

	kind := strings.TrimSpace(req.Kind)
	if kind == "" {
		kind = "propose"
	}
	if !validProposalKind(kind) {
		return Proposal{}, fmt.Errorf("invalid proposal kind %q", kind)
	}
	sourceKind := strings.TrimSpace(req.SourceKind)
	if sourceKind == "" {
		if kind == "curator_cleanup" {
			sourceKind = "curator"
		} else {
			sourceKind = "agent"
		}
	}
	fingerprint := strings.TrimSpace(req.Fingerprint)
	if fingerprint == "" {
		fingerprint = FingerprintOf(scope, targetID, req.Name)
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
		Scope:              scope,
		TargetID:           targetID,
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
		SourceKind:         sourceKind,
		SourceRunID:        req.SourceRunID,
		SourceTurnID:       req.SourceTurnID,
		SourceEventID:      strings.TrimSpace(req.SourceEventID),
		EvidenceSummary:    strings.TrimSpace(req.EvidenceSummary),
		Fingerprint:        fingerprint,
		ModelUsed:          strings.TrimSpace(req.ModelUsed),
		CreatedAt:          time.Now().UTC(),
	}

	if s.pool != nil {
		if p.SourceEventID != "" {
			existing, err := scanProposal(s.pool.QueryRow(ctx, `
				SELECT `+proposalSelectCols+`
				FROM skill_proposals
				WHERE workspace_id = $1 AND source_kind = $2 AND source_event_id = $3
			`, p.WorkspaceID, p.SourceKind, p.SourceEventID))
			if err == nil {
				return existing, nil
			}
			if !errors.Is(err, pgx.ErrNoRows) {
				return Proposal{}, err
			}
		}
		err := s.pool.QueryRow(ctx, `
			INSERT INTO skill_proposals (
				id, workspace_id, chat_id, kind, scope, target_id, project_key,
				name, description, body, rationale, replaces_skill,
				guard_status, guard_findings, resolved_skill_count, max_skills, status,
				source_kind, source_run_id, source_turn_id, source_event_id,
				evidence_summary, fingerprint, model_used
			) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18,$19,$20,$21,$22,$23,$24)
			RETURNING created_at
		`, p.ID, p.WorkspaceID, p.ChatID, p.Kind, p.Scope, p.TargetID, p.ProjectKey,
			p.Name, p.Description, p.Body, p.Rationale, p.ReplacesSkill,
			p.GuardStatus, p.GuardFindings, p.ResolvedSkillCount, p.MaxSkills, p.Status,
			p.SourceKind, p.SourceRunID, p.SourceTurnID, p.SourceEventID,
			p.EvidenceSummary, p.Fingerprint, p.ModelUsed).Scan(&p.CreatedAt)
		if err != nil {
			return Proposal{}, err
		}
		if err := s.notifyChange(ctx, "skill_proposal.updated", p.ID.String()); err != nil {
			return p, nil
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
		SELECT `+proposalSelectCols+`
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
		p, err := scanProposal(rows)
		if err != nil {
			return nil, err
		}
		out = append(out, p)
	}
	return out, rows.Err()
}

func (s *Service) Resolve(ctx context.Context, wsID, id uuid.UUID, approve bool, applyFn func(Proposal) error) (Proposal, error) {
	return s.ResolveWithReason(ctx, wsID, id, approve, "", applyFn)
}

func (s *Service) ResolveWithReason(ctx context.Context, wsID, id uuid.UUID, approve bool, rejectReason string, applyFn func(Proposal) error) (Proposal, error) {
	if s.pool == nil {
		return Proposal{}, errors.New("database not configured")
	}
	p, err := scanProposal(s.pool.QueryRow(ctx, `
		SELECT `+proposalSelectCols+`
		FROM skill_proposals
		WHERE workspace_id = $1 AND id = $2
	`, wsID, id))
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
	reason := strings.TrimSpace(rejectReason)
	if approve {
		newStatus = "approved"
		reason = ""
	}
	err = s.pool.QueryRow(ctx, `
		UPDATE skill_proposals SET status = $3, reject_reason = $4, resolved_at = now()
		WHERE workspace_id = $1 AND id = $2
		RETURNING status, reject_reason, resolved_at
	`, wsID, id, newStatus, reason).Scan(&p.Status, &p.RejectReason, &p.ResolvedAt)
	if err != nil {
		return Proposal{}, err
	}
	if notifyErr := s.notifyChange(ctx, "skill_proposal.updated", p.ID.String()); notifyErr != nil {
		return p, nil
	}
	return p, nil
}

// UpsertActiveSkill activates or updates a learned skill in active_skills.
func (s *Service) UpsertActiveSkill(ctx context.Context, sk ActiveSkill) (ActiveSkill, error) {
	if s.pool == nil {
		return ActiveSkill{}, errors.New("database not configured")
	}
	scope, targetID := NormalizeScope(sk.Scope, sk.TargetID)
	if scope != "workspace" && scope != "space" && scope != "persona" && scope != "project" {
		return ActiveSkill{}, fmt.Errorf("invalid active skill scope %q", sk.Scope)
	}
	if !skillNameRe.MatchString(sk.Name) {
		return ActiveSkill{}, fmt.Errorf("invalid skill name %q", sk.Name)
	}
	if sk.ID == uuid.Nil {
		sk.ID = uuid.New()
	}
	var out ActiveSkill
	err := s.pool.QueryRow(ctx, `
		INSERT INTO active_skills (
			id, workspace_id, scope, target_id, name, description, body, enabled, source_proposal_id
		) VALUES ($1,$2,$3,$4,$5,$6,$7,true,$8)
		ON CONFLICT (workspace_id, scope, target_id, name) DO UPDATE SET
			description = EXCLUDED.description,
			body = EXCLUDED.body,
			enabled = true,
			source_proposal_id = COALESCE(EXCLUDED.source_proposal_id, active_skills.source_proposal_id),
			updated_at = now()
		RETURNING id, workspace_id, scope, target_id, name, description, body, enabled, source_proposal_id, created_at, updated_at
	`, sk.ID, sk.WorkspaceID, scope, targetID, sk.Name, strings.TrimSpace(sk.Description), sk.Body, sk.SourceProposalID).Scan(
		&out.ID, &out.WorkspaceID, &out.Scope, &out.TargetID, &out.Name,
		&out.Description, &out.Body, &out.Enabled, &out.SourceProposalID, &out.CreatedAt, &out.UpdatedAt,
	)
	if err != nil {
		return ActiveSkill{}, err
	}
	if notifyErr := s.notifyChange(ctx, "skill_proposal.updated", out.ID.String()); notifyErr != nil {
		return out, nil
	}
	return out, nil
}

// DisableActiveSkillByName disables an active skill matching (scope, targetID, name).
func (s *Service) DisableActiveSkillByName(ctx context.Context, wsID uuid.UUID, scope, targetID, name string) error {
	if s.pool == nil {
		return nil
	}
	ns, nt := NormalizeScope(scope, targetID)
	if _, err := s.pool.Exec(ctx, `
		UPDATE active_skills SET enabled = false, updated_at = now()
		WHERE workspace_id = $1 AND scope = $2 AND target_id = $3 AND name = $4
	`, wsID, ns, nt, name); err != nil {
		return err
	}
	if notifyErr := s.notifyChange(ctx, "skill_proposal.updated"); notifyErr != nil {
		return nil
	}
	return nil
}

// DisableActiveSkillByID disables an active skill by primary key.
func (s *Service) DisableActiveSkillByID(ctx context.Context, wsID, id uuid.UUID) error {
	if s.pool == nil {
		return errors.New("database not configured")
	}
	tag, err := s.pool.Exec(ctx, `
		UPDATE active_skills SET enabled = false, updated_at = now()
		WHERE workspace_id = $1 AND id = $2
	`, wsID, id)
	if err != nil {
		return err
	}
	if tag.RowsAffected() == 0 {
		return pgx.ErrNoRows
	}
	if notifyErr := s.notifyChange(ctx, "skill_proposal.updated", id.String()); notifyErr != nil {
		return nil
	}
	return nil
}

// ListActiveSkills lists enabled active_skills in a workspace, optionally filtered by scope/targetID.
func (s *Service) ListActiveSkills(ctx context.Context, wsID uuid.UUID, scope, targetID string) ([]ActiveSkill, error) {
	if s.pool == nil {
		return []ActiveSkill{}, nil
	}
	query := `
		SELECT id, workspace_id, scope, target_id, name, description, body, enabled, source_proposal_id, created_at, updated_at
		FROM active_skills
		WHERE workspace_id = $1 AND enabled = true
	`
	args := []any{wsID}
	if sc := strings.TrimSpace(scope); sc != "" {
		ns, nt := NormalizeScope(sc, targetID)
		query += fmt.Sprintf(" AND scope = $%d", len(args)+1)
		args = append(args, ns)
		if nt != "" {
			query += fmt.Sprintf(" AND target_id = $%d", len(args)+1)
			args = append(args, nt)
		}
	}
	query += " ORDER BY scope, name"
	rows, err := s.pool.Query(ctx, query, args...)
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	out := []ActiveSkill{}
	for rows.Next() {
		var sk ActiveSkill
		if err := rows.Scan(&sk.ID, &sk.WorkspaceID, &sk.Scope, &sk.TargetID, &sk.Name,
			&sk.Description, &sk.Body, &sk.Enabled, &sk.SourceProposalID, &sk.CreatedAt, &sk.UpdatedAt); err != nil {
			return nil, err
		}
		out = append(out, sk)
	}
	return out, rows.Err()
}

// ResolveChatSkills loads all enabled active_skills applicable to a chat turn
// (workspace ∪ space ∪ persona), merged with narrower scope winning on name collision
// (persona > space > workspace) and capped at agentdef.MaxSkills.
func (s *Service) ResolveChatSkills(ctx context.Context, wsID uuid.UUID, spaceID *uuid.UUID, personaTargets ...string) ([]agentdef.Skill, error) {
	if s.pool == nil {
		return nil, nil
	}
	spaceTarget := ""
	if spaceID != nil && *spaceID != uuid.Nil {
		spaceTarget = spaceID.String()
	}
	var personaIDs []string
	for _, pt := range personaTargets {
		if t := strings.TrimSpace(pt); t != "" {
			personaIDs = append(personaIDs, t)
		}
	}
	rows, err := s.pool.Query(ctx, `
		SELECT scope, name, description, body
		FROM active_skills
		WHERE workspace_id = $1 AND enabled = true AND (
			scope = 'workspace'
			OR (scope = 'space' AND $2 <> '' AND target_id = $2)
			OR (scope = 'persona' AND cardinality($3::text[]) > 0 AND lower(target_id) = ANY($3::text[]))
		)
		ORDER BY
			CASE scope WHEN 'workspace' THEN 0 WHEN 'space' THEN 1 WHEN 'persona' THEN 2 ELSE 3 END,
			updated_at ASC,
			name ASC
	`, wsID, spaceTarget, lowerStrings(personaIDs))
	if err != nil {
		return nil, err
	}
	defer rows.Close()

	byName := make(map[string]agentdef.Skill)
	var order []string
	for rows.Next() {
		var scope, name, desc, body string
		if err := rows.Scan(&scope, &name, &desc, &body); err != nil {
			return nil, err
		}
		if _, exists := byName[name]; !exists {
			order = append(order, name)
		}
		byName[name] = agentdef.Skill{Name: name, Description: desc, Body: body}
	}
	if err := rows.Err(); err != nil {
		return nil, err
	}
	out := make([]agentdef.Skill, 0, len(order))
	for _, name := range order {
		if len(out) >= agentdef.MaxSkills {
			break
		}
		out = append(out, byName[name])
	}
	return out, nil
}

func lowerStrings(in []string) []string {
	if len(in) == 0 {
		return []string{}
	}
	out := make([]string, 0, len(in))
	seen := make(map[string]struct{}, len(in))
	for _, s := range in {
		l := strings.ToLower(strings.TrimSpace(s))
		if l == "" {
			continue
		}
		if _, ok := seen[l]; ok {
			continue
		}
		seen[l] = struct{}{}
		out = append(out, l)
	}
	return out
}

// RecordUsage increments skill_usage_telemetry invocations for each unique skill read in a turn.
func (s *Service) RecordUsage(ctx context.Context, wsID uuid.UUID, scope, targetID string, skillNames []string) error {
	if s.pool == nil || len(skillNames) == 0 {
		return nil
	}
	ns, nt := NormalizeScope(scope, targetID)
	seen := make(map[string]struct{}, len(skillNames))
	for _, raw := range skillNames {
		name := strings.TrimSpace(raw)
		if name == "" {
			continue
		}
		if _, ok := seen[name]; ok {
			continue
		}
		seen[name] = struct{}{}
		if _, err := s.pool.Exec(ctx, `
			INSERT INTO skill_usage_telemetry (workspace_id, scope, target_id, skill_name, invocations, last_used_at)
			VALUES ($1, $2, $3, $4, 1, now())
			ON CONFLICT (workspace_id, scope, target_id, skill_name) DO UPDATE SET
				invocations = skill_usage_telemetry.invocations + 1,
				last_used_at = now()
		`, wsID, ns, nt, name); err != nil {
			return err
		}
	}
	return nil
}

// CountPendingAutoMined returns how many pending auto_mined proposals currently wait for review.
func (s *Service) CountPendingAutoMined(ctx context.Context, wsID uuid.UUID) (int, error) {
	if s.pool == nil {
		return 0, nil
	}
	var n int
	err := s.pool.QueryRow(ctx, `
		SELECT count(*) FROM skill_proposals
		WHERE workspace_id = $1 AND kind = 'auto_mined' AND status = 'pending'
	`, wsID).Scan(&n)
	return n, err
}

// HasRejectedFingerprint reports whether a matching skill proposal was previously rejected.
func (s *Service) HasRejectedFingerprint(ctx context.Context, wsID uuid.UUID, fingerprint string) (bool, error) {
	if s.pool == nil || strings.TrimSpace(fingerprint) == "" {
		return false, nil
	}
	var exists bool
	err := s.pool.QueryRow(ctx, `
		SELECT EXISTS (
			SELECT 1 FROM skill_proposals
			WHERE workspace_id = $1 AND fingerprint = $2 AND status = 'rejected'
		)
	`, wsID, fingerprint).Scan(&exists)
	return exists, err
}

// RecentRejected returns recently rejected proposals so the miner avoids re-proposing them.
func (s *Service) RecentRejected(ctx context.Context, wsID uuid.UUID, limit int) ([]Proposal, error) {
	if s.pool == nil {
		return nil, nil
	}
	if limit <= 0 {
		limit = 10
	}
	rows, err := s.pool.Query(ctx, `
		SELECT `+proposalSelectCols+`
		FROM skill_proposals
		WHERE workspace_id = $1 AND status = 'rejected'
		ORDER BY COALESCE(resolved_at, created_at) DESC
		LIMIT $2
	`, wsID, limit)
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	out := []Proposal{}
	for rows.Next() {
		p, err := scanProposal(rows)
		if err != nil {
			return nil, err
		}
		out = append(out, p)
	}
	return out, rows.Err()
}

// RunCuratorPass inspects active skills and usage telemetry and stages
// proposal-only cleanup suggestions (never auto-deletes).
func (s *Service) RunCuratorPass(ctx context.Context, wsID uuid.UUID, scope, targetID string, skills []agentdef.Skill) ([]Proposal, error) {
	ns, nt := NormalizeScope(scope, targetID)
	usage := map[string]int{}
	if s.pool != nil {
		rows, err := s.pool.Query(ctx, `
			SELECT skill_name, SUM(invocations)::int FROM skill_usage_telemetry
			WHERE workspace_id = $1 AND (
				(scope = $2 AND target_id = $3)
				OR (scope = $4 AND target_id = $5)
			)
			GROUP BY skill_name
		`, wsID, scope, targetID, ns, nt)
		if err != nil {
			return nil, err
		}
		defer rows.Close()
		for rows.Next() {
			var name string
			var count int
			if scanErr := rows.Scan(&name, &count); scanErr != nil {
				return nil, scanErr
			}
			usage[name] = count
		}
		if err := rows.Err(); err != nil {
			return nil, err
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
				SourceKind:         "curator",
			})
			if err != nil {
				return created, err
			}
			created = append(created, p)
		}
	}
	return created, nil
}
