package customapps

import (
	"context"
	"database/sql"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"time"
	"unicode"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"
	_ "modernc.org/sqlite"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/store"
)

const (
	MaxSQLRows         = 5000
	MaxBatchStatements = 100
	sqlTimeout         = 10 * time.Second
	sqlBatchTimeout    = 15 * time.Second
	sqliteDriver       = "sqlite"
)

type SQLStatement struct {
	Query  string `json:"query" jsonschema:"Parameterized SQLite statement (SELECT/INSERT/UPDATE/DELETE/CREATE/ALTER). Use ? placeholders for params."`
	Params []any  `json:"params,omitempty" jsonschema:"Positional ? parameters matching the SQL statement"`
}

type SQLResult struct {
	Columns         []string         `json:"columns"`
	Rows            []map[string]any `json:"rows"`
	Changes         int64            `json:"changes"`
	LastInsertRowID int64            `json:"lastInsertRowId"`
	Truncated       bool             `json:"truncated,omitempty"`
	ReadOnly        bool             `json:"readOnly"`
}

type SQLBatchResult struct {
	Results  []SQLResult `json:"results"`
	ReadOnly bool        `json:"readOnly"`
}

type SchemaObject struct {
	Type string `json:"type"`
	Name string `json:"name"`
	SQL  string `json:"sql"`
}

var writeKeywords = map[string]bool{
	"INSERT": true, "UPDATE": true, "DELETE": true, "REPLACE": true,
	"CREATE": true, "ALTER": true, "DROP": true, "REINDEX": true, "VACUUM": true,
}

var blockedKeywords = map[string]bool{
	"ATTACH":         true,
	"DETACH":         true,
	"LOAD_EXTENSION": true,
}

var safePragmas = map[string]bool{
	"TABLE_INFO":       true,
	"TABLE_LIST":       true,
	"INDEX_LIST":       true,
	"INDEX_INFO":       true,
	"FOREIGN_KEY_LIST": true,
	"DATABASE_LIST":    false,
}

// ClassifySQL verifies a query is safe for an isolated per-app SQLite file and
// reports whether it is read-only.
func ClassifySQL(query string) (readOnly bool, err error) {
	tokens, hasAssign := tokenizeSQL(query)
	if len(tokens) == 0 {
		return false, apperr.Invalid("query", "SQL query is empty")
	}
	seenVacuum := false
	pragmaCount := 0
	for i, tok := range tokens {
		if blockedKeywords[tok] {
			return false, apperr.Invalid("query", "%s is not allowed", tok)
		}
		if tok == "VACUUM" {
			seenVacuum = true
		} else if seenVacuum && tok == "INTO" {
			return false, apperr.Invalid("query", "VACUUM INTO is not allowed")
		}
		if tok == "PRAGMA" {
			pragmaCount++
			if i != 0 || pragmaCount > 1 || hasAssign || len(tokens) < 2 || !safePragmas[tokens[1]] {
				return false, apperr.Invalid("query", "only read-only schema PRAGMA statements (table_info, table_list, index_list, index_info, foreign_key_list) are allowed")
			}
		}
	}
	first := tokens[0]
	for _, tok := range tokens {
		if writeKeywords[tok] {
			if first == "PRAGMA" {
				return false, apperr.Invalid("query", "PRAGMA cannot be combined with write statements")
			}
			return false, nil
		}
	}
	switch first {
	case "SELECT", "EXPLAIN", "VALUES", "WITH", "PRAGMA":
		return true, nil
	default:
		return false, apperr.Invalid("query", "unsupported SQL statement %q", first)
	}
}

// ClassifySQLBatch validates a slice of SQL statements and reports whether the
// whole batch is read-only alongside each statement's read-only flag.
func ClassifySQLBatch(stmts []SQLStatement) (allReadOnly bool, perStmtReadOnly []bool, err error) {
	if len(stmts) == 0 {
		return false, nil, apperr.Invalid("statements", "at least one SQL statement is required")
	}
	if len(stmts) > MaxBatchStatements {
		return false, nil, apperr.Invalid("statements", "at most %d SQL statements allowed per batch", MaxBatchStatements)
	}
	allReadOnly = true
	perStmtReadOnly = make([]bool, len(stmts))
	for i, st := range stmts {
		if strings.TrimSpace(st.Query) == "" {
			return false, nil, apperr.Invalid("statements", "statement %d: SQL query is required", i+1)
		}
		ro, cerr := ClassifySQL(st.Query)
		if cerr != nil {
			return false, nil, apperr.Invalid("statements", "statement %d: %v", i+1, cerr)
		}
		perStmtReadOnly[i] = ro
		if !ro {
			allReadOnly = false
		}
	}
	return allReadOnly, perStmtReadOnly, nil
}

// tokenizeSQL extracts uppercase identifier/keyword tokens outside literals and
// comments so keywords inside string values don't trigger false positives.
func tokenizeSQL(s string) (tokens []string, hasAssign bool) {
	i := 0
	for i < len(s) {
		c := s[i]
		if c == '-' && i+1 < len(s) && s[i+1] == '-' {
			i += 2
			for i < len(s) && s[i] != '\n' {
				i++
			}
			continue
		}
		if c == '/' && i+1 < len(s) && s[i+1] == '*' {
			i += 2
			for i+1 < len(s) && !(s[i] == '*' && s[i+1] == '/') {
				i++
			}
			i += 2
			continue
		}
		if c == '[' {
			i++
			for i < len(s) && s[i] != ']' {
				i++
			}
			if i < len(s) {
				i++
			}
			continue
		}
		if c == '\'' || c == '"' || c == '`' {
			quote := c
			i++
			for i < len(s) {
				if s[i] == quote {
					if i+1 < len(s) && s[i+1] == quote {
						i += 2
						continue
					}
					i++
					break
				}
				i++
			}
			continue
		}
		if c == '=' {
			hasAssign = true
			i++
			continue
		}
		if unicode.IsLetter(rune(c)) || c == '_' {
			start := i
			i++
			for i < len(s) && (unicode.IsLetter(rune(s[i])) || unicode.IsDigit(rune(s[i])) || s[i] == '_') {
				i++
			}
			tokens = append(tokens, strings.ToUpper(s[start:i]))
			continue
		}
		i++
	}
	return tokens, hasAssign
}

type sqliteQuerier interface {
	QueryContext(ctx context.Context, query string, args ...any) (*sql.Rows, error)
	ExecContext(ctx context.Context, query string, args ...any) (sql.Result, error)
}

func runSingleSQLStmt(ctx context.Context, q sqliteQuerier, query string, params []any, readOnly, allowMulti bool) (SQLResult, error) {
	out := SQLResult{
		ReadOnly: readOnly,
		Columns:  []string{},
		Rows:     []map[string]any{},
	}

	if allowMulti && !readOnly && len(params) == 0 {
		res, err := q.ExecContext(ctx, query)
		if err != nil {
			return SQLResult{}, apperr.Invalid("query", "sqlite: %v", err)
		}
		out.Changes, _ = res.RowsAffected()
		out.LastInsertRowID, _ = res.LastInsertId()
		return out, nil
	}

	if readOnly || queryReturnsRows(query) {
		rows, err := q.QueryContext(ctx, query, params...)
		if err != nil {
			return SQLResult{}, apperr.Invalid("query", "sqlite: %v", err)
		}
		defer rows.Close()
		cols, err := rows.Columns()
		if err != nil {
			return SQLResult{}, err
		}
		out.Columns = cols
		for rows.Next() {
			if len(out.Rows) >= MaxSQLRows {
				out.Truncated = true
				break
			}
			dest := make([]any, len(cols))
			ptrs := make([]any, len(cols))
			for i := range dest {
				ptrs[i] = &dest[i]
			}
			if err := rows.Scan(ptrs...); err != nil {
				return SQLResult{}, err
			}
			rowMap := make(map[string]any, len(cols))
			for i, col := range cols {
				if b, ok := dest[i].([]byte); ok {
					rowMap[col] = string(b)
				} else {
					rowMap[col] = dest[i]
				}
			}
			out.Rows = append(out.Rows, rowMap)
		}
		if err := rows.Err(); err != nil {
			return SQLResult{}, apperr.Invalid("query", "sqlite: %v", err)
		}
		return out, nil
	}

	res, err := q.ExecContext(ctx, query, params...)
	if err != nil {
		return SQLResult{}, apperr.Invalid("query", "sqlite: %v", err)
	}
	out.Changes, _ = res.RowsAffected()
	out.LastInsertRowID, _ = res.LastInsertId()
	return out, nil
}

// sqliteCache holds per-app local WAL SQLite handles keyed by app ID and
// tracked against custom_app_databases.revision so concurrent read-only queries
// execute in parallel without Postgres FOR UPDATE locks or /tmp file copies.
type sqliteCache struct {
	mu      sync.Mutex
	entries map[uuid.UUID]*sqliteCacheEntry
}

type sqliteCacheEntry struct {
	mu       sync.RWMutex
	dir      string
	dbPath   string
	db       *sql.DB
	roDB     *sql.DB
	revision int64
	loaded   bool
	evicted  bool
}

func (s *Service) sqliteEntry(appID uuid.UUID) *sqliteCacheEntry {
	s.sqlCache.mu.Lock()
	defer s.sqlCache.mu.Unlock()
	if s.sqlCache.entries == nil {
		s.sqlCache.entries = make(map[uuid.UUID]*sqliteCacheEntry)
	}
	e, ok := s.sqlCache.entries[appID]
	if !ok {
		e = &sqliteCacheEntry{}
		s.sqlCache.entries[appID] = e
	}
	return e
}

func (s *Service) evictSQLiteCache(appID uuid.UUID) {
	if s == nil || appID == uuid.Nil {
		return
	}
	s.sqlCache.mu.Lock()
	e := s.sqlCache.entries[appID]
	delete(s.sqlCache.entries, appID)
	s.sqlCache.mu.Unlock()
	if e != nil {
		e.mu.Lock()
		e.closeAndRemoveLocked()
		e.mu.Unlock()
	}
}

// closeSQLiteCache closes every cached local WAL SQLite handle and removes its
// temporary directory.
func (s *Service) closeSQLiteCache() {
	if s == nil {
		return
	}
	s.sqlCache.mu.Lock()
	entries := s.sqlCache.entries
	s.sqlCache.entries = nil
	s.sqlCache.mu.Unlock()
	for _, e := range entries {
		e.mu.Lock()
		e.closeAndRemoveLocked()
		e.mu.Unlock()
	}
}

func openWALSQLite(ctx context.Context, dbPath string, readOnly bool) (*sql.DB, error) {
	return OpenHardenedSQLite(ctx, dbPath, HardenedSQLiteOptions{
		ReadOnly:      readOnly,
		JournalMode:   "WAL",
		BusyTimeoutMS: 3000,
		Synchronous:   "NORMAL",
		MaxOpenConns:  4,
		MaxIdleConns:  2,
	})
}

func (e *sqliteCacheEntry) closeHandleLocked() {
	if e.roDB != nil {
		_ = e.roDB.Close()
		e.roDB = nil
	}
	if e.db != nil {
		_ = e.db.Close()
		e.db = nil
	}
	e.loaded = false
}

func (e *sqliteCacheEntry) closeAndRemoveLocked() {
	e.closeHandleLocked()
	e.evicted = true
	if e.dir != "" {
		_ = os.RemoveAll(e.dir)
		e.dir = ""
		e.dbPath = ""
	}
}

func (e *sqliteCacheEntry) hydrateLocked(ctx context.Context, dbBytes []byte, revision int64) error {
	e.closeHandleLocked()
	if e.dir == "" {
		dir, err := os.MkdirTemp("", "vesper-app-wal-*")
		if err != nil {
			return err
		}
		e.dir = dir
		e.dbPath = filepath.Join(dir, "app.db")
	}
	for _, suffix := range []string{"", "-wal", "-shm"} {
		_ = os.Remove(e.dbPath + suffix)
	}
	if len(dbBytes) > 0 {
		if err := os.WriteFile(e.dbPath, dbBytes, 0o600); err != nil {
			return err
		}
	}
	db, err := openWALSQLite(ctx, e.dbPath, false)
	if err != nil {
		return err
	}
	roDB, err := openWALSQLite(ctx, e.dbPath, true)
	if err != nil {
		_ = db.Close()
		return err
	}
	e.db = db
	e.roDB = roDB
	e.revision = revision
	e.loaded = true
	return nil
}

// snapshotLocked checkpoints the WAL cleanly into app.db and returns the
// self-contained SQLite file bytes. Caller must hold e.mu.Lock().
func (e *sqliteCacheEntry) snapshotLocked(ctx context.Context) ([]byte, error) {
	if e.db == nil {
		return nil, nil
	}
	// Run the internal checkpoint on a short-lived unexposed handle so the
	// hardened pool handles never allow PRAGMA wal_checkpoint from user SQL.
	checkpointBusy := true
	if adminDB, oerr := sql.Open(sqliteDriver, e.dbPath); oerr == nil {
		var busy, logPages, checkpointed int
		if err := adminDB.QueryRowContext(ctx, "PRAGMA wal_checkpoint(TRUNCATE)").Scan(&busy, &logPages, &checkpointed); err == nil && busy == 0 {
			checkpointBusy = false
		}
		_ = adminDB.Close()
	}
	if checkpointBusy {
		// Fall back to closing and reopening so all WAL pages flush into app.db.
		e.closeHandleLocked()
		b, rerr := os.ReadFile(e.dbPath)
		if rerr != nil && !errors.Is(rerr, os.ErrNotExist) {
			return nil, rerr
		}
		if reopened, oerr := openWALSQLite(ctx, e.dbPath, false); oerr == nil {
			if reopenedRO, rroErr := openWALSQLite(ctx, e.dbPath, true); rroErr == nil {
				e.db = reopened
				e.roDB = reopenedRO
				e.loaded = true
			} else {
				_ = reopened.Close()
			}
		}
		return b, nil
	}
	b, err := os.ReadFile(e.dbPath)
	if err != nil && !errors.Is(err, os.ErrNotExist) {
		return nil, err
	}
	return b, nil
}

func execSQLiteBytes(ctx context.Context, dbBytes []byte, query string, params []any, allowMulti bool) (SQLResult, []byte, error) {
	readOnly, err := ClassifySQL(query)
	if err != nil {
		return SQLResult{}, nil, err
	}

	tmpDir, err := os.MkdirTemp("", "vesper-app-sql-*")
	if err != nil {
		return SQLResult{}, nil, err
	}
	defer os.RemoveAll(tmpDir)

	dbPath := filepath.Join(tmpDir, "app.db")
	if len(dbBytes) > 0 {
		if err := os.WriteFile(dbPath, dbBytes, 0o600); err != nil {
			return SQLResult{}, nil, err
		}
	}

	qctx, cancel := context.WithTimeout(ctx, sqlTimeout)
	defer cancel()

	db, err := OpenHardenedSQLite(qctx, dbPath, HardenedSQLiteOptions{
		ReadOnly:      readOnly,
		JournalMode:   "DELETE",
		BusyTimeoutMS: 2000,
		MaxOpenConns:  1,
		MaxIdleConns:  1,
	})
	if err != nil {
		return SQLResult{}, nil, apperr.Invalid("query", "sqlite init: %v", err)
	}
	closed := false
	closeDB := func() error {
		if closed {
			return nil
		}
		closed = true
		return db.Close()
	}
	defer closeDB()

	out, err := runSingleSQLStmt(qctx, db, query, params, readOnly, allowMulti)
	if err != nil {
		return SQLResult{}, nil, err
	}

	if err := closeDB(); err != nil {
		return SQLResult{}, nil, err
	}
	if readOnly {
		return out, nil, nil
	}
	updated, err := os.ReadFile(dbPath)
	if err != nil && !errors.Is(err, os.ErrNotExist) {
		return SQLResult{}, nil, err
	}
	if len(updated) > MaxSQLiteBytes {
		return SQLResult{}, nil, apperr.Invalid("query", "app database exceeds %d MB limit", MaxSQLiteBytes>>20)
	}
	return out, updated, nil
}

func queryReturnsRows(query string) bool {
	tokens, _ := tokenizeSQL(query)
	if len(tokens) == 0 {
		return false
	}
	if tokens[0] == "SELECT" || tokens[0] == "EXPLAIN" || tokens[0] == "PRAGMA" || tokens[0] == "VALUES" {
		return true
	}
	for _, tok := range tokens {
		if tok == "RETURNING" {
			return true
		}
	}
	return false
}

func (s *Service) runSQLTx(ctx context.Context, q *store.Queries, appID uuid.UUID, query string, params []any, allowMulti bool) (SQLResult, error) {
	if err := q.EnsureCustomAppDatabase(ctx, appID); err != nil {
		return SQLResult{}, err
	}
	row, err := q.GetCustomAppDatabaseForUpdate(ctx, appID)
	if err != nil {
		return SQLResult{}, err
	}
	res, updated, err := execSQLiteBytes(ctx, row.SqliteBytes, query, params, allowMulti)
	if err != nil {
		return SQLResult{}, err
	}
	if updated != nil {
		if _, err := q.UpdateCustomAppDatabase(ctx, store.UpdateCustomAppDatabaseParams{
			AppID:       appID,
			SqliteBytes: updated,
			SizeBytes:   int32(len(updated)),
		}); err != nil {
			return SQLResult{}, err
		}
	}
	return res, nil
}

func schemaSummaryTx(ctx context.Context, dbBytes []byte) ([]SchemaObject, error) {
	if len(dbBytes) == 0 {
		return []SchemaObject{}, nil
	}
	res, _, err := execSQLiteBytes(ctx, dbBytes, `SELECT type, name, coalesce(sql, '') AS sql FROM sqlite_master WHERE type IN ('table', 'index', 'view') AND name NOT LIKE 'sqlite_%' ORDER BY type DESC, name`, nil, false)
	if err != nil {
		return nil, err
	}
	objs := make([]SchemaObject, 0, len(res.Rows))
	for _, r := range res.Rows {
		objs = append(objs, SchemaObject{
			Type: fmt.Sprint(r["type"]),
			Name: fmt.Sprint(r["name"]),
			SQL:  fmt.Sprint(r["sql"]),
		})
	}
	return objs, nil
}

func (s *Service) lookupAppIDForSQL(ctx context.Context, ws, userID uuid.UUID, slug string) (uuid.UUID, error) {
	app, err := store.New(s.Pool).GetCustomAppBySlug(ctx, store.GetCustomAppBySlugParams{
		WorkspaceID: ws,
		UserID:      userID,
		Slug:        slug,
	})
	if errors.Is(err, pgx.ErrNoRows) {
		return uuid.Nil, apperr.ErrNotFound
	}
	if err != nil {
		return uuid.Nil, err
	}
	return app.ID, nil
}

func (s *Service) runReadBatch(ctx context.Context, appID uuid.UUID, stmts []SQLStatement) (SQLBatchResult, error) {
	q := store.New(s.Pool)
	meta, err := q.GetCustomAppDatabaseMeta(ctx, appID)
	if errors.Is(err, pgx.ErrNoRows) {
		if err := q.EnsureCustomAppDatabase(ctx, appID); err != nil {
			return SQLBatchResult{}, err
		}
		meta, err = q.GetCustomAppDatabaseMeta(ctx, appID)
	}
	if err != nil {
		return SQLBatchResult{}, err
	}

	timeout := sqlTimeout
	if len(stmts) > 1 {
		timeout = sqlBatchTimeout
	}
	qctx, cancel := context.WithTimeout(ctx, timeout)
	defer cancel()

	execReads := func(db *sql.DB) (SQLBatchResult, error) {
		results := make([]SQLResult, len(stmts))
		if len(stmts) == 1 {
			res, err := runSingleSQLStmt(qctx, db, stmts[0].Query, stmts[0].Params, true, false)
			if err != nil {
				return SQLBatchResult{}, err
			}
			results[0] = res
			return SQLBatchResult{Results: results, ReadOnly: true}, nil
		}
		tx, err := db.BeginTx(qctx, &sql.TxOptions{ReadOnly: true})
		if err != nil {
			return SQLBatchResult{}, err
		}
		defer tx.Rollback()
		for i, st := range stmts {
			res, err := runSingleSQLStmt(qctx, tx, st.Query, st.Params, true, false)
			if err != nil {
				return SQLBatchResult{}, err
			}
			results[i] = res
		}
		return SQLBatchResult{Results: results, ReadOnly: true}, nil
	}

	var entry *sqliteCacheEntry
	for {
		entry = s.sqliteEntry(appID)

		// Fast path: concurrent WAL readers without taking a Postgres row lock.
		entry.mu.RLock()
		if entry.evicted {
			entry.mu.RUnlock()
			continue
		}
		if entry.loaded && entry.revision == meta.Revision && entry.roDB != nil {
			res, err := execReads(entry.roDB)
			entry.mu.RUnlock()
			return res, err
		}
		entry.mu.RUnlock()

		// Cache miss or stale revision: hydrate under write lock, still without FOR UPDATE.
		entry.mu.Lock()
		if entry.evicted {
			entry.mu.Unlock()
			continue
		}
		break
	}
	defer entry.mu.Unlock()
	if !entry.loaded || entry.revision != meta.Revision || entry.roDB == nil {
		row, err := q.GetCustomAppDatabase(ctx, appID)
		if err != nil {
			return SQLBatchResult{}, err
		}
		if err := entry.hydrateLocked(qctx, row.SqliteBytes, row.Revision); err != nil {
			return SQLBatchResult{}, err
		}
	}
	return execReads(entry.roDB)
}

func (s *Service) runWriteBatch(ctx context.Context, appID uuid.UUID, stmts []SQLStatement, perStmtReadOnly []bool) (SQLBatchResult, error) {
	timeout := sqlTimeout
	if len(stmts) > 1 {
		timeout = sqlBatchTimeout
	}
	qctx, cancel := context.WithTimeout(ctx, timeout)
	defer cancel()

	var entry *sqliteCacheEntry
	for {
		entry = s.sqliteEntry(appID)
		entry.mu.Lock()
		if entry.evicted {
			entry.mu.Unlock()
			continue
		}
		break
	}
	defer entry.mu.Unlock()

	var out SQLBatchResult
	var newRev int64
	sqliteCommitted := false

	err := pgx.BeginTxFunc(ctx, s.Pool, pgx.TxOptions{}, func(tx pgx.Tx) error {
		q := store.New(tx)
		if err := q.EnsureCustomAppDatabase(ctx, appID); err != nil {
			return err
		}
		row, err := q.GetCustomAppDatabaseForUpdate(ctx, appID)
		if err != nil {
			return err
		}
		if !entry.loaded || entry.revision != row.Revision || entry.db == nil {
			if err := entry.hydrateLocked(qctx, row.SqliteBytes, row.Revision); err != nil {
				return err
			}
		}

		sqlTx, err := entry.db.BeginTx(qctx, nil)
		if err != nil {
			return err
		}
		results := make([]SQLResult, len(stmts))
		for i, st := range stmts {
			res, err := runSingleSQLStmt(qctx, sqlTx, st.Query, st.Params, perStmtReadOnly[i], false)
			if err != nil {
				_ = sqlTx.Rollback()
				return err
			}
			results[i] = res
		}
		if err := sqlTx.Commit(); err != nil {
			_ = sqlTx.Rollback()
			return apperr.Invalid("query", "sqlite commit: %v", err)
		}
		sqliteCommitted = true

		updated, err := entry.snapshotLocked(qctx)
		if err != nil {
			return err
		}
		if len(updated) > MaxSQLiteBytes {
			return apperr.Invalid("query", "app database exceeds %d MB limit", MaxSQLiteBytes>>20)
		}
		rev, err := q.UpdateCustomAppDatabase(ctx, store.UpdateCustomAppDatabaseParams{
			AppID:       appID,
			SqliteBytes: updated,
			SizeBytes:   int32(len(updated)),
		})
		if err != nil {
			return err
		}
		newRev = rev
		out = SQLBatchResult{Results: results, ReadOnly: false}
		return nil
	})
	if err != nil {
		// If SQLite committed locally before Postgres rolled back (e.g. size cap
		// or commit error), discard the local cache so the next call re-hydrates
		// cleanly from Postgres.
		if sqliteCommitted {
			entry.closeHandleLocked()
		}
		return SQLBatchResult{}, err
	}
	entry.revision = newRev
	return out, nil
}

func (s *Service) QuerySQL(ctx context.Context, ws, userID uuid.UUID, slug, query string, params []any) (SQLResult, error) {
	readOnly, err := ClassifySQL(query)
	if err != nil {
		return SQLResult{}, err
	}
	appID, err := s.lookupAppIDForSQL(ctx, ws, userID, slug)
	if err != nil {
		return SQLResult{}, err
	}
	stmts := []SQLStatement{{Query: query, Params: params}}
	if readOnly {
		batch, err := s.runReadBatch(ctx, appID, stmts)
		if err != nil {
			return SQLResult{}, err
		}
		return batch.Results[0], nil
	}
	batch, err := s.runWriteBatch(ctx, appID, stmts, []bool{false})
	if err != nil {
		return SQLResult{}, err
	}
	return batch.Results[0], nil
}

// BatchSQL executes 1–MaxBatchStatements parameterized SQLite statements inside
// one atomic transaction (read-only snapshot when every statement is read-only;
// atomic BEGIN/COMMIT with full rollback on error when any statement writes).
func (s *Service) BatchSQL(ctx context.Context, ws, userID uuid.UUID, slug string, stmts []SQLStatement) (SQLBatchResult, error) {
	allReadOnly, perStmtReadOnly, err := ClassifySQLBatch(stmts)
	if err != nil {
		return SQLBatchResult{}, err
	}
	appID, err := s.lookupAppIDForSQL(ctx, ws, userID, slug)
	if err != nil {
		return SQLBatchResult{}, err
	}
	if allReadOnly {
		return s.runReadBatch(ctx, appID, stmts)
	}
	return s.runWriteBatch(ctx, appID, stmts, perStmtReadOnly)
}
