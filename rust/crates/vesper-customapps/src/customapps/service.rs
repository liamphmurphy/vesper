//! Custom Apps lifecycle service (CRUD, versioning, edits, retention, SQL,
//! capabilities, mounts, VM control, Nix profiles, MCP server calls).

use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sqlx::PgPool;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_harness::agentdef::Mode;

use crate::customapps::bundler::{AppBundler, DefaultBundler, LEGACY_PREFIX, STANDALONE_SUFFIX};
use crate::customapps::bundler_vm::{BundleUiOptions, bundle_ui};
use crate::customapps::hls_relay::HlsRelay;
use crate::customapps::manifest::{
    Capabilities, FileEdit, MAX_STORED_VERSIONS, Manifest, McpToolSpec, Mounts, apply_edits,
    decode_capabilities, decode_manifest, decode_mounts, default_capabilities,
    normalize_capabilities, normalize_files, normalize_manifest, normalize_mounts, valid_slug,
    validate_description, validate_icon, validate_name,
};
use crate::customapps::mcp_worker::{
    ExtractMcpToolsOptions, McpCallContext, UserSecretsProvider, call_mcp_tool,
    extract_mcp_tools_with_options, vm_spec_for_app,
};
use crate::customapps::media::Media;
use crate::customapps::nix::Nix;
use crate::customapps::nix_profile::NixProfileStatus;
use crate::customapps::sqlite::{
    SchemaObject, SqlBatchResult, SqlResult, SqlStatement, SqliteCache, classify_sql,
    classify_sql_batch, run_sql_in_tx, schema_summary_bytes,
};
use crate::customapps::starters::starter_for;
use crate::customapps::vm::{VmBackend, VmStatus};

/// Custom Apps service.
#[derive(Clone)]
pub struct Service {
    pub pool: PgPool,
    pub secrets: Option<Arc<dyn UserSecretsProvider>>,
    pub node_binary: String,
    pub media: Option<Media>,
    pub hls_relay: Option<HlsRelay>,
    pub nix: Option<Nix>,
    pub bundler: Option<Arc<dyn AppBundler>>,
    pub allow_host_mcp_fallback: bool,
    vm: Arc<RwLock<Option<Arc<dyn VmBackend>>>>,
    sql_cache: SqliteCache,
}

impl std::fmt::Debug for Service {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Service")
            .field("has_secrets", &self.secrets.is_some())
            .field("has_media", &self.media.is_some())
            .field("has_nix", &self.nix.is_some())
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppSummary {
    pub id: Uuid,
    pub slug: String,
    pub name: String,
    pub description: String,
    pub icon: String,
    pub space_id: Option<Uuid>,
    pub current_seq: i32,
    pub manifest: Manifest,
    pub capabilities: Capabilities,
    pub mounts: Mounts,
    pub db_size_bytes: i32,
    pub has_mcp_server: bool,
    #[serde(default)]
    pub headless: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mcp_tools: Vec<McpToolSpec>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
pub struct McpServerApp {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    pub slug: String,
    pub name: String,
    pub description: String,
    pub manifest: Manifest,
    pub capabilities: Capabilities,
    pub mounts: Mounts,
    pub files: HashMap<String, String>,
    pub current_seq: i32,
    pub bundle_mcp_js: String,
    pub tools: Vec<McpToolSpec>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VersionSummary {
    pub seq: i32,
    pub note: String,
    pub author_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<Uuid>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Version {
    #[serde(flatten)]
    pub summary: VersionSummary,
    pub manifest: Manifest,
    pub files: HashMap<String, String>,
    pub bundle_js: String,
    pub bundle_css: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppDetail {
    #[serde(flatten)]
    pub summary: AppSummary,
    pub current: Version,
    pub versions: Vec<VersionSummary>,
    pub schema: Vec<SchemaObject>,
}

#[derive(Debug, Clone, Default)]
pub struct CreateInput {
    pub slug: String,
    pub name: String,
    pub description: String,
    pub icon: String,
    pub template: String,
    pub manifest: Option<Manifest>,
    pub files: HashMap<String, String>,
    pub capabilities: Capabilities,
    pub mounts: Mounts,
    pub note: String,
    pub author_type: String,
    pub agent_id: Option<Uuid>,
}

#[derive(Debug, Clone, Default)]
pub struct UpdateInput {
    pub name: Option<String>,
    pub description: Option<String>,
    pub icon: Option<String>,
    pub manifest: Option<Manifest>,
    pub files: HashMap<String, String>,
    pub replace_files: bool,
    pub remove_files: Vec<String>,
    pub edits: Vec<FileEdit>,
    pub capabilities: Option<Capabilities>,
    pub mounts: Option<Mounts>,
    pub note: String,
    pub restore_seq: Option<i32>,
    pub author_type: String,
    pub agent_id: Option<Uuid>,
}

#[derive(sqlx::FromRow)]
struct AppSummaryRow {
    id: Uuid,
    slug: String,
    name: String,
    description: String,
    icon: String,
    space_id: Option<Uuid>,
    current_seq: i32,
    manifest: Value,
    capabilities: Value,
    mounts: Value,
    size_bytes: Option<i32>,
    has_mcp_server: bool,
    mcp_tools: Option<Value>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

#[derive(sqlx::FromRow)]
struct VersionRow {
    seq: i32,
    note: String,
    author_type: String,
    agent_id: Option<Uuid>,
    manifest: Value,
    files: Value,
    bundle_js: String,
    bundle_css: String,
    created_at: DateTime<Utc>,
}

impl From<VersionRow> for Version {
    fn from(row: VersionRow) -> Self {
        let manifest = decode_manifest(&row.manifest);
        let files: HashMap<String, String> = serde_json::from_value(row.files).unwrap_or_default();
        // Old servers appended JSX and imports even to self-contained entries.
        // Recover those versions on read without rewriting history or VM builds.
        let mut bundle_js = row.bundle_js;
        if !manifest.headless
            && manifest.dependencies.is_empty()
            && manifest.entry.ends_with(STANDALONE_SUFFIX)
            && bundle_js.starts_with(LEGACY_PREFIX)
            && let Some(script) = files.get(&manifest.entry)
        {
            bundle_js.clone_from(script);
        }
        Self {
            summary: VersionSummary {
                seq: row.seq,
                note: row.note,
                author_type: row.author_type,
                agent_id: row.agent_id,
                created_at: row.created_at,
            },
            manifest,
            files,
            bundle_js,
            bundle_css: row.bundle_css,
        }
    }
}

#[derive(sqlx::FromRow)]
struct VersionSummaryRow {
    seq: i32,
    note: String,
    author_type: String,
    agent_id: Option<Uuid>,
    created_at: DateTime<Utc>,
}

#[derive(sqlx::FromRow)]
struct McpServerRow {
    id: Uuid,
    workspace_id: Uuid,
    user_id: Uuid,
    slug: String,
    name: String,
    description: String,
    manifest: Value,
    capabilities: Value,
    mounts: Value,
    files: Value,
    current_seq: i32,
    bundle_mcp_js: String,
    mcp_tools: Value,
}

impl Service {
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool,
            secrets: None,
            node_binary: "node".to_string(),
            media: None,
            hls_relay: None,
            nix: None,
            bundler: None,
            allow_host_mcp_fallback: false,
            vm: Arc::new(RwLock::new(None)),
            sql_cache: SqliteCache::new(),
        }
    }

    pub async fn close(&self) {
        self.sql_cache.close_all().await;
    }

    pub fn set_vm(&self, vm: Option<Arc<dyn VmBackend>>) {
        {
            let mut slot = self.vm.write().unwrap_or_else(|e| e.into_inner());
            *slot = vm.clone();
        }
        if let Some(ref nix) = self.nix {
            nix.set_vm(vm);
        }
    }

    pub fn vm(&self) -> Option<Arc<dyn VmBackend>> {
        self.vm.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub async fn list(&self, ws: Uuid, user_id: Uuid) -> Result<Vec<AppSummary>, AppError> {
        let rows: Vec<AppSummaryRow> = sqlx::query_as(
            "SELECT a.id, a.slug, a.name, a.description, a.icon, a.space_id, a.current_seq,
                    a.manifest, a.capabilities, a.mounts,
                    d.size_bytes,
                    (COALESCE(v.bundle_mcp_js, '') <> '') AS has_mcp_server,
                    v.mcp_tools,
                    a.created_at, a.updated_at
             FROM custom_apps a
             LEFT JOIN custom_app_databases d ON d.app_id = a.id
             LEFT JOIN custom_app_versions v ON v.app_id = a.id AND v.seq = a.current_seq
             WHERE a.workspace_id = $1 AND a.user_id = $2
             ORDER BY a.updated_at DESC",
        )
        .bind(ws)
        .bind(user_id)
        .fetch_all(&self.pool)
        .await
        .map_err(AppError::internal)?;

        Ok(rows.into_iter().map(app_summary_from_row).collect())
    }

    pub async fn get(&self, ws: Uuid, user_id: Uuid, slug: &str) -> Result<AppDetail, AppError> {
        let app: AppSummaryRow = sqlx::query_as(
            "SELECT a.id, a.slug, a.name, a.description, a.icon, a.space_id, a.current_seq,
                    a.manifest, a.capabilities, a.mounts,
                    d.size_bytes,
                    (COALESCE(v.bundle_mcp_js, '') <> '') AS has_mcp_server,
                    v.mcp_tools,
                    a.created_at, a.updated_at
             FROM custom_apps a
             LEFT JOIN custom_app_databases d ON d.app_id = a.id
             LEFT JOIN custom_app_versions v ON v.app_id = a.id AND v.seq = a.current_seq
             WHERE a.workspace_id = $1 AND a.user_id = $2 AND a.slug = $3",
        )
        .bind(ws)
        .bind(user_id)
        .bind(slug)
        .fetch_optional(&self.pool)
        .await
        .map_err(AppError::internal)?
        .ok_or(AppError::NotFound)?;

        let ver: VersionRow = sqlx::query_as(
            "SELECT seq, note, author_type, agent_id, manifest, files, bundle_js, bundle_css, created_at
             FROM custom_app_versions
             WHERE app_id = $1 AND seq = $2",
        )
        .bind(app.id)
        .bind(app.current_seq)
        .fetch_optional(&self.pool)
        .await
        .map_err(AppError::internal)?
        .ok_or(AppError::NotFound)?;

        let hist_rows: Vec<VersionSummaryRow> = sqlx::query_as(
            "SELECT seq, note, author_type, agent_id, created_at
             FROM custom_app_versions
             WHERE app_id = $1
             ORDER BY seq DESC",
        )
        .bind(app.id)
        .fetch_all(&self.pool)
        .await
        .map_err(AppError::internal)?;

        let versions = hist_rows
            .into_iter()
            .map(|h| VersionSummary {
                seq: h.seq,
                note: h.note,
                author_type: h.author_type,
                agent_id: h.agent_id,
                created_at: h.created_at,
            })
            .collect();

        let db_bytes: Option<Vec<u8>> =
            sqlx::query_scalar("SELECT sqlite_bytes FROM custom_app_databases WHERE app_id = $1")
                .bind(app.id)
                .fetch_optional(&self.pool)
                .await
                .map_err(AppError::internal)?;

        let schema = match db_bytes {
            Some(bytes) if !bytes.is_empty() => {
                tokio::task::spawn_blocking(move || schema_summary_bytes(&bytes))
                    .await
                    .ok()
                    .and_then(Result::ok)
                    .unwrap_or_default()
            }
            _ => Vec::new(),
        };

        Ok(AppDetail {
            summary: app_summary_from_row(app),
            current: ver.into(),
            versions,
            schema,
        })
    }

    pub async fn get_version(
        &self,
        ws: Uuid,
        user_id: Uuid,
        slug: &str,
        seq: i32,
    ) -> Result<Version, AppError> {
        let app_id: Uuid = sqlx::query_scalar(
            "SELECT id FROM custom_apps WHERE workspace_id = $1 AND user_id = $2 AND slug = $3",
        )
        .bind(ws)
        .bind(user_id)
        .bind(slug)
        .fetch_optional(&self.pool)
        .await
        .map_err(AppError::internal)?
        .ok_or(AppError::NotFound)?;

        let ver: VersionRow = sqlx::query_as(
            "SELECT seq, note, author_type, agent_id, manifest, files, bundle_js, bundle_css, created_at
             FROM custom_app_versions
             WHERE app_id = $1 AND seq = $2",
        )
        .bind(app_id)
        .bind(seq)
        .fetch_optional(&self.pool)
        .await
        .map_err(AppError::internal)?
        .ok_or(AppError::NotFound)?;

        Ok(ver.into())
    }

    pub async fn create(
        &self,
        ws: Uuid,
        user_id: Uuid,
        input: CreateInput,
    ) -> Result<AppDetail, AppError> {
        let slug = valid_slug(&input.slug)?;
        let name = validate_name(&input.name)?;
        let mut desc = validate_description(&input.description)?;
        let mut icon = validate_icon(&input.icon)?;

        let (files, raw_manifest) = if !input.files.is_empty() {
            let f = normalize_files(&input.files)?;
            let m = input.manifest.unwrap_or_default();
            (f, m)
        } else {
            let st = starter_for(&input.template, &name)?;
            if desc.is_empty() {
                desc = st.description;
            }
            if input.icon.trim().is_empty() {
                icon = st.icon;
            }
            let f = normalize_files(&st.files)?;
            let m = input.manifest.unwrap_or(st.manifest);
            (f, m)
        };

        let manifest = normalize_manifest(raw_manifest, &files)?;
        let author_type = if input.author_type.trim().is_empty() {
            "user".to_string()
        } else {
            input.author_type.trim().to_string()
        };

        let mut caps = default_capabilities(&manifest.requested_capabilities);
        if !input.capabilities.is_empty() {
            let norm_caps = normalize_capabilities(&input.capabilities)?;
            if author_type == "user" {
                caps = norm_caps;
            } else {
                for (k, v) in norm_caps {
                    let mode = if !k.starts_with("app.sql:") && v == Mode::Allowed {
                        Mode::RequiresApproval
                    } else {
                        v
                    };
                    caps.insert(k, mode);
                }
            }
        }
        let mounts = if author_type == "user" && !input.mounts.is_empty() {
            normalize_mounts(&input.mounts)?
        } else {
            Mounts::new()
        };

        let (bundle_js, bundle_css) = if manifest.headless {
            (String::new(), String::new())
        } else {
            self.bundle_ui(&slug, &manifest, &files).await?
        };
        let (bundle_mcp, mcp_tools_val) = self.compile_mcp_server(&slug, &manifest, &files).await?;

        let manifest_val = serde_json::to_value(&manifest).map_err(AppError::internal)?;
        let files_val = serde_json::to_value(&files).map_err(AppError::internal)?;
        let caps_val = serde_json::to_value(&caps).map_err(AppError::internal)?;
        let mounts_val = serde_json::to_value(&mounts).map_err(AppError::internal)?;

        let note = if input.note.trim().is_empty() {
            "Initial version".to_string()
        } else {
            input.note.trim().to_string()
        };

        let mut tx = self.pool.begin().await.map_err(AppError::internal)?;
        let app_id = Uuid::now_v7();
        let insert_res = sqlx::query(
            "INSERT INTO custom_apps (
                id, workspace_id, user_id, slug, name, description, icon,
                current_seq, manifest, capabilities, mounts
             ) VALUES ($1, $2, $3, $4, $5, $6, $7, 1, $8, $9, $10)",
        )
        .bind(app_id)
        .bind(ws)
        .bind(user_id)
        .bind(&slug)
        .bind(&name)
        .bind(&desc)
        .bind(&icon)
        .bind(&manifest_val)
        .bind(&caps_val)
        .bind(&mounts_val)
        .execute(&mut *tx)
        .await;

        if let Err(e) = insert_res {
            if let sqlx::Error::Database(ref db_err) = e
                && db_err.code().as_deref() == Some("23505")
            {
                return Err(AppError::conflict(format!(
                    "custom app {slug:?} already exists"
                )));
            }
            return Err(AppError::internal(e));
        }

        let ver_id = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO custom_app_versions (
                id, app_id, seq, note, author_type, agent_id,
                manifest, files, bundle_js, bundle_css, bundle_mcp_js, mcp_tools
             ) VALUES ($1, $2, 1, $3, $4, $5, $6, $7, $8, $9, $10, $11)",
        )
        .bind(ver_id)
        .bind(app_id)
        .bind(&note)
        .bind(&author_type)
        .bind(input.agent_id)
        .bind(&manifest_val)
        .bind(&files_val)
        .bind(&bundle_js)
        .bind(&bundle_css)
        .bind(&bundle_mcp)
        .bind(&mcp_tools_val)
        .execute(&mut *tx)
        .await
        .map_err(AppError::internal)?;

        sqlx::query(
            "INSERT INTO custom_app_databases (app_id) VALUES ($1) ON CONFLICT (app_id) DO NOTHING",
        )
        .bind(app_id)
        .execute(&mut *tx)
        .await
        .map_err(AppError::internal)?;

        if let Some(schema_sql) = files.get("schema.sql")
            && has_sql_tokens(schema_sql)
        {
            run_sql_in_tx(&mut tx, app_id, schema_sql, &[], true).await?;
        }

        tx.commit().await.map_err(AppError::internal)?;
        self.get(ws, user_id, &slug).await
    }

    pub async fn update(
        &self,
        ws: Uuid,
        user_id: Uuid,
        slug: &str,
        input: UpdateInput,
    ) -> Result<AppDetail, AppError> {
        let author_type = if input.author_type.trim().is_empty() {
            "user".to_string()
        } else {
            input.author_type.trim().to_string()
        };
        if input.restore_seq.is_some() && !input.edits.is_empty() {
            return Err(AppError::invalid(
                "edits",
                "edits can't be combined with restore_seq",
            ));
        }

        let snap = self.get(ws, user_id, slug).await?;
        let app_id = snap.summary.id;
        let mut next_name = snap.summary.name.clone();
        if let Some(ref n) = input.name {
            next_name = validate_name(n)?;
        }
        let mut next_desc = snap.summary.description.clone();
        if let Some(ref d) = input.description {
            next_desc = validate_description(d)?;
        }
        let mut next_icon = snap.summary.icon.clone();
        if let Some(ref ic) = input.icon {
            next_icon = validate_icon(ic)?;
        }

        let mut create_version = false;
        let mut next_files = snap.current.files.clone();
        let mut next_manifest = snap.summary.manifest.clone();

        if let Some(restore_seq) = input.restore_seq {
            let target = self.get_version(ws, user_id, slug, restore_seq).await?;
            next_files = target.files;
            next_manifest = target.manifest;
            create_version = true;
        } else {
            if !input.files.is_empty() || input.replace_files || !input.remove_files.is_empty() {
                if input.replace_files {
                    next_files = input.files.clone();
                } else {
                    for (k, v) in &input.files {
                        next_files.insert(k.clone(), v.clone());
                    }
                }
                for rem in &input.remove_files {
                    next_files.remove(rem.trim().trim_start_matches('/'));
                }
                create_version = true;
            }
            if !input.edits.is_empty() {
                next_files = apply_edits(&next_files, &input.edits)?;
                create_version = true;
            }
            if let Some(m) = input.manifest {
                next_manifest = m;
                create_version = true;
            }
        }

        let mut compiled_ui: Option<(String, String)> = None;
        let mut compiled_mcp: Option<(String, Value)> = None;
        if create_version {
            next_files = normalize_files(&next_files)?;
            next_manifest = normalize_manifest(next_manifest, &next_files)?;
            compiled_ui = Some(if next_manifest.headless {
                (String::new(), String::new())
            } else {
                self.bundle_ui(slug, &next_manifest, &next_files).await?
            });
            compiled_mcp = Some(
                self.compile_mcp_server(slug, &next_manifest, &next_files)
                    .await?,
            );
        }

        let mut next_caps = snap.summary.capabilities.clone();
        if let Some(ref caps_in) = input.capabilities {
            let norm = normalize_capabilities(caps_in)?;
            if author_type == "user" {
                next_caps = norm;
            } else {
                for (k, v) in norm {
                    let mode = if !k.starts_with("app.sql:") && v == Mode::Allowed {
                        Mode::RequiresApproval
                    } else {
                        v
                    };
                    next_caps.insert(k, mode);
                }
            }
        }
        // Security invariant: if a non-user author (agent/persona) changes code,
        // downgrade previously granted external capabilities to requires_approval.
        if create_version && author_type != "user" {
            let (downgraded, _) = downgrade_privileged_capabilities(&next_caps);
            next_caps = downgraded;
        }

        // Mounts are host folders only the person grants. New code from a
        // non-user author hasn't been reviewed against them, so, like the
        // capabilities above, the grant doesn't carry over: the person
        // re-adds the folders after looking at the change.
        let next_mounts = match input.mounts {
            Some(ref m_in) if author_type == "user" => normalize_mounts(m_in)?,
            _ if create_version && author_type != "user" => Mounts::new(),
            _ => snap.summary.mounts.clone(),
        };

        let mut tx = self.pool.begin().await.map_err(AppError::internal)?;
        let cur_seq: i32 =
            sqlx::query_scalar("SELECT current_seq FROM custom_apps WHERE id = $1 FOR UPDATE")
                .bind(app_id)
                .fetch_one(&mut *tx)
                .await
                .map_err(AppError::internal)?;

        let mut new_seq = cur_seq;
        if create_version {
            new_seq = cur_seq + 1;
            let (bundle_js, bundle_css) = compiled_ui.unwrap_or_default();
            let (bundle_mcp, mcp_tools) =
                compiled_mcp.unwrap_or_else(|| (String::new(), Value::Array(Vec::new())));
            let manifest_val = serde_json::to_value(&next_manifest).map_err(AppError::internal)?;
            let files_val = serde_json::to_value(&next_files).map_err(AppError::internal)?;
            let note = if input.note.trim().is_empty() {
                format!("Version {new_seq}")
            } else {
                input.note.trim().to_string()
            };
            let ver_id = Uuid::now_v7();
            sqlx::query(
                "INSERT INTO custom_app_versions (
                    id, app_id, seq, note, author_type, agent_id,
                    manifest, files, bundle_js, bundle_css, bundle_mcp_js, mcp_tools
                 ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)",
            )
            .bind(ver_id)
            .bind(app_id)
            .bind(new_seq)
            .bind(&note)
            .bind(&author_type)
            .bind(input.agent_id)
            .bind(&manifest_val)
            .bind(&files_val)
            .bind(&bundle_js)
            .bind(&bundle_css)
            .bind(&bundle_mcp)
            .bind(&mcp_tools)
            .execute(&mut *tx)
            .await
            .map_err(AppError::internal)?;

            // Prune older versions beyond MAX_STORED_VERSIONS.
            sqlx::query(
                "DELETE FROM custom_app_versions
                 WHERE app_id = $1
                   AND seq NOT IN (
                     SELECT seq FROM custom_app_versions
                     WHERE app_id = $1
                     ORDER BY seq DESC
                     LIMIT $2
                   )",
            )
            .bind(app_id)
            .bind(MAX_STORED_VERSIONS as i64)
            .execute(&mut *tx)
            .await
            .map_err(AppError::internal)?;

            if let Some(schema_sql) = next_files.get("schema.sql")
                && has_sql_tokens(schema_sql)
                && snap.current.files.get("schema.sql") != Some(schema_sql)
            {
                run_sql_in_tx(&mut tx, app_id, schema_sql, &[], true).await?;
            }
        }

        let manifest_val = serde_json::to_value(&next_manifest).map_err(AppError::internal)?;
        let caps_val = serde_json::to_value(&next_caps).map_err(AppError::internal)?;
        let mounts_val = serde_json::to_value(&next_mounts).map_err(AppError::internal)?;

        sqlx::query(
            "UPDATE custom_apps
             SET name = $2, description = $3, icon = $4, current_seq = $5,
                 manifest = $6, capabilities = $7, mounts = $8, updated_at = now()
             WHERE id = $1",
        )
        .bind(app_id)
        .bind(&next_name)
        .bind(&next_desc)
        .bind(&next_icon)
        .bind(new_seq)
        .bind(&manifest_val)
        .bind(&caps_val)
        .bind(&mounts_val)
        .execute(&mut *tx)
        .await
        .map_err(AppError::internal)?;

        tx.commit().await.map_err(AppError::internal)?;

        if let Some(vm) = self.vm() {
            let _ = vm
                .sync_app_vm_policy(vm_spec_for_app(app_id, slug, &next_mounts, &next_caps))
                .await;
        }

        self.get(ws, user_id, slug).await
    }

    pub async fn set_capabilities(
        &self,
        ws: Uuid,
        user_id: Uuid,
        slug: &str,
        caps: Capabilities,
    ) -> Result<Capabilities, AppError> {
        let norm = normalize_capabilities(&caps)?;
        let caps_val = serde_json::to_value(&norm).map_err(AppError::internal)?;
        let row: Option<(Uuid, Value)> = sqlx::query_as(
            "UPDATE custom_apps
             SET capabilities = $4, updated_at = now()
             WHERE workspace_id = $1 AND user_id = $2 AND slug = $3
             RETURNING id, mounts",
        )
        .bind(ws)
        .bind(user_id)
        .bind(slug)
        .bind(&caps_val)
        .fetch_optional(&self.pool)
        .await
        .map_err(AppError::internal)?;

        let (app_id, mounts_val) = row.ok_or(AppError::NotFound)?;
        if let Some(vm) = self.vm() {
            let mounts = decode_mounts(&mounts_val);
            let _ = vm
                .sync_app_vm_policy(vm_spec_for_app(app_id, slug, &mounts, &norm))
                .await;
        }
        Ok(norm)
    }

    pub async fn set_mounts(
        &self,
        ws: Uuid,
        user_id: Uuid,
        slug: &str,
        mounts: Mounts,
    ) -> Result<Mounts, AppError> {
        let norm = normalize_mounts(&mounts)?;
        let mounts_val = serde_json::to_value(&norm).map_err(AppError::internal)?;
        let row: Option<(Uuid, Value)> = sqlx::query_as(
            "UPDATE custom_apps
             SET mounts = $4, updated_at = now()
             WHERE workspace_id = $1 AND user_id = $2 AND slug = $3
             RETURNING id, capabilities",
        )
        .bind(ws)
        .bind(user_id)
        .bind(slug)
        .bind(&mounts_val)
        .fetch_optional(&self.pool)
        .await
        .map_err(AppError::internal)?;

        let (app_id, caps_val) = row.ok_or(AppError::NotFound)?;
        if let Some(vm) = self.vm() {
            let caps = decode_capabilities(&caps_val);
            let _ = vm
                .sync_app_vm_policy(vm_spec_for_app(app_id, slug, &norm, &caps))
                .await;
        }
        Ok(norm)
    }

    pub async fn delete(&self, ws: Uuid, user_id: Uuid, slug: &str) -> Result<(), AppError> {
        let app_id: Uuid = sqlx::query_scalar(
            "SELECT id FROM custom_apps WHERE workspace_id = $1 AND user_id = $2 AND slug = $3",
        )
        .bind(ws)
        .bind(user_id)
        .bind(slug)
        .fetch_optional(&self.pool)
        .await
        .map_err(AppError::internal)?
        .ok_or(AppError::NotFound)?;

        let media_rows: Vec<(Uuid, String)> =
            sqlx::query_as("SELECT id, blob_key FROM custom_app_media WHERE app_id = $1")
                .bind(app_id)
                .fetch_all(&self.pool)
                .await
                .unwrap_or_default();

        let nix_rows: Vec<(Uuid, String)> =
            sqlx::query_as("SELECT id, work_dir FROM custom_app_nix_jobs WHERE app_id = $1")
                .bind(app_id)
                .fetch_all(&self.pool)
                .await
                .unwrap_or_default();

        sqlx::query("DELETE FROM custom_apps WHERE id = $1 AND workspace_id = $2 AND user_id = $3")
            .bind(app_id)
            .bind(ws)
            .bind(user_id)
            .execute(&self.pool)
            .await
            .map_err(AppError::internal)?;

        self.sql_cache.evict(app_id).await;
        if let Some(ref media) = self.media {
            media.forget(&media_rows).await;
        }
        if let Some(ref nix) = self.nix {
            nix.forget(&nix_rows);
        }
        if let Some(vm) = self.vm() {
            let _ = vm.delete_app_vm(app_id).await;
        }
        Ok(())
    }

    pub async fn query_sql(
        &self,
        ws: Uuid,
        user_id: Uuid,
        slug: &str,
        query: &str,
        params: &[Value],
    ) -> Result<SqlResult, AppError> {
        let read_only = classify_sql(query)?;
        let app_id = self.lookup_app_id(ws, user_id, slug).await?;
        let stmts = vec![SqlStatement {
            query: query.to_string(),
            params: params.to_vec(),
        }];
        let batch = if read_only {
            self.sql_cache
                .run_read_batch(&self.pool, app_id, stmts)
                .await?
        } else {
            self.sql_cache
                .run_write_batch(&self.pool, app_id, stmts, vec![false])
                .await?
        };
        batch
            .results
            .into_iter()
            .next()
            .ok_or_else(|| AppError::internal("empty SQL result"))
    }

    pub async fn batch_sql(
        &self,
        ws: Uuid,
        user_id: Uuid,
        slug: &str,
        stmts: Vec<SqlStatement>,
    ) -> Result<SqlBatchResult, AppError> {
        let (all_ro, per_stmt_ro) = classify_sql_batch(&stmts)?;
        let app_id = self.lookup_app_id(ws, user_id, slug).await?;
        if all_ro {
            self.sql_cache
                .run_read_batch(&self.pool, app_id, stmts)
                .await
        } else {
            self.sql_cache
                .run_write_batch(&self.pool, app_id, stmts, per_stmt_ro)
                .await
        }
    }

    pub async fn app_vm_status(
        &self,
        ws: Uuid,
        user_id: Uuid,
        slug: &str,
    ) -> Result<VmStatus, AppError> {
        let app_id = self.lookup_app_id(ws, user_id, slug).await?;
        Ok(self
            .vm()
            .map(|vm| vm.app_vm_status(app_id))
            .unwrap_or_default())
    }

    pub async fn stop_app_vm(
        &self,
        ws: Uuid,
        user_id: Uuid,
        slug: &str,
    ) -> Result<VmStatus, AppError> {
        let app_id = self.lookup_app_id(ws, user_id, slug).await?;
        let Some(vm) = self.vm() else {
            return Ok(VmStatus::default());
        };
        vm.stop_app_vm(app_id).await.map_err(AppError::internal)?;
        Ok(vm.app_vm_status(app_id))
    }

    pub async fn restart_app_vm(
        &self,
        ws: Uuid,
        user_id: Uuid,
        slug: &str,
    ) -> Result<VmStatus, AppError> {
        let app = self.get(ws, user_id, slug).await?;
        let Some(vm) = self.vm() else {
            return Ok(VmStatus::default());
        };
        vm.restart_app_vm(vm_spec_for_app(
            app.summary.id,
            slug,
            &app.summary.mounts,
            &app.summary.capabilities,
        ))
        .await
        .map_err(AppError::internal)?;
        Ok(vm.app_vm_status(app.summary.id))
    }

    pub async fn notify_app_window_closed(
        &self,
        ws: Uuid,
        user_id: Uuid,
        slug: &str,
    ) -> Result<(), AppError> {
        let app_id = self.lookup_app_id(ws, user_id, slug).await?;
        if let Some(vm) = self.vm() {
            vm.notify_app_window_closed(app_id);
        }
        Ok(())
    }

    pub async fn nix_profile_status(
        &self,
        ws: Uuid,
        user_id: Uuid,
        slug: &str,
    ) -> Result<NixProfileStatus, AppError> {
        let app = self.get(ws, user_id, slug).await?;
        let Some(ref nix) = self.nix else {
            return Ok(NixProfileStatus::default());
        };
        Ok(nix
            .profile_status(
                app.summary.id,
                &app.summary.capabilities,
                &app.summary.manifest.nix_packages,
            )
            .await)
    }

    pub async fn sync_nix_profile(
        &self,
        ws: Uuid,
        user_id: Uuid,
        slug: &str,
    ) -> Result<NixProfileStatus, AppError> {
        let app = self.get(ws, user_id, slug).await?;
        let Some(ref nix) = self.nix else {
            return Err(AppError::conflict("nix package runner is unavailable"));
        };
        nix.sync_profile(
            app.summary.id,
            slug,
            &app.summary.mounts,
            &app.summary.capabilities,
            &app.summary.manifest.nix_packages,
        )
        .await
    }

    pub async fn list_mcp_servers(
        &self,
        ws: Uuid,
        user_id: Uuid,
    ) -> Result<Vec<McpServerApp>, AppError> {
        let rows: Vec<McpServerRow> = sqlx::query_as(
            "SELECT a.id, a.workspace_id, a.user_id, a.slug, a.name, a.description,
                    a.manifest, a.capabilities, a.mounts, v.files, a.current_seq,
                    v.bundle_mcp_js, v.mcp_tools
             FROM custom_apps a
             JOIN custom_app_versions v ON v.app_id = a.id AND v.seq = a.current_seq
             WHERE a.workspace_id = $1 AND a.user_id = $2 AND v.bundle_mcp_js <> ''
             ORDER BY a.slug ASC",
        )
        .bind(ws)
        .bind(user_id)
        .fetch_all(&self.pool)
        .await
        .map_err(AppError::internal)?;

        Ok(rows.into_iter().map(mcp_server_from_row).collect())
    }

    pub async fn get_mcp_server(
        &self,
        ws: Uuid,
        user_id: Uuid,
        slug: &str,
    ) -> Result<McpServerApp, AppError> {
        let row: McpServerRow = sqlx::query_as(
            "SELECT a.id, a.workspace_id, a.user_id, a.slug, a.name, a.description,
                    a.manifest, a.capabilities, a.mounts, v.files, a.current_seq,
                    v.bundle_mcp_js, v.mcp_tools
             FROM custom_apps a
             JOIN custom_app_versions v ON v.app_id = a.id AND v.seq = a.current_seq
             WHERE a.workspace_id = $1 AND a.user_id = $2 AND a.slug = $3",
        )
        .bind(ws)
        .bind(user_id)
        .bind(slug)
        .fetch_optional(&self.pool)
        .await
        .map_err(AppError::internal)?
        .ok_or(AppError::NotFound)?;

        Ok(mcp_server_from_row(row))
    }

    pub async fn call_mcp_tool(
        &self,
        app: &McpServerApp,
        tool: &str,
        args: Map<String, Value>,
        mut opts: McpCallContext,
    ) -> Result<Value, AppError> {
        opts.workspace_id = app.workspace_id;
        opts.user_id = app.user_id;
        opts.app_id = app.id;
        opts.slug = app.slug.clone();
        opts.app_name = app.name.clone();
        opts.capabilities = app.capabilities.clone();
        opts.mounts = app.mounts.clone();
        opts.app_files = app.files.clone();
        opts.manifest_nix_packages = app.manifest.nix_packages.clone();
        opts.bundle_js = app.bundle_mcp_js.clone();
        if opts.secrets.is_none() {
            opts.secrets = self.secrets.clone();
        }
        if opts.media.is_none() {
            opts.media = self.media.clone();
        }
        if opts.hls_relay.is_none() {
            opts.hls_relay = self.hls_relay.clone();
        }
        if opts.nix.is_none() {
            opts.nix = self.nix.clone();
        }
        if opts.vm.is_none() {
            opts.vm = self.vm();
        }
        if opts.node_binary.is_empty() {
            opts.node_binary = self.node_binary.clone();
        }
        if !opts.allow_host_fallback {
            opts.allow_host_fallback = self.allow_host_mcp_fallback;
        }
        if opts.sql_query.is_none() {
            let svc = self.clone();
            let ws = app.workspace_id;
            let uid = app.user_id;
            let slug = app.slug.clone();
            opts.sql_query = Some(Arc::new(move |q, p| {
                let s = svc.clone();
                let sl = slug.clone();
                Box::pin(async move { s.query_sql(ws, uid, &sl, &q, &p).await })
            }));
        }
        if opts.sql_batch.is_none() {
            let svc = self.clone();
            let ws = app.workspace_id;
            let uid = app.user_id;
            let slug = app.slug.clone();
            opts.sql_batch = Some(Arc::new(move |stmts| {
                let s = svc.clone();
                let sl = slug.clone();
                Box::pin(async move { s.batch_sql(ws, uid, &sl, stmts).await })
            }));
        }
        call_mcp_tool(opts, tool, args).await
    }

    async fn lookup_app_id(&self, ws: Uuid, user_id: Uuid, slug: &str) -> Result<Uuid, AppError> {
        sqlx::query_scalar(
            "SELECT id FROM custom_apps WHERE workspace_id = $1 AND user_id = $2 AND slug = $3",
        )
        .bind(ws)
        .bind(user_id)
        .bind(slug)
        .fetch_optional(&self.pool)
        .await
        .map_err(AppError::internal)?
        .ok_or(AppError::NotFound)
    }

    async fn bundle_ui(
        &self,
        slug: &str,
        m: &Manifest,
        files: &HashMap<String, String>,
    ) -> Result<(String, String), AppError> {
        if m.headless {
            return Ok((String::new(), String::new()));
        }
        bundle_ui(
            &BundleUiOptions {
                vm: self.vm(),
                slug: slug.to_string(),
                node_binary: self.node_binary.clone(),
                npm_binary: "npm".to_string(),
                allow_host_fallback: false,
                bundler: self.bundler.clone(),
            },
            &m.entry,
            &m.dependencies,
            files,
        )
        .await
    }

    async fn compile_mcp_server(
        &self,
        slug: &str,
        m: &Manifest,
        files: &HashMap<String, String>,
    ) -> Result<(String, Value), AppError> {
        if m.mcp_entry.trim().is_empty() {
            return Ok((String::new(), Value::Array(Vec::new())));
        }
        let bundle_mcp = if let Some(ref b) = self.bundler {
            b.bundle_mcp_server(&m.mcp_entry, files)?
        } else {
            DefaultBundler.bundle_mcp_server(&m.mcp_entry, files)?
        };
        let tools = extract_mcp_tools_with_options(
            &ExtractMcpToolsOptions {
                node_binary: self.node_binary.clone(),
                vm: self.vm(),
                slug: slug.to_string(),
                allow_host_fallback: self.allow_host_mcp_fallback,
            },
            &bundle_mcp,
        )
        .await?;
        let tools_val = serde_json::to_value(&tools).map_err(AppError::internal)?;
        Ok((bundle_mcp, tools_val))
    }
}

/// Resets any user-approved external or host capability back to
/// `requires_approval` after a persona/agent modifies an app's code.
pub fn downgrade_privileged_capabilities(caps: &Capabilities) -> (Capabilities, bool) {
    if caps.is_empty() {
        return (Capabilities::new(), false);
    }
    let mut out = Capabilities::new();
    let mut changed = false;
    for (k, mode) in caps {
        if *mode == Mode::Allowed && k != "app.sql:read" && k != "app.sql:write" {
            out.insert(k.clone(), Mode::RequiresApproval);
            changed = true;
        } else {
            out.insert(k.clone(), mode.clone());
        }
    }
    (out, changed)
}

fn app_summary_from_row(r: AppSummaryRow) -> AppSummary {
    let manifest = decode_manifest(&r.manifest);
    let headless = manifest.headless;
    AppSummary {
        id: r.id,
        slug: r.slug,
        name: r.name,
        description: r.description,
        icon: r.icon,
        space_id: r.space_id,
        current_seq: r.current_seq,
        manifest,
        capabilities: decode_capabilities(&r.capabilities),
        mounts: decode_mounts(&r.mounts),
        db_size_bytes: r.size_bytes.unwrap_or(0),
        has_mcp_server: r.has_mcp_server,
        headless,
        mcp_tools: r
            .mcp_tools
            .as_ref()
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_default(),
        created_at: r.created_at,
        updated_at: r.updated_at,
    }
}

fn mcp_server_from_row(r: McpServerRow) -> McpServerApp {
    McpServerApp {
        id: r.id,
        workspace_id: r.workspace_id,
        user_id: r.user_id,
        slug: r.slug,
        name: r.name,
        description: r.description,
        manifest: decode_manifest(&r.manifest),
        capabilities: decode_capabilities(&r.capabilities),
        mounts: decode_mounts(&r.mounts),
        files: serde_json::from_value(r.files).unwrap_or_default(),
        current_seq: r.current_seq,
        bundle_mcp_js: r.bundle_mcp_js,
        tools: serde_json::from_value(r.mcp_tools).unwrap_or_default(),
    }
}

fn has_sql_tokens(s: &str) -> bool {
    !s.trim().is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use vesper_db::testdb::{self, TestDb};

    #[test]
    fn standalone_bundle_recovers_only_legacy_wrapped_versions() {
        let load = |entry: &str, stored: &str, deps: Value| {
            Version::from(VersionRow {
                seq: 1,
                note: String::new(),
                author_type: "persona".to_owned(),
                agent_id: None,
                manifest: json!({"entry":entry,"dependencies":deps}),
                files: json!({(entry): "mount();"}),
                bundle_js: stored.to_owned(),
                bundle_css: String::new(),
                created_at: Utc::now(),
            })
            .bundle_js
        };
        let old = "(() => {\n// vesper-custom-app bundle\n// entry: app.bundle.js\nmount();\n// wrapper\nimport * as React from 'react';\n})();";
        assert_eq!(load("app.bundle.js", old, json!({})), "mount();");
        assert_eq!(load("app.tsx", old, json!({})), old);
        assert_eq!(
            load("app.bundle.js", "compiled();", json!({})),
            "compiled();"
        );
        assert_eq!(load("app.bundle.js", old, json!({"d3":"7"})), old);
    }

    async fn seed_service() -> Option<(Service, TestDb, Uuid, Uuid)> {
        let db = match testdb::new().await {
            Ok(db) => db,
            Err(e) if e.is_skip() => return None,
            Err(e) => panic!("{e}"),
        };
        let ws_id: Uuid = sqlx::query_scalar(
            "INSERT INTO workspaces (name, slug)
             VALUES ('Apps WS', 'apps-' || gen_random_uuid()::text)
             RETURNING id",
        )
        .fetch_one(&db.pool)
        .await
        .unwrap();
        let user_id: Uuid = sqlx::query_scalar(
            "INSERT INTO users (workspace_id, name, email, initials, password_hash)
             VALUES ($1, 'Bob', 'bob@example.com', 'BO', 'x')
             RETURNING id",
        )
        .bind(ws_id)
        .fetch_one(&db.pool)
        .await
        .unwrap();
        let svc = Service::new(db.pool.clone());
        Some((svc, db, ws_id, user_id))
    }

    #[tokio::test]
    async fn custom_app_crud_sql_edits_retention_and_home_feed() {
        let Some((svc, db, ws, uid)) = seed_service().await else {
            return;
        };

        // 1. Create starter app
        let created = svc
            .create(
                ws,
                uid,
                CreateInput {
                    slug: "notes-app".to_string(),
                    name: "My Notes".to_string(),
                    template: "blank".to_string(),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(created.summary.slug, "notes-app");
        assert_eq!(created.summary.current_seq, 1);
        assert!(created.schema.iter().any(|o| o.name == "notes"));

        // Duplicate slug -> Conflict
        assert!(matches!(
            svc.create(
                ws,
                uid,
                CreateInput {
                    slug: "notes-app".to_string(),
                    name: "Dup".to_string(),
                    ..Default::default()
                }
            )
            .await,
            Err(AppError::Conflict { .. })
        ));

        // 2. SQL write + read + batch
        let ins = svc
            .query_sql(
                ws,
                uid,
                "notes-app",
                "INSERT INTO notes (title) VALUES (?)",
                &[json!("First note")],
            )
            .await
            .unwrap();
        assert_eq!(ins.changes, 1);

        let sel = svc
            .query_sql(ws, uid, "notes-app", "SELECT title FROM notes", &[])
            .await
            .unwrap();
        assert_eq!(sel.rows.len(), 1);
        assert_eq!(sel.rows[0]["title"], json!("First note"));

        let batch = svc
            .batch_sql(
                ws,
                uid,
                "notes-app",
                vec![
                    SqlStatement {
                        query: "INSERT INTO notes (title) VALUES (?)".to_string(),
                        params: vec![json!("Second note")],
                    },
                    SqlStatement {
                        query: "SELECT count(*) AS cnt FROM notes".to_string(),
                        params: vec![],
                    },
                ],
            )
            .await
            .unwrap();
        assert_eq!(batch.results.len(), 2);
        assert_eq!(batch.results[1].rows[0]["cnt"], json!(2));

        // 3. Grant external capability, then agent edit downgrades it!
        let mut caps = Capabilities::new();
        caps.insert("app.http:outbound".to_string(), Mode::Allowed);
        let saved_caps = svc
            .set_capabilities(ws, uid, "notes-app", caps)
            .await
            .unwrap();
        assert_eq!(saved_caps["app.http:outbound"], Mode::Allowed);
        let granted = svc
            .update(
                ws,
                uid,
                "notes-app",
                UpdateInput {
                    mounts: Some(Mounts::from([(
                        "docs".to_string(),
                        "~/Documents".to_string(),
                    )])),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(granted.summary.mounts["docs"], "~/Documents");

        let edited = svc
            .update(
                ws,
                uid,
                "notes-app",
                UpdateInput {
                    edits: vec![FileEdit {
                        path: "app.tsx".to_string(),
                        find: "Add a note...".to_string(),
                        replace: "Write a note...".to_string(),
                        replace_all: false,
                    }],
                    author_type: "persona".to_string(),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(edited.summary.current_seq, 2);
        assert!(edited.current.files["app.tsx"].contains("Write a note..."));
        assert_eq!(
            edited.summary.capabilities["app.http:outbound"],
            Mode::RequiresApproval
        );
        // The person's folder grant doesn't carry over to code they haven't seen.
        assert!(
            edited.summary.mounts.is_empty(),
            "{:?}",
            edited.summary.mounts
        );

        // 4. Enable home_feed and evaluate it
        let mut manifest_hf = edited.summary.manifest.clone();
        manifest_hf.home_feed = Some(crate::customapps::manifest::HomeFeedSpec {
            enabled: true,
            kind: "metric".to_string(),
            title: "Notes Count".to_string(),
            query: "SELECT count(*) AS value FROM notes".to_string(),
            ..Default::default()
        });
        svc.update(
            ws,
            uid,
            "notes-app",
            UpdateInput {
                manifest: Some(manifest_hf),
                ..Default::default()
            },
        )
        .await
        .unwrap();

        let (cards, enabled) = svc.evaluate_home_feed(ws, uid).await.unwrap();
        assert_eq!(enabled.len(), 1);
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].metric_value, "2");

        // 5. Version retention caps at MAX_STORED_VERSIONS (10)
        for i in 0..10 {
            svc.update(
                ws,
                uid,
                "notes-app",
                UpdateInput {
                    note: format!("rev {i}"),
                    files: HashMap::from([("notes.txt".to_string(), format!("v{i}"))]),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        }
        let detail = svc.get(ws, uid, "notes-app").await.unwrap();
        assert_eq!(detail.versions.len(), MAX_STORED_VERSIONS);

        // 6. Delete app
        svc.delete(ws, uid, "notes-app").await.unwrap();
        assert!(matches!(
            svc.get(ws, uid, "notes-app").await,
            Err(AppError::NotFound)
        ));

        svc.close().await;
        db.close().await;
    }

    struct FakeMcpProcess;

    impl crate::customapps::vm::VmProcess for FakeMcpProcess {
        fn write_stdin(
            &self,
            _data: Vec<u8>,
        ) -> crate::customapps::vm::BoxFuture<'_, Result<(), String>> {
            Box::pin(async { Ok(()) })
        }

        fn close_stdin(&self) -> crate::customapps::vm::BoxFuture<'_, Result<(), String>> {
            Box::pin(async { Ok(()) })
        }

        fn read_stdout(&self) -> crate::customapps::vm::BoxFuture<'_, Result<Vec<u8>, String>> {
            Box::pin(async {
                let line = json!({
                    "type": "result",
                    "ok": true,
                    "result": {
                        "tools": [{
                            "name": "ping",
                            "description": "Ping headless MCP service",
                            "input_schema": { "type": "object" }
                        }]
                    }
                });
                Ok(format!("{line}\n").into_bytes())
            })
        }

        fn read_stderr(&self) -> crate::customapps::vm::BoxFuture<'_, Result<Vec<u8>, String>> {
            Box::pin(async { Ok(Vec::new()) })
        }

        fn kill(
            &self,
            _grace: std::time::Duration,
        ) -> crate::customapps::vm::BoxFuture<'_, Result<(), String>> {
            Box::pin(async { Ok(()) })
        }

        fn wait(&self) -> crate::customapps::vm::BoxFuture<'_, Result<i32, String>> {
            Box::pin(async { Ok(0) })
        }

        fn close(&self) -> crate::customapps::vm::BoxFuture<'_, Result<(), String>> {
            Box::pin(async { Ok(()) })
        }
    }

    struct FakeMcpVm;

    impl VmBackend for FakeMcpVm {
        fn start_app_vm_process(
            &self,
            _req: crate::customapps::vm::VmExecRequest,
        ) -> crate::customapps::vm::BoxFuture<
            '_,
            Result<Arc<dyn crate::customapps::vm::VmProcess>, String>,
        > {
            Box::pin(async {
                Ok(Arc::new(FakeMcpProcess) as Arc<dyn crate::customapps::vm::VmProcess>)
            })
        }

        fn read_app_vm_file(
            &self,
            _app: crate::customapps::vm::VmAppSpec,
            _guest_path: String,
            _limit: i64,
        ) -> crate::customapps::vm::BoxFuture<'_, Result<Vec<u8>, String>> {
            Box::pin(async { Ok(Vec::new()) })
        }

        fn unlink_app_vm_paths(
            &self,
            _app: crate::customapps::vm::VmAppSpec,
            _paths: Vec<String>,
            _recursive: bool,
        ) -> crate::customapps::vm::BoxFuture<'_, Result<(), String>> {
            Box::pin(async { Ok(()) })
        }

        fn sync_app_vm_policy(
            &self,
            _app: crate::customapps::vm::VmAppSpec,
        ) -> crate::customapps::vm::BoxFuture<'_, Result<(), String>> {
            Box::pin(async { Ok(()) })
        }

        fn app_vm_status(&self, _app_id: Uuid) -> VmStatus {
            VmStatus::default()
        }

        fn stop_app_vm(
            &self,
            _app_id: Uuid,
        ) -> crate::customapps::vm::BoxFuture<'_, Result<(), String>> {
            Box::pin(async { Ok(()) })
        }

        fn restart_app_vm(
            &self,
            _app: crate::customapps::vm::VmAppSpec,
        ) -> crate::customapps::vm::BoxFuture<'_, Result<(), String>> {
            Box::pin(async { Ok(()) })
        }

        fn delete_app_vm(
            &self,
            _app_id: Uuid,
        ) -> crate::customapps::vm::BoxFuture<'_, Result<(), String>> {
            Box::pin(async { Ok(()) })
        }

        fn notify_app_window_closed(&self, _app_id: Uuid) {}

        fn set_app_rpc_handler(&self, _broker: Arc<crate::customapps::rpc_broker::AppRpcBroker>) {}
    }

    #[tokio::test]
    async fn headless_custom_app_create_update_and_restore_seq() {
        let Some((svc, db, ws, uid)) = seed_service().await else {
            return;
        };
        svc.set_vm(Some(Arc::new(FakeMcpVm)));

        // 1. Create headless app without app.tsx
        let created = svc
            .create(
                ws,
                uid,
                CreateInput {
                    slug: "headless-mcp".to_string(),
                    name: "Headless MCP".to_string(),
                    manifest: Some(Manifest {
                        headless: true,
                        ..Default::default()
                    }),
                    files: HashMap::from([(
                        "server.ts".to_string(),
                        "export const version = 1;".to_string(),
                    )]),
                    ..Default::default()
                },
            )
            .await
            .unwrap();

        assert!(created.summary.headless);
        assert!(created.summary.has_mcp_server);
        assert!(created.summary.manifest.headless);
        assert_eq!(created.summary.manifest.entry, "");
        assert_eq!(created.summary.manifest.mcp_entry, "server.ts");
        assert!(created.current.bundle_js.is_empty());
        assert!(created.current.bundle_css.is_empty());

        let mcp_v1 = svc.get_mcp_server(ws, uid, "headless-mcp").await.unwrap();
        assert!(mcp_v1.bundle_mcp_js.contains("version = 1"));
        assert_eq!(mcp_v1.tools.len(), 1);
        assert_eq!(mcp_v1.tools[0].name, "ping");

        // 2. Update headless app
        let updated = svc
            .update(
                ws,
                uid,
                "headless-mcp",
                UpdateInput {
                    files: HashMap::from([(
                        "server.ts".to_string(),
                        "export const version = 2;".to_string(),
                    )]),
                    ..Default::default()
                },
            )
            .await
            .unwrap();

        assert_eq!(updated.summary.current_seq, 2);
        assert!(updated.summary.headless);
        assert!(updated.current.bundle_js.is_empty());
        assert!(updated.current.bundle_css.is_empty());

        let mcp_v2 = svc.get_mcp_server(ws, uid, "headless-mcp").await.unwrap();
        assert!(mcp_v2.bundle_mcp_js.contains("version = 2"));

        // 3. Roll back to seq 1 via restore_seq
        let restored = svc
            .update(
                ws,
                uid,
                "headless-mcp",
                UpdateInput {
                    restore_seq: Some(1),
                    ..Default::default()
                },
            )
            .await
            .unwrap();

        assert_eq!(restored.summary.current_seq, 3);
        assert!(restored.summary.headless);
        assert!(restored.current.bundle_js.is_empty());
        assert!(restored.current.bundle_css.is_empty());

        let mcp_v3 = svc.get_mcp_server(ws, uid, "headless-mcp").await.unwrap();
        assert!(mcp_v3.bundle_mcp_js.contains("version = 1"));
        assert!(!mcp_v3.bundle_mcp_js.contains("version = 2"));

        svc.close().await;
        db.close().await;
    }
}
