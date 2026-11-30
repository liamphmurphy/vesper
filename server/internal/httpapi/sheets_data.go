package httpapi

import (
	"context"
	"encoding/json"
	"fmt"
	"net/http"
	"strings"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/localmodel"
	"github.com/liamphmurphy/vesper/server/internal/sheets"
)

func (s *Server) sheetsDataService(ws uuid.UUID) *sheets.Service {
	svc := &sheets.Service{
		Pool:       s.Pool,
		Wiki:       s.Wiki,
		HTTPClient: s.httpClient(),
	}
	if s.Pool != nil {
		lmSvc := s.localModelsService()
		svc.LocalCategorizer = func(ctx context.Context, descriptions []string, categories []string) (map[string]string, error) {
			if len(descriptions) == 0 {
				return nil, nil
			}
			prov, modelName, apiKey, err := lmSvc.ResolveLocalModel(ctx, ws, "fast")
			if err != nil {
				return nil, err
			}
			prompt := fmt.Sprintf(
				"Classify each transaction description into one of these categories: %s.\nReturn ONLY a JSON object mapping each exact description string to its chosen category.\nDescriptions:\n%s",
				strings.Join(categories, ", "),
				mustMarshalJSON(descriptions),
			)
			temp := 0.0
			res, err := localmodel.NewClient(nil).ChatCompletionStream(ctx, localmodel.ChatCompletionRequest{
				BaseURL: prov.BaseURL,
				APIKey:  apiKey,
				Model:   modelName,
				Messages: []localmodel.ChatMessage{
					{Role: "system", Content: "You are a strict JSON transaction classifier. Output only a valid JSON object."},
					{Role: "user", Content: prompt},
				},
				Temperature: &temp,
				MaxTokens:   1024,
			}, nil)
			if err != nil {
				return nil, err
			}
			raw := strings.TrimSpace(res.Content)
			if start := strings.Index(raw, "{"); start >= 0 {
				if end := strings.LastIndex(raw, "}"); end > start {
					raw = raw[start : end+1]
				}
			}
			var out map[string]string
			if err := json.Unmarshal([]byte(raw), &out); err != nil {
				return nil, err
			}
			return out, nil
		}
	}
	return svc
}

func mustMarshalJSON(v any) string {
	b, err := json.Marshal(v)
	if err != nil {
		return "[]"
	}
	return string(b)
}

func (s *Server) sheetsDataRoutes(mux *http.ServeMux) {
	writeJSON := func(w http.ResponseWriter, status int, v any) {
		w.Header().Set("Content-Type", "application/json")
		w.Header().Set("Cache-Control", "no-store")
		w.WriteHeader(status)
		_ = json.NewEncoder(w).Encode(v)
	}

	parseUUID := func(w http.ResponseWriter, r *http.Request, name string) (uuid.UUID, bool) {
		id, err := uuid.Parse(r.PathValue(name))
		if err != nil {
			s.responseError(w, r, apperr.Invalid(name, "must be a UUID"))
			return uuid.Nil, false
		}
		return id, true
	}

	// --- Live Knowledge Base Bindings ---

	mux.HandleFunc("GET /api/v1/sheets/{id}/bindings", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		id, ok := parseUUID(w, r, "id")
		if !ok {
			return
		}
		items, err := s.sheetsDataService(ws).ListBaseBindings(r.Context(), ws, u.ID, id)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeJSON(w, http.StatusOK, map[string]any{"bindings": items})
	})

	mux.HandleFunc("POST /api/v1/sheets/{id}/bindings", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		id, ok := parseUUID(w, r, "id")
		if !ok {
			return
		}
		var body sheets.BindBaseInput
		if err := json.NewDecoder(http.MaxBytesReader(w, r.Body, 1<<20)).Decode(&body); err != nil {
			s.responseError(w, r, apperr.Invalid("body", "invalid JSON"))
			return
		}
		res, err := s.sheetsDataService(ws).BindBase(r.Context(), ws, u.ID, id, body)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeJSON(w, http.StatusCreated, res)
	})

	mux.HandleFunc("DELETE /api/v1/sheets/{id}/bindings/{bid}", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		id, ok := parseUUID(w, r, "id")
		if !ok {
			return
		}
		bid, ok := parseUUID(w, r, "bid")
		if !ok {
			return
		}
		if err := s.sheetsDataService(ws).DeleteBaseBinding(r.Context(), ws, u.ID, id, bid); err != nil {
			s.responseError(w, r, err)
			return
		}
		w.WriteHeader(http.StatusNoContent)
	})

	mux.HandleFunc("POST /api/v1/sheets/{id}/bindings/{bid}/sync", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		id, ok := parseUUID(w, r, "id")
		if !ok {
			return
		}
		bid, ok := parseUUID(w, r, "bid")
		if !ok {
			return
		}
		res, err := s.sheetsDataService(ws).SyncBaseBinding(r.Context(), ws, u.ID, id, bid)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeJSON(w, http.StatusOK, res)
	})

	mux.HandleFunc("POST /api/v1/sheets/{id}/bindings/{bid}/push", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		id, ok := parseUUID(w, r, "id")
		if !ok {
			return
		}
		bid, ok := parseUUID(w, r, "bid")
		if !ok {
			return
		}
		var body struct {
			SheetName string                `json:"sheet_name,omitempty"`
			Edits     []sheets.BaseCellEdit `json:"edits"`
		}
		if err := json.NewDecoder(http.MaxBytesReader(w, r.Body, 2<<20)).Decode(&body); err != nil {
			s.responseError(w, r, apperr.Invalid("body", "invalid JSON"))
			return
		}
		svc := s.sheetsDataService(ws)
		sheetName := strings.TrimSpace(body.SheetName)
		if sheetName == "" {
			bindings, err := svc.ListBaseBindings(r.Context(), ws, u.ID, id)
			if err != nil {
				s.responseError(w, r, err)
				return
			}
			for _, b := range bindings {
				if b.ID == bid {
					sheetName = b.SheetName
					break
				}
			}
			if sheetName == "" {
				s.responseError(w, r, apperr.ErrNotFound)
				return
			}
		}
		res, err := svc.PushBaseCellEdits(r.Context(), ws, u.ID, id, sheetName, body.Edits)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeJSON(w, http.StatusOK, res)
	})

	// --- Embedded Knowledge sheet-range Query ---

	mux.HandleFunc("GET /api/v1/sheets/{id}/range", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		id, ok := parseUUID(w, r, "id")
		if !ok {
			return
		}
		q := r.URL.Query()
		res, err := s.sheetsDataService(ws).QuerySheetRange(r.Context(), ws, u.ID, id, q.Get("sheet"), q.Get("range"))
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeJSON(w, http.StatusOK, res)
	})

	// --- Smart File Import (CSV / OFX / QIF / PDF Statement) ---

	mux.HandleFunc("POST /api/v1/sheets/{id}/import-smart", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		id, ok := parseUUID(w, r, "id")
		if !ok {
			return
		}
		var body sheets.ImportSmartFileInput
		if err := json.NewDecoder(http.MaxBytesReader(w, r.Body, 16<<20)).Decode(&body); err != nil {
			s.responseError(w, r, apperr.Invalid("body", "invalid JSON"))
			return
		}
		res, err := s.sheetsDataService(ws).ImportSmartFile(r.Context(), ws, u.ID, id, body)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeJSON(w, http.StatusOK, res)
	})

	// --- Refreshable Data Feeds ---

	mux.HandleFunc("GET /api/v1/sheets/{id}/feeds", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		id, ok := parseUUID(w, r, "id")
		if !ok {
			return
		}
		items, err := s.sheetsDataService(ws).ListFeeds(r.Context(), ws, u.ID, id)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeJSON(w, http.StatusOK, map[string]any{"feeds": items})
	})

	mux.HandleFunc("POST /api/v1/sheets/{id}/feeds", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		id, ok := parseUUID(w, r, "id")
		if !ok {
			return
		}
		var body sheets.CreateFeedInput
		if err := json.NewDecoder(http.MaxBytesReader(w, r.Body, 1<<20)).Decode(&body); err != nil {
			s.responseError(w, r, apperr.Invalid("body", "invalid JSON"))
			return
		}
		feed, err := s.sheetsDataService(ws).CreateFeed(r.Context(), ws, u.ID, id, body)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeJSON(w, http.StatusCreated, feed)
	})

	mux.HandleFunc("PATCH /api/v1/sheets/{id}/feeds/{fid}", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		id, ok := parseUUID(w, r, "id")
		if !ok {
			return
		}
		fid, ok := parseUUID(w, r, "fid")
		if !ok {
			return
		}
		var body sheets.UpdateFeedInput
		if err := json.NewDecoder(http.MaxBytesReader(w, r.Body, 1<<20)).Decode(&body); err != nil {
			s.responseError(w, r, apperr.Invalid("body", "invalid JSON"))
			return
		}
		feed, err := s.sheetsDataService(ws).UpdateFeed(r.Context(), ws, u.ID, id, fid, body)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeJSON(w, http.StatusOK, feed)
	})

	mux.HandleFunc("DELETE /api/v1/sheets/{id}/feeds/{fid}", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		id, ok := parseUUID(w, r, "id")
		if !ok {
			return
		}
		fid, ok := parseUUID(w, r, "fid")
		if !ok {
			return
		}
		if err := s.sheetsDataService(ws).DeleteFeed(r.Context(), ws, u.ID, id, fid); err != nil {
			s.responseError(w, r, err)
			return
		}
		w.WriteHeader(http.StatusNoContent)
	})

	mux.HandleFunc("POST /api/v1/sheets/{id}/feeds/{fid}/run", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		id, ok := parseUUID(w, r, "id")
		if !ok {
			return
		}
		fid, ok := parseUUID(w, r, "fid")
		if !ok {
			return
		}
		res, err := s.sheetsDataService(ws).RunHTTPFeed(r.Context(), ws, u.ID, id, fid)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeJSON(w, http.StatusOK, res)
	})

	// --- Native Charts ---

	mux.HandleFunc("GET /api/v1/sheets/{id}/charts", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		id, ok := parseUUID(w, r, "id")
		if !ok {
			return
		}
		items, err := s.sheetsDataService(ws).ListCharts(r.Context(), ws, u.ID, id)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeJSON(w, http.StatusOK, map[string]any{"charts": items})
	})

	mux.HandleFunc("POST /api/v1/sheets/{id}/charts", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		id, ok := parseUUID(w, r, "id")
		if !ok {
			return
		}
		var body sheets.CreateChartInput
		if err := json.NewDecoder(http.MaxBytesReader(w, r.Body, 1<<20)).Decode(&body); err != nil {
			s.responseError(w, r, apperr.Invalid("body", "invalid JSON"))
			return
		}
		chart, err := s.sheetsDataService(ws).CreateChart(r.Context(), ws, u.ID, id, body)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeJSON(w, http.StatusCreated, chart)
	})

	mux.HandleFunc("PATCH /api/v1/sheets/{id}/charts/{cid}", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		id, ok := parseUUID(w, r, "id")
		if !ok {
			return
		}
		cid, ok := parseUUID(w, r, "cid")
		if !ok {
			return
		}
		var body sheets.UpdateChartInput
		if err := json.NewDecoder(http.MaxBytesReader(w, r.Body, 1<<20)).Decode(&body); err != nil {
			s.responseError(w, r, apperr.Invalid("body", "invalid JSON"))
			return
		}
		chart, err := s.sheetsDataService(ws).UpdateChart(r.Context(), ws, u.ID, id, cid, body)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeJSON(w, http.StatusOK, chart)
	})

	mux.HandleFunc("DELETE /api/v1/sheets/{id}/charts/{cid}", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		id, ok := parseUUID(w, r, "id")
		if !ok {
			return
		}
		cid, ok := parseUUID(w, r, "cid")
		if !ok {
			return
		}
		if err := s.sheetsDataService(ws).DeleteChart(r.Context(), ws, u.ID, id, cid); err != nil {
			s.responseError(w, r, err)
			return
		}
		w.WriteHeader(http.StatusNoContent)
	})

	mux.HandleFunc("GET /api/v1/sheets/{id}/charts/{cid}/data", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		id, ok := parseUUID(w, r, "id")
		if !ok {
			return
		}
		cid, ok := parseUUID(w, r, "cid")
		if !ok {
			return
		}
		data, err := s.sheetsDataService(ws).EvaluateChart(r.Context(), ws, u.ID, id, cid)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeJSON(w, http.StatusOK, data)
	})

	// --- Pivot Summaries ---

	mux.HandleFunc("POST /api/v1/sheets/{id}/pivot", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		id, ok := parseUUID(w, r, "id")
		if !ok {
			return
		}
		var body sheets.PivotQueryInput
		if err := json.NewDecoder(http.MaxBytesReader(w, r.Body, 1<<20)).Decode(&body); err != nil {
			s.responseError(w, r, apperr.Invalid("body", "invalid JSON"))
			return
		}
		res, err := s.sheetsDataService(ws).QueryPivot(r.Context(), ws, u.ID, id, body)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeJSON(w, http.StatusOK, res)
	})
}
