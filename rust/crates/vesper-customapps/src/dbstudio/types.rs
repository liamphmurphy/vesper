//! Wire types and constants for Native Database Studio, ported from
//! `server/internal/dbstudio/types.go`.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

pub const BUILTIN_VESPER_LOCAL_ID: &str = "vesper:local";
pub const CUSTOM_APP_PREFIX: &str = "custom-app:";

pub const DRIVER_POSTGRES: &str = "postgres";
pub const DRIVER_SQLITE: &str = "sqlite";

pub const SOURCE_BUILTIN: &str = "builtin";
pub const SOURCE_CUSTOM_APP: &str = "custom_app";
pub const SOURCE_SAVED: &str = "saved";

pub const DEFAULT_TIMEOUT_MS: i32 = 10_000;
pub const MAX_TIMEOUT_MS: i32 = 30_000;
pub const DEFAULT_MAX_ROWS: usize = 500;
pub const MAX_ROWS_CAP: usize = 2_000;
pub const DEFAULT_BROWSE_LIMIT: usize = 100;
pub const MAX_BROWSE_LIMIT: usize = 500;

fn is_zero_i64(v: &i64) -> bool {
    *v == 0
}

fn is_empty_str(s: &str) -> bool {
    s.is_empty()
}

/// Database connection exposed by Native Database Studio.
/// Raw credentials and DSNs are never populated on this struct.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Connection {
    pub id: String,
    pub source: String, // "builtin" | "custom_app" | "saved"
    pub name: String,
    pub driver: String, // "postgres" | "sqlite"
    pub host_label: String,
    pub database_name: String,
    pub read_only_default: bool,
    pub read_only_forced: bool,
    pub color: String,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub size_bytes: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_connected_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "is_empty_str")]
    pub last_error: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<DateTime<Utc>>,
}

/// Input to create a new saved Postgres or SQLite connection.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CreateConnectionInput {
    pub name: String,
    pub driver: String, // "postgres" | "sqlite"
    #[serde(default)]
    pub dsn: String,
    #[serde(default)]
    pub sqlite_path: String,
    #[serde(default)]
    pub read_only_default: Option<bool>,
    #[serde(default)]
    pub color: String,
}

/// Connectivity and server version report for a connection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectionTestResult {
    pub ok: bool,
    pub latency_ms: i64,
    #[serde(default, skip_serializing_if = "is_empty_str")]
    pub server_version: String,
    #[serde(default, skip_serializing_if = "is_empty_str")]
    pub error: String,
}

/// Single table or view column schema.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ColumnSchema {
    pub name: String,
    pub data_type: String,
    pub nullable: bool,
    #[serde(default, skip_serializing_if = "is_empty_str")]
    pub default_value: String,
    pub is_primary_key: bool,
    pub is_foreign_key: bool,
    #[serde(default, skip_serializing_if = "is_empty_str")]
    pub references_table: String,
    #[serde(default, skip_serializing_if = "is_empty_str")]
    pub references_column: String,
}

/// Table index schema.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexSchema {
    pub name: String,
    pub columns: Vec<String>,
    pub unique: bool,
    pub primary: bool,
    #[serde(default, skip_serializing_if = "is_empty_str")]
    pub definition: String,
}

/// Table or view schema for browsing and ERD rendering.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TableSchema {
    pub schema: String,
    pub name: String,
    pub kind: String, // "table" | "view"
    pub row_estimate: i64,
    pub columns: Vec<ColumnSchema>,
    pub indexes: Vec<IndexSchema>,
    pub ddl: String,
}

/// Directed foreign key relationship for ERD rendering.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForeignKeyEdge {
    pub constraint_name: String,
    pub from_schema: String,
    pub from_table: String,
    pub from_column: String,
    pub to_schema: String,
    pub to_table: String,
    pub to_column: String,
}

/// Full introspected schema, FK edges, and compact DDL summary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SchemaGraph {
    pub connection_id: String,
    pub driver: String,
    pub tables: Vec<TableSchema>,
    pub foreign_keys: Vec<ForeignKeyEdge>,
    pub summary_ddl: String,
}

/// Configures a SQL execution request.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct QueryRequest {
    pub sql: String,
    #[serde(default)]
    pub read_only: bool,
    #[serde(default)]
    pub max_rows: usize,
    #[serde(default)]
    pub timeout_ms: i32,
    /// Set server-side (e.g. MCP tools) so agents can never mutate.
    #[serde(skip)]
    pub force_read_only: bool,
}

/// Tabular query output and execution metadata.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QueryResult {
    pub columns: Vec<String>,
    pub column_types: Vec<String>,
    pub rows: Vec<Vec<Value>>,
    pub row_count: usize,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub total_estimate: i64,
    pub truncated: bool,
    pub duration_ms: i64,
    pub read_only: bool,
    pub rows_affected: i64,
}

/// One operator node in a Postgres or SQLite execution plan tree.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExplainNode {
    pub node_type: String,
    #[serde(default, skip_serializing_if = "is_empty_str")]
    pub relation_name: String,
    #[serde(default, skip_serializing_if = "is_empty_str")]
    pub alias: String,
    #[serde(default, skip_serializing_if = "is_empty_str")]
    pub index_name: String,
    pub startup_cost: f64,
    pub total_cost: f64,
    pub plan_rows: f64,
    pub actual_rows: f64,
    pub actual_total_time_ms: f64,
    pub actual_loops: f64,
    pub shared_hit_blocks: i64,
    pub shared_read_blocks: i64,
    #[serde(default, skip_serializing_if = "is_empty_str")]
    pub filter: String,
    #[serde(default, skip_serializing_if = "is_empty_str")]
    pub detail: String,
    pub share_pct: f64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<ExplainNode>,
}

/// Parsed execution plan tree and optimization hints.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExplainPlan {
    pub driver: String,
    pub analyze: bool,
    pub total_time_ms: f64,
    pub total_cost: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root: Option<ExplainNode>,
    pub hints: Vec<String>,
    #[serde(default, skip_serializing_if = "is_empty_str")]
    pub raw_text: String,
}

/// User-saved SQL query in `db_studio_saved_queries`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, sqlx::FromRow)]
pub struct SavedQuery {
    pub id: Uuid,
    pub connection_key: String,
    pub title: String,
    pub description: String,
    pub sql_text: String,
    pub last_run_ms: i32,
    pub last_row_count: i32,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Input to create or update a saved query.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SaveQueryInput {
    #[serde(default)]
    pub id: Option<Uuid>,
    pub connection_key: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
    pub sql_text: String,
    #[serde(default)]
    pub last_run_ms: i32,
    #[serde(default)]
    pub last_row_count: i32,
}
