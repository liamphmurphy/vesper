package dbstudio

import (
	"context"
	"database/sql"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"math"
	"net/url"
	"os"
	"path/filepath"
	"strings"
	"time"
	"unicode"
	"unicode/utf8"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"
	"github.com/jackc/pgx/v5/pgtype"
	"github.com/jackc/pgx/v5/pgxpool"
	_ "modernc.org/sqlite"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/customapps"
	"github.com/liamphmurphy/vesper/server/internal/secrets"
)

const sqliteDriverName = "sqlite"

// Service implements Native Database Studio across Vesper's built-in Postgres,
// auto-discovered Custom App SQLite databases, and user-saved connections.
type Service struct {
	Pool    *pgxpool.Pool
	Secrets *secrets.Box
}

// resolvedConn is the internal representation of an opened/resolved connection.
type resolvedConn struct {
	id             string
	savedID        *uuid.UUID
	source         string
	driver         string
	readOnlyForced bool
	useVesperPool  bool
	pgDSN          string
	sqlitePath     string
	customAppID    uuid.UUID
	customAppSlug  string
}

// ListConnections returns the built-in Vesper read-only Postgres connection,
// auto-discovered Custom App SQLite databases, and user-saved connections.
// Raw DSNs and ciphertexts are never returned.
func (s *Service) ListConnections(ctx context.Context, ws, userID uuid.UUID) ([]Connection, error) {
	conns := []Connection{
		{
			ID:              BuiltinVesperLocalID,
			Source:          SourceBuiltin,
			Name:            "Vesper Local Postgres",
			Driver:          DriverPostgres,
			HostLabel:       "embedded/local",
			DatabaseName:    "vesper",
			ReadOnlyDefault: true,
			ReadOnlyForced:  true,
			Color:           "#6366f1",
		},
	}

	// Auto-discover Custom Apps SQLite databases for this workspace & user.
	appRows, err := s.Pool.Query(ctx, `
		SELECT a.slug, a.name, COALESCE(d.size_bytes, COALESCE(octet_length(d.sqlite_bytes), 0))::bigint
		FROM custom_apps a
		LEFT JOIN custom_app_databases d ON d.app_id = a.id
		WHERE a.workspace_id = $1 AND a.user_id = $2
		ORDER BY a.name ASC
	`, ws, userID)
	if err != nil {
		return nil, fmt.Errorf("dbstudio: list custom apps: %w", err)
	}
	defer appRows.Close()
	for appRows.Next() {
		var slug, name string
		var sizeBytes int64
		if err := appRows.Scan(&slug, &name, &sizeBytes); err != nil {
			return nil, fmt.Errorf("dbstudio: scan custom app: %w", err)
		}
		conns = append(conns, Connection{
			ID:              CustomAppPrefix + slug,
			Source:          SourceCustomApp,
			Name:            name + " (App SQLite)",
			Driver:          DriverSQLite,
			HostLabel:       "custom-app/" + slug,
			DatabaseName:    slug + ".db",
			ReadOnlyDefault: true,
			ReadOnlyForced:  false,
			Color:           "#10b981",
			SizeBytes:       sizeBytes,
		})
	}
	if err := appRows.Err(); err != nil {
		return nil, fmt.Errorf("dbstudio: list custom apps rows: %w", err)
	}

	// Saved user connections (never returning dsn_nonce or dsn_ciphertext).
	savedRows, err := s.Pool.Query(ctx, `
		SELECT id, name, driver, host_label, database_name, read_only_default,
		       color, last_connected_at, last_error, created_at, updated_at
		FROM db_studio_connections
		WHERE workspace_id = $1 AND user_id = $2
		ORDER BY name ASC
	`, ws, userID)
	if err != nil {
		return nil, fmt.Errorf("dbstudio: list saved connections: %w", err)
	}
	defer savedRows.Close()
	for savedRows.Next() {
		var (
			id              uuid.UUID
			name            string
			driver          string
			hostLabel       string
			dbName          string
			readOnlyDefault bool
			color           string
			lastConnAt      *time.Time
			lastErr         string
			createdAt       time.Time
			updatedAt       time.Time
		)
		if err := savedRows.Scan(
			&id, &name, &driver, &hostLabel, &dbName, &readOnlyDefault,
			&color, &lastConnAt, &lastErr, &createdAt, &updatedAt,
		); err != nil {
			return nil, fmt.Errorf("dbstudio: scan saved connection: %w", err)
		}
		ca, ua := createdAt, updatedAt
		conns = append(conns, Connection{
			ID:              id.String(),
			Source:          SourceSaved,
			Name:            name,
			Driver:          driver,
			HostLabel:       hostLabel,
			DatabaseName:    dbName,
			ReadOnlyDefault: readOnlyDefault,
			ReadOnlyForced:  false,
			Color:           color,
			LastConnectedAt: lastConnAt,
			LastError:       lastErr,
			CreatedAt:       &ca,
			UpdatedAt:       &ua,
		})
	}
	if err := savedRows.Err(); err != nil {
		return nil, fmt.Errorf("dbstudio: list saved connections rows: %w", err)
	}

	return conns, nil
}

// CreateConnection validates and persists a new Postgres (encrypted via Secrets)
// or SQLite connection.
func (s *Service) CreateConnection(ctx context.Context, ws, userID uuid.UUID, in CreateConnectionInput) (Connection, error) {
	name := strings.TrimSpace(in.Name)
	if name == "" || len(name) > 120 {
		return Connection{}, apperr.Invalid("name", "must be 1–120 characters")
	}
	driver := strings.ToLower(strings.TrimSpace(in.Driver))
	if driver != DriverPostgres && driver != DriverSQLite {
		return Connection{}, apperr.Invalid("driver", "must be 'postgres' or 'sqlite'")
	}

	readOnlyDefault := true
	if in.ReadOnlyDefault != nil {
		readOnlyDefault = *in.ReadOnlyDefault
	}
	color := strings.TrimSpace(in.Color)
	if color == "" {
		color = "#0ea5e9"
	}

	id := uuid.Must(uuid.NewV7())
	var (
		hostLabel     string
		dbName        string
		dsnNonce      []byte
		dsnCiphertext []byte
		sqlitePath    string
	)

	switch driver {
	case DriverPostgres:
		dsn := strings.TrimSpace(in.DSN)
		if dsn == "" {
			return Connection{}, apperr.Invalid("dsn", "Postgres DSN is required")
		}
		if s.Secrets == nil {
			return Connection{}, secrets.ErrNoKey
		}
		var err error
		hostLabel, dbName, err = parsePostgresDSN(dsn)
		if err != nil {
			return Connection{}, apperr.Invalid("dsn", "invalid Postgres DSN: %v", err)
		}
		dsnNonce, dsnCiphertext, err = s.Secrets.Seal(ws, connSecretScope(id), []byte(dsn))
		if err != nil {
			return Connection{}, fmt.Errorf("dbstudio: seal dsn: %w", err)
		}

	case DriverSQLite:
		rawPath := strings.TrimSpace(in.SQLitePath)
		cleanPath, err := validateSQLitePath(rawPath)
		if err != nil {
			return Connection{}, err
		}
		sqlitePath = cleanPath
		hostLabel = filepath.Dir(cleanPath)
		dbName = filepath.Base(cleanPath)
	}

	var createdAt, updatedAt time.Time
	err := s.Pool.QueryRow(ctx, `
		INSERT INTO db_studio_connections (
			id, workspace_id, user_id, name, driver, host_label, database_name,
			read_only_default, dsn_nonce, dsn_ciphertext, sqlite_path, color
		) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)
		RETURNING created_at, updated_at
	`, id, ws, userID, name, driver, hostLabel, dbName,
		readOnlyDefault, dsnNonce, dsnCiphertext, sqlitePath, color,
	).Scan(&createdAt, &updatedAt)
	if err != nil {
		return Connection{}, fmt.Errorf("dbstudio: create connection: %w", err)
	}

	return Connection{
		ID:              id.String(),
		Source:          SourceSaved,
		Name:            name,
		Driver:          driver,
		HostLabel:       hostLabel,
		DatabaseName:    dbName,
		ReadOnlyDefault: readOnlyDefault,
		ReadOnlyForced:  false,
		Color:           color,
		CreatedAt:       &createdAt,
		UpdatedAt:       &updatedAt,
	}, nil
}

// DeleteConnection removes a saved user connection.
func (s *Service) DeleteConnection(ctx context.Context, ws, userID, id uuid.UUID) error {
	tag, err := s.Pool.Exec(ctx, `
		DELETE FROM db_studio_connections
		WHERE id = $1 AND workspace_id = $2 AND user_id = $3
	`, id, ws, userID)
	if err != nil {
		return fmt.Errorf("dbstudio: delete connection: %w", err)
	}
	if tag.RowsAffected() == 0 {
		return apperr.ErrNotFound
	}
	return nil
}

// TestConnection verifies connectivity to connKey, records last_connected_at or
// last_error on saved connections, and returns latency + server version.
func (s *Service) TestConnection(ctx context.Context, ws, userID uuid.UUID, connKey string) (ConnectionTestResult, error) {
	rc, err := s.resolveConnection(ctx, ws, userID, connKey)
	if err != nil {
		return ConnectionTestResult{}, err
	}

	tctx, cancel := context.WithTimeout(ctx, 10*time.Second)
	defer cancel()

	start := time.Now()
	var version string
	var connErr error

	switch rc.driver {
	case DriverPostgres:
		version, connErr = s.testPostgres(tctx, rc)
	case DriverSQLite:
		version, connErr = s.testSQLite(tctx, rc)
	default:
		connErr = fmt.Errorf("unsupported driver %q", rc.driver)
	}
	latency := time.Since(start).Milliseconds()

	if rc.savedID != nil {
		if connErr == nil {
			_, _ = s.Pool.Exec(ctx, `
				UPDATE db_studio_connections
				SET last_connected_at = now(), last_error = '', updated_at = now()
				WHERE id = $1 AND workspace_id = $2 AND user_id = $3
			`, *rc.savedID, ws, userID)
		} else {
			_, _ = s.Pool.Exec(ctx, `
				UPDATE db_studio_connections
				SET last_error = $1, updated_at = now()
				WHERE id = $2 AND workspace_id = $3 AND user_id = $4
			`, connErr.Error(), *rc.savedID, ws, userID)
		}
	}

	if connErr != nil {
		return ConnectionTestResult{
			OK:        false,
			LatencyMS: latency,
			Error:     connErr.Error(),
		}, nil
	}
	return ConnectionTestResult{
		OK:            true,
		LatencyMS:     latency,
		ServerVersion: version,
	}, nil
}

func (s *Service) testPostgres(ctx context.Context, rc *resolvedConn) (string, error) {
	if rc.useVesperPool {
		var version string
		if err := s.Pool.QueryRow(ctx, "SELECT version()").Scan(&version); err != nil {
			return "", err
		}
		return version, nil
	}
	conn, err := pgx.Connect(ctx, rc.pgDSN)
	if err != nil {
		return "", err
	}
	defer conn.Close(ctx)
	var version string
	if err := conn.QueryRow(ctx, "SELECT version()").Scan(&version); err != nil {
		return "", err
	}
	return version, nil
}

func (s *Service) testSQLite(ctx context.Context, rc *resolvedConn) (string, error) {
	db, cleanup, err := s.openSQLite(ctx, rc, true)
	if err != nil {
		return "", err
	}
	defer cleanup()
	var version string
	if err := db.QueryRowContext(ctx, "SELECT sqlite_version()").Scan(&version); err != nil {
		return "", err
	}
	return "SQLite " + version, nil
}

// InspectSchema introspects tables, columns, primary/foreign keys, indexes,
// and generates a compact SummaryDDL suitable for LLM persona context.
func (s *Service) InspectSchema(ctx context.Context, ws, userID uuid.UUID, connKey string) (SchemaGraph, error) {
	rc, err := s.resolveConnection(ctx, ws, userID, connKey)
	if err != nil {
		return SchemaGraph{}, err
	}

	ictx, cancel := context.WithTimeout(ctx, 15*time.Second)
	defer cancel()

	switch rc.driver {
	case DriverPostgres:
		return s.inspectPostgresSchema(ictx, rc)
	case DriverSQLite:
		return s.inspectSQLiteSchema(ictx, rc)
	default:
		return SchemaGraph{}, apperr.Invalid("driver", "unsupported driver %q", rc.driver)
	}
}

func (s *Service) inspectPostgresSchema(ctx context.Context, rc *resolvedConn) (SchemaGraph, error) {
	sg := SchemaGraph{
		ConnectionID: rc.id,
		Driver:       DriverPostgres,
		Tables:       []TableSchema{},
		ForeignKeys:  []ForeignKeyEdge{},
	}

	var tx pgx.Tx
	var closeFn func()
	if rc.useVesperPool {
		var err error
		tx, err = s.Pool.BeginTx(ctx, pgx.TxOptions{AccessMode: pgx.ReadOnly})
		if err != nil {
			return sg, fmt.Errorf("dbstudio: begin inspect tx: %w", err)
		}
		closeFn = func() { _ = tx.Rollback(ctx) }
	} else {
		conn, err := pgx.Connect(ctx, rc.pgDSN)
		if err != nil {
			return sg, fmt.Errorf("dbstudio: connect postgres: %w", err)
		}
		tx, err = conn.BeginTx(ctx, pgx.TxOptions{AccessMode: pgx.ReadOnly})
		if err != nil {
			_ = conn.Close(ctx)
			return sg, fmt.Errorf("dbstudio: begin inspect tx: %w", err)
		}
		closeFn = func() {
			_ = tx.Rollback(ctx)
			_ = conn.Close(ctx)
		}
	}
	defer closeFn()

	type tableKey struct {
		schema string
		name   string
	}
	tableIdx := make(map[tableKey]int)

	// 1. Tables and views with pg_class row estimates.
	tRows, err := tx.Query(ctx, `
		SELECT t.table_schema,
		       t.table_name,
		       CASE WHEN t.table_type = 'VIEW' THEN 'view' ELSE 'table' END AS kind,
		       GREATEST(COALESCE(c.reltuples, 0), 0)::bigint AS row_estimate
		FROM information_schema.tables t
		LEFT JOIN pg_namespace n ON n.nspname = t.table_schema
		LEFT JOIN pg_class c ON c.relnamespace = n.oid AND c.relname = t.table_name
		WHERE t.table_schema NOT IN ('pg_catalog', 'information_schema')
		  AND t.table_schema NOT LIKE 'pg_toast%'
		  AND t.table_schema NOT LIKE 'pg_temp%'
		ORDER BY t.table_schema, t.table_name
	`)
	if err != nil {
		return sg, fmt.Errorf("dbstudio: query tables: %w", err)
	}
	for tRows.Next() {
		var ts TableSchema
		if err := tRows.Scan(&ts.Schema, &ts.Name, &ts.Kind, &ts.RowEstimate); err != nil {
			tRows.Close()
			return sg, err
		}
		ts.Columns = []ColumnSchema{}
		ts.Indexes = []IndexSchema{}
		tableIdx[tableKey{schema: ts.Schema, name: ts.Name}] = len(sg.Tables)
		sg.Tables = append(sg.Tables, ts)
	}
	tRows.Close()
	if err := tRows.Err(); err != nil {
		return sg, err
	}

	// 2. Primary keys.
	type colKey struct {
		schema string
		table  string
		col    string
	}
	pkSet := make(map[colKey]bool)
	pkRows, err := tx.Query(ctx, `
		SELECT n.nspname, c.relname, a.attname
		FROM pg_constraint con
		JOIN pg_class c ON c.oid = con.conrelid
		JOIN pg_namespace n ON n.oid = c.relnamespace
		JOIN unnest(con.conkey) WITH ORDINALITY AS k(attnum, ord) ON true
		JOIN pg_attribute a ON a.attrelid = c.oid AND a.attnum = k.attnum
		WHERE con.contype = 'p'
		  AND n.nspname NOT IN ('pg_catalog', 'information_schema')
	`)
	if err != nil {
		return sg, fmt.Errorf("dbstudio: query primary keys: %w", err)
	}
	for pkRows.Next() {
		var k colKey
		if err := pkRows.Scan(&k.schema, &k.table, &k.col); err != nil {
			pkRows.Close()
			return sg, err
		}
		pkSet[k] = true
	}
	pkRows.Close()
	if err := pkRows.Err(); err != nil {
		return sg, err
	}

	// 3. Foreign keys.
	fkByCol := make(map[colKey]ForeignKeyEdge)
	fkRows, err := tx.Query(ctx, `
		SELECT con.conname,
		       src_ns.nspname, src_cls.relname, src_att.attname,
		       dst_ns.nspname, dst_cls.relname, dst_att.attname
		FROM pg_constraint con
		JOIN pg_class src_cls ON src_cls.oid = con.conrelid
		JOIN pg_namespace src_ns ON src_ns.oid = src_cls.relnamespace
		JOIN pg_class dst_cls ON dst_cls.oid = con.confrelid
		JOIN pg_namespace dst_ns ON dst_ns.oid = dst_cls.relnamespace
		JOIN unnest(con.conkey) WITH ORDINALITY AS sk(attnum, ord) ON true
		JOIN unnest(con.confkey) WITH ORDINALITY AS dk(attnum, ord) ON dk.ord = sk.ord
		JOIN pg_attribute src_att ON src_att.attrelid = src_cls.oid AND src_att.attnum = sk.attnum
		JOIN pg_attribute dst_att ON dst_att.attrelid = dst_cls.oid AND dst_att.attnum = dk.attnum
		WHERE con.contype = 'f'
		  AND src_ns.nspname NOT IN ('pg_catalog', 'information_schema')
		ORDER BY src_ns.nspname, src_cls.relname, con.conname, sk.ord
	`)
	if err != nil {
		return sg, fmt.Errorf("dbstudio: query foreign keys: %w", err)
	}
	for fkRows.Next() {
		var fk ForeignKeyEdge
		if err := fkRows.Scan(
			&fk.ConstraintName,
			&fk.FromSchema, &fk.FromTable, &fk.FromColumn,
			&fk.ToSchema, &fk.ToTable, &fk.ToColumn,
		); err != nil {
			fkRows.Close()
			return sg, err
		}
		sg.ForeignKeys = append(sg.ForeignKeys, fk)
		fkByCol[colKey{schema: fk.FromSchema, table: fk.FromTable, col: fk.FromColumn}] = fk
	}
	fkRows.Close()
	if err := fkRows.Err(); err != nil {
		return sg, err
	}

	// 4. Columns.
	cRows, err := tx.Query(ctx, `
		SELECT table_schema, table_name, column_name,
		       CASE
		         WHEN data_type = 'USER-DEFINED' THEN udt_name
		         WHEN data_type = 'ARRAY' THEN udt_name
		         ELSE data_type
		       END AS data_type,
		       is_nullable = 'YES' AS nullable,
		       COALESCE(column_default, '') AS column_default
		FROM information_schema.columns
		WHERE table_schema NOT IN ('pg_catalog', 'information_schema')
		  AND table_schema NOT LIKE 'pg_toast%'
		  AND table_schema NOT LIKE 'pg_temp%'
		ORDER BY table_schema, table_name, ordinal_position
	`)
	if err != nil {
		return sg, fmt.Errorf("dbstudio: query columns: %w", err)
	}
	for cRows.Next() {
		var schemaName, tableName string
		var col ColumnSchema
		if err := cRows.Scan(&schemaName, &tableName, &col.Name, &col.DataType, &col.Nullable, &col.DefaultValue); err != nil {
			cRows.Close()
			return sg, err
		}
		idx, ok := tableIdx[tableKey{schema: schemaName, name: tableName}]
		if !ok {
			continue
		}
		ck := colKey{schema: schemaName, table: tableName, col: col.Name}
		col.IsPrimaryKey = pkSet[ck]
		if fk, isFK := fkByCol[ck]; isFK {
			col.IsForeignKey = true
			if fk.ToSchema != "" && fk.ToSchema != schemaName {
				col.ReferencesTable = fk.ToSchema + "." + fk.ToTable
			} else {
				col.ReferencesTable = fk.ToTable
			}
			col.ReferencesColumn = fk.ToColumn
		}
		sg.Tables[idx].Columns = append(sg.Tables[idx].Columns, col)
	}
	cRows.Close()
	if err := cRows.Err(); err != nil {
		return sg, err
	}

	// 5. Indexes.
	iRows, err := tx.Query(ctx, `
		SELECT n.nspname, t.relname, i.relname, ix.indisunique, ix.indisprimary,
		       pg_get_indexdef(ix.indexrelid),
		       COALESCE(
		         (SELECT array_agg(a.attname ORDER BY ord)
		          FROM unnest(ix.indkey) WITH ORDINALITY AS k(attnum, ord)
		          JOIN pg_attribute a ON a.attrelid = t.oid AND a.attnum = k.attnum),
		         ARRAY[]::text[]
		       ) AS cols
		FROM pg_index ix
		JOIN pg_class t ON t.oid = ix.indrelid
		JOIN pg_class i ON i.oid = ix.indexrelid
		JOIN pg_namespace n ON n.oid = t.relnamespace
		WHERE n.nspname NOT IN ('pg_catalog', 'information_schema')
		  AND n.nspname NOT LIKE 'pg_toast%'
		  AND n.nspname NOT LIKE 'pg_temp%'
		ORDER BY n.nspname, t.relname, i.relname
	`)
	if err != nil {
		return sg, fmt.Errorf("dbstudio: query indexes: %w", err)
	}
	for iRows.Next() {
		var schemaName, tableName string
		var idxSchema IndexSchema
		if err := iRows.Scan(&schemaName, &tableName, &idxSchema.Name, &idxSchema.Unique, &idxSchema.Primary, &idxSchema.Definition, &idxSchema.Columns); err != nil {
			iRows.Close()
			return sg, err
		}
		if tIdx, ok := tableIdx[tableKey{schema: schemaName, name: tableName}]; ok {
			if idxSchema.Columns == nil {
				idxSchema.Columns = []string{}
			}
			sg.Tables[tIdx].Indexes = append(sg.Tables[tIdx].Indexes, idxSchema)
		}
	}
	iRows.Close()
	if err := iRows.Err(); err != nil {
		return sg, err
	}

	// 6. Generate per-table DDL and compact SummaryDDL.
	var summary strings.Builder
	for i := range sg.Tables {
		ddl := formatTableDDL(sg.Tables[i])
		sg.Tables[i].DDL = ddl
		if i > 0 {
			summary.WriteString("\n\n")
		}
		summary.WriteString(ddl)
	}
	sg.SummaryDDL = summary.String()
	return sg, nil
}

func (s *Service) inspectSQLiteSchema(ctx context.Context, rc *resolvedConn) (SchemaGraph, error) {
	sg := SchemaGraph{
		ConnectionID: rc.id,
		Driver:       DriverSQLite,
		Tables:       []TableSchema{},
		ForeignKeys:  []ForeignKeyEdge{},
	}

	db, cleanup, err := s.openSQLite(ctx, rc, true)
	if err != nil {
		return sg, err
	}
	defer cleanup()

	rows, err := db.QueryContext(ctx, `
		SELECT type, name, COALESCE(sql, '')
		FROM sqlite_master
		WHERE type IN ('table', 'view') AND name NOT LIKE 'sqlite_%'
		ORDER BY name ASC
	`)
	if err != nil {
		return sg, fmt.Errorf("dbstudio: sqlite_master: %w", err)
	}
	for rows.Next() {
		var kind, name, ddl string
		if err := rows.Scan(&kind, &name, &ddl); err != nil {
			rows.Close()
			return sg, err
		}
		sg.Tables = append(sg.Tables, TableSchema{
			Schema:  "main",
			Name:    name,
			Kind:    kind,
			Columns: []ColumnSchema{},
			Indexes: []IndexSchema{},
			DDL:     ddl,
		})
	}
	rows.Close()
	if err := rows.Err(); err != nil {
		return sg, err
	}

	var summary strings.Builder
	for i := range sg.Tables {
		tbl := &sg.Tables[i]
		qTable := quoteIdent(tbl.Name)

		// Foreign keys first so we can annotate columns.
		fkByCol := make(map[string]ForeignKeyEdge)
		if tbl.Kind == "table" {
			fkRows, err := db.QueryContext(ctx, fmt.Sprintf("PRAGMA foreign_key_list(%s)", qTable))
			if err == nil {
				for fkRows.Next() {
					var (
						id, seq                                    int
						refTable, fromCol, toCol, onUpd, onDel, mt string
					)
					if scanErr := fkRows.Scan(&id, &seq, &refTable, &fromCol, &toCol, &onUpd, &onDel, &mt); scanErr == nil {
						fk := ForeignKeyEdge{
							ConstraintName: fmt.Sprintf("fk_%s_%d_%d", tbl.Name, id, seq),
							FromSchema:     "main",
							FromTable:      tbl.Name,
							FromColumn:     fromCol,
							ToSchema:       "main",
							ToTable:        refTable,
							ToColumn:       toCol,
						}
						sg.ForeignKeys = append(sg.ForeignKeys, fk)
						fkByCol[fromCol] = fk
					}
				}
				fkRows.Close()
			}
		}

		// Columns.
		colRows, err := db.QueryContext(ctx, fmt.Sprintf("PRAGMA table_info(%s)", qTable))
		if err != nil {
			return sg, fmt.Errorf("dbstudio: pragma table_info(%s): %w", tbl.Name, err)
		}
		for colRows.Next() {
			var (
				cid      int
				name     string
				dataType string
				notNull  int
				dflt     sql.NullString
				pk       int
			)
			if err := colRows.Scan(&cid, &name, &dataType, &notNull, &dflt, &pk); err != nil {
				colRows.Close()
				return sg, err
			}
			col := ColumnSchema{
				Name:         name,
				DataType:     dataType,
				Nullable:     notNull == 0,
				DefaultValue: dflt.String,
				IsPrimaryKey: pk > 0,
			}
			if fk, ok := fkByCol[name]; ok {
				col.IsForeignKey = true
				col.ReferencesTable = fk.ToTable
				col.ReferencesColumn = fk.ToColumn
			}
			tbl.Columns = append(tbl.Columns, col)
		}
		colRows.Close()

		// Indexes.
		if tbl.Kind == "table" {
			idxRows, err := db.QueryContext(ctx, fmt.Sprintf("PRAGMA index_list(%s)", qTable))
			if err == nil {
				type rawIdx struct {
					name    string
					unique  bool
					primary bool
				}
				var rawIndexes []rawIdx
				for idxRows.Next() {
					var (
						seq     int
						name    string
						unique  int
						origin  string
						partial int
					)
					if scanErr := idxRows.Scan(&seq, &name, &unique, &origin, &partial); scanErr == nil {
						rawIndexes = append(rawIndexes, rawIdx{
							name:    name,
							unique:  unique != 0,
							primary: origin == "pk",
						})
					}
				}
				idxRows.Close()

				for _, ri := range rawIndexes {
					cols := []string{}
					infoRows, infoErr := db.QueryContext(ctx, fmt.Sprintf("PRAGMA index_info(%s)", quoteIdent(ri.name)))
					if infoErr == nil {
						for infoRows.Next() {
							var seqno, cid int
							var colName sql.NullString
							if scanErr := infoRows.Scan(&seqno, &cid, &colName); scanErr == nil && colName.Valid {
								cols = append(cols, colName.String)
							}
						}
						infoRows.Close()
					}
					tbl.Indexes = append(tbl.Indexes, IndexSchema{
						Name:    ri.name,
						Columns: cols,
						Unique:  ri.unique,
						Primary: ri.primary,
					})
				}
			}

			// Row count estimate (exact count for SQLite tables).
			var cnt int64
			if err := db.QueryRowContext(ctx, fmt.Sprintf("SELECT COUNT(*) FROM %s", qTable)).Scan(&cnt); err == nil {
				tbl.RowEstimate = cnt
			}
		}

		if tbl.DDL == "" {
			tbl.DDL = formatTableDDL(*tbl)
		}
		if i > 0 {
			summary.WriteString("\n\n")
		}
		summary.WriteString(tbl.DDL)
	}
	sg.SummaryDDL = summary.String()
	return sg, nil
}

// RunQuery executes SQL against connKey with strict read-only and timeout/row-cap guards.
func (s *Service) RunQuery(ctx context.Context, ws, userID uuid.UUID, connKey string, req QueryRequest) (QueryResult, error) {
	sqlText := strings.TrimSpace(req.SQL)
	if sqlText == "" {
		return QueryResult{}, apperr.Invalid("sql", "SQL query is empty")
	}

	rc, err := s.resolveConnection(ctx, ws, userID, connKey)
	if err != nil {
		return QueryResult{}, err
	}

	effectiveReadOnly := req.ForceReadOnly || req.ReadOnly || rc.readOnlyForced
	maxRows := req.MaxRows
	if maxRows <= 0 {
		maxRows = DefaultMaxRows
	}
	if maxRows > MaxRowsCap {
		maxRows = MaxRowsCap
	}
	timeoutMS := req.TimeoutMS
	if timeoutMS <= 0 {
		timeoutMS = DefaultTimeoutMS
	}
	if timeoutMS > MaxTimeoutMS {
		timeoutMS = MaxTimeoutMS
	}

	qctx, cancel := context.WithTimeout(ctx, time.Duration(timeoutMS)*time.Millisecond)
	defer cancel()

	switch rc.driver {
	case DriverPostgres:
		return s.runPostgresQuery(qctx, rc, sqlText, effectiveReadOnly, maxRows, timeoutMS)
	case DriverSQLite:
		return s.runSQLiteQuery(qctx, rc, sqlText, effectiveReadOnly, maxRows)
	default:
		return QueryResult{}, apperr.Invalid("driver", "unsupported driver %q", rc.driver)
	}
}

func (s *Service) runPostgresQuery(ctx context.Context, rc *resolvedConn, sqlText string, readOnly bool, maxRows, timeoutMS int) (QueryResult, error) {
	out := QueryResult{
		Columns:     []string{},
		ColumnTypes: []string{},
		Rows:        [][]any{},
		ReadOnly:    readOnly,
	}

	txOpts := pgx.TxOptions{AccessMode: pgx.ReadWrite}
	if readOnly {
		txOpts.AccessMode = pgx.ReadOnly
	}

	var (
		tx      pgx.Tx
		closeFn func()
		err     error
	)
	if rc.useVesperPool {
		tx, err = s.Pool.BeginTx(ctx, txOpts)
		if err != nil {
			return out, fmt.Errorf("dbstudio: begin tx: %w", err)
		}
		closeFn = func() { _ = tx.Rollback(ctx) }
	} else {
		conn, cerr := pgx.Connect(ctx, rc.pgDSN)
		if cerr != nil {
			return out, fmt.Errorf("dbstudio: connect postgres: %w", cerr)
		}
		tx, err = conn.BeginTx(ctx, txOpts)
		if err != nil {
			_ = conn.Close(ctx)
			return out, fmt.Errorf("dbstudio: begin tx: %w", err)
		}
		closeFn = func() {
			_ = tx.Rollback(ctx)
			_ = conn.Close(ctx)
		}
	}
	defer closeFn()

	if _, err := tx.Exec(ctx, fmt.Sprintf("SET LOCAL statement_timeout = '%dms'", timeoutMS)); err != nil {
		return out, fmt.Errorf("dbstudio: set statement_timeout: %w", err)
	}

	start := time.Now()
	rows, err := tx.Query(ctx, sqlText)
	if err != nil {
		return out, err
	}

	fds := rows.FieldDescriptions()
	out.Columns = make([]string, len(fds))
	out.ColumnTypes = make([]string, len(fds))
	for i, fd := range fds {
		out.Columns[i] = string(fd.Name)
		out.ColumnTypes[i] = pgOIDTypeName(fd.DataTypeOID)
	}

	for rows.Next() {
		if len(out.Rows) >= maxRows {
			out.Truncated = true
			break
		}
		vals, err := rows.Values()
		if err != nil {
			rows.Close()
			return out, err
		}
		row := make([]any, len(vals))
		for i, v := range vals {
			row[i] = normalizePGValue(v)
		}
		out.Rows = append(out.Rows, row)
	}
	rows.Close()
	if err := rows.Err(); err != nil {
		return out, err
	}

	out.RowCount = len(out.Rows)
	out.RowsAffected = rows.CommandTag().RowsAffected()
	out.DurationMS = time.Since(start).Milliseconds()

	if readOnly {
		_ = tx.Rollback(ctx)
	} else {
		if err := tx.Commit(ctx); err != nil {
			return out, fmt.Errorf("dbstudio: commit tx: %w", err)
		}
	}

	return out, nil
}

func (s *Service) runSQLiteQuery(ctx context.Context, rc *resolvedConn, sqlText string, readOnly bool, maxRows int) (QueryResult, error) {
	if err := checkSQLiteBlockedTokens(sqlText); err != nil {
		return QueryResult{}, err
	}

	if rc.source == SourceCustomApp && !readOnly {
		return s.runCustomAppSQLiteWrite(ctx, rc, sqlText, maxRows)
	}

	db, cleanup, err := s.openSQLite(ctx, rc, readOnly)
	if err != nil {
		return QueryResult{}, err
	}
	defer cleanup()

	return execSQLiteQueryOnDB(ctx, db, sqlText, readOnly, maxRows)
}

func (s *Service) runCustomAppSQLiteWrite(ctx context.Context, rc *resolvedConn, sqlText string, maxRows int) (QueryResult, error) {
	var out QueryResult
	err := pgx.BeginTxFunc(ctx, s.Pool, pgx.TxOptions{}, func(tx pgx.Tx) error {
		if _, err := tx.Exec(ctx, `
			INSERT INTO custom_app_databases (app_id)
			VALUES ($1)
			ON CONFLICT (app_id) DO NOTHING
		`, rc.customAppID); err != nil {
			return err
		}
		var dbBytes []byte
		if err := tx.QueryRow(ctx, `
			SELECT sqlite_bytes FROM custom_app_databases
			WHERE app_id = $1
			FOR UPDATE
		`, rc.customAppID).Scan(&dbBytes); err != nil {
			return err
		}

		tmpDir, err := os.MkdirTemp("", "vesper-dbstudio-sql-*")
		if err != nil {
			return err
		}
		defer os.RemoveAll(tmpDir)

		dbPath := filepath.Join(tmpDir, "app.db")
		if len(dbBytes) > 0 {
			if err := os.WriteFile(dbPath, dbBytes, 0o600); err != nil {
				return err
			}
		}

		db, err := openSQLiteFile(ctx, dbPath, false)
		if err != nil {
			return err
		}
		res, execErr := execSQLiteQueryOnDB(ctx, db, sqlText, false, maxRows)
		closeErr := db.Close()
		if execErr != nil {
			return execErr
		}
		if closeErr != nil {
			return closeErr
		}

		updated, err := os.ReadFile(dbPath)
		if err != nil && !errors.Is(err, os.ErrNotExist) {
			return err
		}
		if len(updated) > customapps.MaxSQLiteBytes {
			return apperr.Invalid("sql", "app database exceeds %d MB limit", customapps.MaxSQLiteBytes>>20)
		}

		if _, err := tx.Exec(ctx, `
			UPDATE custom_app_databases
			SET sqlite_bytes = $2, size_bytes = $3, updated_at = now()
			WHERE app_id = $1
		`, rc.customAppID, updated, int32(len(updated))); err != nil {
			return err
		}
		out = res
		return nil
	})
	return out, err
}

func execSQLiteQueryOnDB(ctx context.Context, db *sql.DB, sqlText string, readOnly bool, maxRows int) (QueryResult, error) {
	out := QueryResult{
		Columns:     []string{},
		ColumnTypes: []string{},
		Rows:        [][]any{},
		ReadOnly:    readOnly,
	}

	start := time.Now()
	if readOnly || sqliteQueryReturnsRows(sqlText) {
		var (
			rows *sql.Rows
			err  error
		)
		if !readOnly {
			tx, txErr := db.BeginTx(ctx, nil)
			if txErr != nil {
				return out, txErr
			}
			rows, err = tx.QueryContext(ctx, sqlText)
			if err != nil {
				_ = tx.Rollback()
				return out, err
			}
			if scanErr := scanSQLiteRows(rows, maxRows, &out); scanErr != nil {
				rows.Close()
				_ = tx.Rollback()
				return out, scanErr
			}
			rows.Close()
			if err := tx.Commit(); err != nil {
				return out, err
			}
		} else {
			rows, err = db.QueryContext(ctx, sqlText)
			if err != nil {
				return out, err
			}
			defer rows.Close()
			if scanErr := scanSQLiteRows(rows, maxRows, &out); scanErr != nil {
				return out, scanErr
			}
		}
		out.RowCount = len(out.Rows)
		out.DurationMS = time.Since(start).Milliseconds()
		return out, nil
	}

	tx, err := db.BeginTx(ctx, nil)
	if err != nil {
		return out, err
	}
	res, err := tx.ExecContext(ctx, sqlText)
	if err != nil {
		_ = tx.Rollback()
		return out, err
	}
	if err := tx.Commit(); err != nil {
		return out, err
	}
	out.RowsAffected, _ = res.RowsAffected()
	out.DurationMS = time.Since(start).Milliseconds()
	return out, nil
}

func scanSQLiteRows(rows *sql.Rows, maxRows int, out *QueryResult) error {
	cols, err := rows.Columns()
	if err != nil {
		return err
	}
	colTypes, _ := rows.ColumnTypes()
	out.Columns = cols
	out.ColumnTypes = make([]string, len(cols))
	for i := range cols {
		if i < len(colTypes) && colTypes[i] != nil {
			out.ColumnTypes[i] = strings.ToLower(colTypes[i].DatabaseTypeName())
		}
	}

	for rows.Next() {
		if len(out.Rows) >= maxRows {
			out.Truncated = true
			break
		}
		dest := make([]any, len(cols))
		ptrs := make([]any, len(cols))
		for i := range dest {
			ptrs[i] = &dest[i]
		}
		if err := rows.Scan(ptrs...); err != nil {
			return err
		}
		row := make([]any, len(cols))
		for i, v := range dest {
			if b, ok := v.([]byte); ok {
				if utf8.Valid(b) {
					row[i] = string(b)
				} else {
					row[i] = "0x" + hex.EncodeToString(b)
				}
			} else {
				row[i] = v
			}
		}
		out.Rows = append(out.Rows, row)
	}
	return rows.Err()
}

// BrowseTable safely paginates a table or view after validating schema, table,
// and sort column against the live introspected schema (preventing SQL injection).
func (s *Service) BrowseTable(ctx context.Context, ws, userID uuid.UUID, connKey, schema, table string, limit, offset int, sortCol, sortDir string) (QueryResult, error) {
	table = strings.TrimSpace(table)
	schema = strings.TrimSpace(schema)
	sortCol = strings.TrimSpace(sortCol)
	sortDir = strings.ToUpper(strings.TrimSpace(sortDir))

	if table == "" {
		return QueryResult{}, apperr.Invalid("table", "table name is required")
	}
	if sortDir == "" {
		sortDir = "ASC"
	}
	if sortDir != "ASC" && sortDir != "DESC" {
		return QueryResult{}, apperr.Invalid("sort_dir", "must be ASC or DESC")
	}
	if limit <= 0 {
		limit = DefaultBrowseLimit
	}
	if limit > MaxBrowseLimit {
		limit = MaxBrowseLimit
	}
	if offset < 0 {
		offset = 0
	}

	sg, err := s.InspectSchema(ctx, ws, userID, connKey)
	if err != nil {
		return QueryResult{}, err
	}

	var matched *TableSchema
	for i := range sg.Tables {
		t := &sg.Tables[i]
		if t.Name != table {
			continue
		}
		if schema != "" {
			if t.Schema == schema {
				matched = t
				break
			}
			continue
		}
		// Default schema preference when schema is omitted.
		if matched == nil || t.Schema == "public" || t.Schema == "main" {
			matched = t
		}
	}
	if matched == nil {
		return QueryResult{}, apperr.Invalid("table", "unknown table %q", table)
	}

	if sortCol != "" {
		foundCol := false
		for _, c := range matched.Columns {
			if c.Name == sortCol {
				foundCol = true
				break
			}
		}
		if !foundCol {
			return QueryResult{}, apperr.Invalid("sort_col", "unknown column %q on table %q", sortCol, matched.Name)
		}
	}

	var targetRef string
	if sg.Driver == DriverPostgres && matched.Schema != "" {
		targetRef = quoteIdent(matched.Schema) + "." + quoteIdent(matched.Name)
	} else {
		targetRef = quoteIdent(matched.Name)
	}

	var q strings.Builder
	q.WriteString("SELECT * FROM ")
	q.WriteString(targetRef)
	if sortCol != "" {
		q.WriteString(" ORDER BY ")
		q.WriteString(quoteIdent(sortCol))
		q.WriteByte(' ')
		q.WriteString(sortDir)
	}
	q.WriteString(fmt.Sprintf(" LIMIT %d OFFSET %d", limit, offset))

	res, err := s.RunQuery(ctx, ws, userID, connKey, QueryRequest{
		SQL:           q.String(),
		ReadOnly:      true,
		ForceReadOnly: true,
		MaxRows:       limit,
	})
	if err != nil {
		return QueryResult{}, err
	}
	res.TotalEstimate = matched.RowEstimate
	return res, nil
}

// ExplainQuery produces a parsed execution plan tree and optimization hints for
// Postgres (EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON) in a rolled-back read-only
// transaction) or SQLite (EXPLAIN QUERY PLAN).
func (s *Service) ExplainQuery(ctx context.Context, ws, userID uuid.UUID, connKey, sqlText string, analyze bool) (ExplainPlan, error) {
	cleaned := strings.TrimSpace(strings.TrimRight(strings.TrimSpace(sqlText), ";"))
	if cleaned == "" {
		return ExplainPlan{}, apperr.Invalid("sql", "SQL query is empty")
	}

	rc, err := s.resolveConnection(ctx, ws, userID, connKey)
	if err != nil {
		return ExplainPlan{}, err
	}

	ectx, cancel := context.WithTimeout(ctx, 15*time.Second)
	defer cancel()

	switch rc.driver {
	case DriverPostgres:
		return s.explainPostgres(ectx, rc, cleaned, analyze)
	case DriverSQLite:
		return s.explainSQLite(ectx, rc, cleaned)
	default:
		return ExplainPlan{}, apperr.Invalid("driver", "unsupported driver %q", rc.driver)
	}
}

type pgExplainTop struct {
	Plan          pgExplainPlanNode `json:"Plan"`
	PlanningTime  float64           `json:"Planning Time"`
	ExecutionTime float64           `json:"Execution Time"`
}

type pgExplainPlanNode struct {
	NodeType         string              `json:"Node Type"`
	RelationName     string              `json:"Relation Name"`
	Alias            string              `json:"Alias"`
	IndexName        string              `json:"Index Name"`
	StartupCost      float64             `json:"Startup Cost"`
	TotalCost        float64             `json:"Total Cost"`
	PlanRows         float64             `json:"Plan Rows"`
	ActualRows       float64             `json:"Actual Rows"`
	ActualTotalTime  float64             `json:"Actual Total Time"`
	ActualLoops      float64             `json:"Actual Loops"`
	SharedHitBlocks  int64               `json:"Shared Hit Blocks"`
	SharedReadBlocks int64               `json:"Shared Read Blocks"`
	Filter           string              `json:"Filter"`
	Plans            []pgExplainPlanNode `json:"Plans"`
}

func (s *Service) explainPostgres(ctx context.Context, rc *resolvedConn, sqlText string, analyze bool) (ExplainPlan, error) {
	plan := ExplainPlan{
		Driver:  DriverPostgres,
		Analyze: analyze,
		Hints:   []string{},
	}

	var (
		tx      pgx.Tx
		closeFn func()
		err     error
	)
	if rc.useVesperPool {
		tx, err = s.Pool.BeginTx(ctx, pgx.TxOptions{AccessMode: pgx.ReadOnly})
		if err != nil {
			return plan, fmt.Errorf("dbstudio: begin explain tx: %w", err)
		}
		closeFn = func() { _ = tx.Rollback(ctx) }
	} else {
		conn, cerr := pgx.Connect(ctx, rc.pgDSN)
		if cerr != nil {
			return plan, fmt.Errorf("dbstudio: connect postgres: %w", cerr)
		}
		tx, err = conn.BeginTx(ctx, pgx.TxOptions{AccessMode: pgx.ReadOnly})
		if err != nil {
			_ = conn.Close(ctx)
			return plan, fmt.Errorf("dbstudio: begin explain tx: %w", err)
		}
		closeFn = func() {
			_ = tx.Rollback(ctx)
			_ = conn.Close(ctx)
		}
	}
	// Always roll back EXPLAIN transactions so even ANALYZE can never persist changes.
	defer closeFn()

	if _, err := tx.Exec(ctx, "SET LOCAL statement_timeout = '15000ms'"); err != nil {
		return plan, err
	}

	prefix := "EXPLAIN (FORMAT JSON) "
	if analyze {
		prefix = "EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON) "
	}

	var raw []byte
	if err := tx.QueryRow(ctx, prefix+sqlText).Scan(&raw); err != nil {
		return plan, err
	}
	plan.RawText = string(raw)

	var parsed []pgExplainTop
	if err := json.Unmarshal(raw, &parsed); err != nil || len(parsed) == 0 {
		return plan, fmt.Errorf("dbstudio: parse explain json: %w", err)
	}

	top := parsed[0]
	root := convertPGExplainNode(top.Plan)
	plan.TotalCost = root.TotalCost
	if analyze {
		if top.ExecutionTime > 0 {
			plan.TotalTimeMS = top.ExecutionTime
		} else {
			plan.TotalTimeMS = root.ActualTotalTimeMS
		}
	}

	hintSet := make(map[string]bool)
	annotatePGExplainNode(&root, plan.TotalTimeMS, plan.TotalCost, analyze, &plan.Hints, hintSet)
	plan.Root = &root
	return plan, nil
}

func convertPGExplainNode(n pgExplainPlanNode) ExplainNode {
	out := ExplainNode{
		NodeType:          n.NodeType,
		RelationName:      n.RelationName,
		Alias:             n.Alias,
		IndexName:         n.IndexName,
		StartupCost:       n.StartupCost,
		TotalCost:         n.TotalCost,
		PlanRows:          n.PlanRows,
		ActualRows:        n.ActualRows,
		ActualTotalTimeMS: n.ActualTotalTime,
		ActualLoops:       n.ActualLoops,
		SharedHitBlocks:   n.SharedHitBlocks,
		SharedReadBlocks:  n.SharedReadBlocks,
		Filter:            n.Filter,
	}
	if len(n.Plans) > 0 {
		out.Children = make([]ExplainNode, len(n.Plans))
		for i, c := range n.Plans {
			out.Children[i] = convertPGExplainNode(c)
		}
	}
	return out
}

func annotatePGExplainNode(n *ExplainNode, totalTime, totalCost float64, analyze bool, hints *[]string, hintSet map[string]bool) {
	if analyze && totalTime > 0 {
		n.SharePct = math.Round((n.ActualTotalTimeMS/totalTime)*1000) / 10
	} else if totalCost > 0 {
		n.SharePct = math.Round((n.TotalCost/totalCost)*1000) / 10
	}

	addHint := func(msg string) {
		n.Warnings = append(n.Warnings, msg)
		if !hintSet[msg] {
			hintSet[msg] = true
			*hints = append(*hints, msg)
		}
	}

	target := n.RelationName
	if target == "" {
		target = n.Alias
	}
	if n.NodeType == "Seq Scan" {
		if n.ActualRows >= 1000 || n.PlanRows >= 1000 || n.Filter != "" {
			if target != "" {
				addHint(fmt.Sprintf("Seq Scan on %s — consider adding an index matching the filter", target))
			} else {
				addHint("Seq Scan detected — consider adding an index")
			}
		}
	}
	if analyze && n.PlanRows > 0 && n.ActualRows > 0 {
		ratio := n.ActualRows / n.PlanRows
		if ratio >= 10 || ratio <= 0.1 {
			if target != "" {
				addHint(fmt.Sprintf("Row estimate skew on %s (planned %.0f vs actual %.0f) — run ANALYZE", target, n.PlanRows, n.ActualRows))
			} else {
				addHint(fmt.Sprintf("Row estimate skew in %s (planned %.0f vs actual %.0f)", n.NodeType, n.PlanRows, n.ActualRows))
			}
		}
	}
	if n.SharedReadBlocks > 100 {
		addHint(fmt.Sprintf("High disk reads (%d blocks) in %s", n.SharedReadBlocks, n.NodeType))
	}

	for i := range n.Children {
		annotatePGExplainNode(&n.Children[i], totalTime, totalCost, analyze, hints, hintSet)
	}
}

func (s *Service) explainSQLite(ctx context.Context, rc *resolvedConn, sqlText string) (ExplainPlan, error) {
	if err := checkSQLiteBlockedTokens(sqlText); err != nil {
		return ExplainPlan{}, err
	}

	plan := ExplainPlan{
		Driver:  DriverSQLite,
		Analyze: false,
		Hints:   []string{},
	}

	db, cleanup, err := s.openSQLite(ctx, rc, true)
	if err != nil {
		return plan, err
	}
	defer cleanup()

	rows, err := db.QueryContext(ctx, "EXPLAIN QUERY PLAN "+sqlText)
	if err != nil {
		return plan, err
	}
	defer rows.Close()

	type rawEQP struct {
		id     int
		parent int
		detail string
	}
	var rawRows []rawEQP
	var rawLines []string
	for rows.Next() {
		var id, parent, notused int
		var detail string
		if err := rows.Scan(&id, &parent, &notused, &detail); err != nil {
			return plan, err
		}
		rawRows = append(rawRows, rawEQP{id: id, parent: parent, detail: detail})
		rawLines = append(rawLines, detail)
	}
	if err := rows.Err(); err != nil {
		return plan, err
	}
	plan.RawText = strings.Join(rawLines, "\n")

	root := ExplainNode{
		NodeType: "QUERY PLAN",
		SharePct: 100,
	}
	nodeMap := map[int]*ExplainNode{0: &root}
	order := make([]int, 0, len(rawRows))
	parents := make(map[int]int, len(rawRows))
	hintSet := make(map[string]bool)

	for _, r := range rawRows {
		nodeType, rel := parseSQLiteExplainDetail(r.detail)
		n := &ExplainNode{
			NodeType:     nodeType,
			RelationName: rel,
			Detail:       r.detail,
		}
		if strings.HasPrefix(strings.ToUpper(strings.TrimSpace(r.detail)), "SCAN ") {
			msg := fmt.Sprintf("Full table scan (%s) — consider adding an index", r.detail)
			n.Warnings = append(n.Warnings, msg)
			if !hintSet[msg] {
				hintSet[msg] = true
				plan.Hints = append(plan.Hints, msg)
			}
		}
		nodeMap[r.id] = n
		parents[r.id] = r.parent
		order = append(order, r.id)
	}

	// Assemble hierarchy bottom-up in reverse insertion order so children are complete.
	childrenByParent := make(map[int][]int)
	for _, id := range order {
		p := parents[id]
		if _, ok := nodeMap[p]; !ok {
			p = 0
		}
		childrenByParent[p] = append(childrenByParent[p], id)
	}

	var buildTree func(id int) ExplainNode
	buildTree = func(id int) ExplainNode {
		n := *nodeMap[id]
		kids := childrenByParent[id]
		if len(kids) > 0 {
			n.Children = make([]ExplainNode, len(kids))
			for i, kidID := range kids {
				n.Children[i] = buildTree(kidID)
			}
		}
		return n
	}

	assembled := buildTree(0)
	plan.Root = &assembled
	return plan, nil
}

func parseSQLiteExplainDetail(detail string) (nodeType, relation string) {
	fields := strings.Fields(detail)
	if len(fields) == 0 {
		return "STEP", ""
	}
	upper0 := strings.ToUpper(fields[0])
	switch upper0 {
	case "SCAN", "SEARCH":
		nodeType = upper0
		if len(fields) >= 2 {
			relation = fields[1]
			if strings.EqualFold(relation, "TABLE") && len(fields) >= 3 {
				relation = fields[2]
			}
		}
		return nodeType, relation
	default:
		if len(fields) >= 2 {
			return fields[0] + " " + fields[1], ""
		}
		return fields[0], ""
	}
}

// ListSavedQueries returns saved SQL queries for a workspace & user, optionally
// filtered by connectionKey.
func (s *Service) ListSavedQueries(ctx context.Context, ws, userID uuid.UUID, connectionKey string) ([]SavedQuery, error) {
	connectionKey = strings.TrimSpace(connectionKey)
	var (
		rows pgx.Rows
		err  error
	)
	if connectionKey != "" {
		rows, err = s.Pool.Query(ctx, `
			SELECT id, connection_key, title, description, sql_text,
			       last_run_ms, last_row_count, created_at, updated_at
			FROM db_studio_saved_queries
			WHERE workspace_id = $1 AND user_id = $2 AND connection_key = $3
			ORDER BY updated_at DESC
		`, ws, userID, connectionKey)
	} else {
		rows, err = s.Pool.Query(ctx, `
			SELECT id, connection_key, title, description, sql_text,
			       last_run_ms, last_row_count, created_at, updated_at
			FROM db_studio_saved_queries
			WHERE workspace_id = $1 AND user_id = $2
			ORDER BY updated_at DESC
		`, ws, userID)
	}
	if err != nil {
		return nil, fmt.Errorf("dbstudio: list saved queries: %w", err)
	}
	defer rows.Close()

	out := []SavedQuery{}
	for rows.Next() {
		var sq SavedQuery
		if err := rows.Scan(
			&sq.ID, &sq.ConnectionKey, &sq.Title, &sq.Description, &sq.SQLText,
			&sq.LastRunMS, &sq.LastRowCount, &sq.CreatedAt, &sq.UpdatedAt,
		); err != nil {
			return nil, err
		}
		out = append(out, sq)
	}
	return out, rows.Err()
}

// SaveQuery creates a new saved query or updates an existing one when in.ID is set.
func (s *Service) SaveQuery(ctx context.Context, ws, userID uuid.UUID, in SaveQueryInput) (SavedQuery, error) {
	connKey := strings.TrimSpace(in.ConnectionKey)
	title := strings.TrimSpace(in.Title)
	sqlText := strings.TrimSpace(in.SQLText)
	if connKey == "" {
		return SavedQuery{}, apperr.Invalid("connection_key", "connection_key is required")
	}
	if title == "" || len(title) > 160 {
		return SavedQuery{}, apperr.Invalid("title", "must be 1–160 characters")
	}
	if sqlText == "" {
		return SavedQuery{}, apperr.Invalid("sql_text", "sql_text is required")
	}

	var sq SavedQuery
	if in.ID != nil && *in.ID != uuid.Nil {
		err := s.Pool.QueryRow(ctx, `
			UPDATE db_studio_saved_queries
			SET connection_key = $4, title = $5, description = $6, sql_text = $7,
			    last_run_ms = $8, last_row_count = $9, updated_at = now()
			WHERE id = $1 AND workspace_id = $2 AND user_id = $3
			RETURNING id, connection_key, title, description, sql_text,
			          last_run_ms, last_row_count, created_at, updated_at
		`, *in.ID, ws, userID, connKey, title, strings.TrimSpace(in.Description), sqlText,
			in.LastRunMS, in.LastRowCount,
		).Scan(
			&sq.ID, &sq.ConnectionKey, &sq.Title, &sq.Description, &sq.SQLText,
			&sq.LastRunMS, &sq.LastRowCount, &sq.CreatedAt, &sq.UpdatedAt,
		)
		if errors.Is(err, pgx.ErrNoRows) {
			return SavedQuery{}, apperr.ErrNotFound
		}
		if err != nil {
			return SavedQuery{}, fmt.Errorf("dbstudio: update saved query: %w", err)
		}
		return sq, nil
	}

	id := uuid.Must(uuid.NewV7())
	err := s.Pool.QueryRow(ctx, `
		INSERT INTO db_studio_saved_queries (
			id, workspace_id, user_id, connection_key, title, description,
			sql_text, last_run_ms, last_row_count
		) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
		RETURNING id, connection_key, title, description, sql_text,
		          last_run_ms, last_row_count, created_at, updated_at
	`, id, ws, userID, connKey, title, strings.TrimSpace(in.Description),
		sqlText, in.LastRunMS, in.LastRowCount,
	).Scan(
		&sq.ID, &sq.ConnectionKey, &sq.Title, &sq.Description, &sq.SQLText,
		&sq.LastRunMS, &sq.LastRowCount, &sq.CreatedAt, &sq.UpdatedAt,
	)
	if err != nil {
		return SavedQuery{}, fmt.Errorf("dbstudio: save query: %w", err)
	}
	return sq, nil
}

// DeleteSavedQuery deletes a saved query by ID.
func (s *Service) DeleteSavedQuery(ctx context.Context, ws, userID, id uuid.UUID) error {
	tag, err := s.Pool.Exec(ctx, `
		DELETE FROM db_studio_saved_queries
		WHERE id = $1 AND workspace_id = $2 AND user_id = $3
	`, id, ws, userID)
	if err != nil {
		return fmt.Errorf("dbstudio: delete saved query: %w", err)
	}
	if tag.RowsAffected() == 0 {
		return apperr.ErrNotFound
	}
	return nil
}

// --- Connection resolution & helpers ---

func (s *Service) resolveConnection(ctx context.Context, ws, userID uuid.UUID, connKey string) (*resolvedConn, error) {
	connKey = strings.TrimSpace(connKey)
	if connKey == "" {
		return nil, apperr.Invalid("connection_key", "connection key is required")
	}

	if connKey == BuiltinVesperLocalID {
		return &resolvedConn{
			id:             BuiltinVesperLocalID,
			source:         SourceBuiltin,
			driver:         DriverPostgres,
			readOnlyForced: true,
			useVesperPool:  true,
		}, nil
	}

	if strings.HasPrefix(connKey, CustomAppPrefix) {
		slug := strings.TrimPrefix(connKey, CustomAppPrefix)
		if slug == "" {
			return nil, apperr.ErrNotFound
		}
		var appID uuid.UUID
		err := s.Pool.QueryRow(ctx, `
			SELECT id FROM custom_apps
			WHERE workspace_id = $1 AND user_id = $2 AND slug = $3
		`, ws, userID, slug).Scan(&appID)
		if errors.Is(err, pgx.ErrNoRows) {
			return nil, apperr.ErrNotFound
		}
		if err != nil {
			return nil, fmt.Errorf("dbstudio: lookup custom app: %w", err)
		}
		return &resolvedConn{
			id:            connKey,
			source:        SourceCustomApp,
			driver:        DriverSQLite,
			customAppID:   appID,
			customAppSlug: slug,
		}, nil
	}

	id, err := uuid.Parse(connKey)
	if err != nil {
		return nil, apperr.ErrNotFound
	}

	var (
		driver        string
		dsnNonce      []byte
		dsnCiphertext []byte
		sqlitePath    string
	)
	err = s.Pool.QueryRow(ctx, `
		SELECT driver, dsn_nonce, dsn_ciphertext, sqlite_path
		FROM db_studio_connections
		WHERE id = $1 AND workspace_id = $2 AND user_id = $3
	`, id, ws, userID).Scan(&driver, &dsnNonce, &dsnCiphertext, &sqlitePath)
	if errors.Is(err, pgx.ErrNoRows) {
		return nil, apperr.ErrNotFound
	}
	if err != nil {
		return nil, fmt.Errorf("dbstudio: lookup saved connection: %w", err)
	}

	rc := &resolvedConn{
		id:      id.String(),
		savedID: &id,
		source:  SourceSaved,
		driver:  driver,
	}
	switch driver {
	case DriverPostgres:
		if s.Secrets == nil {
			return nil, secrets.ErrNoKey
		}
		pt, err := s.Secrets.Open(ws, connSecretScope(id), dsnNonce, dsnCiphertext)
		if err != nil {
			return nil, err
		}
		rc.pgDSN = string(pt)
	case DriverSQLite:
		rc.sqlitePath = sqlitePath
	}
	return rc, nil
}

func (s *Service) openSQLite(ctx context.Context, rc *resolvedConn, readOnly bool) (*sql.DB, func(), error) {
	if rc.source == SourceCustomApp {
		var dbBytes []byte
		err := s.Pool.QueryRow(ctx, `
			SELECT sqlite_bytes FROM custom_app_databases
			WHERE app_id = $1
		`, rc.customAppID).Scan(&dbBytes)
		if err != nil && !errors.Is(err, pgx.ErrNoRows) {
			return nil, nil, fmt.Errorf("dbstudio: read custom app db: %w", err)
		}

		tmpDir, err := os.MkdirTemp("", "vesper-dbstudio-ro-*")
		if err != nil {
			return nil, nil, err
		}
		dbPath := filepath.Join(tmpDir, "app.db")
		if len(dbBytes) > 0 {
			if err := os.WriteFile(dbPath, dbBytes, 0o600); err != nil {
				_ = os.RemoveAll(tmpDir)
				return nil, nil, err
			}
		}
		db, err := openSQLiteFile(ctx, dbPath, readOnly)
		if err != nil {
			_ = os.RemoveAll(tmpDir)
			return nil, nil, err
		}
		return db, func() {
			_ = db.Close()
			_ = os.RemoveAll(tmpDir)
		}, nil
	}

	db, err := openSQLiteFile(ctx, rc.sqlitePath, readOnly)
	if err != nil {
		return nil, nil, err
	}
	return db, func() { _ = db.Close() }, nil
}

func openSQLiteFile(ctx context.Context, dbPath string, readOnly bool) (*sql.DB, error) {
	db, err := sql.Open(sqliteDriverName, dbPath)
	if err != nil {
		return nil, err
	}
	// Pin to 1 connection so connection-level PRAGMAs (especially query_only = ON)
	// apply deterministically to every query executed on this handle.
	db.SetMaxOpenConns(1)
	db.SetMaxIdleConns(1)

	pragmas := "PRAGMA foreign_keys = ON; PRAGMA busy_timeout = 2000;"
	if readOnly {
		pragmas += " PRAGMA query_only = ON;"
	}
	if _, err := db.ExecContext(ctx, pragmas); err != nil {
		_ = db.Close()
		return nil, fmt.Errorf("dbstudio: sqlite init: %w", err)
	}
	return db, nil
}

func connSecretScope(id uuid.UUID) string {
	return "db-conn:" + id.String()
}

func parsePostgresDSN(dsn string) (hostLabel, dbName string, err error) {
	if strings.HasPrefix(dsn, "postgres://") || strings.HasPrefix(dsn, "postgresql://") {
		u, err := url.Parse(dsn)
		if err != nil {
			return "", "", err
		}
		if u.Host == "" {
			return "", "", errors.New("missing host")
		}
		// u.Host never includes userinfo (username/password).
		hostLabel = u.Host
		dbName = strings.TrimPrefix(u.Path, "/")
		return hostLabel, dbName, nil
	}
	cfg, err := pgx.ParseConfig(dsn)
	if err != nil {
		return "", "", err
	}
	if cfg.Host == "" {
		return "", "", errors.New("missing host")
	}
	if cfg.Port > 0 {
		hostLabel = fmt.Sprintf("%s:%d", cfg.Host, cfg.Port)
	} else {
		hostLabel = cfg.Host
	}
	dbName = cfg.Database
	return hostLabel, dbName, nil
}

func validateSQLitePath(raw string) (string, error) {
	if raw == "" {
		return "", apperr.Invalid("sqlite_path", "SQLite path is required")
	}
	if !filepath.IsAbs(raw) {
		return "", apperr.Invalid("sqlite_path", "must be an absolute path")
	}
	for _, seg := range strings.Split(filepath.ToSlash(raw), "/") {
		if seg == ".." {
			return "", apperr.Invalid("sqlite_path", "path traversal ('..') is not allowed")
		}
	}
	return filepath.Clean(raw), nil
}

func quoteIdent(ident string) string {
	return `"` + strings.ReplaceAll(ident, `"`, `""`) + `"`
}

func formatTableDDL(t TableSchema) string {
	var b strings.Builder
	kind := "TABLE"
	if t.Kind == "view" {
		kind = "VIEW"
	}
	name := t.Name
	if t.Schema != "" && t.Schema != "public" && t.Schema != "main" {
		name = t.Schema + "." + t.Name
	}
	b.WriteString("CREATE ")
	b.WriteString(kind)
	b.WriteByte(' ')
	b.WriteString(name)
	b.WriteString(" (\n")
	for i, c := range t.Columns {
		b.WriteString("  ")
		b.WriteString(c.Name)
		b.WriteByte(' ')
		b.WriteString(c.DataType)
		if !c.Nullable {
			b.WriteString(" NOT NULL")
		}
		if c.IsPrimaryKey {
			b.WriteString(" PRIMARY KEY")
		}
		if c.IsForeignKey && c.ReferencesTable != "" {
			b.WriteString(" REFERENCES ")
			b.WriteString(c.ReferencesTable)
			if c.ReferencesColumn != "" {
				b.WriteByte('(')
				b.WriteString(c.ReferencesColumn)
				b.WriteByte(')')
			}
		}
		if i < len(t.Columns)-1 {
			b.WriteByte(',')
		}
		b.WriteByte('\n')
	}
	b.WriteString(");")
	return b.String()
}

func normalizePGValue(v any) any {
	switch val := v.(type) {
	case nil:
		return nil
	case [16]byte:
		return uuid.UUID(val).String()
	case []byte:
		if utf8.Valid(val) {
			return string(val)
		}
		return "0x" + hex.EncodeToString(val)
	case pgtype.Numeric:
		if !val.Valid {
			return nil
		}
		if f, err := val.Float64Value(); err == nil && f.Valid {
			return f.Float64
		}
		if driverVal, err := val.Value(); err == nil {
			return driverVal
		}
		return nil
	default:
		return val
	}
}

func pgOIDTypeName(oid uint32) string {
	switch oid {
	case pgtype.BoolOID:
		return "bool"
	case pgtype.ByteaOID:
		return "bytea"
	case pgtype.Int2OID:
		return "int2"
	case pgtype.Int4OID:
		return "int4"
	case pgtype.Int8OID:
		return "int8"
	case pgtype.Float4OID:
		return "float4"
	case pgtype.Float8OID:
		return "float8"
	case pgtype.NumericOID:
		return "numeric"
	case pgtype.TextOID:
		return "text"
	case pgtype.VarcharOID:
		return "varchar"
	case pgtype.UUIDOID:
		return "uuid"
	case pgtype.DateOID:
		return "date"
	case pgtype.TimestampOID:
		return "timestamp"
	case pgtype.TimestamptzOID:
		return "timestamptz"
	case pgtype.JSONOID:
		return "json"
	case pgtype.JSONBOID:
		return "jsonb"
	default:
		return fmt.Sprintf("oid:%d", oid)
	}
}

func checkSQLiteBlockedTokens(sqlText string) error {
	tokens := tokenizeSQLKeywords(sqlText)
	for i, tok := range tokens {
		switch tok {
		case "ATTACH", "DETACH", "LOAD_EXTENSION":
			return apperr.Invalid("sql", "%s is not allowed", tok)
		case "VACUUM":
			if i+1 < len(tokens) && tokens[i+1] == "INTO" {
				return apperr.Invalid("sql", "VACUUM INTO is not allowed")
			}
		}
	}
	return nil
}

func sqliteQueryReturnsRows(sqlText string) bool {
	tokens := tokenizeSQLKeywords(sqlText)
	if len(tokens) == 0 {
		return false
	}
	switch tokens[0] {
	case "SELECT", "EXPLAIN", "PRAGMA", "VALUES", "WITH":
		return true
	}
	for _, tok := range tokens {
		if tok == "RETURNING" {
			return true
		}
	}
	return false
}

// tokenizeSQLKeywords extracts uppercase identifier/keyword tokens outside string
// literals and SQL comments.
func tokenizeSQLKeywords(s string) []string {
	var tokens []string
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
	return tokens
}
