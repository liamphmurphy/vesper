//! The `vesper_ro` role DB Studio and agents' read-only queries use, ported
//! from Go's `server/internal/db/readonly.go` (`syncReadOnlyRole`), which
//! `Migrate` runs after the migrations. Keep the allowlist in step with Go's
//! `readOnlyAllowedTables` until the Go server is retired.

use std::collections::HashSet;
use std::time::Duration;

use sha2::{Digest as _, Sha256};
use sqlx::postgres::PgPool;
use sqlx::{Postgres, Transaction};

/// The dedicated non-superuser role for read-only queries.
pub const READ_ONLY_ROLE: &str = "vesper_ro";

/// Serializes cluster-wide CREATE/ALTER ROLE across concurrent migrations.
const READ_ONLY_ROLE_ADVISORY_LOCK: i64 = 71_933_713;

/// Tables the role may SELECT; anything else (secrets, sessions, goose and
/// River tables, tables added later) is denied by default.
const READ_ONLY_ALLOWED_TABLES: &[&str] = &[
    "active_skills",
    "agent_definition_versions",
    "agents",
    "approval_requests",
    "artifact_aliases",
    "artifact_reads",
    "artifact_sections",
    "artifact_versions",
    "artifacts",
    "auth_profiles",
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
    "chat_space_auth_profiles",
    "chat_space_knowledge_links",
    "chat_space_repositories",
    "chat_space_sources",
    "chat_space_tasks",
    "chat_spaces",
    "chat_steers",
    "chat_suggestions",
    "chat_video_frames",
    "chat_video_jobs",
    "chat_vm_grants",
    "codegraph_queries",
    "codegraph_watched_repos",
    "connector_approvals",
    "connector_bundles",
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
    "design_proposals",
    "design_settings",
    "doc_page_redirects",
    "dock_chats",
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
    "page_asset_refs",
    "page_comments",
    "page_tags",
    "persona_character_proposals",
    "persona_proposals",
    "personas",
    "playground_specs",
    "playgrounds",
    "pr_feedback",
    "pr_file_views",
    "pr_gate_jobs",
    "pr_gate_proposals",
    "pr_gate_results",
    "pr_prereview_runs",
    "pr_review_comments",
    "pr_reviews",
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
];

/// Credential columns stripped from otherwise-allowed tables.
fn excluded_columns(table: &str) -> Option<&'static [&'static str]> {
    match table {
        "users" => Some(&["password_hash"]),
        "runs" | "run_turns" => Some(&["execution_token"]),
        _ => None,
    }
}

/// The role's password, derived from the admin password so password-auth
/// clusters work without a stored credential (Go's `readOnlyRolePassword`).
pub(crate) fn read_only_role_password(admin_password: &str) -> String {
    if admin_password.is_empty() {
        return String::new();
    }
    let sum = Sha256::digest(format!("vesper-readonly-role-v1:{admin_password}").as_bytes());
    format!("vro_{}", hex::encode(&sum[..24]))
}

/// The admin password pgx would use for `database_url`: the URL's
/// (percent-decoded) password, else `PGPASSWORD`. `.pgpass` is not read.
pub(crate) fn admin_password(database_url: &str) -> String {
    let from_url = url::Url::parse(database_url)
        .ok()
        .and_then(|u| u.password().map(percent_decode));
    from_url
        .or_else(|| std::env::var("PGPASSWORD").ok())
        .unwrap_or_default()
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let Some(hex) = s.get(i + 1..i + 3)
            && let Ok(b) = u8::from_str_radix(hex, 16)
        {
            out.push(b);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Quotes an identifier like pgx's `Identifier.Sanitize`.
fn ident(name: &str) -> String {
    format!("\"{}\"", name.replace('\0', "").replace('"', "\"\""))
}

fn is_concurrent_role_update(err: &sqlx::Error) -> bool {
    let sqlx::Error::Database(db) = err else {
        return false;
    };
    match db.code().as_deref() {
        Some("XX000") => db.message().contains("concurrently updated"),
        Some("23505" | "40001" | "40P01") => true,
        _ => false,
    }
}

async fn lock(tx: &mut Transaction<'_, Postgres>) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(READ_ONLY_ROLE_ADVISORY_LOCK)
        .execute(&mut **tx)
        .await
        .map(|_| ())
}

/// Creates or updates the role and refreshes its grants to exactly the
/// allowlist in the current database.
pub(crate) async fn sync_read_only_role(pool: &PgPool, admin_password: &str) -> Result<(), String> {
    if !ensure_role_cluster(pool, admin_password).await? {
        return Ok(());
    }
    grant(pool).await.map_err(|e| e.to_string())
}

async fn ensure_role_cluster(pool: &PgPool, admin_password: &str) -> Result<bool, String> {
    const MAX_ATTEMPTS: u64 = 12;
    let mut last = None;
    for attempt in 0..MAX_ATTEMPTS {
        match ensure_role_cluster_once(pool, admin_password).await {
            Ok(exists) => return Ok(exists),
            Err(e) if is_concurrent_role_update(&e) => {
                last = Some(e);
                tokio::time::sleep(Duration::from_millis(25 + attempt * 20)).await;
            }
            Err(e) => return Err(e.to_string()),
        }
    }
    Err(last.map_or_else(|| "role sync failed".to_owned(), |e| e.to_string()))
}

async fn ensure_role_cluster_once(
    pool: &PgPool,
    admin_password: &str,
) -> Result<bool, sqlx::Error> {
    let mut tx = pool.begin().await?;
    lock(&mut tx).await?;
    let (is_super, can_create_role): (bool, bool) =
        sqlx::query_as("SELECT rolsuper, rolcreaterole FROM pg_roles WHERE rolname = current_user")
            .fetch_one(&mut *tx)
            .await?;
    let can_manage = is_super || can_create_role;
    let exists: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = $1)")
            .bind(READ_ONLY_ROLE)
            .fetch_one(&mut *tx)
            .await?;
    let role = ident(READ_ONLY_ROLE);
    let password = read_only_role_password(admin_password);
    let password_clause = if password.is_empty() {
        String::new()
    } else {
        format!(" PASSWORD '{}'", password.replace('\'', "''"))
    };
    let attrs = "LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOINHERIT NOREPLICATION NOBYPASSRLS";
    if !exists {
        if !can_manage {
            // Externally managed Postgres without CREATEROLE: leave it.
            tx.commit().await?;
            return Ok(false);
        }
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "CREATE ROLE {role} {attrs}{password_clause}"
        )))
        .execute(&mut *tx)
        .await?;
    } else if can_manage {
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "ALTER ROLE {role} WITH {attrs}{password_clause}"
        )))
        .execute(&mut *tx)
        .await?;
    }
    if can_manage {
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "ALTER ROLE {role} SET default_transaction_read_only = on"
        )))
        .execute(&mut *tx)
        .await?;
    }
    if is_super {
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "REVOKE pg_read_server_files, pg_write_server_files, pg_execute_server_program FROM {role}"
        )))
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(true)
}

async fn grant(pool: &PgPool) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    lock(&mut tx).await?;
    let role = ident(READ_ONLY_ROLE);
    let db_name: String = sqlx::query_scalar("SELECT current_database()")
        .fetch_one(&mut *tx)
        .await?;
    for stmt in [
        format!("GRANT CONNECT ON DATABASE {} TO {role}", ident(&db_name)),
        format!("REVOKE CREATE ON SCHEMA public FROM {role}"),
        format!("GRANT USAGE ON SCHEMA public TO {role}"),
        format!("REVOKE ALL ON ALL TABLES IN SCHEMA public FROM {role}"),
        format!("REVOKE ALL ON ALL SEQUENCES IN SCHEMA public FROM {role}"),
    ] {
        sqlx::raw_sql(sqlx::AssertSqlSafe(stmt))
            .execute(&mut *tx)
            .await?;
    }
    let existing: HashSet<String> = sqlx::query_scalar(
        "SELECT table_name::text FROM information_schema.tables
         WHERE table_schema = 'public' AND table_type IN ('BASE TABLE', 'VIEW')",
    )
    .fetch_all(&mut *tx)
    .await?
    .into_iter()
    .collect();

    for &table in READ_ONLY_ALLOWED_TABLES {
        if !existing.contains(table) {
            continue;
        }
        let table_ident = format!("public.{}", ident(table));
        if let Some(excluded) = excluded_columns(table) {
            let cols: Vec<String> = sqlx::query_scalar(
                "SELECT column_name::text FROM information_schema.columns
                 WHERE table_schema = 'public' AND table_name = $1 ORDER BY ordinal_position",
            )
            .bind(table)
            .fetch_all(&mut *tx)
            .await?;
            let allowed: Vec<String> = cols
                .iter()
                .filter(|c| !excluded.contains(&c.as_str()))
                .map(|c| ident(c))
                .collect();
            if allowed.is_empty() {
                continue;
            }
            sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
                "GRANT SELECT ({}) ON TABLE {table_ident} TO {role}",
                allowed.join(", ")
            )))
            .execute(&mut *tx)
            .await?;
            continue;
        }
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "GRANT SELECT ON TABLE {table_ident} TO {role}"
        )))
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn password_matches_go_derivation() {
        assert_eq!(read_only_role_password(""), "");
        // sha256("vesper-readonly-role-v1:secret")[:24], as Go derives it.
        assert_eq!(
            read_only_role_password("secret"),
            "vro_013979e24c40a20dbeab90cec78df37bf106039e30949597"
        );
    }

    #[test]
    fn admin_password_is_percent_decoded() {
        assert_eq!(admin_password("postgres://u:p%40ss@h/db"), "p@ss");
    }

    #[test]
    fn identifiers_are_quoted() {
        assert_eq!(ident("a\"b"), "\"a\"\"b\"");
    }
}
