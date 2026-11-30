package dbstudio

import (
	"time"

	"github.com/google/uuid"
)

const (
	BuiltinVesperLocalID = "vesper:local"
	CustomAppPrefix      = "custom-app:"

	DriverPostgres = "postgres"
	DriverSQLite   = "sqlite"

	SourceBuiltin   = "builtin"
	SourceCustomApp = "custom_app"
	SourceSaved     = "saved"

	DefaultTimeoutMS   = 10000
	MaxTimeoutMS       = 30000
	DefaultMaxRows     = 500
	MaxRowsCap         = 2000
	DefaultBrowseLimit = 100
	MaxBrowseLimit     = 500
)

// Connection represents a database connection exposed by Native Database Studio.
// Raw credentials and DSNs are never populated on this struct.
type Connection struct {
	ID              string     `json:"id"`
	Source          string     `json:"source"` // "builtin" | "custom_app" | "saved"
	Name            string     `json:"name"`
	Driver          string     `json:"driver"` // "postgres" | "sqlite"
	HostLabel       string     `json:"host_label"`
	DatabaseName    string     `json:"database_name"`
	ReadOnlyDefault bool       `json:"read_only_default"`
	ReadOnlyForced  bool       `json:"read_only_forced"`
	Color           string     `json:"color"`
	SizeBytes       int64      `json:"size_bytes,omitempty"`
	LastConnectedAt *time.Time `json:"last_connected_at,omitempty"`
	LastError       string     `json:"last_error,omitempty"`
	CreatedAt       *time.Time `json:"created_at,omitempty"`
	UpdatedAt       *time.Time `json:"updated_at,omitempty"`
}

// CreateConnectionInput creates a new saved Postgres or SQLite connection.
type CreateConnectionInput struct {
	Name            string `json:"name"`
	Driver          string `json:"driver"` // "postgres" | "sqlite"
	DSN             string `json:"dsn,omitempty"`
	SQLitePath      string `json:"sqlite_path,omitempty"`
	ReadOnlyDefault *bool  `json:"read_only_default,omitempty"`
	Color           string `json:"color,omitempty"`
}

// ConnectionTestResult reports connectivity and server version for a connection.
type ConnectionTestResult struct {
	OK            bool   `json:"ok"`
	LatencyMS     int64  `json:"latency_ms"`
	ServerVersion string `json:"server_version,omitempty"`
	Error         string `json:"error,omitempty"`
}

// ColumnSchema describes a single table or view column.
type ColumnSchema struct {
	Name             string `json:"name"`
	DataType         string `json:"data_type"`
	Nullable         bool   `json:"nullable"`
	DefaultValue     string `json:"default_value,omitempty"`
	IsPrimaryKey     bool   `json:"is_primary_key"`
	IsForeignKey     bool   `json:"is_foreign_key"`
	ReferencesTable  string `json:"references_table,omitempty"`
	ReferencesColumn string `json:"references_column,omitempty"`
}

// IndexSchema describes a table index.
type IndexSchema struct {
	Name       string   `json:"name"`
	Columns    []string `json:"columns"`
	Unique     bool     `json:"unique"`
	Primary    bool     `json:"primary"`
	Definition string   `json:"definition,omitempty"`
}

// TableSchema describes a table or view for schema browsing and ERD rendering.
type TableSchema struct {
	Schema      string         `json:"schema"`
	Name        string         `json:"name"`
	Kind        string         `json:"kind"` // "table" | "view"
	RowEstimate int64          `json:"row_estimate"`
	Columns     []ColumnSchema `json:"columns"`
	Indexes     []IndexSchema  `json:"indexes"`
	DDL         string         `json:"ddl"`
}

// ForeignKeyEdge represents a directed foreign key relationship for ERD rendering.
type ForeignKeyEdge struct {
	ConstraintName string `json:"constraint_name"`
	FromSchema     string `json:"from_schema"`
	FromTable      string `json:"from_table"`
	FromColumn     string `json:"from_column"`
	ToSchema       string `json:"to_schema"`
	ToTable        string `json:"to_table"`
	ToColumn       string `json:"to_column"`
}

// SchemaGraph holds the full introspected schema, FK edges, and compact DDL summary.
type SchemaGraph struct {
	ConnectionID string           `json:"connection_id"`
	Driver       string           `json:"driver"`
	Tables       []TableSchema    `json:"tables"`
	ForeignKeys  []ForeignKeyEdge `json:"foreign_keys"`
	SummaryDDL   string           `json:"summary_ddl"`
}

// QueryRequest configures a SQL execution request.
type QueryRequest struct {
	SQL           string `json:"sql"`
	ReadOnly      bool   `json:"read_only"`
	MaxRows       int    `json:"max_rows,omitempty"`
	TimeoutMS     int    `json:"timeout_ms,omitempty"`
	ForceReadOnly bool   `json:"-"` // Set server-side (e.g. MCP tools) so agents can never mutate.
}

// QueryResult holds tabular query output and execution metadata.
type QueryResult struct {
	Columns       []string `json:"columns"`
	ColumnTypes   []string `json:"column_types"`
	Rows          [][]any  `json:"rows"`
	RowCount      int      `json:"row_count"`
	TotalEstimate int64    `json:"total_estimate,omitempty"`
	Truncated     bool     `json:"truncated"`
	DurationMS    int64    `json:"duration_ms"`
	ReadOnly      bool     `json:"read_only"`
	RowsAffected  int64    `json:"rows_affected"`
}

// ExplainNode represents one operator node in a Postgres or SQLite execution plan tree.
type ExplainNode struct {
	NodeType          string        `json:"node_type"`
	RelationName      string        `json:"relation_name,omitempty"`
	Alias             string        `json:"alias,omitempty"`
	IndexName         string        `json:"index_name,omitempty"`
	StartupCost       float64       `json:"startup_cost"`
	TotalCost         float64       `json:"total_cost"`
	PlanRows          float64       `json:"plan_rows"`
	ActualRows        float64       `json:"actual_rows"`
	ActualTotalTimeMS float64       `json:"actual_total_time_ms"`
	ActualLoops       float64       `json:"actual_loops"`
	SharedHitBlocks   int64         `json:"shared_hit_blocks"`
	SharedReadBlocks  int64         `json:"shared_read_blocks"`
	Filter            string        `json:"filter,omitempty"`
	Detail            string        `json:"detail,omitempty"`
	SharePct          float64       `json:"share_pct"`
	Warnings          []string      `json:"warnings,omitempty"`
	Children          []ExplainNode `json:"children,omitempty"`
}

// ExplainPlan holds the parsed execution plan tree and optimization hints.
type ExplainPlan struct {
	Driver      string       `json:"driver"`
	Analyze     bool         `json:"analyze"`
	TotalTimeMS float64      `json:"total_time_ms"`
	TotalCost   float64      `json:"total_cost"`
	Root        *ExplainNode `json:"root,omitempty"`
	Hints       []string     `json:"hints"`
	RawText     string       `json:"raw_text,omitempty"`
}

// SavedQuery represents a user-saved SQL query in db_studio_saved_queries.
type SavedQuery struct {
	ID            uuid.UUID `json:"id"`
	ConnectionKey string    `json:"connection_key"`
	Title         string    `json:"title"`
	Description   string    `json:"description"`
	SQLText       string    `json:"sql_text"`
	LastRunMS     int32     `json:"last_run_ms"`
	LastRowCount  int32     `json:"last_row_count"`
	CreatedAt     time.Time `json:"created_at"`
	UpdatedAt     time.Time `json:"updated_at"`
}

// SaveQueryInput creates or updates a saved query.
type SaveQueryInput struct {
	ID            *uuid.UUID `json:"id,omitempty"`
	ConnectionKey string     `json:"connection_key"`
	Title         string     `json:"title"`
	Description   string     `json:"description,omitempty"`
	SQLText       string     `json:"sql_text"`
	LastRunMS     int32      `json:"last_run_ms,omitempty"`
	LastRowCount  int32      `json:"last_row_count,omitempty"`
}
