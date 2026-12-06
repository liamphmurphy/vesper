package customapps

import (
	"context"
	"database/sql"
	"fmt"
	"net/url"
	"strings"

	"modernc.org/sqlite"
	sqlite3 "modernc.org/sqlite/lib"
)

const (
	// HardenedSQLiteRWDriver is a privately registered modernc.org/sqlite driver
	// whose connection hook installs an authorizer denying ATTACH, DETACH,
	// VACUUM, load_extension, and all non-schema PRAGMAs on every physical
	// connection opened by the pool.
	HardenedSQLiteRWDriver = "vesper-sqlite-rw"

	// HardenedSQLiteRODriver is a privately registered modernc.org/sqlite driver
	// whose connection hook installs a strict read-only authorizer denying all
	// writes, DDL, ATTACH/DETACH/VACUUM, load_extension, and write PRAGMAs
	// (including PRAGMA query_only = OFF).
	HardenedSQLiteRODriver = "vesper-sqlite-ro"
)

// safeAuthorizerPragmas are the only read-only schema introspection PRAGMAs
// permitted once a hardened SQLite connection finishes DSN setup.
var safeAuthorizerPragmas = map[string]bool{
	"TABLE_INFO":       true,
	"TABLE_XINFO":      true,
	"TABLE_LIST":       true,
	"INDEX_LIST":       true,
	"INDEX_INFO":       true,
	"INDEX_XINFO":      true,
	"FOREIGN_KEY_LIST": true,
}

func init() {
	rw := &sqlite.Driver{}
	rw.RegisterConnectionHook(func(conn sqlite.ExecQuerierContext, _ string) error {
		reg, ok := conn.(sqlite.AuthorizerRegisterer)
		if !ok {
			return fmt.Errorf("sqlite driver does not support AuthorizerRegisterer")
		}
		return reg.RegisterAuthorizer(sqliteRWAuthorizer)
	})
	sql.Register(HardenedSQLiteRWDriver, rw)

	ro := &sqlite.Driver{}
	ro.RegisterConnectionHook(func(conn sqlite.ExecQuerierContext, _ string) error {
		reg, ok := conn.(sqlite.AuthorizerRegisterer)
		if !ok {
			return fmt.Errorf("sqlite driver does not support AuthorizerRegisterer")
		}
		return reg.RegisterAuthorizer(sqliteROAuthorizer)
	})
	sql.Register(HardenedSQLiteRODriver, ro)
}

func sqliteRWAuthorizer(action sqlite.AuthorizerActionCode, arg1, arg2, _, _ string) sqlite.AuthorizerReturnCode {
	switch action {
	case sqlite.AuthAttach, sqlite.AuthDetach:
		// Denies ATTACH, DETACH, VACUUM, and VACUUM INTO (which attaches a target file).
		return sqlite.AuthorizerDeny
	case sqlite.AuthFunction:
		if strings.EqualFold(arg2, "load_extension") {
			return sqlite.AuthorizerDeny
		}
		return sqlite.AuthorizerOK
	case sqlite.AuthPragma:
		if safeAuthorizerPragmas[strings.ToUpper(arg1)] {
			return sqlite.AuthorizerOK
		}
		return sqlite.AuthorizerDeny
	default:
		return sqlite.AuthorizerOK
	}
}

func sqliteROAuthorizer(action sqlite.AuthorizerActionCode, arg1, arg2, _, _ string) sqlite.AuthorizerReturnCode {
	switch action {
	case sqlite.AuthSelect, sqlite.AuthRead, sqlite.AuthRecursive, sqlite.AuthTransaction:
		return sqlite.AuthorizerOK
	case sqlite.AuthFunction:
		if strings.EqualFold(arg2, "load_extension") {
			return sqlite.AuthorizerDeny
		}
		return sqlite.AuthorizerOK
	case sqlite.AuthPragma:
		if safeAuthorizerPragmas[strings.ToUpper(arg1)] {
			return sqlite.AuthorizerOK
		}
		return sqlite.AuthorizerDeny
	default:
		return sqlite.AuthorizerDeny
	}
}

// HardenedSQLiteOptions configures OpenHardenedSQLite.
type HardenedSQLiteOptions struct {
	ReadOnly      bool
	JournalMode   string
	BusyTimeoutMS int
	Synchronous   string
	MaxOpenConns  int
	MaxIdleConns  int
}

// OpenHardenedSQLite opens a SQLite database with the connection authorizer
// installed on every physical connection in the pool, plus DSN PRAGMAs applied
// before the authorizer activates and SQLITE_LIMIT_ATTACHED=0 on single-conn
// handles.
func OpenHardenedSQLite(ctx context.Context, dbPath string, opts HardenedSQLiteOptions) (*sql.DB, error) {
	busyMS := opts.BusyTimeoutMS
	if busyMS <= 0 {
		busyMS = 2000
	}
	var pragmas []string
	pragmas = append(pragmas, "_pragma=foreign_keys(1)")
	pragmas = append(pragmas, fmt.Sprintf("_pragma=busy_timeout(%d)", busyMS))
	if opts.JournalMode != "" {
		pragmas = append(pragmas, fmt.Sprintf("_pragma=journal_mode(%s)", opts.JournalMode))
	}
	if opts.Synchronous != "" {
		pragmas = append(pragmas, fmt.Sprintf("_pragma=synchronous(%s)", opts.Synchronous))
	}
	if opts.ReadOnly {
		pragmas = append(pragmas, "_pragma=query_only(1)")
	}

	u := &url.URL{
		Scheme:   "file",
		Path:     dbPath,
		RawQuery: strings.Join(pragmas, "&"),
	}
	driverName := HardenedSQLiteRWDriver
	if opts.ReadOnly {
		driverName = HardenedSQLiteRODriver
	}

	db, err := sql.Open(driverName, u.String())
	if err != nil {
		return nil, err
	}
	if opts.MaxOpenConns > 0 {
		db.SetMaxOpenConns(opts.MaxOpenConns)
	}
	if opts.MaxIdleConns > 0 {
		db.SetMaxIdleConns(opts.MaxIdleConns)
	}

	if opts.MaxOpenConns == 1 {
		conn, cerr := db.Conn(ctx)
		if cerr != nil {
			_ = db.Close()
			return nil, cerr
		}
		_, lerr := sqlite.Limit(conn, sqlite3.SQLITE_LIMIT_ATTACHED, 0)
		_ = conn.Close()
		if lerr != nil {
			_ = db.Close()
			return nil, fmt.Errorf("sqlite limit attached: %w", lerr)
		}
		return db, nil
	}

	if err := db.PingContext(ctx); err != nil {
		_ = db.Close()
		return nil, err
	}
	return db, nil
}
