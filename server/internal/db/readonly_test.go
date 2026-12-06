package db_test

import (
	"context"
	"strings"
	"sync"
	"testing"

	"github.com/liamphmurphy/vesper/server/internal/db"
	"github.com/liamphmurphy/vesper/server/internal/testdb"
)

func TestReadOnlyRolePrivilegesAndAllowlist(t *testing.T) {
	pool := testdb.New(t)
	ctx := context.Background()

	var isSuper, canCreateDB, canCreateRole, canInherit, canBypassRLS bool
	err := pool.QueryRow(ctx, `
		SELECT rolsuper, rolcreatedb, rolcreaterole, rolinherit, rolbypassrls
		FROM pg_roles
		WHERE rolname = $1
	`, db.ReadOnlyRole).Scan(&isSuper, &canCreateDB, &canCreateRole, &canInherit, &canBypassRLS)
	if err != nil {
		t.Fatalf("lookup role %s: %v", db.ReadOnlyRole, err)
	}
	if isSuper || canCreateDB || canCreateRole || canInherit || canBypassRLS {
		t.Fatalf("role %s has excessive flags: super=%v createdb=%v createrole=%v inherit=%v bypassrls=%v",
			db.ReadOnlyRole, isSuper, canCreateDB, canCreateRole, canInherit, canBypassRLS)
	}

	// Ensure ReadOnlyRole is not a member of any server file or program execution role.
	var dangerousMemberships int
	err = pool.QueryRow(ctx, `
		SELECT count(*)
		FROM pg_auth_members m
		JOIN pg_roles r ON r.oid = m.roleid
		JOIN pg_roles u ON u.oid = m.member
		WHERE u.rolname = $1
		  AND r.rolname IN ('pg_read_server_files', 'pg_write_server_files', 'pg_execute_server_program')
	`, db.ReadOnlyRole).Scan(&dangerousMemberships)
	if err != nil {
		t.Fatalf("check role memberships: %v", err)
	}
	if dangerousMemberships != 0 {
		t.Fatalf("role %s has %d dangerous server role memberships", db.ReadOnlyRole, dangerousMemberships)
	}

	// Verify sensitive tables are NOT readable by ReadOnlyRole.
	sensitiveTables := []string{
		"agent_tokens",
		"apns_configs",
		"backup_encryption",
		"browser_extension_tokens",
		"browser_sessions",
		"browser_sign_in_codes",
		"calendar_sources",
		"companion_devices",
		"companion_live_activity_tokens",
		"companion_pairing_codes",
		"connectors",
		"db_studio_connections",
		"goose_db_version",
		"http_environments",
		"http_executions",
		"http_folders",
		"http_requests",
		"http_workspaces",
		"local_model_providers",
		"mail_accounts",
		"media_provider_configs",
		"messaging_bridge_triage_codes",
		"river_job",
		"secrets",
		"sign_ins",
		"user_secret_approvals",
		"user_secret_calls",
		"user_secret_personas",
		"user_secret_proposals",
		"user_secrets",
		"workflow_triggers",
	}
	for _, tbl := range sensitiveTables {
		var canSelect bool
		err := pool.QueryRow(ctx, `
			SELECT EXISTS (
				SELECT 1
				FROM information_schema.columns
				WHERE table_schema = 'public'
				  AND table_name = $1
				  AND has_column_privilege($2, format('public.%I', table_name), column_name, 'SELECT')
			)
		`, tbl, db.ReadOnlyRole).Scan(&canSelect)
		if err != nil {
			t.Fatalf("check privilege on %s: %v", tbl, err)
		}
		if canSelect {
			t.Errorf("role %s must NOT have SELECT on sensitive table %q", db.ReadOnlyRole, tbl)
		}
	}

	// Dynamic audit: no column readable by ReadOnlyRole may carry sensitive
	// credential, token, or ciphertext names.
	forbiddenColTokens := []string{
		"password_hash",
		"password_enc",
		"execution_token",
		"ciphertext",
		"token_hash",
		"code_hash",
		"api_key_enc",
		"oauth_state",
		"push_token",
		"apns_token",
		"live_activity_start_token",
		"webhook_secret_hash",
		"pasted_code",
	}
	rows, err := pool.Query(ctx, `
		SELECT table_name, column_name
		FROM information_schema.columns
		WHERE table_schema = 'public'
		  AND has_column_privilege($1, format('public.%I', table_name), column_name, 'SELECT')
		ORDER BY table_name, column_name
	`, db.ReadOnlyRole)
	if err != nil {
		t.Fatalf("audit readable columns: %v", err)
	}
	defer rows.Close()
	readableCount := 0
	for rows.Next() {
		var tbl, col string
		if err := rows.Scan(&tbl, &col); err != nil {
			t.Fatal(err)
		}
		readableCount++
		low := strings.ToLower(col)
		for _, bad := range forbiddenColTokens {
			if low == bad || strings.Contains(low, bad) {
				t.Errorf("role %s can SELECT sensitive column %s.%s", db.ReadOnlyRole, tbl, col)
			}
		}
	}
	if err := rows.Err(); err != nil {
		t.Fatal(err)
	}
	if readableCount == 0 {
		t.Fatalf("expected %s to have SELECT on allowlisted columns, got 0", db.ReadOnlyRole)
	}

	// ConnectReadOnly connects as ReadOnlyRole and enforces non-superuser read-only mode.
	roConn, err := db.ConnectReadOnly(ctx, pool)
	if err != nil {
		t.Fatalf("ConnectReadOnly: %v", err)
	}
	defer roConn.Close(ctx)

	var currentUser, isSuperSetting, txRO string
	if err := roConn.QueryRow(ctx, "SELECT current_user, current_setting('is_superuser'), current_setting('default_transaction_read_only')").Scan(&currentUser, &isSuperSetting, &txRO); err != nil {
		t.Fatalf("inspect roConn session: %v", err)
	}
	if currentUser != db.ReadOnlyRole {
		t.Fatalf("current_user = %q, want %q", currentUser, db.ReadOnlyRole)
	}
	if isSuperSetting != "off" {
		t.Fatalf("is_superuser = %q, want off", isSuperSetting)
	}
	if txRO != "on" {
		t.Fatalf("default_transaction_read_only = %q, want on", txRO)
	}
}

func TestMigrateConcurrentAcrossDatabasesDoesNotRaceOnReadOnlyRole(t *testing.T) {
	ctx := context.Background()
	const workers = 4

	// Create distinct unmigrated databases and migrate them concurrently to
	// exercise cluster-wide pg_authid contention across separate databases.
	var wg sync.WaitGroup
	errs := make(chan error, workers)
	for i := 0; i < workers; i++ {
		p := testdb.NewUnmigrated(t)
		wg.Add(1)
		go func() {
			defer wg.Done()
			if err := db.Migrate(ctx, p); err != nil {
				errs <- err
			}
		}()
	}
	wg.Wait()
	close(errs)
	for err := range errs {
		t.Fatalf("concurrent db.Migrate failed: %v", err)
	}
}
