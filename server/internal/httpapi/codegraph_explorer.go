package httpapi

import (
	"encoding/json"
	"errors"
	"net/http"
	"strconv"
	"strings"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/codegraph"
)

func (s *Server) codeGraphExplorer() *codegraph.Explorer {
	s.codeGraphOnce.Do(func() {
		if s.CodeGraph != nil {
			s.codeGraphExp = s.CodeGraph
			return
		}
		s.codeGraphExp = &codegraph.Explorer{Pool: s.Pool}
	})
	return s.codeGraphExp
}

func (s *Server) codeGraphRoutes(mux *http.ServeMux) {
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

	// 1. List available local repositories (workspace auto-detected + user-watched checkouts)
	handle("GET /api/v1/codegraph/repos", http.StatusOK, func(r *http.Request) (any, error) {
		u, _, ws := me(r.Context())
		repos, err := s.codeGraphExplorer().ListRepos(r.Context(), ws, u.ID)
		if err != nil {
			return nil, err
		}
		return map[string]any{"repos": repos}, nil
	})

	// 2. Register a local repository root
	handle("POST /api/v1/codegraph/repos", http.StatusCreated, func(r *http.Request) (any, error) {
		u, _, ws := me(r.Context())
		var body codegraph.AddRepoInput
		if err := json.NewDecoder(http.MaxBytesReader(nil, r.Body, 512<<10)).Decode(&body); err != nil {
			return nil, apperr.Invalid("body", "invalid JSON")
		}
		return s.codeGraphExplorer().AddRepo(r.Context(), ws, u.ID, body)
	})

	// 3. Remove a watched repository
	handle("DELETE /api/v1/codegraph/repos/{id}", http.StatusNoContent, func(r *http.Request) (any, error) {
		u, _, ws := me(r.Context())
		id, err := uuid.Parse(r.PathValue("id"))
		if err != nil {
			return nil, apperr.Invalid("id", "must be a UUID")
		}
		return nil, s.codeGraphExplorer().DeleteRepo(r.Context(), ws, u.ID, id)
	})

	// 4. Interactive Package Dependency & Circular Dependency Graph
	handle("GET /api/v1/codegraph/packages", http.StatusOK, func(r *http.Request) (any, error) {
		u, _, ws := me(r.Context())
		repoKey := strings.TrimSpace(r.URL.Query().Get("repo"))
		prefix := strings.TrimSpace(r.URL.Query().Get("prefix"))
		idx, repo, err := s.codeGraphExplorer().ResolveIndex(r.Context(), ws, u.ID, repoKey)
		if err != nil {
			return nil, err
		}
		graph := idx.PackageGraph(prefix)
		return map[string]any{
			"repo":  repo,
			"graph": graph,
		}, nil
	})

	// 5. Transitive Blast-Radius Analysis (by changed_files, symbol, or live git_base diff)
	handle("POST /api/v1/codegraph/blast-radius", http.StatusOK, func(r *http.Request) (any, error) {
		u, _, ws := me(r.Context())
		var body struct {
			Repo         string   `json:"repo,omitempty"`
			ChangedFiles []string `json:"changed_files,omitempty"`
			Symbol       string   `json:"symbol,omitempty"`
			Container    string   `json:"container,omitempty"`
			GitBase      string   `json:"git_base,omitempty"`
			MaxDepth     int      `json:"max_depth,omitempty"`
		}
		if err := json.NewDecoder(http.MaxBytesReader(nil, r.Body, 1<<20)).Decode(&body); err != nil {
			return nil, apperr.Invalid("body", "invalid JSON")
		}
		idx, repo, err := s.codeGraphExplorer().ResolveIndex(r.Context(), ws, u.ID, body.Repo)
		if err != nil {
			return nil, err
		}
		changed := body.ChangedFiles
		if len(changed) == 0 && strings.TrimSpace(body.Symbol) == "" {
			base := strings.TrimSpace(body.GitBase)
			if base == "" {
				base = repo.DefaultBranch
			}
			gitFiles, gerr := codegraph.GitChangedFiles(r.Context(), repo.LocalPath, base)
			if gerr != nil {
				return nil, gerr
			}
			changed = gitFiles
		}
		res := idx.BlastRadius(codegraph.BlastRadiusRequest{
			ChangedFiles: changed,
			Symbol:       body.Symbol,
			Container:    body.Container,
			MaxDepth:     body.MaxDepth,
		})
		return map[string]any{
			"repo":         repo,
			"blast_radius": res,
		}, nil
	})

	// 6. Dead Exported Symbols Scanner
	handle("GET /api/v1/codegraph/dead-symbols", http.StatusOK, func(r *http.Request) (any, error) {
		u, _, ws := me(r.Context())
		q := r.URL.Query()
		idx, repo, err := s.codeGraphExplorer().ResolveIndex(r.Context(), ws, u.ID, q.Get("repo"))
		if err != nil {
			return nil, err
		}
		limit, _ := strconv.Atoi(q.Get("limit"))
		includeTests := q.Get("include_tests") == "true" || q.Get("include_tests") == "1"
		res := idx.DeadSymbols(codegraph.DeadSymbolsRequest{
			PathPrefix:   q.Get("prefix"),
			Language:     q.Get("language"),
			IncludeTests: includeTests,
			Limit:        limit,
		})
		return map[string]any{
			"repo": repo,
			"dead": res,
		}, nil
	})

	// 7. Structural Symbol Search
	handle("GET /api/v1/codegraph/symbols", http.StatusOK, func(r *http.Request) (any, error) {
		u, _, ws := me(r.Context())
		q := r.URL.Query()
		idx, repo, err := s.codeGraphExplorer().ResolveIndex(r.Context(), ws, u.ID, q.Get("repo"))
		if err != nil {
			return nil, err
		}
		limit, _ := strconv.Atoi(q.Get("limit"))
		exportedOnly := q.Get("exported_only") == "true" || q.Get("exported_only") == "1"
		res := idx.QuerySymbols(codegraph.SymbolsQuery{
			Query:        q.Get("query"),
			Kind:         q.Get("kind"),
			PathPrefix:   q.Get("prefix"),
			ExportedOnly: exportedOnly,
			Limit:        limit,
		})
		return map[string]any{
			"repo":    repo,
			"symbols": res,
		}, nil
	})

	// 8. Symbol Definition + Members + Implementers + File-Grouped Callers Tree
	handle("GET /api/v1/codegraph/definition", http.StatusOK, func(r *http.Request) (any, error) {
		u, _, ws := me(r.Context())
		q := r.URL.Query()
		sym := strings.TrimSpace(q.Get("symbol"))
		if sym == "" {
			return nil, apperr.Invalid("symbol", "is required")
		}
		idx, repo, err := s.codeGraphExplorer().ResolveIndex(r.Context(), ws, u.ID, q.Get("repo"))
		if err != nil {
			return nil, err
		}
		tree := idx.SymbolTree(sym, q.Get("container"), q.Get("path"))
		return map[string]any{
			"repo": repo,
			"tree": tree,
		}, nil
	})
}
