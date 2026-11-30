package agentapi

import (
	"context"
	"strings"

	"github.com/liamphmurphy/vesper/server/internal/agents"
	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/codegraph"
	"github.com/liamphmurphy/vesper/server/internal/dbstudio"
)

func requireCodeGraphExplorer(d Deps) (*codegraph.Explorer, error) {
	if d.CodeGraph != nil {
		return d.CodeGraph, nil
	}
	if d.Runs != nil && d.Runs.Pool != nil {
		return &codegraph.Explorer{Pool: d.Runs.Pool}, nil
	}
	return nil, apperr.Conflict("CodeGraph Explorer is unavailable")
}

func requireDBStudioService(d Deps) (*dbstudio.Service, error) {
	if d.DBStudio != nil {
		return d.DBStudio, nil
	}
	if d.Runs != nil && d.Runs.Pool != nil {
		return &dbstudio.Service{Pool: d.Runs.Pool}, nil
	}
	return nil, apperr.Conflict("Database Studio service is unavailable")
}

// ---- codegraph_blast_radius ----

type CodeGraphBlastRadiusIn struct {
	Repo         string   `json:"repo,omitempty" jsonschema:"Optional repository ID, name, or local path (defaults to the active workspace repository)"`
	ChangedFiles []string `json:"changed_files,omitempty" jsonschema:"Repository-relative modified file paths to trace reverse callers from"`
	Symbol       string   `json:"symbol,omitempty" jsonschema:"Optional exact symbol name to trace reverse impact from"`
	Container    string   `json:"container,omitempty" jsonschema:"Optional enclosing type/receiver for symbol"`
	GitBase      string   `json:"git_base,omitempty" jsonschema:"Optional git base ref (e.g. main, origin/HEAD) to diff changed files automatically when changed_files is empty"`
	MaxDepth     int      `json:"max_depth,omitempty" jsonschema:"Maximum reverse-call hop depth (1-5, default 3)"`
}

func codegraphBlastRadiusTool(ctx context.Context, d Deps, c agents.Caller, in CodeGraphBlastRadiusIn) (any, error) {
	scope, err := personChatScope(ctx, d, c, "codegraph_blast_radius")
	if err != nil {
		return nil, err
	}
	exp, err := requireCodeGraphExplorer(d)
	if err != nil {
		return nil, err
	}
	idx, repo, err := exp.ResolveIndex(ctx, c.Agent.WorkspaceID, scope.UserID, in.Repo)
	if err != nil {
		return nil, err
	}
	changed := in.ChangedFiles
	if len(changed) == 0 && strings.TrimSpace(in.Symbol) == "" {
		base := strings.TrimSpace(in.GitBase)
		if base == "" {
			base = repo.DefaultBranch
		}
		changed, err = codegraph.GitChangedFiles(ctx, repo.LocalPath, base)
		if err != nil {
			return nil, err
		}
	}
	res := idx.BlastRadius(codegraph.BlastRadiusRequest{
		ChangedFiles: changed,
		Symbol:       in.Symbol,
		Container:    in.Container,
		MaxDepth:     in.MaxDepth,
	})
	return map[string]any{
		"repo":         repo,
		"blast_radius": res,
		"url":          "/codegraph",
	}, nil
}

// ---- codegraph_package_deps ----

type CodeGraphPackageDepsIn struct {
	Repo       string `json:"repo,omitempty" jsonschema:"Optional repository ID, name, or local path (defaults to active workspace repository)"`
	PathPrefix string `json:"path_prefix,omitempty" jsonschema:"Optional directory prefix filter (e.g. server/internal or macos/Sources/VesperCore)"`
}

func codegraphPackageDepsTool(ctx context.Context, d Deps, c agents.Caller, in CodeGraphPackageDepsIn) (any, error) {
	scope, err := personChatScope(ctx, d, c, "codegraph_package_deps")
	if err != nil {
		return nil, err
	}
	exp, err := requireCodeGraphExplorer(d)
	if err != nil {
		return nil, err
	}
	idx, repo, err := exp.ResolveIndex(ctx, c.Agent.WorkspaceID, scope.UserID, in.Repo)
	if err != nil {
		return nil, err
	}
	graph := idx.PackageGraph(in.PathPrefix)
	return map[string]any{
		"repo":  repo,
		"graph": graph,
		"url":   "/codegraph",
	}, nil
}

// ---- db_inspect_schema ----

type DBInspectSchemaIn struct {
	ConnectionID string `json:"connection_id,omitempty" jsonschema:"DB Studio connection ID (e.g. vesper:local, custom-app:<slug>, or saved UUID); omit to list available connections"`
	TableFilter  string `json:"table_filter,omitempty" jsonschema:"Optional case-insensitive substring filter on table names"`
}

func dbInspectSchemaTool(ctx context.Context, d Deps, c agents.Caller, in DBInspectSchemaIn) (any, error) {
	scope, err := personChatScope(ctx, d, c, "db_inspect_schema")
	if err != nil {
		return nil, err
	}
	svc, err := requireDBStudioService(d)
	if err != nil {
		return nil, err
	}
	connID := strings.TrimSpace(in.ConnectionID)
	if connID == "" {
		conns, err := svc.ListConnections(ctx, c.Agent.WorkspaceID, scope.UserID)
		if err != nil {
			return nil, err
		}
		return map[string]any{
			"connections": conns,
			"url":         "/db-studio",
			"note":        "Pass connection_id (e.g. vesper:local or custom-app:<slug>) to inspect tables, foreign keys, and DDL.",
		}, nil
	}
	schema, err := svc.InspectSchema(ctx, c.Agent.WorkspaceID, scope.UserID, connID)
	if err != nil {
		return nil, err
	}
	if filter := strings.ToLower(strings.TrimSpace(in.TableFilter)); filter != "" {
		filtered := make([]dbstudio.TableSchema, 0, len(schema.Tables))
		keep := map[string]bool{}
		for _, tbl := range schema.Tables {
			if strings.Contains(strings.ToLower(tbl.Name), filter) || strings.Contains(strings.ToLower(tbl.Schema), filter) {
				filtered = append(filtered, tbl)
				keep[tbl.Schema+"."+tbl.Name] = true
			}
		}
		fks := make([]dbstudio.ForeignKeyEdge, 0, len(schema.ForeignKeys))
		for _, fk := range schema.ForeignKeys {
			if keep[fk.FromSchema+"."+fk.FromTable] || keep[fk.ToSchema+"."+fk.ToTable] {
				fks = append(fks, fk)
			}
		}
		schema.Tables = filtered
		schema.ForeignKeys = fks
	}
	return map[string]any{
		"schema": schema,
		"url":    "/db-studio",
	}, nil
}

// ---- db_run_readonly_query ----

type DBRunReadonlyQueryIn struct {
	ConnectionID string `json:"connection_id,omitempty" jsonschema:"DB Studio connection ID (defaults to vesper:local; supports custom-app:<slug> and saved connections)"`
	SQL          string `json:"sql" jsonschema:"Read-only SQL SELECT/WITH/EXPLAIN query to execute"`
	MaxRows      int    `json:"max_rows,omitempty" jsonschema:"Maximum rows to return (default 200, max 500)"`
	Explain      bool   `json:"explain,omitempty" jsonschema:"When true, also returns a parsed EXPLAIN ANALYZE / EXPLAIN QUERY PLAN tree and optimization hints"`
}

func dbRunReadonlyQueryTool(ctx context.Context, d Deps, c agents.Caller, in DBRunReadonlyQueryIn) (any, error) {
	scope, err := personChatScope(ctx, d, c, "db_run_readonly_query")
	if err != nil {
		return nil, err
	}
	svc, err := requireDBStudioService(d)
	if err != nil {
		return nil, err
	}
	connID := strings.TrimSpace(in.ConnectionID)
	if connID == "" {
		connID = dbstudio.BuiltinVesperLocalID
	}
	maxRows := in.MaxRows
	if maxRows <= 0 {
		maxRows = 200
	}
	if maxRows > 500 {
		maxRows = 500
	}
	res, err := svc.RunQuery(ctx, c.Agent.WorkspaceID, scope.UserID, connID, dbstudio.QueryRequest{
		SQL:           in.SQL,
		ReadOnly:      true,
		ForceReadOnly: true, // Agents are strictly read-only.
		MaxRows:       maxRows,
	})
	if err != nil {
		return nil, err
	}
	out := map[string]any{
		"connection_id": connID,
		"result":        res,
		"url":           "/db-studio",
	}
	if in.Explain {
		if plan, perr := svc.ExplainQuery(ctx, c.Agent.WorkspaceID, scope.UserID, connID, in.SQL, true); perr == nil {
			out["explain"] = plan
		}
	}
	return out, nil
}
