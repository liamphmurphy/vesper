package agentapi

import (
	"context"
	"encoding/json"
	"strings"
	"time"

	"github.com/liamphmurphy/vesper/server/internal/agents"
	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/codegraph"
	"github.com/liamphmurphy/vesper/server/internal/store"
)

const (
	codeGraphPollInterval = 20 * time.Millisecond
	codeGraphPollTimeout  = 30 * time.Second
)

type CodeSymbolsIn struct {
	Query        string `json:"query,omitempty" jsonschema:"Symbol name, qualified Container.Name, camelCase initials, or substring to search for. Omit to list symbols matching the filters."`
	Kind         string `json:"kind,omitempty" jsonschema:"Optional symbol kind filter: func, method, struct, interface, class, enum, actor, protocol, extension, type, const, var, package."`
	Path         string `json:"path,omitempty" jsonschema:"Optional repository-relative path prefix to restrict results (e.g. server/internal/runner)."`
	ExportedOnly bool   `json:"exported_only,omitempty" jsonschema:"Return only exported/public symbols."`
	Limit        int    `json:"limit,omitempty" jsonschema:"Maximum number of results (default 40, max 200)."`
}

type CodeDefinitionIn struct {
	Symbol    string `json:"symbol" jsonschema:"Exact symbol name to look up (e.g. Runner, Execute, AuthService)."`
	Container string `json:"container,omitempty" jsonschema:"Optional enclosing type/container name to narrow methods or members."`
	Path      string `json:"path,omitempty" jsonschema:"Optional file or directory path hint to rank nearby definitions first."`
	Limit     int    `json:"limit,omitempty" jsonschema:"Maximum number of definitions (default 20, max 100)."`
}

type CodeCallersIn struct {
	Symbol    string `json:"symbol" jsonschema:"Symbol name to find call sites, type references, and conformances for."`
	Container string `json:"container,omitempty" jsonschema:"Optional enclosing type/receiver name to rank matching call sites first."`
	Path      string `json:"path,omitempty" jsonschema:"Optional repository-relative path prefix to restrict references."`
	Limit     int    `json:"limit,omitempty" jsonschema:"Maximum number of references (default 60, max 200)."`
}

type CodeGrepIn struct {
	Pattern         string `json:"pattern" jsonschema:"Text or regex pattern to search for across all repository files (code, SQL, YAML, JSON, Markdown, configs)."`
	Literal         bool   `json:"literal,omitempty" jsonschema:"Treat pattern as a fixed literal string instead of a regular expression."`
	CaseInsensitive bool   `json:"case_insensitive,omitempty" jsonschema:"Perform case-insensitive matching."`
	Path            string `json:"path,omitempty" jsonschema:"Optional repository-relative file or directory path prefix to restrict the search."`
	Glob            string `json:"glob,omitempty" jsonschema:"Optional file glob filter (e.g. *.sql, **/*.swift, *.yaml)."`
	IncludeTests    *bool  `json:"include_tests,omitempty" jsonschema:"Include test files (default true; tests rank below production code). Set false to exclude tests."`
	Limit           int    `json:"limit,omitempty" jsonschema:"Maximum number of matched lines returned (default 50, max 200)."`
}

type CodeSearchIn struct {
	Query        string `json:"query" jsonschema:"Natural-language concept or keywords describing what you are looking for (e.g. 'revoke browser cookies on private tabs' or 'worktree merge conflict rollback')."`
	Kind         string `json:"kind,omitempty" jsonschema:"Optional symbol kind filter: func, method, struct, interface, class, enum, actor, protocol, extension, type, const, var."`
	Path         string `json:"path,omitempty" jsonschema:"Optional repository-relative path prefix to restrict results."`
	IncludeTests *bool  `json:"include_tests,omitempty" jsonschema:"Include test files (default true; tests rank below production code). Set false to exclude tests."`
	Limit        int    `json:"limit,omitempty" jsonschema:"Maximum number of ranked symbols returned (default 20, max 100)."`
}

func runCodeGraphTool(ctx context.Context, d Deps, c agents.Caller, toolName, op string, params any) (any, error) {
	if c.RunID == nil {
		return nil, apperr.Conflict("%s requires a running turn", toolName)
	}
	run, err := d.Q.GetRun(ctx, store.GetRunParams{ID: *c.RunID, WorkspaceID: c.Agent.WorkspaceID})
	if err != nil {
		return nil, err
	}
	if run.State != "running" {
		return nil, apperr.Conflict("run is not running")
	}

	rawParams, err := json.Marshal(params)
	if err != nil {
		return nil, err
	}
	row, err := d.Q.CreateCodeGraphQuery(ctx, store.CreateCodeGraphQueryParams{
		RunID:  run.ID,
		Op:     op,
		Params: rawParams,
	})
	if err != nil {
		return nil, err
	}

	pollCtx, cancel := context.WithTimeout(ctx, codeGraphPollTimeout)
	defer cancel()

	t := time.NewTicker(codeGraphPollInterval)
	defer t.Stop()
	for {
		cur, err := d.Q.GetCodeGraphQuery(pollCtx, row.ID)
		if err != nil {
			return nil, err
		}
		switch cur.Status {
		case "completed":
			var out any
			if len(cur.Result) > 0 {
				if err := json.Unmarshal(cur.Result, &out); err != nil {
					return nil, err
				}
			}
			return out, nil
		case "failed", "canceled":
			msg := cur.Error
			if msg == "" {
				msg = "codegraph query " + cur.Status
			}
			return nil, apperr.Conflict("%s %s: %s", toolName, cur.Status, msg)
		}
		select {
		case <-pollCtx.Done():
			return nil, apperr.Conflict("%s timed out waiting for the runner", toolName)
		case <-t.C:
		}
	}
}

func codeSymbolsTool(ctx context.Context, d Deps, c agents.Caller, in CodeSymbolsIn) (any, error) {
	return runCodeGraphTool(ctx, d, c, "code_symbols", "symbols", codegraph.SymbolsQuery{
		Query:        strings.TrimSpace(in.Query),
		Kind:         strings.TrimSpace(in.Kind),
		PathPrefix:   strings.TrimSpace(in.Path),
		ExportedOnly: in.ExportedOnly,
		Limit:        in.Limit,
	})
}

func codeDefinitionTool(ctx context.Context, d Deps, c agents.Caller, in CodeDefinitionIn) (any, error) {
	sym := strings.TrimSpace(in.Symbol)
	if sym == "" {
		return nil, apperr.Invalid("symbol", "symbol is required")
	}
	return runCodeGraphTool(ctx, d, c, "code_definition", "definition", codegraph.DefinitionQuery{
		Symbol:    sym,
		Container: strings.TrimSpace(in.Container),
		PathHint:  strings.TrimSpace(in.Path),
		Limit:     in.Limit,
	})
}

func codeCallersTool(ctx context.Context, d Deps, c agents.Caller, in CodeCallersIn) (any, error) {
	sym := strings.TrimSpace(in.Symbol)
	if sym == "" {
		return nil, apperr.Invalid("symbol", "symbol is required")
	}
	return runCodeGraphTool(ctx, d, c, "code_callers", "callers", codegraph.CallersQuery{
		Symbol:     sym,
		Container:  strings.TrimSpace(in.Container),
		PathPrefix: strings.TrimSpace(in.Path),
		Limit:      in.Limit,
	})
}

func codeGrepTool(ctx context.Context, d Deps, c agents.Caller, in CodeGrepIn) (any, error) {
	pat := in.Pattern
	if strings.TrimSpace(pat) == "" {
		return nil, apperr.Invalid("pattern", "pattern is required")
	}
	return runCodeGraphTool(ctx, d, c, "code_grep", "grep", codegraph.GrepQuery{
		Pattern:         pat,
		Literal:         in.Literal,
		CaseInsensitive: in.CaseInsensitive,
		PathPrefix:      strings.TrimSpace(in.Path),
		Glob:            strings.TrimSpace(in.Glob),
		IncludeTests:    in.IncludeTests,
		Limit:           in.Limit,
	})
}

func codeSearchTool(ctx context.Context, d Deps, c agents.Caller, in CodeSearchIn) (any, error) {
	q := strings.TrimSpace(in.Query)
	if q == "" {
		return nil, apperr.Invalid("query", "query is required")
	}
	return runCodeGraphTool(ctx, d, c, "code_search", "search", codegraph.SearchQuery{
		Query:        q,
		Kind:         strings.TrimSpace(in.Kind),
		PathPrefix:   strings.TrimSpace(in.Path),
		IncludeTests: in.IncludeTests,
		Limit:        in.Limit,
	})
}
