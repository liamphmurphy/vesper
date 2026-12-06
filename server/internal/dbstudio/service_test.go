package dbstudio

import (
	"context"
	"crypto/rand"
	"database/sql"
	"encoding/base64"
	"errors"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5/pgxpool"
	_ "modernc.org/sqlite"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/secrets"
	"github.com/liamphmurphy/vesper/server/internal/testdb"
)

func seedFixture(t *testing.T, withSecrets bool) (*Service, *pgxpool.Pool, uuid.UUID, uuid.UUID) {
	t.Helper()
	pool := testdb.New(t)
	ctx := context.Background()

	var wsID, userID uuid.UUID
	if err := pool.QueryRow(ctx, `INSERT INTO workspaces (name, slug) VALUES ('Studio WS', 'studio-' || gen_random_uuid()::text) RETURNING id`).Scan(&wsID); err != nil {
		t.Fatalf("seed workspace: %v", err)
	}
	if err := pool.QueryRow(ctx, `INSERT INTO users (workspace_id, name, email, initials, password_hash) VALUES ($1, 'Alice', 'alice@example.com', 'AL', 'x') RETURNING id`, wsID).Scan(&userID); err != nil {
		t.Fatalf("seed user: %v", err)
	}

	var box *secrets.Box
	if withSecrets {
		key := make([]byte, 32)
		if _, err := rand.Read(key); err != nil {
			t.Fatal(err)
		}
		var err error
		box, err = secrets.NewBox(base64.StdEncoding.EncodeToString(key))
		if err != nil {
			t.Fatal(err)
		}
	}

	return &Service{Pool: pool, Secrets: box}, pool, wsID, userID
}

func makeSampleSQLiteBytes(t *testing.T) []byte {
	t.Helper()
	dir := t.TempDir()
	dbPath := filepath.Join(dir, "sample.db")
	db, err := sql.Open("sqlite", dbPath)
	if err != nil {
		t.Fatal(err)
	}
	defer db.Close()

	stmts := []string{
		`PRAGMA foreign_keys = ON;`,
		`CREATE TABLE projects (id INTEGER PRIMARY KEY, name TEXT NOT NULL);`,
		`CREATE TABLE tasks (
			id INTEGER PRIMARY KEY,
			project_id INTEGER NOT NULL REFERENCES projects(id),
			title TEXT NOT NULL,
			done INTEGER NOT NULL DEFAULT 0
		);`,
		`CREATE INDEX idx_tasks_project ON tasks(project_id);`,
		`INSERT INTO projects (id, name) VALUES (1, 'Apollo'), (2, 'Gemini');`,
		`INSERT INTO tasks (id, project_id, title, done) VALUES (10, 1, 'Launch', 1), (11, 1, 'Orbit', 0), (12, 2, 'Dock', 0);`,
	}
	for _, s := range stmts {
		if _, err := db.Exec(s); err != nil {
			t.Fatalf("sqlite setup %q: %v", s, err)
		}
	}
	if err := db.Close(); err != nil {
		t.Fatal(err)
	}
	data, err := os.ReadFile(dbPath)
	if err != nil {
		t.Fatal(err)
	}
	return data
}

func TestBuiltinVesperLocalReadOnlyEnforcement(t *testing.T) {
	ctx := context.Background()
	svc, _, ws, userID := seedFixture(t, false)

	conns, err := svc.ListConnections(ctx, ws, userID)
	if err != nil {
		t.Fatalf("ListConnections: %v", err)
	}
	if len(conns) == 0 || conns[0].ID != BuiltinVesperLocalID || !conns[0].ReadOnlyForced {
		t.Fatalf("expected first connection to be forced read-only %q, got %+v", BuiltinVesperLocalID, conns)
	}

	// SELECT works.
	res, err := svc.RunQuery(ctx, ws, userID, BuiltinVesperLocalID, QueryRequest{
		SQL:      "SELECT id, name FROM workspaces LIMIT 5",
		ReadOnly: false, // Even when caller requests writable, vesper:local forces read-only!
	})
	if err != nil {
		t.Fatalf("SELECT failed: %v", err)
	}
	if !res.ReadOnly {
		t.Errorf("expected res.ReadOnly=true for vesper:local")
	}
	if res.RowCount < 1 || len(res.Columns) != 2 {
		t.Fatalf("unexpected SELECT result: %+v", res)
	}

	// CREATE, INSERT, DELETE must all fail closed inside Postgres ReadOnly tx!
	mutations := []string{
		"CREATE TABLE should_not_exist (id int)",
		"INSERT INTO workspaces (name, slug) VALUES ('Bad', 'bad-slug')",
		"DELETE FROM workspaces",
	}
	for _, sqlText := range mutations {
		if _, err := svc.RunQuery(ctx, ws, userID, BuiltinVesperLocalID, QueryRequest{
			SQL:      sqlText,
			ReadOnly: false,
		}); err == nil {
			t.Errorf("expected mutation %q to fail on vesper:local, but it succeeded", sqlText)
		}
	}

	// TestConnection works on builtin.
	tr, err := svc.TestConnection(ctx, ws, userID, BuiltinVesperLocalID)
	if err != nil || !tr.OK || !strings.Contains(tr.ServerVersion, "PostgreSQL") {
		t.Fatalf("TestConnection(vesper:local) = %+v, err=%v", tr, err)
	}
}

func TestPostgresSchemaIntrospectionAndExplain(t *testing.T) {
	ctx := context.Background()
	svc, _, ws, userID := seedFixture(t, false)

	sg, err := svc.InspectSchema(ctx, ws, userID, BuiltinVesperLocalID)
	if err != nil {
		t.Fatalf("InspectSchema: %v", err)
	}
	if sg.Driver != DriverPostgres || len(sg.Tables) == 0 {
		t.Fatalf("expected Postgres tables, got driver=%q count=%d", sg.Driver, len(sg.Tables))
	}

	foundUsers := false
	for _, tbl := range sg.Tables {
		if tbl.Name == "users" {
			foundUsers = true
			hasPK := false
			hasFK := false
			for _, c := range tbl.Columns {
				if c.Name == "id" && c.IsPrimaryKey {
					hasPK = true
				}
				if c.Name == "workspace_id" && c.IsForeignKey && c.ReferencesTable == "workspaces" {
					hasFK = true
				}
			}
			if !hasPK || !hasFK {
				t.Errorf("users table PK=%v FK=%v, want both true", hasPK, hasFK)
			}
		}
	}
	if !foundUsers {
		t.Fatalf("users table not found in introspected schema")
	}
	if len(sg.ForeignKeys) == 0 {
		t.Errorf("expected foreign key edges for ERD, got 0")
	}
	if !strings.Contains(sg.SummaryDDL, "CREATE TABLE users") {
		t.Errorf("SummaryDDL missing users table DDL")
	}

	// EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON) recursive tree parsing + hints.
	plan, err := svc.ExplainQuery(ctx, ws, userID, BuiltinVesperLocalID, `
		SELECT u.id, w.name
		FROM users u
		JOIN workspaces w ON w.id = u.workspace_id
		WHERE u.email = 'alice@example.com'
	`, true)
	if err != nil {
		t.Fatalf("ExplainQuery(analyze=true): %v", err)
	}
	if plan.Driver != DriverPostgres || !plan.Analyze || plan.Root == nil {
		t.Fatalf("unexpected ExplainPlan: %+v", plan)
	}
	if plan.Root.NodeType == "" || plan.TotalCost <= 0 {
		t.Errorf("expected populated root node and cost, got %+v", plan.Root)
	}
	if len(plan.Root.Children) == 0 {
		t.Errorf("expected recursive children for JOIN plan, got %+v", plan.Root)
	}
	if plan.Root.SharePct <= 0 {
		t.Errorf("expected SharePct > 0 on root node, got %v", plan.Root.SharePct)
	}
	// Verify Seq Scan with filter triggers a hint.
	if len(plan.Hints) == 0 {
		t.Errorf("expected optimization hints for filtered Seq Scan on small test table, got none (root=%+v)", plan.Root)
	}
}

func TestCustomAppSQLiteDiscoverySchemaExplainAndForceReadOnly(t *testing.T) {
	ctx := context.Background()
	svc, pool, ws, userID := seedFixture(t, false)

	sqliteBytes := makeSampleSQLiteBytes(t)
	var appID uuid.UUID
	if err := pool.QueryRow(ctx, `
		INSERT INTO custom_apps (workspace_id, user_id, slug, name)
		VALUES ($1, $2, 'tracker', 'Project Tracker')
		RETURNING id
	`, ws, userID).Scan(&appID); err != nil {
		t.Fatalf("insert custom app: %v", err)
	}
	if _, err := pool.Exec(ctx, `
		INSERT INTO custom_app_databases (app_id, sqlite_bytes, size_bytes)
		VALUES ($1, $2, $3)
	`, appID, sqliteBytes, len(sqliteBytes)); err != nil {
		t.Fatalf("insert custom app db: %v", err)
	}

	// Auto-discovery via ListConnections.
	conns, err := svc.ListConnections(ctx, ws, userID)
	if err != nil {
		t.Fatalf("ListConnections: %v", err)
	}
	var foundApp *Connection
	for i := range conns {
		if conns[i].ID == "custom-app:tracker" {
			foundApp = &conns[i]
			break
		}
	}
	if foundApp == nil {
		t.Fatalf("custom-app:tracker not discovered in %+v", conns)
	}
	if foundApp.Source != SourceCustomApp || foundApp.Driver != DriverSQLite || foundApp.SizeBytes != int64(len(sqliteBytes)) {
		t.Fatalf("unexpected custom app connection metadata: %+v", foundApp)
	}

	// Schema introspection with FKs & indexes.
	sg, err := svc.InspectSchema(ctx, ws, userID, "custom-app:tracker")
	if err != nil {
		t.Fatalf("InspectSchema(sqlite): %v", err)
	}
	if sg.Driver != DriverSQLite || len(sg.Tables) != 2 {
		t.Fatalf("expected 2 sqlite tables, got %+v", sg.Tables)
	}
	if len(sg.ForeignKeys) != 1 || sg.ForeignKeys[0].FromTable != "tasks" || sg.ForeignKeys[0].ToTable != "projects" {
		t.Fatalf("unexpected sqlite FKs: %+v", sg.ForeignKeys)
	}
	if !strings.Contains(sg.SummaryDDL, "CREATE TABLE tasks") {
		t.Errorf("SQLite SummaryDDL missing tasks DDL: %s", sg.SummaryDDL)
	}

	// EXPLAIN QUERY PLAN with full table SCAN hint.
	plan, err := svc.ExplainQuery(ctx, ws, userID, "custom-app:tracker", "SELECT * FROM tasks WHERE title = 'Orbit'", false)
	if err != nil {
		t.Fatalf("ExplainQuery(sqlite): %v", err)
	}
	if plan.Driver != DriverSQLite || plan.Root == nil || len(plan.Root.Children) == 0 {
		t.Fatalf("unexpected sqlite explain plan: %+v", plan)
	}
	if len(plan.Hints) == 0 {
		t.Errorf("expected full table SCAN hint in SQLite plan, got none (raw=%q)", plan.RawText)
	}

	// ForceReadOnly blocks mutations even if ReadOnly=false.
	if _, err := svc.RunQuery(ctx, ws, userID, "custom-app:tracker", QueryRequest{
		SQL:           "INSERT INTO projects (id, name) VALUES (99, 'Blocked')",
		ReadOnly:      false,
		ForceReadOnly: true,
	}); err == nil {
		t.Fatalf("expected ForceReadOnly to block INSERT on custom-app SQLite")
	}

	// Blocked keywords (ATTACH) are always rejected.
	if _, err := svc.RunQuery(ctx, ws, userID, "custom-app:tracker", QueryRequest{
		SQL:      "ATTACH DATABASE '/tmp/x.db' AS x",
		ReadOnly: true,
	}); err == nil {
		t.Fatalf("expected ATTACH to be rejected")
	}

	// Writable mode persists updated bytes back to custom_app_databases.
	wRes, err := svc.RunQuery(ctx, ws, userID, "custom-app:tracker", QueryRequest{
		SQL:      "INSERT INTO projects (id, name) VALUES (3, 'Mercury')",
		ReadOnly: false,
	})
	if err != nil {
		t.Fatalf("sqlite write failed: %v", err)
	}
	if wRes.ReadOnly || wRes.RowsAffected != 1 {
		t.Fatalf("unexpected write result: %+v", wRes)
	}
	checkRes, err := svc.RunQuery(ctx, ws, userID, "custom-app:tracker", QueryRequest{
		SQL:      "SELECT name FROM projects WHERE id = 3",
		ReadOnly: true,
	})
	if err != nil || checkRes.RowCount != 1 || checkRes.Rows[0][0] != "Mercury" {
		t.Fatalf("persisted row not found after write: res=%+v err=%v", checkRes, err)
	}
}

func TestEncryptedSavedPostgresConnectionLifecycle(t *testing.T) {
	ctx := context.Background()

	// 1. Fail closed when Secrets == nil.
	svcNoKey, _, wsNoKey, userNoKey := seedFixture(t, false)
	_, err := svcNoKey.CreateConnection(ctx, wsNoKey, userNoKey, CreateConnectionInput{
		Name:   "Prod RO",
		Driver: DriverPostgres,
		DSN:    "postgres://user:supersecret@db.example.com:5432/prod",
	})
	if !errors.Is(err, secrets.ErrNoKey) {
		t.Fatalf("expected secrets.ErrNoKey without box, got %v", err)
	}

	// 2. With Secrets box, create + list (sanitized) + test + query + delete.
	svc, pool, ws, userID := seedFixture(t, true)
	liveDSN := pool.Config().ConnString()

	created, err := svc.CreateConnection(ctx, ws, userID, CreateConnectionInput{
		Name:   "Self Postgres",
		Driver: DriverPostgres,
		DSN:    liveDSN,
	})
	if err != nil {
		t.Fatalf("CreateConnection: %v", err)
	}
	if strings.Contains(created.HostLabel, "vesper") || strings.Contains(created.HostLabel, "lazyagents") || strings.Contains(created.HostLabel, "@") {
		t.Fatalf("HostLabel leaked credentials: %q", created.HostLabel)
	}
	if created.DatabaseName == "" {
		t.Fatalf("expected parsed DatabaseName, got empty")
	}

	// TestConnection succeeds and updates last_connected_at.
	tr, err := svc.TestConnection(ctx, ws, userID, created.ID)
	if err != nil || !tr.OK || !strings.Contains(tr.ServerVersion, "PostgreSQL") {
		t.Fatalf("TestConnection(saved) = %+v, err=%v", tr, err)
	}

	// Query through encrypted saved connection.
	qRes, err := svc.RunQuery(ctx, ws, userID, created.ID, QueryRequest{
		SQL:      "SELECT 42 AS answer",
		ReadOnly: true,
	})
	if err != nil || qRes.RowCount != 1 {
		t.Fatalf("RunQuery(saved) = %+v, err=%v", qRes, err)
	}

	// ListConnections shows updated last_connected_at and no raw DSN.
	conns, err := svc.ListConnections(ctx, ws, userID)
	if err != nil {
		t.Fatalf("ListConnections: %v", err)
	}
	found := false
	for _, c := range conns {
		if c.ID == created.ID {
			found = true
			if c.LastConnectedAt == nil {
				t.Errorf("expected LastConnectedAt to be set after TestConnection")
			}
		}
	}
	if !found {
		t.Fatalf("saved connection %q missing from ListConnections", created.ID)
	}

	// SQLite path traversal rejection.
	if _, err := svc.CreateConnection(ctx, ws, userID, CreateConnectionInput{
		Name:       "Bad SQLite",
		Driver:     DriverSQLite,
		SQLitePath: "/tmp/../etc/passwd",
	}); err == nil {
		t.Fatalf("expected path traversal in sqlite_path to be rejected")
	}

	// DeleteConnection removes it; second delete returns ErrNotFound.
	connUUID := uuid.MustParse(created.ID)
	if err := svc.DeleteConnection(ctx, ws, userID, connUUID); err != nil {
		t.Fatalf("DeleteConnection: %v", err)
	}
	if err := svc.DeleteConnection(ctx, ws, userID, connUUID); !errors.Is(err, apperr.ErrNotFound) {
		t.Fatalf("expected ErrNotFound on second delete, got %v", err)
	}
}

func TestSavedQueriesCRUDAndBrowseTableSQLiRejection(t *testing.T) {
	ctx := context.Background()
	svc, _, ws, userID := seedFixture(t, false)

	// Saved queries CRUD.
	saved, err := svc.SaveQuery(ctx, ws, userID, SaveQueryInput{
		ConnectionKey: BuiltinVesperLocalID,
		Title:         "List Workspaces",
		Description:   "Top workspaces",
		SQLText:       "SELECT id, name FROM workspaces",
		LastRunMS:     12,
		LastRowCount:  1,
	})
	if err != nil {
		t.Fatalf("SaveQuery(create): %v", err)
	}

	// Update existing saved query.
	updated, err := svc.SaveQuery(ctx, ws, userID, SaveQueryInput{
		ID:            &saved.ID,
		ConnectionKey: BuiltinVesperLocalID,
		Title:         "List Workspaces v2",
		SQLText:       "SELECT id, slug FROM workspaces",
		LastRunMS:     8,
		LastRowCount:  1,
	})
	if err != nil {
		t.Fatalf("SaveQuery(update): %v", err)
	}
	if updated.Title != "List Workspaces v2" || updated.ID != saved.ID {
		t.Fatalf("unexpected updated query: %+v", updated)
	}

	list, err := svc.ListSavedQueries(ctx, ws, userID, BuiltinVesperLocalID)
	if err != nil || len(list) != 1 || list[0].Title != "List Workspaces v2" {
		t.Fatalf("ListSavedQueries = %+v, err=%v", list, err)
	}

	if err := svc.DeleteSavedQuery(ctx, ws, userID, saved.ID); err != nil {
		t.Fatalf("DeleteSavedQuery: %v", err)
	}
	if err := svc.DeleteSavedQuery(ctx, ws, userID, saved.ID); !errors.Is(err, apperr.ErrNotFound) {
		t.Fatalf("expected ErrNotFound on second delete, got %v", err)
	}

	// BrowseTable valid pagination.
	browseRes, err := svc.BrowseTable(ctx, ws, userID, BuiltinVesperLocalID, "public", "users", 10, 0, "email", "ASC")
	if err != nil {
		t.Fatalf("BrowseTable(users): %v", err)
	}
	if browseRes.RowCount != 1 {
		t.Fatalf("BrowseTable(users) row count = %d, want 1", browseRes.RowCount)
	}

	// BrowseTable SQL injection attempts must be rejected against live schema.
	var vErr *apperr.ValidationError
	if _, err := svc.BrowseTable(ctx, ws, userID, BuiltinVesperLocalID, "public", "users; DROP TABLE users--", 10, 0, "", ""); !errors.As(err, &vErr) {
		t.Fatalf("expected ValidationError for injected table name, got %v", err)
	}
	if _, err := svc.BrowseTable(ctx, ws, userID, BuiltinVesperLocalID, "public", "users", 10, 0, "email; DROP TABLE users--", "ASC"); !errors.As(err, &vErr) {
		t.Fatalf("expected ValidationError for injected sortCol, got %v", err)
	}
	if _, err := svc.BrowseTable(ctx, ws, userID, BuiltinVesperLocalID, "public", "users", 10, 0, "email", "ASC; DROP TABLE users"); !errors.As(err, &vErr) {
		t.Fatalf("expected ValidationError for injected sortDir, got %v", err)
	}
}

func TestVesperLocalBlocksSuperuserEscapesAndSensitiveTables(t *testing.T) {
	ctx := context.Background()
	svc, _, ws, userID := seedFixture(t, false)

	// Session must run as the dedicated non-superuser role vesper_ro.
	res, err := svc.RunQuery(ctx, ws, userID, BuiltinVesperLocalID, QueryRequest{
		SQL:           "SELECT current_user, current_setting('is_superuser')",
		ReadOnly:      true,
		ForceReadOnly: true,
	})
	if err != nil {
		t.Fatalf("session identity query failed: %v", err)
	}
	if len(res.Rows) != 1 || res.Rows[0][0] != "vesper_ro" || res.Rows[0][1] != "off" {
		t.Fatalf("unexpected session identity: %+v", res.Rows)
	}

	// Host file read, command execution, role escalation, and sensitive tables/columns must all be denied.
	blockedQueries := []string{
		"SELECT pg_read_file('/etc/passwd')",
		"SELECT pg_ls_dir('/')",
		"COPY (SELECT 1) TO PROGRAM 'true'",
		"RESET ROLE; SELECT pg_read_file('/etc/passwd')",
		"SET ROLE vesper",
		"SELECT * FROM secrets",
		"SELECT * FROM sign_ins",
		"SELECT * FROM agent_tokens",
		"SELECT * FROM browser_sessions",
		"SELECT * FROM db_studio_connections",
		"SELECT * FROM user_secrets",
		"SELECT * FROM connectors",
		"SELECT password_hash FROM users",
		"SELECT * FROM users",
		"SELECT execution_token FROM runs",
		"SELECT execution_token FROM run_turns",
	}
	for _, sqlText := range blockedQueries {
		if _, err := svc.RunQuery(ctx, ws, userID, BuiltinVesperLocalID, QueryRequest{
			SQL:           sqlText,
			ReadOnly:      true,
			ForceReadOnly: true,
		}); err == nil {
			t.Errorf("expected query %q to be denied on vesper:local, but it succeeded", sqlText)
		}
	}

	// EXPLAIN ANALYZE must also run as vesper_ro and reject pg_read_file / sensitive tables.
	for _, sqlText := range []string{
		"SELECT pg_read_file('/etc/passwd')",
		"SELECT * FROM secrets",
		"SELECT password_hash FROM users",
	} {
		if _, err := svc.ExplainQuery(ctx, ws, userID, BuiltinVesperLocalID, sqlText, true); err == nil {
			t.Errorf("expected ExplainQuery(analyze=true) for %q to be denied on vesper:local, but it succeeded", sqlText)
		}
	}

	// InspectSchema must not expose excluded tables or excluded columns.
	sg, err := svc.InspectSchema(ctx, ws, userID, BuiltinVesperLocalID)
	if err != nil {
		t.Fatalf("InspectSchema: %v", err)
	}
	for _, tbl := range sg.Tables {
		switch tbl.Name {
		case "secrets", "sign_ins", "agent_tokens", "user_secrets", "db_studio_connections", "connectors":
			t.Errorf("InspectSchema exposed sensitive table %q", tbl.Name)
		case "users":
			for _, col := range tbl.Columns {
				if col.Name == "password_hash" {
					t.Errorf("InspectSchema exposed users.password_hash")
				}
			}
		case "runs", "run_turns":
			for _, col := range tbl.Columns {
				if col.Name == "execution_token" {
					t.Errorf("InspectSchema exposed %s.execution_token", tbl.Name)
				}
			}
		}
	}

	// BrowseTable on users must succeed and omit password_hash.
	browseRes, err := svc.BrowseTable(ctx, ws, userID, BuiltinVesperLocalID, "public", "users", 10, 0, "email", "ASC")
	if err != nil {
		t.Fatalf("BrowseTable(users): %v", err)
	}
	for _, col := range browseRes.Columns {
		if col == "password_hash" {
			t.Fatalf("BrowseTable(users) returned password_hash")
		}
	}
}

func TestSQLiteHardeningBlocksAttachBracketBypassVacuumIntoAndQueryOnlyDisable(t *testing.T) {
	ctx := context.Background()
	svc, _, ws, userID := seedFixture(t, false)

	dir := t.TempDir()
	dbPath := filepath.Join(dir, "saved.db")
	if err := os.WriteFile(dbPath, makeSampleSQLiteBytes(t), 0o600); err != nil {
		t.Fatal(err)
	}
	otherPath := filepath.Join(dir, "other.db")
	otherDB, err := sql.Open("sqlite", otherPath)
	if err != nil {
		t.Fatal(err)
	}
	if _, err := otherDB.Exec("CREATE TABLE host_secrets (val TEXT); INSERT INTO host_secrets VALUES ('leaked');"); err != nil {
		t.Fatal(err)
	}
	_ = otherDB.Close()

	readOnlyTrue := true
	conn, err := svc.CreateConnection(ctx, ws, userID, CreateConnectionInput{
		Name:            "Local SQLite",
		Driver:          DriverSQLite,
		SQLitePath:      dbPath,
		ReadOnlyDefault: &readOnlyTrue,
	})
	if err != nil {
		t.Fatalf("CreateConnection: %v", err)
	}

	outPath := filepath.Join(dir, "vacuum-out.db")

	// Read-only mode must block PRAGMA query_only = OFF, writes, ATTACH via [bracket] trick, and VACUUM INTO.
	roAttacks := []string{
		"PRAGMA query_only = OFF; INSERT INTO projects (id, name) VALUES (99, 'pwn')",
		"SELECT 1 AS [a'b]; ATTACH '" + otherPath + "' AS y; SELECT * FROM y.host_secrets; --'",
		"CREATE TABLE t(x); VACUUM INTO '" + outPath + "'",
		"VACUUM main INTO '" + outPath + "'",
		"INSERT INTO projects (id, name) VALUES (99, 'pwn')",
	}
	for _, q := range roAttacks {
		if _, err := svc.RunQuery(ctx, ws, userID, conn.ID, QueryRequest{
			SQL:           q,
			ReadOnly:      true,
			ForceReadOnly: true,
		}); err == nil {
			t.Errorf("read-only SQLite RunQuery allowed %q", q)
		}
	}

	// Even in writable mode, ATTACH via [bracket] trick and VACUUM INTO must be blocked.
	rwAttacks := []string{
		"SELECT 1 AS [a'b]; ATTACH '" + otherPath + "' AS y; SELECT * FROM y.host_secrets; --'",
		"CREATE TABLE tmp_x(a); VACUUM INTO '" + outPath + "'",
	}
	for _, q := range rwAttacks {
		if _, err := svc.RunQuery(ctx, ws, userID, conn.ID, QueryRequest{
			SQL:      q,
			ReadOnly: false,
		}); err == nil {
			t.Errorf("writable SQLite RunQuery allowed %q", q)
		}
	}
	if _, err := os.Stat(outPath); !os.IsNotExist(err) {
		t.Fatalf("VACUUM INTO created host file %s", outPath)
	}

	// ExplainQuery must also reject bracket-bypass ATTACH.
	if _, err := svc.ExplainQuery(ctx, ws, userID, conn.ID, "SELECT 1 AS [a'b]; ATTACH '"+otherPath+"' AS y; SELECT * FROM y.host_secrets; --'", false); err == nil {
		t.Errorf("ExplainQuery allowed bracket-bypass ATTACH")
	}

	// Verify projects table was not modified.
	res, err := svc.RunQuery(ctx, ws, userID, conn.ID, QueryRequest{
		SQL:           "SELECT count(*) FROM projects",
		ReadOnly:      true,
		ForceReadOnly: true,
	})
	if err != nil {
		t.Fatalf("count projects: %v", err)
	}
	if len(res.Rows) != 1 || res.Rows[0][0] != int64(2) {
		t.Fatalf("projects count = %+v, want 2", res.Rows)
	}
}
