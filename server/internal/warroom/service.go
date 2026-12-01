// Package warroom implements Multi-Persona Blind War Room deliberation and the
// Calibrated Decision Ledger backed by Postgres, Knowledge notes, and Reminders.
package warroom

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"hash/fnv"
	"math"
	"regexp"
	"sort"
	"strings"
	"sync"
	"time"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"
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

// --- Calibrated Decision Ledger ---

// CommitDecision records a calibrated decision, optionally creates a Knowledge note
// under Decisions/<slug> and a Calendar Reminder at review_due_at, and marks any
// linked War Room session as decided.
func (s *Service) CommitDecision(ctx context.Context, ws, userID uuid.UUID, sessionID *uuid.UUID, in CommitDecisionInput) (DecisionEntry, error) {
	var zero DecisionEntry
	title := strings.TrimSpace(in.Title)
	if title == "" {
		return zero, apperr.Invalid("title", "is required")
	}
	summary := strings.TrimSpace(in.DecisionSummary)
	if summary == "" {
		return zero, apperr.Invalid("decision_summary", "is required")
	}
	if in.ConfidencePct < 1 || in.ConfidencePct > 99 {
		return zero, apperr.Invalid("confidence_pct", "must be between 1 and 99")
	}

	reviewDays := in.ReviewIntervalDays
	if reviewDays <= 0 {
		reviewDays = DefaultReviewIntervalDays
	}
	if reviewDays < MinReviewIntervalDays {
		reviewDays = MinReviewIntervalDays
	}
	if reviewDays > MaxReviewIntervalDays {
		reviewDays = MaxReviewIntervalDays
	}

	spaceID := in.SpaceID
	var linkedSession *Session
	if sessionID != nil && *sessionID != uuid.Nil {
		sess, err := s.getSessionRow(ctx, ws, userID, *sessionID)
		if err != nil {
			return zero, err
		}
		linkedSession = &sess
		if spaceID == nil {
			spaceID = sess.SpaceID
		}
	} else {
		sessionID = nil
	}

	now := time.Now().UTC()
	reviewDueAt := now.Add(time.Duration(reviewDays) * 24 * time.Hour)

	alts := in.Alternatives
	if alts == nil {
		alts = []DecisionAlternative{}
	}
	altsJSON, err := json.Marshal(alts)
	if err != nil {
		return zero, fmt.Errorf("marshal alternatives: %w", err)
	}

	chosenOption := strings.TrimSpace(in.ChosenOption)
	killCriteria := strings.TrimSpace(in.KillCriteria)
	dissentSummary := strings.TrimSpace(in.DissentSummary)

	var (
		knowledgeArtifactID *uuid.UUID
		knowledgePath       string
	)
	if s.Artifacts != nil {
		artID, artPath, err := s.createDecisionNote(ctx, ws, userID, sessionID, linkedSession, title, summary, chosenOption, alts, in.ConfidencePct, killCriteria, dissentSummary, reviewDueAt)
		if err != nil {
			return zero, fmt.Errorf("create decision knowledge note: %w", err)
		}
		knowledgeArtifactID = &artID
		knowledgePath = artPath
	}

	var reminderID *uuid.UUID
	if s.Calendar != nil {
		notes := fmt.Sprintf("Confidence: %d%%\nSummary: %s", in.ConfidencePct, summary)
		if killCriteria != "" {
			notes += "\nKill criteria: " + killCriteria
		}
		if knowledgePath != "" {
			notes += "\nKnowledge note: " + knowledgePath
		}
		rem, err := s.Calendar.CreateReminder(ctx, ws, userID, calendar.CreateReminderInput{
			ListName: "Decisions",
			Title:    "Review decision: " + title,
			Notes:    notes,
			DueAt:    &reviewDueAt,
			Priority: 5,
		})
		if err != nil {
			return zero, fmt.Errorf("create decision review reminder: %w", err)
		}
		rid := rem.ID
		reminderID = &rid
	}

	row := s.Pool.QueryRow(ctx, `
		INSERT INTO decision_ledger_entries (
			workspace_id, user_id, war_room_session_id, space_id, title,
			decision_summary, chosen_option, alternatives_json, confidence_pct,
			kill_criteria, dissent_summary, knowledge_artifact_id, knowledge_path,
			reminder_id, review_interval_days, review_due_at, status
		) VALUES (
			$1, $2, $3, $4, $5,
			$6, $7, $8, $9,
			$10, $11, $12, $13,
			$14, $15, $16, $17
		)
		RETURNING id, workspace_id, user_id, war_room_session_id, space_id, title,
		          decision_summary, chosen_option, alternatives_json, confidence_pct,
		          kill_criteria, dissent_summary, knowledge_artifact_id, knowledge_path,
		          reminder_id, review_interval_days, review_due_at, status,
		          outcome, outcome_score, outcome_notes, prescient_persona_ids,
		          reviewed_at, created_at, updated_at`,
		ws, userID, sessionID, spaceID, title,
		summary, chosenOption, altsJSON, in.ConfidencePct,
		killCriteria, dissentSummary, knowledgeArtifactID, knowledgePath,
		reminderID, reviewDays, reviewDueAt, DecisionOpen,
	)
	entry, err := scanDecision(row, now)
	if err != nil {
		return zero, err
	}

	if sessionID != nil {
		if err := s.setSessionStatus(ctx, ws, userID, *sessionID, StatusDecided, ""); err != nil {
			return zero, err
		}
	}

	return entry, nil
}

// GetDecision returns a single Decision Ledger entry with dynamic due status.
func (s *Service) GetDecision(ctx context.Context, ws, userID, decisionID uuid.UUID) (DecisionEntry, error) {
	row := s.Pool.QueryRow(ctx, `
		SELECT id, workspace_id, user_id, war_room_session_id, space_id, title,
		       decision_summary, chosen_option, alternatives_json, confidence_pct,
		       kill_criteria, dissent_summary, knowledge_artifact_id, knowledge_path,
		       reminder_id, review_interval_days, review_due_at, status,
		       outcome, outcome_score, outcome_notes, prescient_persona_ids,
		       reviewed_at, created_at, updated_at
		FROM decision_ledger_entries
		WHERE id = $1 AND workspace_id = $2 AND user_id = $3`,
		decisionID, ws, userID)
	entry, err := scanDecision(row, time.Now().UTC())
	if errors.Is(err, pgx.ErrNoRows) {
		return DecisionEntry{}, apperr.ErrNotFound
	}
	return entry, err
}

// ListDecisions lists decisions filtered by "all" (or ""), "due", "open", "reviewed",
// or "superseded". Open decisions whose review_due_at <= now() are returned with status "due".
func (s *Service) ListDecisions(ctx context.Context, ws, userID uuid.UUID, statusFilter string) ([]DecisionEntry, error) {
	filter := strings.ToLower(strings.TrimSpace(statusFilter))
	if filter == "" {
		filter = "all"
	}

	var (
		where string
		order string
	)
	switch filter {
	case "all":
		where = ""
		order = "ORDER BY created_at DESC"
	case DecisionDue:
		where = "AND ((status = 'open' AND review_due_at <= now()) OR status = 'due')"
		order = "ORDER BY review_due_at ASC"
	case DecisionOpen:
		where = "AND status = 'open' AND review_due_at > now()"
		order = "ORDER BY review_due_at ASC"
	case DecisionReviewed:
		where = "AND status = 'reviewed'"
		order = "ORDER BY reviewed_at DESC NULLS LAST, updated_at DESC"
	case DecisionSuperseded:
		where = "AND status = 'superseded'"
		order = "ORDER BY updated_at DESC"
	default:
		return nil, apperr.Invalid("status", "must be all, due, open, reviewed, or superseded")
	}

	query := fmt.Sprintf(`
		SELECT id, workspace_id, user_id, war_room_session_id, space_id, title,
		       decision_summary, chosen_option, alternatives_json, confidence_pct,
		       kill_criteria, dissent_summary, knowledge_artifact_id, knowledge_path,
		       reminder_id, review_interval_days, review_due_at, status,
		       outcome, outcome_score, outcome_notes, prescient_persona_ids,
		       reviewed_at, created_at, updated_at
		FROM decision_ledger_entries
		WHERE workspace_id = $1 AND user_id = $2 %s
		%s`, where, order)

	rows, err := s.Pool.Query(ctx, query, ws, userID)
	if err != nil {
		return nil, err
	}
	defer rows.Close()

	now := time.Now().UTC()
	out := []DecisionEntry{}
	for rows.Next() {
		d, err := scanDecision(rows, now)
		if err != nil {
			return nil, err
		}
		out = append(out, d)
	}
	return out, rows.Err()
}

// ListDueDecisions returns open decisions whose review_due_at <= now().
func (s *Service) ListDueDecisions(ctx context.Context, ws, userID uuid.UUID) ([]DecisionEntry, error) {
	return s.ListDecisions(ctx, ws, userID, DecisionDue)
}

// RecordOutcome grades a decision ("succeeded" -> 1.0, "mixed" -> 0.5, "failed" -> 0.0),
// marks it reviewed, records prescient personas, and completes any linked Calendar Reminder.
func (s *Service) RecordOutcome(ctx context.Context, ws, userID, decisionID uuid.UUID, in RecordOutcomeInput) (DecisionEntry, error) {
	var zero DecisionEntry
	outcome := strings.ToLower(strings.TrimSpace(in.Outcome))
	var score float64
	switch outcome {
	case OutcomeSucceeded:
		score = 1.0
	case OutcomeMixed:
		score = 0.5
	case OutcomeFailed:
		score = 0.0
	default:
		return zero, apperr.Invalid("outcome", "must be succeeded, mixed, or failed")
	}

	prescient := dedupeUUIDs(in.PrescientPersonaIDs)
	now := time.Now().UTC()

	row := s.Pool.QueryRow(ctx, `
		UPDATE decision_ledger_entries
		SET outcome = $4,
		    outcome_score = $5,
		    outcome_notes = $6,
		    prescient_persona_ids = $7,
		    status = $8,
		    reviewed_at = $9,
		    updated_at = now()
		WHERE id = $1 AND workspace_id = $2 AND user_id = $3
		RETURNING id, workspace_id, user_id, war_room_session_id, space_id, title,
		          decision_summary, chosen_option, alternatives_json, confidence_pct,
		          kill_criteria, dissent_summary, knowledge_artifact_id, knowledge_path,
		          reminder_id, review_interval_days, review_due_at, status,
		          outcome, outcome_score, outcome_notes, prescient_persona_ids,
		          reviewed_at, created_at, updated_at`,
		decisionID, ws, userID,
		outcome, score, strings.TrimSpace(in.OutcomeNotes), prescient,
		DecisionReviewed, now,
	)
	entry, err := scanDecision(row, now)
	if errors.Is(err, pgx.ErrNoRows) {
		return zero, apperr.ErrNotFound
	}
	if err != nil {
		return zero, err
	}

	if s.Calendar != nil && entry.ReminderID != nil {
		if _, err := s.Calendar.CompleteReminder(ctx, ws, userID, *entry.ReminderID, true); err != nil && !errors.Is(err, apperr.ErrNotFound) {
			return zero, fmt.Errorf("complete decision review reminder: %w", err)
		}
	}

	return entry, nil
}

// GetCalibrationStats computes Brier calibration score, confidence-band buckets,
// and the persona prescience leaderboard over the user's Decision Ledger.
func (s *Service) GetCalibrationStats(ctx context.Context, ws, userID uuid.UUID) (CalibrationStats, error) {
	rows, err := s.Pool.Query(ctx, `
		SELECT d.confidence_pct, d.status, d.review_due_at, d.outcome_score,
		       d.prescient_persona_ids, COALESCE(w.persona_ids, '{}'::uuid[])
		FROM decision_ledger_entries d
		LEFT JOIN war_room_sessions w ON w.id = d.war_room_session_id
		WHERE d.workspace_id = $1 AND d.user_id = $2`, ws, userID)
	if err != nil {
		return CalibrationStats{}, err
	}
	defer rows.Close()

	now := time.Now().UTC()
	var (
		total        int
		reviewed     int
		due          int
		open         int
		sumConf      float64
		sumOutcome   float64
		sumBrier     float64
		prescientCnt = map[uuid.UUID]int{}
		participCnt  = map[uuid.UUID]int{}
		personaSet   = map[uuid.UUID]struct{}{}
	)

	type bucketAcc struct {
		label      string
		minPct     int
		maxPct     int
		count      int
		sumConf    float64
		sumOutcome float64
	}
	below50 := bucketAcc{label: "<50%", minPct: 1, maxPct: 49}
	stdBuckets := []bucketAcc{
		{label: "50-59%", minPct: 50, maxPct: 59},
		{label: "60-69%", minPct: 60, maxPct: 69},
		{label: "70-79%", minPct: 70, maxPct: 79},
		{label: "80-89%", minPct: 80, maxPct: 89},
		{label: "90-99%", minPct: 90, maxPct: 99},
	}

	for rows.Next() {
		var (
			confPct      int
			status       string
			reviewDueAt  time.Time
			outcomeScore *float64
			prescientIDs []uuid.UUID
			sessionPIDs  []uuid.UUID
		)
		if err := rows.Scan(&confPct, &status, &reviewDueAt, &outcomeScore, &prescientIDs, &sessionPIDs); err != nil {
			return CalibrationStats{}, err
		}
		total++
		effStatus := effectiveDecisionStatus(status, reviewDueAt, now)
		switch effStatus {
		case DecisionDue:
			due++
		case DecisionOpen:
			open++
		case DecisionReviewed:
			reviewed++
		}

		if effStatus == DecisionReviewed && outcomeScore != nil {
			p := float64(confPct) / 100.0
			o := *outcomeScore
			diff := p - o
			sumConf += float64(confPct)
			sumOutcome += o
			sumBrier += diff * diff

			if confPct < 50 {
				below50.count++
				below50.sumConf += float64(confPct)
				below50.sumOutcome += o
			} else {
				for i := range stdBuckets {
					if confPct >= stdBuckets[i].minPct && confPct <= stdBuckets[i].maxPct {
						stdBuckets[i].count++
						stdBuckets[i].sumConf += float64(confPct)
						stdBuckets[i].sumOutcome += o
						break
					}
				}
			}

			seenSession := map[uuid.UUID]bool{}
			for _, pid := range sessionPIDs {
				if !seenSession[pid] {
					seenSession[pid] = true
					participCnt[pid]++
					personaSet[pid] = struct{}{}
				}
			}
			seenPrescient := map[uuid.UUID]bool{}
			for _, pid := range prescientIDs {
				if !seenPrescient[pid] {
					seenPrescient[pid] = true
					prescientCnt[pid]++
					personaSet[pid] = struct{}{}
					if !seenSession[pid] {
						participCnt[pid]++
					}
				}
			}
		}
	}
	if err := rows.Err(); err != nil {
		return CalibrationStats{}, err
	}

	stats := CalibrationStats{
		TotalDecisions:    total,
		ReviewedCount:     reviewed,
		DueCount:          due,
		OpenCount:         open,
		CalibrationGrade:  "Insufficient Data",
		Buckets:           []CalibrationBucket{},
		PersonaPrescience: []PersonaPrescienceStat{},
	}

	if reviewed > 0 {
		brier := sumBrier / float64(reviewed)
		stats.BrierScore = &brier
		stats.AvgConfidencePct = round2(sumConf / float64(reviewed))
		stats.AvgOutcomeRate = round4(sumOutcome / float64(reviewed))
		stats.CalibrationGrade = gradeBrier(brier)
	}

	if below50.count > 0 {
		stats.Buckets = append(stats.Buckets, CalibrationBucket{
			Label:            below50.label,
			MinPct:           below50.minPct,
			MaxPct:           below50.maxPct,
			Count:            below50.count,
			AvgConfidencePct: round2(below50.sumConf / float64(below50.count)),
			ActualSuccessPct: round2((below50.sumOutcome / float64(below50.count)) * 100.0),
		})
	}
	for _, b := range stdBuckets {
		cb := CalibrationBucket{
			Label:  b.label,
			MinPct: b.minPct,
			MaxPct: b.maxPct,
			Count:  b.count,
		}
		if b.count > 0 {
			cb.AvgConfidencePct = round2(b.sumConf / float64(b.count))
			cb.ActualSuccessPct = round2((b.sumOutcome / float64(b.count)) * 100.0)
		}
		stats.Buckets = append(stats.Buckets, cb)
	}

	if len(personaSet) > 0 {
		allIDs := make([]uuid.UUID, 0, len(personaSet))
		for id := range personaSet {
			allIDs = append(allIDs, id)
		}
		profiles, err := s.loadPersonas(ctx, ws, userID, allIDs)
		if err != nil {
			return CalibrationStats{}, err
		}
		byID := make(map[uuid.UUID]PersonaProfile, len(profiles))
		for _, p := range profiles {
			byID[p.ID] = p
		}

		for _, pid := range allIDs {
			name := "Former Persona"
			color := "#6366f1"
			if p, ok := byID[pid]; ok {
				name = p.Name
				color = p.Color
			}
			pc := prescientCnt[pid]
			part := participCnt[pid]
			rate := 0.0
			if part > 0 {
				rate = round4(float64(pc) / float64(part))
			}
			stats.PersonaPrescience = append(stats.PersonaPrescience, PersonaPrescienceStat{
				PersonaID:         pid,
				PersonaName:       name,
				PersonaColor:      color,
				PrescientCount:    pc,
				ParticipatedCount: part,
				PrescienceRate:    rate,
			})
		}
		sort.Slice(stats.PersonaPrescience, func(i, j int) bool {
			a, b := stats.PersonaPrescience[i], stats.PersonaPrescience[j]
			if a.PrescientCount != b.PrescientCount {
				return a.PrescientCount > b.PrescientCount
			}
			if a.PrescienceRate != b.PrescienceRate {
				return a.PrescienceRate > b.PrescienceRate
			}
			return a.PersonaName < b.PersonaName
		})
	}

	return stats, nil
}

// --- Internal DB Helpers ---

func (s *Service) loadPersonas(ctx context.Context, ws, userID uuid.UUID, ids []uuid.UUID) ([]PersonaProfile, error) {
	if len(ids) == 0 {
		return []PersonaProfile{}, nil
	}
	rows, err := s.Pool.Query(ctx, `
		SELECT p.id, p.name, p.color,
		       COALESCE(NULLIF(a.role, ''), p.tone, ''),
		       COALESCE(p.custom_instructions, ''),
		       COALESCE(p.default_harness, ''),
		       COALESCE(p.default_model, '')
		FROM personas p
		LEFT JOIN agents a ON a.id = p.id AND a.workspace_id = p.workspace_id
		WHERE p.workspace_id = $1 AND p.user_id = $2 AND p.id = ANY($3)`,
		ws, userID, ids)
	if err != nil {
		return nil, err
	}
	defer rows.Close()

	byID := make(map[uuid.UUID]PersonaProfile, len(ids))
	for rows.Next() {
		var (
			p          PersonaProfile
			defHarness string
			defModel   string
		)
		if err := rows.Scan(&p.ID, &p.Name, &p.Color, &p.Role, &p.Instructions, &defHarness, &defModel); err != nil {
			return nil, err
		}
		if spec := FormatModelSpec(defHarness, defModel); spec != "" {
			p.Model = spec
		} else if h, m := ParseModelSpec(defModel); h != "" && m != "" {
			p.Model = FormatModelSpec(h, m)
		}
		byID[p.ID] = p
	}
	if err := rows.Err(); err != nil {
		return nil, err
	}

	ordered := make([]PersonaProfile, 0, len(byID))
	for _, id := range ids {
		if p, ok := byID[id]; ok {
			ordered = append(ordered, p)
		}
	}
	return ordered, nil
}

func (s *Service) getSessionRow(ctx context.Context, ws, userID, sessionID uuid.UUID) (Session, error) {
	row := s.Pool.QueryRow(ctx, `
		SELECT `+sessionSelectCols+`
		FROM war_room_sessions
		WHERE id = $1 AND workspace_id = $2 AND user_id = $3`,
		sessionID, ws, userID)
	sess, err := scanSession(row)
	if errors.Is(err, pgx.ErrNoRows) {
		return Session{}, apperr.ErrNotFound
	}
	return sess, err
}

func (s *Service) setSessionStatus(ctx context.Context, ws, userID, sessionID uuid.UUID, status, errMsg string) error {
	_, err := s.Pool.Exec(ctx, `
		UPDATE war_room_sessions
		SET status = $4, error_message = $5, updated_at = now()
		WHERE id = $1 AND workspace_id = $2 AND user_id = $3`,
		sessionID, ws, userID, status, errMsg)
	return err
}

func (s *Service) markSessionFailed(ws, userID, sessionID uuid.UUID, cause error) {
	if cause == nil {
		return
	}
	bgCtx, cancel := context.WithTimeout(context.Background(), 5*time.Second)
	defer cancel()
	_ = s.setSessionStatus(bgCtx, ws, userID, sessionID, StatusFailed, cause.Error())
}

func (s *Service) insertEntry(
	ctx context.Context,
	ws, sessionID uuid.UUID,
	profile PersonaProfile,
	phase string,
	resp PersonaPromptResponse,
	latencyMs int,
) (Entry, error) {
	conf := resp.ConfidencePct
	if conf < 0 {
		conf = 0
	}
	if conf > 100 {
		conf = 100
	}
	assumptions := cleanStringSlice(resp.Assumptions)
	risks := cleanStringSlice(resp.Risks)
	modelUsed := strings.TrimSpace(resp.ModelUsed)
	if modelUsed == "" {
		modelUsed = profile.Model
	}
	color := strings.TrimSpace(profile.Color)
	if color == "" {
		color = "#6366f1"
	}
	var personaID *uuid.UUID
	if !profile.Ephemeral && profile.ID != uuid.Nil {
		pid := profile.ID
		personaID = &pid
	}
	row := s.Pool.QueryRow(ctx, `
		INSERT INTO war_room_entries (
			session_id, workspace_id, persona_id, persona_name, persona_color,
			persona_role, phase, target_entry_id, target_persona, stance,
			confidence_pct, summary, body_markdown, assumptions, risks,
			model_used, latency_ms
		) VALUES (
			$1, $2, $3, $4, $5,
			$6, $7, $8, $9, $10,
			$11, $12, $13, $14, $15,
			$16, $17
		)
		RETURNING id, session_id, workspace_id, persona_id, persona_name, persona_color,
		          persona_role, phase, target_entry_id, target_persona, stance,
		          confidence_pct, summary, body_markdown, assumptions, risks,
		          model_used, latency_ms, created_at`,
		sessionID, ws, personaID, profile.Name, color,
		profile.Role, phase, resp.TargetEntryID, strings.TrimSpace(resp.TargetPersona), strings.TrimSpace(resp.Stance),
		conf, strings.TrimSpace(resp.Summary), resp.BodyMarkdown, assumptions, risks,
		modelUsed, latencyMs,
	)
	return scanEntry(row)
}

func (s *Service) listEntries(ctx context.Context, ws, sessionID uuid.UUID, phase string) ([]Entry, error) {
	var (
		rows pgx.Rows
		err  error
	)
	if phase == "" {
		rows, err = s.Pool.Query(ctx, `
			SELECT id, session_id, workspace_id, persona_id, persona_name, persona_color,
			       persona_role, phase, target_entry_id, target_persona, stance,
			       confidence_pct, summary, body_markdown, assumptions, risks,
			       model_used, latency_ms, created_at
			FROM war_room_entries
			WHERE session_id = $1 AND workspace_id = $2
			ORDER BY created_at ASC, id ASC`, sessionID, ws)
	} else {
		rows, err = s.Pool.Query(ctx, `
			SELECT id, session_id, workspace_id, persona_id, persona_name, persona_color,
			       persona_role, phase, target_entry_id, target_persona, stance,
			       confidence_pct, summary, body_markdown, assumptions, risks,
			       model_used, latency_ms, created_at
			FROM war_room_entries
			WHERE session_id = $1 AND workspace_id = $2 AND phase = $3
			ORDER BY created_at ASC, id ASC`, sessionID, ws, phase)
	}
	if err != nil {
		return nil, err
	}
	defer rows.Close()

	out := []Entry{}
	for rows.Next() {
		e, err := scanEntry(rows)
		if err != nil {
			return nil, err
		}
		out = append(out, e)
	}
	return out, rows.Err()
}

func (s *Service) listDecisionsForSession(ctx context.Context, ws, userID, sessionID uuid.UUID) ([]DecisionEntry, error) {
	rows, err := s.Pool.Query(ctx, `
		SELECT id, workspace_id, user_id, war_room_session_id, space_id, title,
		       decision_summary, chosen_option, alternatives_json, confidence_pct,
		       kill_criteria, dissent_summary, knowledge_artifact_id, knowledge_path,
		       reminder_id, review_interval_days, review_due_at, status,
		       outcome, outcome_score, outcome_notes, prescient_persona_ids,
		       reviewed_at, created_at, updated_at
		FROM decision_ledger_entries
		WHERE workspace_id = $1 AND user_id = $2 AND war_room_session_id = $3
		ORDER BY created_at DESC`, ws, userID, sessionID)
	if err != nil {
		return nil, err
	}
	defer rows.Close()

	now := time.Now().UTC()
	out := []DecisionEntry{}
	for rows.Next() {
		d, err := scanDecision(rows, now)
		if err != nil {
			return nil, err
		}
		out = append(out, d)
	}
	return out, rows.Err()
}

func (s *Service) createDecisionNote(
	ctx context.Context,
	ws, userID uuid.UUID,
	sessionID *uuid.UUID,
	sess *Session,
	title, summary, chosenOption string,
	alts []DecisionAlternative,
	confidencePct int,
	killCriteria, dissentSummary string,
	reviewDueAt time.Time,
) (uuid.UUID, string, error) {
	props := artifacts.Properties{
		"type":           "decision",
		"status":         DecisionOpen,
		"confidence_pct": confidencePct,
		"review_due_at":  reviewDueAt.UTC().Format(time.RFC3339),
	}
	if sessionID != nil {
		props["war_room_session_id"] = sessionID.String()
	}
	rawProps, err := json.Marshal(props)
	if err != nil {
		return uuid.Nil, "", err
	}

	var b strings.Builder
	fmt.Fprintf(&b, "# %s\n\n", title)
	fmt.Fprintf(&b, "- **Status:** Open\n")
	fmt.Fprintf(&b, "- **Confidence:** %d%%\n", confidencePct)
	fmt.Fprintf(&b, "- **Review Due:** %s\n", reviewDueAt.UTC().Format("2006-01-02"))
	if chosenOption != "" {
		fmt.Fprintf(&b, "- **Chosen Option:** %s\n", chosenOption)
	}
	if sessionID != nil {
		if sess != nil && sess.Title != "" {
			fmt.Fprintf(&b, "- **War Room Session:** %s (`%s`)\n", sess.Title, sessionID.String())
		} else {
			fmt.Fprintf(&b, "- **War Room Session:** `%s`\n", sessionID.String())
		}
	}
	fmt.Fprintf(&b, "\n## Decision Summary\n\n%s\n", summary)
	if killCriteria != "" {
		fmt.Fprintf(&b, "\n## Kill Criteria\n\n%s\n", killCriteria)
	}
	if dissentSummary != "" {
		fmt.Fprintf(&b, "\n## Dissent Summary\n\n%s\n", dissentSummary)
	}
	if len(alts) > 0 {
		b.WriteString("\n## Alternatives Considered\n\n")
		for _, alt := range alts {
			if strings.TrimSpace(alt.Reason) != "" {
				fmt.Fprintf(&b, "- **%s** — %s\n", alt.Option, alt.Reason)
			} else {
				fmt.Fprintf(&b, "- **%s**\n", alt.Option)
			}
		}
	}

	body := b.String()
	baseSlug := slugify(title)
	notePath := "Decisions/" + baseSlug

	actor := artifacts.Actor{Type: "user", ID: userID}
	art, err := s.Artifacts.Create(ctx, ws, actor, artifacts.NewArtifact{
		Type:       "note",
		Path:       notePath,
		Title:      title,
		Summary:    summary,
		Properties: rawProps,
		Content:    artifacts.Content{BodyMD: &body},
	})
	if err != nil {
		var ve *apperr.ValidationError
		if errors.As(err, &ve) && ve.Field == "path" {
			suffix := uuid.New().String()[:8]
			notePath = fmt.Sprintf("Decisions/%s-%s", baseSlug, suffix)
			art, err = s.Artifacts.Create(ctx, ws, actor, artifacts.NewArtifact{
				Type:       "note",
				Path:       notePath,
				Title:      title,
				Summary:    summary,
				Properties: rawProps,
				Content:    artifacts.Content{BodyMD: &body},
			})
		}
		if err != nil {
			return uuid.Nil, "", err
		}
	}
	savedPath := notePath
	if art.Path != nil && *art.Path != "" {
		savedPath = *art.Path
	}
	return art.ID, savedPath, nil
}

// --- Scanners ---

type rowScanner interface {
	Scan(dest ...any) error
}

func scanSession(r rowScanner) (Session, error) {
	var (
		sess             Session
		personaModelsRaw []byte
		ephemeralRaw     []byte
		synthRaw         []byte
	)
	err := r.Scan(
		&sess.ID, &sess.WorkspaceID, &sess.UserID, &sess.SpaceID,
		&sess.Title, &sess.Prompt, &sess.ContextSummary,
		&sess.LinkedPaths, &sess.RepoURL, &sess.Status, &sess.RequestedPhase,
		&sess.DefaultModel, &personaModelsRaw,
		&sess.PersonaIDs, &ephemeralRaw, &synthRaw, &sess.ErrorMessage,
		&sess.CreatedAt, &sess.UpdatedAt,
	)
	if err != nil {
		return Session{}, err
	}
	if sess.LinkedPaths == nil {
		sess.LinkedPaths = []string{}
	}
	if sess.PersonaIDs == nil {
		sess.PersonaIDs = []uuid.UUID{}
	}
	if len(personaModelsRaw) > 0 && string(personaModelsRaw) != "{}" && string(personaModelsRaw) != "null" {
		var pm map[string]string
		if err := json.Unmarshal(personaModelsRaw, &pm); err == nil && len(pm) > 0 {
			sess.PersonaModels = cleanPersonaModels(pm)
		}
	}
	if len(ephemeralRaw) > 0 && string(ephemeralRaw) != "[]" && string(ephemeralRaw) != "null" {
		var eps []PersonaProfile
		if err := json.Unmarshal(ephemeralRaw, &eps); err == nil {
			for i := range eps {
				eps[i].Ephemeral = true
				if eps[i].ID == uuid.Nil {
					eps[i].ID = uuid.New()
				}
			}
			sess.EphemeralPersonas = eps
		}
	}
	if len(synthRaw) > 0 && string(synthRaw) != "{}" && string(synthRaw) != "null" {
		var syn Synthesis
		if err := json.Unmarshal(synthRaw, &syn); err == nil && (syn.RecommendedBet != "" || syn.SummaryMarkdown != "") {
			sess.Synthesis = &syn
		}
	}
	return sess, nil
}

func scanEntry(r rowScanner) (Entry, error) {
	var e Entry
	err := r.Scan(
		&e.ID, &e.SessionID, &e.WorkspaceID, &e.PersonaID,
		&e.PersonaName, &e.PersonaColor, &e.PersonaRole, &e.Phase,
		&e.TargetEntryID, &e.TargetPersona, &e.Stance, &e.ConfidencePct,
		&e.Summary, &e.BodyMarkdown, &e.Assumptions, &e.Risks,
		&e.ModelUsed, &e.LatencyMs, &e.CreatedAt,
	)
	if err != nil {
		return Entry{}, err
	}
	if e.Assumptions == nil {
		e.Assumptions = []string{}
	}
	if e.Risks == nil {
		e.Risks = []string{}
	}
	return e, nil
}

func scanDecision(r rowScanner, now time.Time) (DecisionEntry, error) {
	var (
		d       DecisionEntry
		altsRaw []byte
	)
	err := r.Scan(
		&d.ID, &d.WorkspaceID, &d.UserID, &d.WarRoomSessionID, &d.SpaceID,
		&d.Title, &d.DecisionSummary, &d.ChosenOption, &altsRaw, &d.ConfidencePct,
		&d.KillCriteria, &d.DissentSummary, &d.KnowledgeArtifactID, &d.KnowledgePath,
		&d.ReminderID, &d.ReviewIntervalDays, &d.ReviewDueAt, &d.Status,
		&d.Outcome, &d.OutcomeScore, &d.OutcomeNotes, &d.PrescientPersonaIDs,
		&d.ReviewedAt, &d.CreatedAt, &d.UpdatedAt,
	)
	if err != nil {
		return DecisionEntry{}, err
	}
	if d.PrescientPersonaIDs == nil {
		d.PrescientPersonaIDs = []uuid.UUID{}
	}
	d.Alternatives = []DecisionAlternative{}
	if len(altsRaw) > 0 {
		_ = json.Unmarshal(altsRaw, &d.Alternatives)
	}
	d.Status = effectiveDecisionStatus(d.Status, d.ReviewDueAt, now)
	return d, nil
}

func effectiveDecisionStatus(status string, reviewDueAt, now time.Time) string {
	if status == DecisionOpen && !reviewDueAt.After(now) {
		return DecisionDue
	}
	return status
}

// --- Deterministic Offline Analytical Runner & Synthesis ---

type personaLens struct {
	name          string
	stancePrefix  string
	baseConf      int
	assumption    string
	secondAssump  string
	primaryRisk   string
	secondaryRisk string
	critiqueAngle string
}

var analyticalLenses = []personaLens{
	{
		name:          "Systems & Architecture",
		stancePrefix:  "Stage an incremental architectural migration with clear rollback seams",
		baseConf:      74,
		assumption:    "Core interfaces can be isolated behind a versioned adapter before full cutover.",
		secondAssump:  "Operational telemetry is sufficient to detect regressions within 24 hours.",
		primaryRisk:   "Hidden coupling across data stores could turn a partial rollout into a dual-write outage.",
		secondaryRisk: "Long-lived migration shims add permanent maintenance drag if sunset criteria are vague.",
		critiqueAngle: "underestimates integration blast radius and rollback latency",
	},
	{
		name:          "Risk & Adversarial Security",
		stancePrefix:  "Delay irreversible commitment until failure modes and blast radius are bounded",
		baseConf:      62,
		assumption:    "Worst-case failure cost outweighs a 2–4 week delay in shipping the full change.",
		secondAssump:  "A small canary cohort will surface edge-case failure modes before general release.",
		primaryRisk:   "Optimistic tail-risk estimates mask correlated failures under peak load.",
		secondaryRisk: "Bypassing guardrails for speed creates compliance and trust debt that compounds.",
		critiqueAngle: "treats tail risks as independent and lacks explicit abort thresholds",
	},
	{
		name:          "Product Velocity & Customer Impact",
		stancePrefix:  "Ship the narrowest reversible slice now to capture real user signal",
		baseConf:      79,
		assumption:    "User behavior will invalidate at least one upfront assumption within two weeks.",
		secondAssump:  "Time-to-learning is the binding constraint rather than upfront polish.",
		primaryRisk:   "Over-engineering before validation burns runway on the wrong problem.",
		secondaryRisk: "Delaying feedback lets competitors or internal workarounds entrench.",
		critiqueAngle: "over-indexes on theoretical perfection at the expense of empirical learning speed",
	},
	{
		name:          "Economics & Capital Efficiency",
		stancePrefix:  "Cap upfront spend and tie phase-2 investment to measurable unit-economics gates",
		baseConf:      69,
		assumption:    "Expected value is positive only if ongoing maintenance cost stays below 15% of team capacity.",
		secondAssump:  "Opportunity cost of displacing roadmap work is accurately priced.",
		primaryRisk:   "Sunk-cost momentum will keep funding the initiative even after ROI turns negative.",
		secondaryRisk: "Unmeasured operational overhead erodes margin faster than headline gains.",
		critiqueAngle: "ignores opportunity cost and lacks a hard budget stop-loss",
	},
}

func selectLens(p PersonaProfile) personaLens {
	combined := strings.ToLower(p.Name + " " + p.Role + " " + p.Instructions)
	switch {
	case containsAny(combined, "security", "risk", "skeptic", "audit", "red", "legal", "compliance", "cautious"):
		return analyticalLenses[1]
	case containsAny(combined, "product", "growth", "customer", "ux", "design", "speed", "founder", "pm"):
		return analyticalLenses[2]
	case containsAny(combined, "finance", "cfo", "cost", "econ", "budget", "roi", "capital", "pricing"):
		return analyticalLenses[3]
	case containsAny(combined, "arch", "system", "infra", "eng", "platform", "sre", "scale", "tech"):
		return analyticalLenses[0]
	default:
		h := fnv.New32a()
		_, _ = h.Write([]byte(p.ID.String() + ":" + p.Name))
		return analyticalLenses[int(h.Sum32())%len(analyticalLenses)]
	}
}

// DefaultPersonaRunner provides the deterministic offline persona-differentiated
// analytical runner when no live LLM model is attached or reachable.
func DefaultPersonaRunner(ctx context.Context, req PersonaPromptRequest) (PersonaPromptResponse, error) {
	return defaultPersonaRunner(ctx, req)
}

func defaultPersonaRunner(ctx context.Context, req PersonaPromptRequest) (PersonaPromptResponse, error) {
	if err := ctx.Err(); err != nil {
		return PersonaPromptResponse{}, err
	}
	lens := selectLens(req.Persona)
	const modelUsed = "deterministic-warroom-v1"

	switch req.Phase {
	case PhaseBlind:
		h := fnv.New32a()
		_, _ = h.Write([]byte(req.SessionID.String() + ":" + req.Persona.ID.String()))
		jitter := int(h.Sum32()%9) - 4 // -4..+4
		conf := clampInt(lens.baseConf+jitter, 45, 92)
		stance := fmt.Sprintf("%s for %q", lens.stancePrefix, req.Title)
		summary := fmt.Sprintf("%s (%s) recommends: %s (confidence %d%%).", req.Persona.Name, lens.name, lens.stancePrefix, conf)
		assumptions := []string{
			lens.assumption,
			lens.secondAssump,
		}
		risks := []string{
			lens.primaryRisk,
			lens.secondaryRisk,
		}
		var md strings.Builder
		fmt.Fprintf(&md, "### Position — %s (%s)\n\n", req.Persona.Name, lens.name)
		fmt.Fprintf(&md, "**Stance:** %s\n\n", stance)
		fmt.Fprintf(&md, "**Prompt under review:** %s\n\n", req.Prompt)
		if strings.TrimSpace(req.ContextSummary) != "" {
			fmt.Fprintf(&md, "**Context factored in:** %s\n\n", req.ContextSummary)
		}
		md.WriteString("#### Key Assumptions\n")
		for _, a := range assumptions {
			fmt.Fprintf(&md, "- %s\n", a)
		}
		md.WriteString("\n#### Primary Failure Modes\n")
		for _, r := range risks {
			fmt.Fprintf(&md, "- %s\n", r)
		}
		return PersonaPromptResponse{
			Stance:        stance,
			ConfidencePct: conf,
			Summary:       summary,
			BodyMarkdown:  md.String(),
			Assumptions:   assumptions,
			Risks:         risks,
			ModelUsed:     modelUsed,
		}, nil

	case PhaseRedTeam:
		var target *Entry
		if len(req.SiblingEntries) > 0 {
			// Target the highest-confidence sibling entry (most exposed to overconfidence).
			bestIdx := 0
			for i := 1; i < len(req.SiblingEntries); i++ {
				if req.SiblingEntries[i].ConfidencePct > req.SiblingEntries[bestIdx].ConfidencePct {
					bestIdx = i
				}
			}
			t := req.SiblingEntries[bestIdx]
			target = &t
		}
		var (
			targetID      *uuid.UUID
			targetPersona string
			weakPoint     = "its unstated core assumption"
			targetConf    = 70
		)
		if target != nil {
			tid := target.ID
			targetID = &tid
			targetPersona = target.PersonaName
			targetConf = target.ConfidencePct
			if len(target.Assumptions) > 0 {
				weakPoint = target.Assumptions[0]
			} else if target.Summary != "" {
				weakPoint = target.Summary
			}
		}
		stance := fmt.Sprintf("Challenge %s's position: %s", targetPersona, lens.critiqueAngle)
		conf := clampInt(lens.baseConf-3, 40, 88)
		summary := fmt.Sprintf("%s red-teams %s (%d%% confidence): %s.", req.Persona.Name, targetPersona, targetConf, lens.critiqueAngle)
		assumptions := []string{
			fmt.Sprintf("If %q fails in practice, %s's plan has no low-cost recovery path.", weakPoint, targetPersona),
		}
		risks := []string{
			fmt.Sprintf("Adopting %s's recommendation at %d%% confidence risks %s", targetPersona, targetConf, strings.ToLower(lens.primaryRisk)),
			lens.secondaryRisk,
		}
		var md strings.Builder
		fmt.Fprintf(&md, "### Red-Team Critique — %s challenging %s\n\n", req.Persona.Name, targetPersona)
		fmt.Fprintf(&md, "**Targeted Assumption:** %s\n\n", weakPoint)
		fmt.Fprintf(&md, "**Core Objection:** From the %s lens, %s's proposal %s.\n\n", lens.name, targetPersona, lens.critiqueAngle)
		fmt.Fprintf(&md, "**Stress-Test Risk:** %s\n", risks[0])
		return PersonaPromptResponse{
			Stance:        stance,
			ConfidencePct: conf,
			Summary:       summary,
			BodyMarkdown:  md.String(),
			Assumptions:   assumptions,
			Risks:         risks,
			TargetEntryID: targetID,
			TargetPersona: targetPersona,
			ModelUsed:     modelUsed,
		}, nil

	default: // PhaseSynthesize
		avgConf := 65
		if len(req.AllBlindEntries) > 0 {
			sum := 0
			for _, e := range req.AllBlindEntries {
				sum += e.ConfidencePct
			}
			avgConf = clampInt(sum/len(req.AllBlindEntries)-3, 50, 90)
		}
		summary := fmt.Sprintf("Synthesized %d blind position papers and %d red-team critiques for %q.",
			len(req.AllBlindEntries), len(req.AllRedTeamEntries), req.Title)
		return PersonaPromptResponse{
			Stance:        fmt.Sprintf("Proceed with a time-boxed, reversible pilot for %q gated by explicit kill criteria", req.Title),
			ConfidencePct: avgConf,
			Summary:       summary,
			BodyMarkdown:  summary,
			ModelUsed:     modelUsed,
		}, nil
	}
}

func buildSynthesis(
	sess Session,
	profiles []PersonaProfile,
	blindEntries []Entry,
	redTeamEntries []Entry,
	synthResp *PersonaPromptResponse,
) Synthesis {
	// Sort a copy of blind entries by confidence descending to identify lead vs. dissenting views.
	sortedBlind := cloneEntries(blindEntries)
	sort.SliceStable(sortedBlind, func(i, j int) bool {
		if sortedBlind[i].ConfidencePct != sortedBlind[j].ConfidencePct {
			return sortedBlind[i].ConfidencePct > sortedBlind[j].ConfidencePct
		}
		return sortedBlind[i].PersonaName < sortedBlind[j].PersonaName
	})

	sumConf := 0
	for _, e := range blindEntries {
		sumConf += e.ConfidencePct
	}
	avgConf := 65
	if len(blindEntries) > 0 {
		// Apply a slight epistemic humility discount when red-team critiques exist.
		discount := 0
		if len(redTeamEntries) > 0 {
			discount = 3
		}
		avgConf = clampInt(sumConf/len(blindEntries)-discount, 1, 99)
	}

	recommendedBet := ""
	if synthResp != nil && strings.TrimSpace(synthResp.Stance) != "" {
		recommendedBet = strings.TrimSpace(synthResp.Stance)
	} else if len(sortedBlind) > 0 {
		recommendedBet = sortedBlind[0].Stance
	}
	if synthResp != nil && synthResp.ConfidencePct >= 1 && synthResp.ConfidencePct <= 99 {
		avgConf = synthResp.ConfidencePct
	}

	var consensus []string
	if synthResp != nil {
		consensus = cleanStringSlice(synthResp.ConsensusPoints)
	}
	if len(consensus) == 0 {
		consensus = []string{
			fmt.Sprintf("All %d personas independently evaluated %q before cross-examination.", len(blindEntries), sess.Title),
		}
		if len(blindEntries) > 0 {
			consensus = append(consensus, "Reversible staging and explicit observability reduce downside exposure.")
		}
		if len(redTeamEntries) > 0 {
			consensus = append(consensus, fmt.Sprintf("%d adversarial red-team critiques surfaced concrete pre-commit kill criteria.", len(redTeamEntries)))
		}
	}

	var tradeoffs []TradeoffRow
	if synthResp != nil && len(synthResp.TradeoffMatrix) > 0 {
		for _, row := range synthResp.TradeoffMatrix {
			if strings.TrimSpace(row.Option) == "" {
				continue
			}
			tradeoffs = append(tradeoffs, row)
		}
	}
	if len(tradeoffs) == 0 {
		tradeoffs = make([]TradeoffRow, 0, len(sortedBlind))
		for i, e := range sortedBlind {
			downside := "Execution and coordination risk."
			if len(e.Risks) > 0 {
				downside = e.Risks[0]
			}
			upside := e.Summary
			if upside == "" {
				upside = e.Stance
			}
			tradeoffs = append(tradeoffs, TradeoffRow{
				Option:       fmt.Sprintf("%s's proposal: %s", e.PersonaName, e.Stance),
				Upside:       upside,
				Downside:     downside,
				Reversible:   i == 0 || strings.Contains(strings.ToLower(e.Stance), "reversible") || strings.Contains(strings.ToLower(e.Stance), "incremental") || strings.Contains(strings.ToLower(e.Stance), "pilot"),
				TimeToSignal: "2–4 weeks",
			})
		}
	}

	dissent := make([]DissentItem, 0, len(redTeamEntries))
	for _, rt := range redTeamEntries {
		keyRisk := ""
		if len(rt.Risks) > 0 {
			keyRisk = rt.Risks[0]
		}
		dissent = append(dissent, DissentItem{
			PersonaID:     rt.PersonaID,
			PersonaName:   rt.PersonaName,
			PersonaColor:  rt.PersonaColor,
			Stance:        rt.Stance,
			ConfidencePct: rt.ConfidencePct,
			Objection:     rt.Summary,
			KeyRisk:       keyRisk,
		})
	}
	if len(dissent) == 0 && len(sortedBlind) > 1 {
		last := sortedBlind[len(sortedBlind)-1]
		keyRisk := ""
		if len(last.Risks) > 0 {
			keyRisk = last.Risks[0]
		}
		dissent = append(dissent, DissentItem{
			PersonaID:     last.PersonaID,
			PersonaName:   last.PersonaName,
			PersonaColor:  last.PersonaColor,
			Stance:        last.Stance,
			ConfidencePct: last.ConfidencePct,
			Objection:     last.Summary,
			KeyRisk:       keyRisk,
		})
	}

	var killCriteria []string
	if synthResp != nil {
		killCriteria = cleanStringSlice(synthResp.SuggestedKillCriteria)
	}
	if len(killCriteria) == 0 {
		killCriteria = []string{}
		seenKill := map[string]bool{}
		for _, rt := range redTeamEntries {
			for _, r := range rt.Risks {
				if r != "" && !seenKill[r] && len(killCriteria) < 4 {
					seenKill[r] = true
					killCriteria = append(killCriteria, "Abort or roll back if: "+r)
				}
			}
		}
		if len(killCriteria) == 0 {
			for _, b := range blindEntries {
				for _, r := range b.Risks {
					if r != "" && !seenKill[r] && len(killCriteria) < 3 {
						seenKill[r] = true
						killCriteria = append(killCriteria, "Abort or roll back if: "+r)
					}
				}
			}
		}
	}

	var md strings.Builder
	fmt.Fprintf(&md, "## War Room Synthesis — %s\n\n", sess.Title)
	fmt.Fprintf(&md, "**Recommended Bet (%d%% confidence):** %s\n\n", avgConf, recommendedBet)
	if synthResp != nil && strings.TrimSpace(synthResp.BodyMarkdown) != "" {
		fmt.Fprintf(&md, "%s\n\n", strings.TrimSpace(synthResp.BodyMarkdown))
	}
	md.WriteString("### Consensus Points\n")
	for _, c := range consensus {
		fmt.Fprintf(&md, "- %s\n", c)
	}
	if len(dissent) > 0 {
		md.WriteString("\n### Dissent Register\n")
		for _, d := range dissent {
			fmt.Fprintf(&md, "- **%s (%d%%):** %s\n", d.PersonaName, d.ConfidencePct, d.Objection)
		}
	}
	if len(killCriteria) > 0 {
		md.WriteString("\n### Suggested Kill Criteria\n")
		for _, k := range killCriteria {
			fmt.Fprintf(&md, "- %s\n", k)
		}
	}

	return Synthesis{
		RecommendedBet:           recommendedBet,
		RecommendedConfidencePct: avgConf,
		ConsensusPoints:          consensus,
		TradeoffMatrix:           tradeoffs,
		DissentRegister:          dissent,
		SuggestedKillCriteria:    killCriteria,
		SummaryMarkdown:          md.String(),
	}
}

// --- Small Utility Helpers ---

func gradeBrier(brier float64) string {
	switch {
	case brier <= 0.10:
		return "Oracle"
	case brier <= 0.18:
		return "Well-Calibrated"
	case brier <= 0.25:
		return "Fair"
	default:
		return "Overconfident"
	}
}

func dedupeUUIDs(in []uuid.UUID) []uuid.UUID {
	if len(in) == 0 {
		return []uuid.UUID{}
	}
	out := make([]uuid.UUID, 0, len(in))
	seen := make(map[uuid.UUID]struct{}, len(in))
	for _, id := range in {
		if id == uuid.Nil {
			continue
		}
		if _, ok := seen[id]; ok {
			continue
		}
		seen[id] = struct{}{}
		out = append(out, id)
	}
	return out
}

func cleanStringSlice(in []string) []string {
	if len(in) == 0 {
		return []string{}
	}
	out := make([]string, 0, len(in))
	for _, s := range in {
		if t := strings.TrimSpace(s); t != "" {
			out = append(out, t)
		}
	}
	return out
}

func cloneEntry(e Entry) Entry {
	cp := e
	if e.PersonaID != nil {
		id := *e.PersonaID
		cp.PersonaID = &id
	}
	if e.TargetEntryID != nil {
		id := *e.TargetEntryID
		cp.TargetEntryID = &id
	}
	cp.Assumptions = append([]string{}, e.Assumptions...)
	cp.Risks = append([]string{}, e.Risks...)
	return cp
}

func cloneEntries(in []Entry) []Entry {
	out := make([]Entry, len(in))
	for i, e := range in {
		out[i] = cloneEntry(e)
	}
	return out
}

var nonSlugChars = regexp.MustCompile(`[^a-z0-9]+`)

func slugify(s string) string {
	s = strings.ToLower(strings.TrimSpace(s))
	s = nonSlugChars.ReplaceAllString(s, "-")
	s = strings.Trim(s, "-")
	if s == "" {
		return "decision"
	}
	if len(s) > 80 {
		s = strings.TrimRight(s[:80], "-")
	}
	return s
}

func containsAny(s string, subs ...string) bool {
	for _, sub := range subs {
		if strings.Contains(s, sub) {
			return true
		}
	}
	return false
}

func clampInt(v, lo, hi int) int {
	if v < lo {
		return lo
	}
	if v > hi {
		return hi
	}
	return v
}

func round2(v float64) float64 {
	return math.Round(v*100) / 100
}

func round4(v float64) float64 {
	return math.Round(v*10000) / 10000
}
