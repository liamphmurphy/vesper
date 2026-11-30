package httpapi

import (
	"bytes"
	"encoding/csv"
	"encoding/json"
	"errors"
	"fmt"
	"net/http"
	"strconv"
	"strings"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/dbstudio"
	"github.com/liamphmurphy/vesper/server/internal/secrets"
	"github.com/liamphmurphy/vesper/server/internal/sheets"
)

func (s *Server) dbStudioService() *dbstudio.Service {
	var box *secrets.Box
	if s.Secrets != nil {
		box = s.Secrets.Box
	}
	return &dbstudio.Service{
		Pool:    s.Pool,
		Secrets: box,
	}
}

func (s *Server) dbStudioRoutes(mux *http.ServeMux) {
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

	// 1. List unified DB Studio connections (builtin Vesper Postgres + Custom App SQLite + saved)
	handle("GET /api/v1/db-studio/connections", http.StatusOK, func(r *http.Request) (any, error) {
		u, _, ws := me(r.Context())
		conns, err := s.dbStudioService().ListConnections(r.Context(), ws, u.ID)
		if err != nil {
			return nil, err
		}
		return map[string]any{"connections": conns}, nil
	})

	// 2. Create saved Postgres (encrypted via secrets.Box) or SQLite connection
	handle("POST /api/v1/db-studio/connections", http.StatusCreated, func(r *http.Request) (any, error) {
		u, _, ws := me(r.Context())
		var body dbstudio.CreateConnectionInput
		if err := json.NewDecoder(http.MaxBytesReader(nil, r.Body, 512<<10)).Decode(&body); err != nil {
			return nil, apperr.Invalid("body", "invalid JSON")
		}
		return s.dbStudioService().CreateConnection(r.Context(), ws, u.ID, body)
	})

	// 3. Delete saved connection
	handle("DELETE /api/v1/db-studio/connections/{id}", http.StatusNoContent, func(r *http.Request) (any, error) {
		u, _, ws := me(r.Context())
		id, err := uuid.Parse(r.PathValue("id"))
		if err != nil {
			return nil, apperr.Invalid("id", "must be a saved connection UUID")
		}
		return nil, s.dbStudioService().DeleteConnection(r.Context(), ws, u.ID, id)
	})

	// 4. Test connectivity & latency
	handle("POST /api/v1/db-studio/connections/{id}/test", http.StatusOK, func(r *http.Request) (any, error) {
		u, _, ws := me(r.Context())
		connID := strings.TrimSpace(r.PathValue("id"))
		return s.dbStudioService().TestConnection(r.Context(), ws, u.ID, connID)
	})

	// 5. Inspect live schema, foreign key ERD graph, indexes, and compact DDL
	handle("GET /api/v1/db-studio/connections/{id}/schema", http.StatusOK, func(r *http.Request) (any, error) {
		u, _, ws := me(r.Context())
		connID := strings.TrimSpace(r.PathValue("id"))
		return s.dbStudioService().InspectSchema(r.Context(), ws, u.ID, connID)
	})

	// 6. Paginated table data browser (strict schema-validated identifier quoting)
	handle("GET /api/v1/db-studio/connections/{id}/tables/{schema}/{table}/rows", http.StatusOK, func(r *http.Request) (any, error) {
		u, _, ws := me(r.Context())
		connID := strings.TrimSpace(r.PathValue("id"))
		schemaName := strings.TrimSpace(r.PathValue("schema"))
		tableName := strings.TrimSpace(r.PathValue("table"))
		q := r.URL.Query()
		limit, _ := strconv.Atoi(q.Get("limit"))
		offset, _ := strconv.Atoi(q.Get("offset"))
		return s.dbStudioService().BrowseTable(
			r.Context(), ws, u.ID, connID, schemaName, tableName,
			limit, offset, q.Get("sort_col"), q.Get("sort_dir"),
		)
	})

	// 7. Execute SQL query (read-only by default, optional opt-in transaction write for non-forced connections)
	handle("POST /api/v1/db-studio/connections/{id}/query", http.StatusOK, func(r *http.Request) (any, error) {
		u, _, ws := me(r.Context())
		connID := strings.TrimSpace(r.PathValue("id"))
		var body struct {
			SQL       string `json:"sql"`
			ReadOnly  *bool  `json:"read_only,omitempty"`
			MaxRows   int    `json:"max_rows,omitempty"`
			TimeoutMS int    `json:"timeout_ms,omitempty"`
		}
		if err := json.NewDecoder(http.MaxBytesReader(nil, r.Body, 2<<20)).Decode(&body); err != nil {
			return nil, apperr.Invalid("body", "invalid JSON")
		}
		readOnly := true
		if body.ReadOnly != nil {
			readOnly = *body.ReadOnly
		}
		return s.dbStudioService().RunQuery(r.Context(), ws, u.ID, connID, dbstudio.QueryRequest{
			SQL:       body.SQL,
			ReadOnly:  readOnly,
			MaxRows:   body.MaxRows,
			TimeoutMS: body.TimeoutMS,
		})
	})

	// 8. Visual EXPLAIN ANALYZE / EXPLAIN QUERY PLAN tree
	handle("POST /api/v1/db-studio/connections/{id}/explain", http.StatusOK, func(r *http.Request) (any, error) {
		u, _, ws := me(r.Context())
		connID := strings.TrimSpace(r.PathValue("id"))
		var body struct {
			SQL     string `json:"sql"`
			Analyze *bool  `json:"analyze,omitempty"`
		}
		if err := json.NewDecoder(http.MaxBytesReader(nil, r.Body, 2<<20)).Decode(&body); err != nil {
			return nil, apperr.Invalid("body", "invalid JSON")
		}
		analyze := true
		if body.Analyze != nil {
			analyze = *body.Analyze
		}
		return s.dbStudioService().ExplainQuery(r.Context(), ws, u.ID, connID, body.SQL, analyze)
	})

	// 9. Export SQL query results directly into a new Native Sheets workbook
	handle("POST /api/v1/db-studio/connections/{id}/export-sheet", http.StatusCreated, func(r *http.Request) (any, error) {
		u, _, ws := me(r.Context())
		connID := strings.TrimSpace(r.PathValue("id"))
		var body struct {
			Title   string   `json:"title,omitempty"`
			SQL     string   `json:"sql,omitempty"`
			Columns []string `json:"columns,omitempty"`
			Rows    [][]any  `json:"rows,omitempty"`
		}
		if err := json.NewDecoder(http.MaxBytesReader(nil, r.Body, 4<<20)).Decode(&body); err != nil {
			return nil, apperr.Invalid("body", "invalid JSON")
		}
		cols := body.Columns
		rows := body.Rows
		if len(cols) == 0 && strings.TrimSpace(body.SQL) != "" {
			res, err := s.dbStudioService().RunQuery(r.Context(), ws, u.ID, connID, dbstudio.QueryRequest{
				SQL:           body.SQL,
				ReadOnly:      true,
				ForceReadOnly: true,
				MaxRows:       1000,
			})
			if err != nil {
				return nil, err
			}
			cols = res.Columns
			rows = res.Rows
		}
		if len(cols) == 0 {
			return nil, apperr.Invalid("sql", "provide sql or non-empty columns/rows to export")
		}
		title := strings.TrimSpace(body.Title)
		if title == "" {
			title = "SQL Export (" + connID + ")"
		}
		var csvBuf bytes.Buffer
		cw := csv.NewWriter(&csvBuf)
		_ = cw.Write(cols)
		for _, row := range rows {
			rec := make([]string, len(cols))
			for i := range cols {
				if i < len(row) && row[i] != nil {
					rec[i] = fmt.Sprint(row[i])
				}
			}
			_ = cw.Write(rec)
		}
		cw.Flush()

		sheetSvc := s.sheetsService()
		wb, err := sheetSvc.CreateWorkbook(r.Context(), ws, u.ID, sheets.CreateWorkbookInput{
			Title:       title,
			Description: "Exported from Native Database Studio (" + connID + ")",
		})
		if err != nil {
			return nil, err
		}
		sheetName := "Sheet1"
		if len(wb.Workbook.Sheets) > 0 && wb.Workbook.Sheets[0].Name != "" {
			sheetName = wb.Workbook.Sheets[0].Name
		}
		_, err = sheetSvc.MutateWorkbook(r.Context(), ws, u.ID, wb.Workbook.ID, sheets.MutateWorkbookInput{
			BaseVersion: wb.Workbook.Version,
			Ops: []sheets.SheetOp{{
				Op:    "import_csv",
				Sheet: sheetName,
				CSV:   csvBuf.String(),
			}},
		})
		if err != nil {
			return nil, err
		}
		return map[string]any{
			"workbook_id": wb.Workbook.ID,
			"title":       wb.Workbook.Title,
			"row_count":   len(rows),
			"href":        "/sheets/" + wb.Workbook.ID.String(),
		}, nil
	})

	// 10. Saved Queries CRUD
	handle("GET /api/v1/db-studio/queries", http.StatusOK, func(r *http.Request) (any, error) {
		u, _, ws := me(r.Context())
		connKey := strings.TrimSpace(r.URL.Query().Get("connection_key"))
		queries, err := s.dbStudioService().ListSavedQueries(r.Context(), ws, u.ID, connKey)
		if err != nil {
			return nil, err
		}
		return map[string]any{"queries": queries}, nil
	})

	handle("POST /api/v1/db-studio/queries", http.StatusCreated, func(r *http.Request) (any, error) {
		u, _, ws := me(r.Context())
		var body dbstudio.SaveQueryInput
		if err := json.NewDecoder(http.MaxBytesReader(nil, r.Body, 1<<20)).Decode(&body); err != nil {
			return nil, apperr.Invalid("body", "invalid JSON")
		}
		return s.dbStudioService().SaveQuery(r.Context(), ws, u.ID, body)
	})

	handle("DELETE /api/v1/db-studio/queries/{id}", http.StatusNoContent, func(r *http.Request) (any, error) {
		u, _, ws := me(r.Context())
		id, err := uuid.Parse(r.PathValue("id"))
		if err != nil {
			return nil, apperr.Invalid("id", "must be a UUID")
		}
		return nil, s.dbStudioService().DeleteSavedQuery(r.Context(), ws, u.ID, id)
	})
}
