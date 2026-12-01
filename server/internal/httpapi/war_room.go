package httpapi

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"net/http"
	"strings"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/localmodel"
	"github.com/liamphmurphy/vesper/server/internal/warroom"
)

func (s *Server) warRoomService() *warroom.Service {
	svc := &warroom.Service{
		Pool:      s.Pool,
		Artifacts: s.Artifacts,
		Calendar:  s.calendarService(),
	}
	lm := s.localModelsService()
	svc.Runner = func(ctx context.Context, req warroom.PersonaPromptRequest) (warroom.PersonaPromptResponse, error) {
		modelSpec := strings.TrimSpace(req.Persona.Model)
		if !strings.HasPrefix(strings.ToLower(modelSpec), "local:") {
			return warroom.DefaultPersonaRunner(ctx, req)
		}
		prov, modelName, apiKey, err := lm.ResolveLocalModel(ctx, req.WorkspaceID, modelSpec)
		if err != nil {
			return warroom.DefaultPersonaRunner(ctx, req)
		}
		sysPrompt := fmt.Sprintf(
			"You are %s (%s). %s\nReturn ONLY valid JSON with keys: stance (string), confidence_pct (int 1-99), summary (string), body_markdown (string), assumptions (array of strings), risks (array of strings), target_persona (string, optional).",
			req.Persona.Name, req.Persona.Role, req.Persona.Instructions,
		)
		var userPrompt strings.Builder
		fmt.Fprintf(&userPrompt, "Phase: %s\nDecision: %s\nQuestion: %s\n", req.Phase, req.Title, req.Prompt)
		if strings.TrimSpace(req.ContextSummary) != "" {
			fmt.Fprintf(&userPrompt, "Context: %s\n", req.ContextSummary)
		}
		if req.Phase == warroom.PhaseRedTeam && len(req.SiblingEntries) > 0 {
			userPrompt.WriteString("\nSibling blind position papers to red-team (attack weakest assumptions):\n")
			for _, e := range req.SiblingEntries {
				fmt.Fprintf(&userPrompt, "- %s (%s, %d%%): %s\n  Assumptions: %s\n  Risks: %s\n",
					e.PersonaName, e.Stance, e.ConfidencePct, e.Summary,
					strings.Join(e.Assumptions, "; "), strings.Join(e.Risks, "; "))
			}
		}
		res, err := localmodel.NewClient(nil).ChatCompletionStream(ctx, localmodel.ChatCompletionRequest{
			BaseURL: prov.BaseURL,
			APIKey:  apiKey,
			Model:   modelName,
			Messages: []localmodel.ChatMessage{
				{Role: "system", Content: sysPrompt},
				{Role: "user", Content: userPrompt.String()},
			},
		}, nil)
		if err != nil {
			return warroom.DefaultPersonaRunner(ctx, req)
		}
		raw := strings.TrimSpace(res.Content)
		if start := strings.Index(raw, "{"); start >= 0 {
			if end := strings.LastIndex(raw, "}"); end > start {
				raw = raw[start : end+1]
			}
		}
		var parsed warroom.PersonaPromptResponse
		if err := json.Unmarshal([]byte(raw), &parsed); err != nil || strings.TrimSpace(parsed.Summary) == "" {
			return warroom.DefaultPersonaRunner(ctx, req)
		}
		parsed.ModelUsed = modelSpec
		if req.Phase == warroom.PhaseRedTeam && len(req.SiblingEntries) > 0 && parsed.TargetEntryID == nil {
			target := req.SiblingEntries[0]
			for _, sib := range req.SiblingEntries {
				if strings.EqualFold(strings.TrimSpace(parsed.TargetPersona), sib.PersonaName) {
					target = sib
					break
				}
			}
			id := target.ID
			parsed.TargetEntryID = &id
			parsed.TargetPersona = target.PersonaName
		}
		return parsed, nil
	}
	svc.PanelSuggester = func(ctx context.Context, ws, userID uuid.UUID, in warroom.SuggestPanelInput) ([]warroom.PersonaProfile, string, error) {
		modelSpec := strings.TrimSpace(in.Model)
		if !strings.HasPrefix(strings.ToLower(modelSpec), "local:") {
			return nil, "", errors.New("no local model selected")
		}
		prov, modelName, apiKey, err := lm.ResolveLocalModel(ctx, ws, modelSpec)
		if err != nil {
			return nil, "", err
		}
		sysPrompt := fmt.Sprintf(
			"Design a panel of %d distinct, orthogonally-incentivized temporary personas to debate a decision in a blind war room. "+
				"Avoid overlapping generic experts; give each persona a sharp, distinct lens and clear adversarial priorities.\n"+
				"Return ONLY valid JSON with shape: {\"personas\":[{\"name\":\"...\",\"role\":\"...\",\"instructions\":\"...\"}]}.",
			in.Count,
		)
		var userPrompt strings.Builder
		fmt.Fprintf(&userPrompt, "Decision: %s\nQuestion: %s\n", in.Title, in.Prompt)
		if in.ContextSummary != "" {
			fmt.Fprintf(&userPrompt, "Context: %s\n", in.ContextSummary)
		}
		if in.Preset != "" {
			fmt.Fprintf(&userPrompt, "Panel preset: %s\n", in.Preset)
		}
		res, err := localmodel.NewClient(nil).ChatCompletionStream(ctx, localmodel.ChatCompletionRequest{
			BaseURL: prov.BaseURL,
			APIKey:  apiKey,
			Model:   modelName,
			Messages: []localmodel.ChatMessage{
				{Role: "system", Content: sysPrompt},
				{Role: "user", Content: userPrompt.String()},
			},
		}, nil)
		if err != nil {
			return nil, "", err
		}
		raw := strings.TrimSpace(res.Content)
		if start := strings.Index(raw, "{"); start >= 0 {
			if end := strings.LastIndex(raw, "}"); end > start {
				raw = raw[start : end+1]
			}
		}
		var parsed struct {
			Personas []struct {
				Name         string `json:"name"`
				Role         string `json:"role"`
				Instructions string `json:"instructions"`
			} `json:"personas"`
		}
		if err := json.Unmarshal([]byte(raw), &parsed); err != nil || len(parsed.Personas) < warroom.MinPersonas {
			return nil, "", errors.New("invalid panel JSON")
		}
		out := make([]warroom.PersonaProfile, 0, len(parsed.Personas))
		for _, p := range parsed.Personas {
			name := strings.TrimSpace(p.Name)
			if name == "" {
				continue
			}
			out = append(out, warroom.PersonaProfile{
				ID:           uuid.New(),
				Name:         name,
				Role:         strings.TrimSpace(p.Role),
				Instructions: strings.TrimSpace(p.Instructions),
				Model:        modelSpec,
				Ephemeral:    true,
			})
		}
		if len(out) < warroom.MinPersonas {
			return nil, "", errors.New("too few valid personas returned")
		}
		return out, "llm", nil
	}
	return svc
}

func (s *Server) publishWarRoomEvent(payload map[string]any) {
	if s.Events == nil {
		return
	}
	payload["type"] = "war_room.updated"
	s.Events.Publish(payload)
}

func (s *Server) warRoomRoutes(mux *http.ServeMux) {
	writeJSONStatus := func(w http.ResponseWriter, status int, v any) {
		w.Header().Set("Content-Type", "application/json")
		w.Header().Set("Cache-Control", "no-store")
		w.WriteHeader(status)
		_ = json.NewEncoder(w).Encode(v)
	}
	handle := func(pattern string, status int, fn func(*http.Request) (any, error)) {
		mux.HandleFunc(pattern, func(w http.ResponseWriter, r *http.Request) {
			res, err := fn(r)
			if err != nil {
				if errors.Is(err, pgx.ErrNoRows) {
					err = apperr.ErrNotFound
				}
				s.responseError(w, r, err)
				return
			}
			if status == http.StatusNoContent {
				w.Header().Set("Cache-Control", "no-store")
				w.WriteHeader(http.StatusNoContent)
				return
			}
			writeJSONStatus(w, status, res)
		})
	}

	// 1. List War Room sessions
	handle("GET /api/v1/war-room/sessions", http.StatusOK, func(r *http.Request) (any, error) {
		u, _, ws := me(r.Context())
		sessions, err := s.warRoomService().ListSessions(r.Context(), ws, u.ID, 100)
		if err != nil {
			return nil, err
		}
		return map[string]any{"sessions": sessions}, nil
	})

	// 2. Create War Room session (and optionally auto-run full 3-phase blind deliberation)
	handle("POST /api/v1/war-room/sessions", http.StatusCreated, func(r *http.Request) (any, error) {
		u, _, ws := me(r.Context())
		var body struct {
			warroom.CreateSessionInput
			AutoRun *bool `json:"auto_run,omitempty"`
		}
		if err := json.NewDecoder(http.MaxBytesReader(nil, r.Body, 2<<20)).Decode(&body); err != nil {
			return nil, apperr.Invalid("body", "invalid JSON")
		}
		svc := s.warRoomService()
		sess, err := svc.CreateSession(r.Context(), ws, u.ID, body.CreateSessionInput)
		if err != nil {
			return nil, err
		}
		autoRun := true
		if body.AutoRun != nil {
			autoRun = *body.AutoRun
		}
		var detail warroom.SessionDetail
		if autoRun {
			detail, err = svc.RunDeliberation(r.Context(), ws, u.ID, sess.ID, warroom.PhaseAll)
			if err != nil {
				return nil, err
			}
		} else {
			detail, err = svc.GetSession(r.Context(), ws, u.ID, sess.ID)
			if err != nil {
				return nil, err
			}
		}
		s.publishWarRoomEvent(map[string]any{"session_id": sess.ID.String(), "status": detail.Session.Status})
		return detail, nil
	})

	// 3. Get War Room session detail
	handle("GET /api/v1/war-room/sessions/{id}", http.StatusOK, func(r *http.Request) (any, error) {
		u, _, ws := me(r.Context())
		id, err := uuid.Parse(r.PathValue("id"))
		if err != nil {
			return nil, apperr.Invalid("id", "must be a UUID")
		}
		return s.warRoomService().GetSession(r.Context(), ws, u.ID, id)
	})

	// 4. Delete War Room session
	handle("DELETE /api/v1/war-room/sessions/{id}", http.StatusNoContent, func(r *http.Request) (any, error) {
		u, _, ws := me(r.Context())
		id, err := uuid.Parse(r.PathValue("id"))
		if err != nil {
			return nil, apperr.Invalid("id", "must be a UUID")
		}
		if err := s.warRoomService().DeleteSession(r.Context(), ws, u.ID, id); err != nil {
			return nil, err
		}
		s.publishWarRoomEvent(map[string]any{"session_id": id.String(), "deleted": true})
		return nil, nil
	})

	// 5. Run or re-run deliberation phases on a War Room session
	handle("POST /api/v1/war-room/sessions/{id}/run", http.StatusOK, func(r *http.Request) (any, error) {
		u, _, ws := me(r.Context())
		id, err := uuid.Parse(r.PathValue("id"))
		if err != nil {
			return nil, apperr.Invalid("id", "must be a UUID")
		}
		var body struct {
			Phase string `json:"phase,omitempty"`
		}
		if r.Body != nil {
			_ = json.NewDecoder(http.MaxBytesReader(nil, r.Body, 256<<10)).Decode(&body)
		}
		detail, err := s.warRoomService().RunDeliberation(r.Context(), ws, u.ID, id, body.Phase)
		if err != nil {
			return nil, err
		}
		s.publishWarRoomEvent(map[string]any{"session_id": id.String(), "status": detail.Session.Status})
		return detail, nil
	})

	// 6. Commit a War Room deliberation into the Calibrated Decision Ledger (+ Knowledge note + Reminder)
	handle("POST /api/v1/war-room/sessions/{id}/commit", http.StatusCreated, func(r *http.Request) (any, error) {
		u, _, ws := me(r.Context())
		id, err := uuid.Parse(r.PathValue("id"))
		if err != nil {
			return nil, apperr.Invalid("id", "must be a UUID")
		}
		var body warroom.CommitDecisionInput
		if err := json.NewDecoder(http.MaxBytesReader(nil, r.Body, 2<<20)).Decode(&body); err != nil {
			return nil, apperr.Invalid("body", "invalid JSON")
		}
		entry, err := s.warRoomService().CommitDecision(r.Context(), ws, u.ID, &id, body)
		if err != nil {
			return nil, err
		}
		s.publishWarRoomEvent(map[string]any{"session_id": id.String(), "decision_id": entry.ID.String()})
		return entry, nil
	})

	// 7. List Calibrated Decision Ledger entries
	handle("GET /api/v1/war-room/decisions", http.StatusOK, func(r *http.Request) (any, error) {
		u, _, ws := me(r.Context())
		status := strings.TrimSpace(r.URL.Query().Get("status"))
		decisions, err := s.warRoomService().ListDecisions(r.Context(), ws, u.ID, status)
		if err != nil {
			return nil, err
		}
		return map[string]any{"decisions": decisions}, nil
	})

	// 8. Commit a standalone Decision Ledger entry
	handle("POST /api/v1/war-room/decisions", http.StatusCreated, func(r *http.Request) (any, error) {
		u, _, ws := me(r.Context())
		var body struct {
			warroom.CommitDecisionInput
			WarRoomSessionID *uuid.UUID `json:"war_room_session_id,omitempty"`
		}
		if err := json.NewDecoder(http.MaxBytesReader(nil, r.Body, 2<<20)).Decode(&body); err != nil {
			return nil, apperr.Invalid("body", "invalid JSON")
		}
		entry, err := s.warRoomService().CommitDecision(r.Context(), ws, u.ID, body.WarRoomSessionID, body.CommitDecisionInput)
		if err != nil {
			return nil, err
		}
		s.publishWarRoomEvent(map[string]any{"decision_id": entry.ID.String()})
		return entry, nil
	})

	// 9. List due decision outcome reviews
	handle("GET /api/v1/war-room/decisions/due", http.StatusOK, func(r *http.Request) (any, error) {
		u, _, ws := me(r.Context())
		decisions, err := s.warRoomService().ListDueDecisions(r.Context(), ws, u.ID)
		if err != nil {
			return nil, err
		}
		return map[string]any{"decisions": decisions}, nil
	})

	// 10. Record outcome on a Decision Ledger entry
	handle("POST /api/v1/war-room/decisions/{id}/outcome", http.StatusOK, func(r *http.Request) (any, error) {
		u, _, ws := me(r.Context())
		id, err := uuid.Parse(r.PathValue("id"))
		if err != nil {
			return nil, apperr.Invalid("id", "must be a UUID")
		}
		var body warroom.RecordOutcomeInput
		if err := json.NewDecoder(http.MaxBytesReader(nil, r.Body, 1<<20)).Decode(&body); err != nil {
			return nil, apperr.Invalid("body", "invalid JSON")
		}
		entry, err := s.warRoomService().RecordOutcome(r.Context(), ws, u.ID, id, body)
		if err != nil {
			return nil, err
		}
		s.publishWarRoomEvent(map[string]any{"decision_id": entry.ID.String(), "outcome": entry.Outcome})
		return entry, nil
	})

	// 11. Calibration stats (Brier score, calibration buckets, persona prescience leaderboard)
	handle("GET /api/v1/war-room/calibration", http.StatusOK, func(r *http.Request) (any, error) {
		u, _, ws := me(r.Context())
		return s.warRoomService().GetCalibrationStats(r.Context(), ws, u.ID)
	})

	// 12. Suggest a temporary (ephemeral) persona panel tailored to a decision prompt
	handle("POST /api/v1/war-room/suggest-panel", http.StatusOK, func(r *http.Request) (any, error) {
		u, _, ws := me(r.Context())
		var body warroom.SuggestPanelInput
		if err := json.NewDecoder(http.MaxBytesReader(nil, r.Body, 1<<20)).Decode(&body); err != nil {
			return nil, apperr.Invalid("body", "invalid JSON")
		}
		return s.warRoomService().SuggestPanel(r.Context(), ws, u.ID, body)
	})
}
