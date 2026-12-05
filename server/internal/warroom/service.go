// Package warroom implements Multi-Persona Blind War Room deliberation and the
// Calibrated Decision Ledger backed by Postgres, Knowledge notes, and Reminders.
package warroom

import (
	"context"
	"encoding/json"
	"fmt"
	"strings"
	"sync"
	"time"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5/pgxpool"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/artifacts"
	"github.com/liamphmurphy/vesper/server/internal/calendar"
)

const (
	defaultSessionLimit = 50
	maxSessionLimit     = 200

	sessionSelectCols = `id, workspace_id, user_id, space_id, title, prompt, context_summary,
		linked_paths, repo_url, status, requested_phase, default_model, persona_models_json,
		persona_ids, ephemeral_personas_json, synthesis_json, error_message, created_at, updated_at`
)

// ParseModelSpec splits a War Room model spec ("harness:model", e.g.
// "claude_code:claude-sonnet-4-6", "codex:gpt-5.4", "antigravity:gemini-2.5-pro",
// "local:qwen2.5-coder-32b-mlx") into its harness and model ID. Empty, "default",
// or "auto" return ("", ""). A bare model name without a known harness prefix
// returns ("", trimmed).
func ParseModelSpec(raw string) (harnessName, modelID string) {
	s := strings.TrimSpace(raw)
	if s == "" || strings.EqualFold(s, "default") || strings.EqualFold(s, "auto") {
		return "", ""
	}
	if idx := strings.IndexByte(s, ':'); idx > 0 {
		prefix := strings.ToLower(strings.TrimSpace(s[:idx]))
		rest := strings.TrimSpace(s[idx+1:])
		switch prefix {
		case "claude_code", "codex", "antigravity", "local":
			return prefix, rest
		}
	}
	return "", s
}

// FormatModelSpec formats a (harness, model) pair as "harness:model".
func FormatModelSpec(harnessName, modelID string) string {
	h := strings.ToLower(strings.TrimSpace(harnessName))
	m := strings.TrimSpace(modelID)
	if h == "" || m == "" || strings.EqualFold(m, "auto") || strings.EqualFold(m, "default") {
		return ""
	}
	if strings.HasPrefix(strings.ToLower(m), h+":") {
		return m
	}
	return h + ":" + m
}

func cleanPersonaModels(in map[string]string) map[string]string {
	if len(in) == 0 {
		return map[string]string{}
	}
	out := make(map[string]string, len(in))
	for k, v := range in {
		id := strings.TrimSpace(k)
		spec := strings.TrimSpace(v)
		if id == "" || spec == "" || strings.EqualFold(spec, "default") || strings.EqualFold(spec, "auto") {
			continue
		}
		out[id] = spec
	}
	return out
}

func applySessionModels(sess Session, profiles []PersonaProfile) []PersonaProfile {
	out := make([]PersonaProfile, len(profiles))
	defaultModel := strings.TrimSpace(sess.DefaultModel)
	for i, p := range profiles {
		if !p.Ephemeral && len(sess.PersonaModels) > 0 {
			if override := strings.TrimSpace(sess.PersonaModels[p.ID.String()]); override != "" {
				p.Model = override
			}
		}
		if strings.TrimSpace(p.Model) == "" && defaultModel != "" {
			p.Model = defaultModel
		}
		out[i] = p
	}
	return out
}

// PanelSuggester generates a panel of temporary personas for a decision prompt.
type PanelSuggester func(ctx context.Context, ws, userID uuid.UUID, in SuggestPanelInput) ([]PersonaProfile, string, error)

// Service orchestrates War Room sessions, isolated multi-persona deliberation,
// and the Calibrated Decision Ledger.
type Service struct {
	Pool           *pgxpool.Pool
	Artifacts      *artifacts.Service
	Calendar       *calendar.Service
	Runner         PersonaRunner
	PanelSuggester PanelSuggester
}

// --- Session CRUD ---

// CreateSession validates inputs and creates a new draft War Room session.
func (s *Service) CreateSession(ctx context.Context, ws, userID uuid.UUID, in CreateSessionInput) (Session, error) {
	var zero Session
	title := strings.TrimSpace(in.Title)
	if title == "" {
		return zero, apperr.Invalid("title", "is required")
	}
	prompt := strings.TrimSpace(in.Prompt)
	if prompt == "" {
		return zero, apperr.Invalid("prompt", "is required")
	}
	personaIDs := dedupeUUIDs(in.PersonaIDs)
	ephemerals, err := normalizeEphemeralPersonas(in.EphemeralPersonas)
	if err != nil {
		return zero, err
	}
	totalParticipants := len(personaIDs) + len(ephemerals)
	if totalParticipants < MinPersonas {
		return zero, apperr.Invalid("persona_ids", "select or generate at least %d personas", MinPersonas)
	}
	if totalParticipants > MaxPersonas {
		return zero, apperr.Invalid("persona_ids", "select or generate at most %d personas", MaxPersonas)
	}

	profiles, err := s.loadPersonas(ctx, ws, userID, personaIDs)
	if err != nil {
		return zero, err
	}
	if len(profiles) != len(personaIDs) {
		return zero, apperr.Invalid("persona_ids", "one or more selected personas were not found")
	}

	ephemeralsJSON, err := json.Marshal(ephemerals)
	if err != nil {
		return zero, err
	}
	personaModels := cleanPersonaModels(in.PersonaModels)
	personaModelsJSON, err := json.Marshal(personaModels)
	if err != nil {
		return zero, err
	}
	defaultModel := strings.TrimSpace(in.DefaultModel)
	if strings.EqualFold(defaultModel, "default") || strings.EqualFold(defaultModel, "auto") {
		defaultModel = ""
	}

	linkedPaths := cleanStringSlice(in.LinkedPaths)
	row := s.Pool.QueryRow(ctx, `
		INSERT INTO war_room_sessions (
			workspace_id, user_id, space_id, title, prompt, context_summary,
			linked_paths, repo_url, status, requested_phase, default_model, persona_models_json,
			persona_ids, ephemeral_personas_json
		) VALUES (
			$1, $2, $3, $4, $5, $6,
			$7, $8, $9, '', $10, $11,
			$12, $13
		)
		RETURNING `+sessionSelectCols,
		ws, userID, in.SpaceID, title, prompt, strings.TrimSpace(in.ContextSummary),
		linkedPaths, strings.TrimSpace(in.RepoURL), StatusDraft, defaultModel, personaModelsJSON,
		personaIDs, ephemeralsJSON,
	)
	sess, err := scanSession(row)
	if err != nil {
		return zero, err
	}
	sess.Personas = applySessionModels(sess, combineSessionPersonas(profiles, sess.EphemeralPersonas))
	return sess, nil
}

// ListSessions lists a user's War Room sessions ordered by most recently updated.
func (s *Service) ListSessions(ctx context.Context, ws, userID uuid.UUID, limit int) ([]Session, error) {
	if limit <= 0 {
		limit = defaultSessionLimit
	}
	if limit > maxSessionLimit {
		limit = maxSessionLimit
	}
	rows, err := s.Pool.Query(ctx, `
		SELECT `+sessionSelectCols+`
		FROM war_room_sessions
		WHERE workspace_id = $1 AND user_id = $2
		ORDER BY updated_at DESC
		LIMIT $3`, ws, userID, limit)
	if err != nil {
		return nil, err
	}
	defer rows.Close()

	out := []Session{}
	allPersonaIDs := []uuid.UUID{}
	for rows.Next() {
		sess, err := scanSession(rows)
		if err != nil {
			return nil, err
		}
		allPersonaIDs = append(allPersonaIDs, sess.PersonaIDs...)
		out = append(out, sess)
	}
	if err := rows.Err(); err != nil {
		return nil, err
	}

	byID := map[uuid.UUID]PersonaProfile{}
	if len(allPersonaIDs) > 0 {
		profiles, err := s.loadPersonas(ctx, ws, userID, dedupeUUIDs(allPersonaIDs))
		if err != nil {
			return nil, err
		}
		byID = make(map[uuid.UUID]PersonaProfile, len(profiles))
		for _, p := range profiles {
			byID[p.ID] = p
		}
	}
	for i := range out {
		ps := make([]PersonaProfile, 0, len(out[i].PersonaIDs)+len(out[i].EphemeralPersonas))
		for _, pid := range out[i].PersonaIDs {
			if p, ok := byID[pid]; ok {
				ps = append(ps, p)
			}
		}
		out[i].Personas = applySessionModels(out[i], combineSessionPersonas(ps, out[i].EphemeralPersonas))
	}
	return out, nil
}

// GetSession loads a War Room session along with its personas, blind entries,
// red-team critiques, and linked decisions.
func (s *Service) GetSession(ctx context.Context, ws, userID, sessionID uuid.UUID) (SessionDetail, error) {
	var zero SessionDetail
	sess, err := s.getSessionRow(ctx, ws, userID, sessionID)
	if err != nil {
		return zero, err
	}
	savedProfiles, err := s.loadPersonas(ctx, ws, userID, sess.PersonaIDs)
	if err != nil {
		return zero, err
	}
	profiles := applySessionModels(sess, combineSessionPersonas(savedProfiles, sess.EphemeralPersonas))
	sess.Personas = profiles

	entries, err := s.listEntries(ctx, ws, sessionID, "")
	if err != nil {
		return zero, err
	}
	blind := []Entry{}
	redTeam := []Entry{}
	for _, e := range entries {
		switch e.Phase {
		case PhaseBlind:
			blind = append(blind, e)
		case PhaseRedTeam:
			redTeam = append(redTeam, e)
		}
	}

	decisions, err := s.listDecisionsForSession(ctx, ws, userID, sessionID)
	if err != nil {
		return zero, err
	}

	return SessionDetail{
		Session:         sess,
		Personas:        profiles,
		BlindEntries:    blind,
		RedTeamEntries:  redTeam,
		LinkedDecisions: decisions,
	}, nil
}

// DeleteSession deletes a War Room session and cascades its entries.
func (s *Service) DeleteSession(ctx context.Context, ws, userID, sessionID uuid.UUID) error {
	tag, err := s.Pool.Exec(ctx, `
		DELETE FROM war_room_sessions
		WHERE id = $1 AND workspace_id = $2 AND user_id = $3`,
		sessionID, ws, userID)
	if err != nil {
		return err
	}
	if tag.RowsAffected() == 0 {
		return apperr.ErrNotFound
	}
	return nil
}

// --- Deliberation Engine ---

// EnqueueDeliberation validates the session and marks it queued for the runner
// to execute the requested phase ("", "all", "blind", "red_team", "synthesize").
func (s *Service) EnqueueDeliberation(ctx context.Context, ws, userID, sessionID uuid.UUID, phase string) (SessionDetail, error) {
	var zero SessionDetail
	normPhase := strings.ToLower(strings.TrimSpace(phase))
	if normPhase == "" {
		normPhase = PhaseAll
	}
	switch normPhase {
	case PhaseAll, PhaseBlind, PhaseRedTeam, PhaseSynthesize:
	default:
		return zero, apperr.Invalid("phase", "must be all, blind, red_team, or synthesize")
	}

	sess, err := s.getSessionRow(ctx, ws, userID, sessionID)
	if err != nil {
		return zero, err
	}
	if len(sess.PersonaIDs)+len(sess.EphemeralPersonas) < MinPersonas {
		return zero, apperr.Invalid("persona_ids", "session requires at least %d personas", MinPersonas)
	}
	if normPhase == PhaseRedTeam || normPhase == PhaseSynthesize {
		blindEntries, err := s.listEntries(ctx, ws, sess.ID, PhaseBlind)
		if err != nil {
			return zero, err
		}
		if normPhase == PhaseRedTeam && len(blindEntries) < MinPersonas {
			return zero, apperr.Conflict("run the blind phase first; at least %d blind entries are required for red-team cross-examination", MinPersonas)
		}
		if normPhase == PhaseSynthesize && len(blindEntries) == 0 {
			return zero, apperr.Conflict("run the blind phase before synthesizing")
		}
	}

	_, err = s.Pool.Exec(ctx, `
		UPDATE war_room_sessions
		SET status = $4, requested_phase = $5, error_message = '', updated_at = now()
		WHERE id = $1 AND workspace_id = $2 AND user_id = $3`,
		sessionID, ws, userID, StatusQueued, normPhase)
	if err != nil {
		return zero, err
	}
	return s.GetSession(ctx, ws, userID, sessionID)
}

// ClaimQueuedSession atomically claims the oldest queued War Room session for
// runner execution, transitioning its status to the initial phase running state.
// Returns pgx.ErrNoRows when no queued session exists.
func (s *Service) ClaimQueuedSession(ctx context.Context) (Session, string, error) {
	tx, err := s.Pool.Begin(ctx)
	if err != nil {
		return Session{}, "", err
	}
	defer func() { _ = tx.Rollback(ctx) }()

	row := tx.QueryRow(ctx, `
		SELECT `+sessionSelectCols+`
		FROM war_room_sessions
		WHERE status = $1
		ORDER BY updated_at ASC
		LIMIT 1
		FOR UPDATE SKIP LOCKED`, StatusQueued)
	sess, err := scanSession(row)
	if err != nil {
		return Session{}, "", err
	}
	phase := strings.ToLower(strings.TrimSpace(sess.RequestedPhase))
	if phase == "" {
		phase = PhaseAll
	}
	nextStatus := StatusBlindRunning
	switch phase {
	case PhaseRedTeam:
		nextStatus = StatusRedTeamRunning
	case PhaseSynthesize:
		nextStatus = StatusSynthesizing
	}
	if _, err := tx.Exec(ctx, `
		UPDATE war_room_sessions
		SET status = $2, requested_phase = '', error_message = '', updated_at = now()
		WHERE id = $1`, sess.ID, nextStatus); err != nil {
		return Session{}, "", err
	}
	if err := tx.Commit(ctx); err != nil {
		return Session{}, "", err
	}
	sess.Status = nextStatus
	sess.RequestedPhase = ""
	return sess, phase, nil
}

// RecoverStuckSessions marks in-flight sessions left behind by a crashed or
// restarted runner as failed so the user can inspect and re-run them.
func (s *Service) RecoverStuckSessions(ctx context.Context) error {
	_, err := s.Pool.Exec(ctx, `
		UPDATE war_room_sessions
		SET status = $1,
		    requested_phase = '',
		    error_message = 'Runner restarted while deliberation was in progress. Re-run to continue.',
		    updated_at = now()
		WHERE status IN ($2, $3, $4)`,
		StatusFailed, StatusBlindRunning, StatusRedTeamRunning, StatusSynthesizing)
	return err
}

// RunDeliberation runs one or all phases ("", "all", "blind", "red_team", "synthesize")
// of a War Room session while enforcing strict blind isolation in Phase 1.
func (s *Service) RunDeliberation(ctx context.Context, ws, userID, sessionID uuid.UUID, phase string) (SessionDetail, error) {
	var zero SessionDetail
	normPhase := strings.ToLower(strings.TrimSpace(phase))
	if normPhase == "" {
		normPhase = PhaseAll
	}
	switch normPhase {
	case PhaseAll, PhaseBlind, PhaseRedTeam, PhaseSynthesize:
	default:
		return zero, apperr.Invalid("phase", "must be all, blind, red_team, or synthesize")
	}

	sess, err := s.getSessionRow(ctx, ws, userID, sessionID)
	if err != nil {
		return zero, err
	}
	if len(sess.PersonaIDs)+len(sess.EphemeralPersonas) < MinPersonas {
		return zero, apperr.Invalid("persona_ids", "session requires at least %d personas", MinPersonas)
	}
	savedProfiles, err := s.loadPersonas(ctx, ws, userID, sess.PersonaIDs)
	if err != nil {
		return zero, err
	}
	profiles := applySessionModels(sess, combineSessionPersonas(savedProfiles, sess.EphemeralPersonas))
	if len(profiles) < MinPersonas {
		return zero, apperr.Conflict("fewer than %d active personas remain for this session", MinPersonas)
	}

	runner := s.Runner
	if runner == nil {
		runner = defaultPersonaRunner
	}

	runBlind := normPhase == PhaseAll || normPhase == PhaseBlind
	runRedTeam := normPhase == PhaseAll || normPhase == PhaseRedTeam
	runSynthesize := normPhase == PhaseAll || normPhase == PhaseSynthesize

	if runBlind {
		if err := s.runBlindPhase(ctx, ws, userID, sess, profiles, runner, normPhase == PhaseAll); err != nil {
			s.markSessionFailed(ws, userID, sessionID, err)
			return zero, err
		}
	}
	if runRedTeam {
		if err := s.runRedTeamPhase(ctx, ws, userID, sess, profiles, runner); err != nil {
			s.markSessionFailed(ws, userID, sessionID, err)
			return zero, err
		}
	}
	if runSynthesize {
		if err := s.runSynthesizePhase(ctx, ws, userID, sess, profiles, runner); err != nil {
			s.markSessionFailed(ws, userID, sessionID, err)
			return zero, err
		}
	} else {
		// If only blind or red_team was requested, leave status at ready so the UI/caller
		// can inspect intermediate entries and trigger the next phase.
		if err := s.setSessionStatus(ctx, ws, userID, sessionID, StatusReady, ""); err != nil {
			return zero, err
		}
	}

	return s.GetSession(ctx, ws, userID, sessionID)
}

func (s *Service) runBlindPhase(
	ctx context.Context,
	ws, userID uuid.UUID,
	sess Session,
	profiles []PersonaProfile,
	runner PersonaRunner,
	clearRedTeam bool,
) error {
	if err := ctx.Err(); err != nil {
		return err
	}
	if err := s.setSessionStatus(ctx, ws, userID, sess.ID, StatusBlindRunning, ""); err != nil {
		return err
	}
	// Clean rerun: remove prior blind entries (and red-team entries on a full rerun).
	if clearRedTeam {
		if _, err := s.Pool.Exec(ctx, `DELETE FROM war_room_entries WHERE session_id = $1 AND workspace_id = $2`, sess.ID, ws); err != nil {
			return err
		}
	} else {
		if _, err := s.Pool.Exec(ctx, `DELETE FROM war_room_entries WHERE session_id = $1 AND workspace_id = $2 AND phase = $3`, sess.ID, ws, PhaseBlind); err != nil {
			return err
		}
	}

	type blindResult struct {
		profile   PersonaProfile
		resp      PersonaPromptResponse
		latencyMs int
		err       error
	}

	results := make([]blindResult, len(profiles))
	sem := make(chan struct{}, MaxPersonas)
	var wg sync.WaitGroup

	for i, p := range profiles {
		wg.Add(1)
		go func(idx int, prof PersonaProfile) {
			defer wg.Done()
			select {
			case sem <- struct{}{}:
				defer func() { <-sem }()
			case <-ctx.Done():
				results[idx] = blindResult{profile: prof, err: ctx.Err()}
				return
			}
			if err := ctx.Err(); err != nil {
				results[idx] = blindResult{profile: prof, err: err}
				return
			}

			// STRICT BLIND ISOLATION: SiblingEntries, AllBlindEntries, and
			// AllRedTeamEntries MUST be nil in Phase 1.
			req := PersonaPromptRequest{
				WorkspaceID:       ws,
				UserID:            userID,
				SessionID:         sess.ID,
				Phase:             PhaseBlind,
				Persona:           prof,
				Title:             sess.Title,
				Prompt:            sess.Prompt,
				ContextSummary:    sess.ContextSummary,
				SiblingEntries:    nil,
				AllBlindEntries:   nil,
				AllRedTeamEntries: nil,
			}
			started := time.Now()
			resp, err := runner(ctx, req)
			latency := int(time.Since(started).Milliseconds())
			results[idx] = blindResult{
				profile:   prof,
				resp:      resp,
				latencyMs: latency,
				err:       err,
			}
		}(i, p)
	}
	wg.Wait()

	for _, r := range results {
		if r.err != nil {
			return fmt.Errorf("blind phase (%s): %w", r.profile.Name, r.err)
		}
	}
	if err := ctx.Err(); err != nil {
		return err
	}

	for _, r := range results {
		if _, err := s.insertEntry(ctx, ws, sess.ID, r.profile, PhaseBlind, r.resp, r.latencyMs); err != nil {
			return err
		}
	}
	return nil
}

func (s *Service) runRedTeamPhase(
	ctx context.Context,
	ws, userID uuid.UUID,
	sess Session,
	profiles []PersonaProfile,
	runner PersonaRunner,
) error {
	if err := ctx.Err(); err != nil {
		return err
	}
	blindEntries, err := s.listEntries(ctx, ws, sess.ID, PhaseBlind)
	if err != nil {
		return err
	}
	if len(blindEntries) < MinPersonas {
		return apperr.Conflict("run the blind phase first; at least %d blind entries are required for red-team cross-examination", MinPersonas)
	}

	if err := s.setSessionStatus(ctx, ws, userID, sess.ID, StatusRedTeamRunning, ""); err != nil {
		return err
	}
	if _, err := s.Pool.Exec(ctx, `DELETE FROM war_room_entries WHERE session_id = $1 AND workspace_id = $2 AND phase = $3`, sess.ID, ws, PhaseRedTeam); err != nil {
		return err
	}

	type redTeamResult struct {
		profile   PersonaProfile
		resp      PersonaPromptResponse
		latencyMs int
		err       error
	}

	results := make([]redTeamResult, len(profiles))
	sem := make(chan struct{}, MaxPersonas)
	var wg sync.WaitGroup

	for i, p := range profiles {
		// Copy sibling blind entries (strictly excluding this persona's own blind entry).
		siblings := make([]Entry, 0, len(blindEntries))
		for _, e := range blindEntries {
			if e.PersonaID != nil && *e.PersonaID == p.ID {
				continue
			}
			if p.Ephemeral && e.PersonaID == nil && strings.EqualFold(strings.TrimSpace(e.PersonaName), strings.TrimSpace(p.Name)) {
				continue
			}
			siblings = append(siblings, cloneEntry(e))
		}
		allBlindCopy := cloneEntries(blindEntries)

		wg.Add(1)
		go func(idx int, prof PersonaProfile, sibs []Entry, allBlind []Entry) {
			defer wg.Done()
			select {
			case sem <- struct{}{}:
				defer func() { <-sem }()
			case <-ctx.Done():
				results[idx] = redTeamResult{profile: prof, err: ctx.Err()}
				return
			}
			if err := ctx.Err(); err != nil {
				results[idx] = redTeamResult{profile: prof, err: err}
				return
			}

			req := PersonaPromptRequest{
				WorkspaceID:       ws,
				UserID:            userID,
				SessionID:         sess.ID,
				Phase:             PhaseRedTeam,
				Persona:           prof,
				Title:             sess.Title,
				Prompt:            sess.Prompt,
				ContextSummary:    sess.ContextSummary,
				SiblingEntries:    sibs,
				AllBlindEntries:   allBlind,
				AllRedTeamEntries: nil,
			}
			started := time.Now()
			resp, err := runner(ctx, req)
			latency := int(time.Since(started).Milliseconds())
			if err == nil && len(sibs) > 0 {
				// Ensure target linkage is populated cleanly if the runner omitted it.
				if resp.TargetEntryID == nil {
					target := sibs[idx%len(sibs)]
					tid := target.ID
					resp.TargetEntryID = &tid
					if strings.TrimSpace(resp.TargetPersona) == "" {
						resp.TargetPersona = target.PersonaName
					}
				} else if strings.TrimSpace(resp.TargetPersona) == "" {
					for _, sib := range sibs {
						if sib.ID == *resp.TargetEntryID {
							resp.TargetPersona = sib.PersonaName
							break
						}
					}
				}
			}
			results[idx] = redTeamResult{
				profile:   prof,
				resp:      resp,
				latencyMs: latency,
				err:       err,
			}
		}(i, p, siblings, allBlindCopy)
	}
	wg.Wait()

	for _, r := range results {
		if r.err != nil {
			return fmt.Errorf("red_team phase (%s): %w", r.profile.Name, r.err)
		}
	}
	if err := ctx.Err(); err != nil {
		return err
	}

	for _, r := range results {
		if _, err := s.insertEntry(ctx, ws, sess.ID, r.profile, PhaseRedTeam, r.resp, r.latencyMs); err != nil {
			return err
		}
	}
	return nil
}

func (s *Service) runSynthesizePhase(
	ctx context.Context,
	ws, userID uuid.UUID,
	sess Session,
	profiles []PersonaProfile,
	runner PersonaRunner,
) error {
	if err := ctx.Err(); err != nil {
		return err
	}
	blindEntries, err := s.listEntries(ctx, ws, sess.ID, PhaseBlind)
	if err != nil {
		return err
	}
	if len(blindEntries) == 0 {
		return apperr.Conflict("run the blind phase before synthesizing")
	}
	redTeamEntries, err := s.listEntries(ctx, ws, sess.ID, PhaseRedTeam)
	if err != nil {
		return err
	}

	if err := s.setSessionStatus(ctx, ws, userID, sess.ID, StatusSynthesizing, ""); err != nil {
		return err
	}

	var synthResp *PersonaPromptResponse
	if runner != nil {
		synthModel := strings.TrimSpace(sess.DefaultModel)
		if synthModel == "" {
			for _, p := range profiles {
				if m := strings.TrimSpace(p.Model); m != "" {
					synthModel = m
					break
				}
			}
		}
		synthReq := PersonaPromptRequest{
			WorkspaceID:       ws,
			UserID:            userID,
			SessionID:         sess.ID,
			Phase:             PhaseSynthesize,
			Persona:           PersonaProfile{Name: "War Room Moderator", Color: "#6366f1", Role: "Synthesizer", Model: synthModel},
			Title:             sess.Title,
			Prompt:            sess.Prompt,
			ContextSummary:    sess.ContextSummary,
			SiblingEntries:    nil,
			AllBlindEntries:   cloneEntries(blindEntries),
			AllRedTeamEntries: cloneEntries(redTeamEntries),
		}
		resp, err := runner(ctx, synthReq)
		if err != nil {
			return fmt.Errorf("synthesize phase: %w", err)
		}
		synthResp = &resp
	}

	synth := buildSynthesis(sess, profiles, blindEntries, redTeamEntries, synthResp)
	raw, err := json.Marshal(synth)
	if err != nil {
		return fmt.Errorf("marshal synthesis: %w", err)
	}

	_, err = s.Pool.Exec(ctx, `
		UPDATE war_room_sessions
		SET synthesis_json = $4, status = $5, error_message = '', updated_at = now()
		WHERE id = $1 AND workspace_id = $2 AND user_id = $3`,
		sess.ID, ws, userID, raw, StatusReady,
	)
	return err
}
