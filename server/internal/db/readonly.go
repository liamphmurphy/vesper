package db

import (
	"context"
	"crypto/sha256"
	"encoding/hex"
	"errors"
	"fmt"
	"strings"
	"time"

	"github.com/jackc/pgx/v5"
	"github.com/jackc/pgx/v5/pgconn"
	"github.com/jackc/pgx/v5/pgxpool"
)

// ReadOnlyRole is the dedicated non-superuser PostgreSQL role used for
// DB Studio and agent read-only queries against Vesper's own database.
const ReadOnlyRole = "vesper_ro"

// readOnlyRoleAdvisoryLock serializes cluster-wide CREATE/ALTER ROLE updates
// across concurrent Migrate calls (for example parallel Go test binaries).
const readOnlyRoleAdvisoryLock int64 = 71933713

// readOnlyAllowedTables is the explicit allowlist of public-schema tables that
// ReadOnlyRole is granted SELECT on. Any table not listed here (including all
// secret, credential, token, session, HTTP-client, migration, and River queue
// tables, plus any future table added by a migration) is denied by default.
var readOnlyAllowedTables = []string{
	"acceptance_criteria",
	"active_skills",
	"activity_events",
	"agent_definition_versions",
	"agent_project_overrides",
	"agents",
	"approval_requests",
	"artifact_aliases",
	"artifact_reads",
	"artifact_sections",
	"artifact_versions",
	"artifacts",
	"automation_events",
	"browser_copilot_commands",
	"browser_never_share",
	"browser_share_reads",
	"browser_share_screenshots",
	"browser_shares",
	"calendar_events",
	"calendar_proposals",
	"calendar_writebacks",
	"chat_attachments",
	"chat_audio_jobs",
	"chat_canvas_comments",
	"chat_canvas_versions",
	"chat_canvases",
	"chat_code_reviews",
	"chat_context_preferences",
	"chat_dev_sessions",
	"chat_followups",
	"chat_image_jobs",
	"chat_messages",
	"chat_participants",
	"chat_repositories",
	"chat_sessions",
	"chat_space_knowledge_links",
	"chat_space_repositories",
	"chat_space_sources",
	"chat_space_tasks",
	"chat_spaces",
	"chat_steers",
	"chat_suggestions",
	"chat_ticket_runs",
	"chat_video_frames",
	"chat_video_jobs",
	"chat_vm_grants",
	"codegraph_queries",
	"codegraph_watched_repos",
	"comments",
	"connector_approvals",
	"connector_personas",
	"connector_proposals",
	"custom_app_databases",
	"custom_app_media",
	"custom_app_nix_jobs",
	"custom_app_versions",
	"custom_apps",
	"db_studio_saved_queries",
	"decision_ledger_entries",
	"deck_assets",
	"deck_blob_sweep",
	"deck_themes",
	"design_assets",
	"design_frame_links",
	"design_proposals",
	"design_settings",
	"dev_workspaces",
	"doc_page_redirects",
	"dock_chats",
	"epic_criteria",
	"epics",
	"eval_case_results",
	"eval_runs",
	"eval_suites",
	"focus_state",
	"github_pr_approvals",
	"harness_model_listings",
	"harness_usage_checks",
	"heartbeat_configs",
	"heartbeat_digests",
	"home_cards",
	"inbox_reads",
	"knowledge_asset_deletions",
	"knowledge_assets",
	"knowledge_bases",
	"knowledge_folder_sync_conflicts",
	"knowledge_folder_sync_files",
	"knowledge_folder_syncs",
	"knowledge_hidden_chat_backfill",
	"knowledge_import_files",
	"knowledge_import_sources",
	"knowledge_imports",
	"knowledge_links",
	"labels",
	"learning_attempts",
	"learning_checks",
	"learning_courses",
	"learning_lessons",
	"learning_runs",
	"learning_sources",
	"library_items",
	"link_previews",
	"mail_contacts",
	"mail_drafts",
	"mail_folders",
	"mail_followups",
	"mail_messages",
	"mail_rules",
	"mail_sender_decisions",
	"mail_triage_log",
	"mail_triage_queue",
	"meeting_recordings",
	"memories",
	"memory_insights",
	"messaging_bridge_configs",
	"messaging_bridge_messages",
	"metric_snapshots",
	"page_asset_refs",
	"page_comments",
	"page_tags",
	"persona_character_proposals",
	"persona_proposals",
	"personas",
	"plan_steps",
	"planning_sessions",
	"playground_specs",
	"playgrounds",
	"pr_feedback",
	"pr_file_views",
	"pr_gate_jobs",
	"pr_gate_proposals",
	"pr_prereview_runs",
	"pr_review_comments",
	"pr_reviews",
	"projects",
	"prompt_templates",
	"provider_limits",
	"provider_usage",
	"push_requests",
	"reader_annotations",
	"reader_progress",
	"reminders",
	"repository_push_policies",
	"repository_sources",
	"research_jobs",
	"research_tasks",
	"retention_cards",
	"retention_review_logs",
	"run_checkpoints",
	"run_events",
	"run_turns",
	"runner_cache_jobs",
	"runners",
	"runs",
	"saved_places",
	"saved_views",
	"scheduled_task_runs",
	"scheduled_tasks",
	"semantic_embeddings",
	"semantic_source_settings",
	"sheet_base_bindings",
	"sheet_charts",
	"sheet_data_feeds",
	"sheet_proposals",
	"sheet_workbooks",
	"skill_mining_jobs",
	"skill_proposals",
	"skill_usage_telemetry",
	"space_memory_proposals",
	"speaker_voiceprints",
	"subagent_jobs",
	"test_environments",
	"ticket_artifacts",
	"ticket_change_requests",
	"ticket_dependencies",
	"ticket_labels",
	"tickets",
	"turn_checkpoints",
	"users",
	"vm_dependency_requests",
	"war_room_entries",
	"war_room_sessions",
	"workflow_proposals",
	"workflow_runs",
	"workflow_step_images",
	"workflow_steps",
	"workflows",
	"workspace_media_defaults",
	"workspaces",
}

// readOnlyExcludedColumns strips credential and bearer-token columns from
// otherwise-allowlisted tables via column-level GRANT SELECT.
var readOnlyExcludedColumns = map[string]map[string]bool{
	"users": {
		"password_hash": true,
	},
	"runs": {
		"execution_token": true,
	},
	"run_turns": {
		"execution_token": true,
	},
}

// readOnlyRolePassword deterministically derives the password for ReadOnlyRole
// from the admin connection's password so password-authenticated TCP Postgres
// clusters (CI, Docker, external DATABASE_URL) authenticate cleanly without
// clobbering concurrent processes or embedding a static credential.
func readOnlyRolePassword(adminPassword string) string {
	if adminPassword == "" {
		return ""
	}
	sum := sha256.Sum256([]byte("vesper-readonly-role-v1:" + adminPassword))
	return "vro_" + hex.EncodeToString(sum[:24])
}

// ConnectReadOnly opens a dedicated PostgreSQL connection authenticated as
// ReadOnlyRole using the same host/socket/database settings as pool.
// It fails closed and never falls back to pool's privileged role.
func ConnectReadOnly(ctx context.Context, pool *pgxpool.Pool) (*pgx.Conn, error) {
	if pool == nil {
		return nil, fmt.Errorf("db: pool is nil")
	}
	baseCfg := pool.Config().ConnConfig
	if baseCfg == nil {
		return nil, fmt.Errorf("db: pool connection config is nil")
	}
	cfg := baseCfg.Copy()
	cfg.User = ReadOnlyRole
	cfg.Password = readOnlyRolePassword(baseCfg.Password)
	if cfg.RuntimeParams == nil {
		cfg.RuntimeParams = make(map[string]string)
	}
	cfg.RuntimeParams["default_transaction_read_only"] = "on"
	conn, err := pgx.ConnectConfig(ctx, cfg)
	if err != nil {
		return nil, fmt.Errorf("db: connect read-only role %s: %w", ReadOnlyRole, err)
	}
	return conn, nil
}

// isConcurrentRoleUpdateErr reports PostgreSQL errors caused by concurrent
// CREATE/ALTER/REVOKE operations on the shared cluster-wide pg_authid catalog
// (e.g. parallel Go test binaries migrating separate template databases at once).
func isConcurrentRoleUpdateErr(err error) bool {
	var pgErr *pgconn.PgError
	if !errors.As(err, &pgErr) {
		return false
	}
	switch pgErr.Code {
	case "XX000": // tuple concurrently updated
		return strings.Contains(pgErr.Message, "concurrently updated")
	case "23505", "40001", "40P01": // unique_violation on pg_authid_rolname_index, serialization_failure, deadlock_detected
		return true
	default:
		return false
	}
}

// ensureReadOnlyRoleCluster creates or updates the cluster-wide ReadOnlyRole
// in a short transaction, retrying transient concurrent pg_authid update errors
// across parallel processes sharing a Postgres cluster.
func ensureReadOnlyRoleCluster(ctx context.Context, pool *pgxpool.Pool) (exists bool, err error) {
	const maxAttempts = 12
	for attempt := 0; attempt < maxAttempts; attempt++ {
		exists, err = ensureReadOnlyRoleClusterOnce(ctx, pool)
		if err == nil || !isConcurrentRoleUpdateErr(err) {
			return exists, err
		}
		delay := time.Duration(25+attempt*20) * time.Millisecond
		select {
		case <-ctx.Done():
			return false, ctx.Err()
		case <-time.After(delay):
		}
	}
	return false, err
}

func ensureReadOnlyRoleClusterOnce(ctx context.Context, pool *pgxpool.Pool) (bool, error) {
	tx, err := pool.Begin(ctx)
	if err != nil {
		return false, err
	}
	defer tx.Rollback(ctx)

	if _, err := tx.Exec(ctx, "SELECT pg_advisory_xact_lock($1)", readOnlyRoleAdvisoryLock); err != nil {
		return false, err
	}

	var isSuper, canCreateRole bool
	if err := tx.QueryRow(ctx, `
		SELECT rolsuper, rolcreaterole
		FROM pg_roles
		WHERE rolname = current_user
	`).Scan(&isSuper, &canCreateRole); err != nil {
		return false, fmt.Errorf("inspect current role privileges: %w", err)
	}
	canManageRole := isSuper || canCreateRole

	var roleExists bool
	if err := tx.QueryRow(ctx, `
		SELECT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = $1)
	`, ReadOnlyRole).Scan(&roleExists); err != nil {
		return false, fmt.Errorf("check role %s: %w", ReadOnlyRole, err)
	}

	roleIdent := pgx.Identifier{ReadOnlyRole}.Sanitize()
	roPassword := ""
	if cfg := pool.Config().ConnConfig; cfg != nil {
		roPassword = readOnlyRolePassword(cfg.Password)
	}

	passwordClause := ""
	if roPassword != "" {
		// Quote as a SQL string literal (roPassword is ASCII hex + prefix, never contains quotes).
		passwordClause = " PASSWORD '" + strings.ReplaceAll(roPassword, "'", "''") + "'"
	}

	if !roleExists {
		if !canManageRole {
			// Externally managed Postgres without CREATEROLE: skip creation
			// rather than failing startup migrations. ConnectReadOnly will
			// still fail closed if the role is missing.
			return false, tx.Commit(ctx)
		}
		stmt := fmt.Sprintf(
			"CREATE ROLE %s LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOINHERIT NOREPLICATION NOBYPASSRLS%s",
			roleIdent, passwordClause,
		)
		if _, err := tx.Exec(ctx, stmt); err != nil {
			return false, fmt.Errorf("create role %s: %w", ReadOnlyRole, err)
		}
	} else if canManageRole {
		stmt := fmt.Sprintf(
			"ALTER ROLE %s WITH LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOINHERIT NOREPLICATION NOBYPASSRLS%s",
			roleIdent, passwordClause,
		)
		if _, err := tx.Exec(ctx, stmt); err != nil {
			return false, fmt.Errorf("alter role %s: %w", ReadOnlyRole, err)
		}
	}

	if canManageRole {
		if _, err := tx.Exec(ctx, fmt.Sprintf("ALTER ROLE %s SET default_transaction_read_only = on", roleIdent)); err != nil {
			return false, fmt.Errorf("set default_transaction_read_only on %s: %w", ReadOnlyRole, err)
		}
	}
	if isSuper {
		// Explicitly strip built-in server file / program roles in case the
		// role was modified externally.
		if _, err := tx.Exec(ctx, fmt.Sprintf(
			"REVOKE pg_read_server_files, pg_write_server_files, pg_execute_server_program FROM %s",
			roleIdent,
		)); err != nil {
			return false, fmt.Errorf("revoke server file/program roles from %s: %w", ReadOnlyRole, err)
		}
	}

	if err := tx.Commit(ctx); err != nil {
		return false, err
	}
	return true, nil
}

// syncReadOnlyRole creates or updates ReadOnlyRole as a non-superuser login
// role and refreshes its SELECT grants to exactly readOnlyAllowedTables
// (minus readOnlyExcludedColumns).
func syncReadOnlyRole(ctx context.Context, pool *pgxpool.Pool) error {
	roleExists, err := ensureReadOnlyRoleCluster(ctx, pool)
	if err != nil {
		return err
	}
	if !roleExists {
		return nil
	}

	tx, err := pool.Begin(ctx)
	if err != nil {
		return err
	}
	defer tx.Rollback(ctx)

	if _, err := tx.Exec(ctx, "SELECT pg_advisory_xact_lock($1)", readOnlyRoleAdvisoryLock); err != nil {
		return err
	}

	roleIdent := pgx.Identifier{ReadOnlyRole}.Sanitize()

	var dbName string
	if err := tx.QueryRow(ctx, "SELECT current_database()").Scan(&dbName); err != nil {
		return fmt.Errorf("current_database: %w", err)
	}
	if _, err := tx.Exec(ctx, fmt.Sprintf(
		"GRANT CONNECT ON DATABASE %s TO %s",
		pgx.Identifier{dbName}.Sanitize(), roleIdent,
	)); err != nil {
		return fmt.Errorf("grant connect on %s: %w", dbName, err)
	}
	if _, err := tx.Exec(ctx, fmt.Sprintf("REVOKE CREATE ON SCHEMA public FROM %s", roleIdent)); err != nil {
		return fmt.Errorf("revoke create on schema public: %w", err)
	}
	if _, err := tx.Exec(ctx, fmt.Sprintf("GRANT USAGE ON SCHEMA public TO %s", roleIdent)); err != nil {
		return fmt.Errorf("grant usage on schema public: %w", err)
	}
	if _, err := tx.Exec(ctx, fmt.Sprintf("REVOKE ALL ON ALL TABLES IN SCHEMA public FROM %s", roleIdent)); err != nil {
		return fmt.Errorf("revoke table privileges: %w", err)
	}
	if _, err := tx.Exec(ctx, fmt.Sprintf("REVOKE ALL ON ALL SEQUENCES IN SCHEMA public FROM %s", roleIdent)); err != nil {
		return fmt.Errorf("revoke sequence privileges: %w", err)
	}

	// Discover existing public tables/views so grants only target relations
	// present at this schema version.
	existing := make(map[string]bool)
	rows, err := tx.Query(ctx, `
		SELECT table_name
		FROM information_schema.tables
		WHERE table_schema = 'public'
		  AND table_type IN ('BASE TABLE', 'VIEW')
	`)
	if err != nil {
		return fmt.Errorf("list public tables: %w", err)
	}
	for rows.Next() {
		var name string
		if err := rows.Scan(&name); err != nil {
			rows.Close()
			return err
		}
		existing[name] = true
	}
	rows.Close()
	if err := rows.Err(); err != nil {
		return err
	}

	for _, table := range readOnlyAllowedTables {
		if !existing[table] {
			continue
		}
		tableIdent := "public." + pgx.Identifier{table}.Sanitize()
		if excludedCols, restricted := readOnlyExcludedColumns[table]; restricted {
			colRows, err := tx.Query(ctx, `
				SELECT column_name
				FROM information_schema.columns
				WHERE table_schema = 'public'
				  AND table_name = $1
				ORDER BY ordinal_position
			`, table)
			if err != nil {
				return fmt.Errorf("list columns for %s: %w", table, err)
			}
			var allowedCols []string
			for colRows.Next() {
				var col string
				if err := colRows.Scan(&col); err != nil {
					colRows.Close()
					return err
				}
				if excludedCols[col] {
					continue
				}
				allowedCols = append(allowedCols, pgx.Identifier{col}.Sanitize())
			}
			colRows.Close()
			if err := colRows.Err(); err != nil {
				return err
			}
			if len(allowedCols) == 0 {
				continue
			}
			stmt := fmt.Sprintf("GRANT SELECT (%s) ON TABLE %s TO %s", strings.Join(allowedCols, ", "), tableIdent, roleIdent)
			if _, err := tx.Exec(ctx, stmt); err != nil {
				return fmt.Errorf("grant column select on %s: %w", table, err)
			}
			continue
		}
		stmt := fmt.Sprintf("GRANT SELECT ON TABLE %s TO %s", tableIdent, roleIdent)
		if _, err := tx.Exec(ctx, stmt); err != nil {
			return fmt.Errorf("grant select on %s: %w", table, err)
		}
	}

	return tx.Commit(ctx)
}
