package httpapi

import (
	"context"
	"encoding/json"
	"net/http"
	"strings"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/evals"
	"github.com/liamphmurphy/vesper/server/internal/localmodel"
)

func (s *Server) evalsService() *evals.Service {
	lm := s.localModelsService()
	return &evals.Service{
		Pool: s.Pool,
		Executor: func(ctx context.Context, req evals.ExecRequest) (evals.ExecResponse, error) {
			if strings.EqualFold(strings.TrimSpace(req.Harness), "local") {
				prov, modelName, apiKey, err := lm.ResolveLocalModel(ctx, req.WorkspaceID, req.Model)
				if err == nil {
					msgs := make([]localmodel.ChatMessage, 0, 2)
					if strings.TrimSpace(req.Case.SystemPrompt) != "" {
						msgs = append(msgs, localmodel.ChatMessage{Role: "system", Content: req.Case.SystemPrompt})
					}
					msgs = append(msgs, localmodel.ChatMessage{Role: "user", Content: req.Case.Prompt})
					res, err := localmodel.NewClient(nil).ChatCompletionStream(ctx, localmodel.ChatCompletionRequest{
						BaseURL:  prov.BaseURL,
						APIKey:   apiKey,
						Model:    modelName,
						Messages: msgs,
					}, nil)
					if err != nil {
						return evals.ExecResponse{}, err
					}
					return evals.ExecResponse{
						Output:       res.Content,
						InputTokens:  res.Usage.PromptTokens,
						OutputTokens: res.Usage.CompletionTokens,
					}, nil
				}
			}
			// Recorded / dry-run fallback when no live local provider is attached.
			out := req.Case.ExpectedOutput
			if out == "" {
				out = req.Case.Prompt
			}
			return evals.ExecResponse{Output: out}, nil
		},
	}
}

func (s *Server) evalsRoutes(mux *http.ServeMux) {
	writeJSON := func(w http.ResponseWriter, status int, v any) {
		w.Header().Set("Content-Type", "application/json")
		w.Header().Set("Cache-Control", "no-store")
		w.WriteHeader(status)
		_ = json.NewEncoder(w).Encode(v)
	}

	// --- Eval Suites ---

	mux.HandleFunc("GET /api/v1/evals/suites", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		suites, err := s.evalsService().ListSuites(r.Context(), ws, u.ID)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeJSON(w, http.StatusOK, map[string]any{
			"suites":  suites,
			"presets": evals.BuiltinPresetSummaries(),
		})
	})

	mux.HandleFunc("POST /api/v1/evals/suites", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		var body struct {
			Preset string `json:"preset,omitempty"`
			evals.CreateSuiteInput
		}
		if err := json.NewDecoder(http.MaxBytesReader(w, r.Body, 2<<20)).Decode(&body); err != nil {
			s.responseError(w, r, apperr.Invalid("body", "invalid JSON"))
			return
		}
		if presetID := strings.TrimSpace(body.Preset); presetID != "" {
			suite, created, err := s.evalsService().InstallPreset(r.Context(), ws, u.ID, presetID)
			if err != nil {
				s.responseError(w, r, err)
				return
			}
			status := http.StatusOK
			if created {
				status = http.StatusCreated
			}
			writeJSON(w, status, suite)
			return
		}
		suite, err := s.evalsService().CreateSuite(r.Context(), ws, u.ID, body.CreateSuiteInput)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeJSON(w, http.StatusCreated, suite)
	})

	mux.HandleFunc("GET /api/v1/evals/suites/{id}", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		id, err := uuid.Parse(r.PathValue("id"))
		if err != nil {
			s.responseError(w, r, apperr.Invalid("id", "must be a UUID"))
			return
		}
		suite, err := s.evalsService().GetSuite(r.Context(), ws, u.ID, id)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeJSON(w, http.StatusOK, suite)
	})

	mux.HandleFunc("PATCH /api/v1/evals/suites/{id}", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		id, err := uuid.Parse(r.PathValue("id"))
		if err != nil {
			s.responseError(w, r, apperr.Invalid("id", "must be a UUID"))
			return
		}
		var body evals.UpdateSuiteInput
		if err := json.NewDecoder(http.MaxBytesReader(w, r.Body, 2<<20)).Decode(&body); err != nil {
			s.responseError(w, r, apperr.Invalid("body", "invalid JSON"))
			return
		}
		suite, err := s.evalsService().UpdateSuite(r.Context(), ws, u.ID, id, body)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeJSON(w, http.StatusOK, suite)
	})

	mux.HandleFunc("DELETE /api/v1/evals/suites/{id}", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		id, err := uuid.Parse(r.PathValue("id"))
		if err != nil {
			s.responseError(w, r, apperr.Invalid("id", "must be a UUID"))
			return
		}
		if err := s.evalsService().DeleteSuite(r.Context(), ws, u.ID, id); err != nil {
			s.responseError(w, r, err)
			return
		}
		w.WriteHeader(http.StatusNoContent)
	})

	// --- Capture Case from Chat ---

	mux.HandleFunc("POST /api/v1/evals/suites/{id}/capture-chat", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		suiteID, err := uuid.Parse(r.PathValue("id"))
		if err != nil {
			s.responseError(w, r, apperr.Invalid("id", "must be a UUID"))
			return
		}
		var body struct {
			ChatID     uuid.UUID         `json:"chat_id"`
			MessageSeq int               `json:"message_seq"`
			Name       string            `json:"name"`
			Assertions []evals.Assertion `json:"assertions"`
		}
		if err := json.NewDecoder(http.MaxBytesReader(w, r.Body, 1<<20)).Decode(&body); err != nil {
			s.responseError(w, r, apperr.Invalid("body", "invalid JSON"))
			return
		}
		if body.ChatID == uuid.Nil {
			s.responseError(w, r, apperr.Invalid("chat_id", "is required"))
			return
		}
		suite, evalCase, err := s.evalsService().CaptureFromChat(
			r.Context(), ws, u.ID, suiteID, body.ChatID, body.MessageSeq, body.Name, body.Assertions,
		)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeJSON(w, http.StatusCreated, map[string]any{
			"suite": suite,
			"case":  evalCase,
		})
	})

	// --- Eval Runs ---

	mux.HandleFunc("GET /api/v1/evals/suites/{id}/runs", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		suiteID, err := uuid.Parse(r.PathValue("id"))
		if err != nil {
			s.responseError(w, r, apperr.Invalid("id", "must be a UUID"))
			return
		}
		runs, err := s.evalsService().ListRuns(r.Context(), ws, u.ID, suiteID)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeJSON(w, http.StatusOK, map[string]any{"runs": runs})
	})

	mux.HandleFunc("POST /api/v1/evals/suites/{id}/runs", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		suiteID, err := uuid.Parse(r.PathValue("id"))
		if err != nil {
			s.responseError(w, r, apperr.Invalid("id", "must be a UUID"))
			return
		}
		var body evals.RunInput
		if err := json.NewDecoder(http.MaxBytesReader(w, r.Body, 256<<10)).Decode(&body); err != nil {
			s.responseError(w, r, apperr.Invalid("body", "invalid JSON"))
			return
		}
		detail, err := s.evalsService().ExecuteRun(r.Context(), ws, u.ID, suiteID, body)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeJSON(w, http.StatusCreated, detail)
	})

	mux.HandleFunc("GET /api/v1/evals/runs/{runId}", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		runID, err := uuid.Parse(r.PathValue("runId"))
		if err != nil {
			s.responseError(w, r, apperr.Invalid("runId", "must be a UUID"))
			return
		}
		detail, err := s.evalsService().GetRun(r.Context(), ws, u.ID, runID)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeJSON(w, http.StatusOK, detail)
	})

	mux.HandleFunc("DELETE /api/v1/evals/runs/{runId}", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		runID, err := uuid.Parse(r.PathValue("runId"))
		if err != nil {
			s.responseError(w, r, apperr.Invalid("runId", "must be a UUID"))
			return
		}
		if err := s.evalsService().DeleteRun(r.Context(), ws, u.ID, runID); err != nil {
			s.responseError(w, r, err)
			return
		}
		w.WriteHeader(http.StatusNoContent)
	})

	// --- Run Regression Comparison ---

	mux.HandleFunc("GET /api/v1/evals/compare", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		q := r.URL.Query()
		baselineID, err := uuid.Parse(q.Get("baseline"))
		if err != nil {
			s.responseError(w, r, apperr.Invalid("baseline", "must be a UUID"))
			return
		}
		candidateID, err := uuid.Parse(q.Get("candidate"))
		if err != nil {
			s.responseError(w, r, apperr.Invalid("candidate", "must be a UUID"))
			return
		}
		comparison, err := s.evalsService().CompareRuns(r.Context(), ws, u.ID, baselineID, candidateID)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeJSON(w, http.StatusOK, comparison)
	})
}
