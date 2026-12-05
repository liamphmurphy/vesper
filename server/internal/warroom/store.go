package warroom

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"strings"
	"time"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/artifacts"
)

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
