//! DB Studio API path helpers, cell formatting, CSV/JSON export, deterministic ERD layout,
//! EXPLAIN tree flattening/severity, persona schema prompt builder, and row sorting
//! (`DBStudioAPI.swift`, `DBStudioLogic.swift`).

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::util::percent_encode_segment;

pub const ERD_CARD_WIDTH: f64 = 244.0;
pub const ERD_MAX_VISIBLE_COLUMNS: usize = 10;
pub const ERD_HEADER_HEIGHT: f64 = 36.0;
pub const ERD_ROW_HEIGHT: f64 = 22.0;
pub const ERD_FOOTER_HEIGHT: f64 = 22.0;
pub const ERD_HORIZONTAL_GAP: f64 = 52.0;
pub const ERD_VERTICAL_GAP: f64 = 36.0;
pub const ERD_CLUSTER_GAP: f64 = 72.0;
pub const ERD_PADDING: f64 = 40.0;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct EnTlDbConnectionInfo {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub driver: String,
    #[serde(default)]
    pub host_label: String,
    #[serde(default)]
    pub database_name: String,
    #[serde(default)]
    pub read_only_default: bool,
    #[serde(default)]
    pub read_only_forced: bool,
}

pub type ConnectionInfo = EnTlDbConnectionInfo;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct EnTlDbColumnSchema {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub data_type: String,
    #[serde(default = "default_true")]
    pub nullable: bool,
    #[serde(default)]
    pub default_value: String,
    #[serde(default)]
    pub is_primary_key: bool,
    #[serde(default)]
    pub is_foreign_key: bool,
    #[serde(default)]
    pub references_table: String,
    #[serde(default)]
    pub references_column: String,
}

pub type ColumnSchema = EnTlDbColumnSchema;

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct EnTlDbTableSchema {
    #[serde(default)]
    pub schema: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub row_estimate: i64,
    #[serde(default)]
    pub columns: Vec<EnTlDbColumnSchema>,
    #[serde(default)]
    pub ddl: String,
}

pub type TableSchema = EnTlDbTableSchema;

impl EnTlDbTableSchema {
    pub fn qualified_name(&self) -> String {
        if self.schema.is_empty() {
            self.name.clone()
        } else {
            format!("{}.{}", self.schema, self.name)
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct EnTlDbForeignKeyEdge {
    #[serde(default)]
    pub constraint_name: String,
    #[serde(default)]
    pub from_schema: String,
    #[serde(default)]
    pub from_table: String,
    #[serde(default)]
    pub from_column: String,
    #[serde(default)]
    pub to_schema: String,
    #[serde(default)]
    pub to_table: String,
    #[serde(default)]
    pub to_column: String,
}

pub type ForeignKeyEdge = EnTlDbForeignKeyEdge;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct EnTlDbSchemaGraph {
    #[serde(default)]
    pub connection_id: String,
    #[serde(default)]
    pub driver: String,
    #[serde(default)]
    pub tables: Vec<EnTlDbTableSchema>,
    #[serde(default)]
    pub foreign_keys: Vec<EnTlDbForeignKeyEdge>,
    #[serde(default)]
    pub summary_ddl: String,
}

pub type SchemaGraph = EnTlDbSchemaGraph;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExplainNode {
    #[serde(default)]
    pub node_type: String,
    #[serde(default)]
    pub relation_name: String,
    #[serde(default)]
    pub alias: String,
    #[serde(default)]
    pub index_name: String,
    #[serde(default)]
    pub startup_cost: f64,
    #[serde(default)]
    pub total_cost: f64,
    #[serde(default)]
    pub plan_rows: f64,
    #[serde(default)]
    pub actual_rows: f64,
    #[serde(default)]
    pub actual_total_time_ms: f64,
    #[serde(default)]
    pub actual_loops: f64,
    #[serde(default)]
    pub shared_hit_blocks: i64,
    #[serde(default)]
    pub shared_read_blocks: i64,
    #[serde(default)]
    pub filter: String,
    #[serde(default)]
    pub detail: String,
    #[serde(default)]
    pub share_pct: f64,
    #[serde(default)]
    pub warnings: Vec<String>,
    #[serde(default)]
    pub children: Vec<ExplainNode>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExplainPlan {
    #[serde(default)]
    pub driver: String,
    #[serde(default)]
    pub analyze: bool,
    #[serde(default)]
    pub total_time_ms: f64,
    #[serde(default)]
    pub total_cost: f64,
    #[serde(default)]
    pub root: Option<ExplainNode>,
    #[serde(default)]
    pub hints: Vec<String>,
    #[serde(default)]
    pub raw_text: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct EnTlDbErdCardFrame {
    pub id: String,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub cluster_index: i64,
}

pub type ErdCardFrame = EnTlDbErdCardFrame;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct EnTlDbErdLayoutResult {
    pub frames: Vec<EnTlDbErdCardFrame>,
    pub canvas_width: f64,
    pub canvas_height: f64,
}

pub type ErdLayoutResult = EnTlDbErdLayoutResult;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExplainFlatRow {
    pub id: String,
    pub node: ExplainNode,
    pub depth: i64,
    pub parent_id: Option<String>,
    pub is_last_child: bool,
    pub ancestor_has_more_siblings: Vec<bool>,
    pub severity: String,
    pub row_skew_ratio: Option<f64>,
}

pub fn api_path(
    route: &str,
    id: Option<&str>,
    schema: Option<&str>,
    table: Option<&str>,
) -> Result<String, String> {
    let esc_id = || percent_encode_segment(id.unwrap_or_default());
    match route {
        "connections" => Ok("/db-studio/connections".to_string()),
        "delete_connection" => Ok(format!("/db-studio/connections/{}", esc_id())),
        "test_connection" => Ok(format!("/db-studio/connections/{}/test", esc_id())),
        "inspect_schema" => Ok(format!("/db-studio/connections/{}/schema", esc_id())),
        "browse_table" => {
            let raw_schema = schema.unwrap_or("");
            let safe_schema = if raw_schema.is_empty() {
                "main"
            } else {
                raw_schema
            };
            Ok(format!(
                "/db-studio/connections/{}/tables/{}/{}/rows",
                esc_id(),
                percent_encode_segment(safe_schema),
                percent_encode_segment(table.unwrap_or_default())
            ))
        }
        "run_query" => Ok(format!("/db-studio/connections/{}/query", esc_id())),
        "explain_query" => Ok(format!("/db-studio/connections/{}/explain", esc_id())),
        "export_sheet" => Ok(format!("/db-studio/connections/{}/export-sheet", esc_id())),
        "saved_queries" => Ok("/db-studio/queries".to_string()),
        "delete_saved_query" => Ok(format!("/db-studio/queries/{}", esc_id())),
        other => Err(format!("unknown db route: {other}")),
    }
}

pub fn cell_display_string(val: &Value) -> String {
    match val {
        Value::Null => "NULL".to_string(),
        Value::Bool(b) => {
            if *b {
                "true".to_string()
            } else {
                "false".to_string()
            }
        }
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                i.to_string()
            } else if let Some(u) = n.as_u64() {
                u.to_string()
            } else if let Some(f) = n.as_f64() {
                if f.is_finite() && f.trunc() == f && f.abs() < 1e15 {
                    format!("{f:.0}")
                } else {
                    format!("{f}")
                }
            } else {
                n.to_string()
            }
        }
        Value::String(s) => s.clone(),
        Value::Array(_) | Value::Object(_) => serde_json::to_string(val).unwrap_or_default(),
    }
}

pub fn cell_csv_string(val: &Value) -> String {
    if val.is_null() {
        String::new()
    } else {
        cell_display_string(val)
    }
}

fn escape_csv_field(field: &str) -> String {
    if field.contains([',', '"', '\n', '\r']) {
        let escaped = field.replace('"', "\"\"");
        format!("\"{escaped}\"")
    } else {
        field.to_string()
    }
}

pub fn format_csv(columns: &[String], rows: &[Vec<Value>]) -> String {
    if columns.is_empty() {
        return String::new();
    }
    let mut lines: Vec<String> = Vec::with_capacity(rows.len() + 1);
    let header: Vec<String> = columns.iter().map(|c| escape_csv_field(c)).collect();
    lines.push(header.join(","));
    for row in rows {
        let mut fields: Vec<String> = Vec::with_capacity(columns.len());
        for idx in 0..columns.len() {
            let raw = row.get(idx).map(cell_csv_string).unwrap_or_default();
            fields.push(escape_csv_field(&raw));
        }
        lines.push(fields.join(","));
    }
    lines.join("\r\n")
}

pub fn format_json(columns: &[String], rows: &[Vec<Value>]) -> String {
    let mut objects: Vec<BTreeMap<String, Value>> = Vec::with_capacity(rows.len());
    for row in rows {
        let mut obj = BTreeMap::new();
        for (idx, col) in columns.iter().enumerate() {
            let val = row.get(idx).cloned().unwrap_or(Value::Null);
            obj.insert(col.clone(), val);
        }
        objects.push(obj);
    }
    serde_json::to_string_pretty(&objects).unwrap_or_else(|_| "[]".to_string())
}

pub fn build_persona_schema_prompt(
    connection: Option<&ConnectionInfo>,
    schema: Option<&SchemaGraph>,
    selected_tables: &[TableSchema],
    sql: &str,
    last_error: Option<&str>,
    explain_plan: Option<&ExplainPlan>,
) -> String {
    let mut sections: Vec<String> = Vec::new();

    let mut header =
        "I'm working in Vesper Native Database Studio and need help analyzing or writing SQL."
            .to_string();
    if let Some(conn) = connection {
        let mut details: Vec<String> = vec![format!("Driver: {}", conn.driver)];
        if !conn.database_name.is_empty() {
            details.push(format!("Database: {}", conn.database_name));
        }
        if !conn.host_label.is_empty() {
            details.push(format!("Host: {}", conn.host_label));
        }
        if conn.read_only_forced || conn.read_only_default {
            details.push("Mode: Read-Only".to_string());
        }
        header.push_str(&format!(
            "\n\n**Connection:** {} ({})",
            conn.name,
            details.join(" · ")
        ));
    }
    sections.push(header);

    let ddl_block = if !selected_tables.is_empty() {
        selected_tables
            .iter()
            .map(|table| {
                let trimmed_ddl = table.ddl.trim();
                if !trimmed_ddl.is_empty() {
                    return trimmed_ddl.to_string();
                }
                let cols: Vec<String> = table
                    .columns
                    .iter()
                    .map(|col| {
                        let mut pieces = vec![format!("  {} {}", col.name, col.data_type)];
                        if col.is_primary_key {
                            pieces.push("PRIMARY KEY".to_string());
                        }
                        if !col.nullable {
                            pieces.push("NOT NULL".to_string());
                        }
                        if col.is_foreign_key && !col.references_table.is_empty() {
                            pieces.push(format!(
                                "REFERENCES {}({})",
                                col.references_table, col.references_column
                            ));
                        }
                        pieces.join(" ")
                    })
                    .collect();
                format!(
                    "CREATE TABLE {} (\n{}\n);",
                    table.qualified_name(),
                    cols.join(",\n")
                )
            })
            .collect::<Vec<String>>()
            .join("\n\n")
    } else if let Some(summary) = schema
        .map(|s| s.summary_ddl.trim())
        .filter(|s| !s.is_empty())
    {
        summary.chars().take(6000).collect()
    } else if let Some(tables) = schema
        .map(|s| s.tables.as_slice())
        .filter(|t| !t.is_empty())
    {
        tables
            .iter()
            .take(30)
            .map(|t| {
                let cols: Vec<String> = t
                    .columns
                    .iter()
                    .take(12)
                    .map(|c| format!("{}: {}", c.name, c.data_type))
                    .collect();
                format!("- {} ({})", t.qualified_name(), cols.join(", "))
            })
            .collect::<Vec<String>>()
            .join("\n")
    } else {
        String::new()
    };

    if !ddl_block.is_empty() {
        sections.push(format!("### Schema Context\n```sql\n{ddl_block}\n```"));
    }

    let trimmed_sql = sql.trim();
    if !trimmed_sql.is_empty() {
        sections.push(format!("### Current SQL\n```sql\n{trimmed_sql}\n```"));
    }

    if let Some(err) = last_error.map(str::trim).filter(|s| !s.is_empty()) {
        sections.push(format!("### Last Error\n```\n{err}\n```"));
    }

    if let Some(plan) = explain_plan {
        let mode = if plan.analyze {
            "EXPLAIN ANALYZE"
        } else {
            "EXPLAIN"
        };
        let mut explain_lines: Vec<String> = vec![format!(
            "Driver: {} | Mode: {} | Total Time: {} | Total Cost: {:.2}",
            plan.driver,
            mode,
            format_duration_double(plan.total_time_ms),
            plan.total_cost
        )];
        if !plan.hints.is_empty() {
            explain_lines.push("Hints:".to_string());
            for hint in &plan.hints {
                explain_lines.push(format!("- {hint}"));
            }
        }
        let flat = flatten_explain_tree(plan.root.as_ref());
        if !flat.is_empty() {
            explain_lines.push("Plan Tree:".to_string());
            for row in flat.iter().take(25) {
                let indent = "  ".repeat(row.depth.max(0) as usize);
                let rel = if row.node.relation_name.is_empty() {
                    String::new()
                } else {
                    format!(" on {}", row.node.relation_name)
                };
                explain_lines.push(format!(
                    "{indent}- {}{rel} (share: {:.1}%, cost: {:.1}, actual: {} rows / plan: {})",
                    row.node.node_type,
                    row.node.share_pct,
                    row.node.total_cost,
                    row.node.actual_rows as i64,
                    row.node.plan_rows as i64
                ));
            }
        }
        sections.push(format!(
            "### Execution Plan\n```\n{}\n```",
            explain_lines.join("\n")
        ));
    }

    sections.push("Please help me review, optimize, or extend this query.".to_string());
    sections.join("\n\n")
}

pub fn layout_erd(tables: &[TableSchema], foreign_keys: &[ForeignKeyEdge]) -> ErdLayoutResult {
    if tables.is_empty() {
        return ErdLayoutResult {
            frames: Vec::new(),
            canvas_width: 800.0,
            canvas_height: 600.0,
        };
    }

    let mut sorted_tables = tables.to_vec();
    sorted_tables.sort_by(|a, b| {
        let qa = a.qualified_name();
        let qb = b.qualified_name();
        qa.to_ascii_lowercase()
            .cmp(&qb.to_ascii_lowercase())
            .then_with(|| qa.cmp(&qb))
    });

    let mut table_by_id: HashMap<String, TableSchema> = HashMap::new();
    let mut table_by_short: HashMap<String, String> = HashMap::new();
    for t in &sorted_tables {
        let q = t.qualified_name();
        table_by_id.insert(q.clone(), t.clone());
        table_by_short.entry(t.name.clone()).or_insert(q);
    }

    let resolve_table_id = |schema: &str, name: &str| -> Option<String> {
        let qualified = if schema.is_empty() {
            name.to_string()
        } else {
            format!("{schema}.{name}")
        };
        if table_by_id.contains_key(&qualified) {
            return Some(qualified);
        }
        if table_by_id.contains_key(name) {
            return Some(name.to_string());
        }
        table_by_short.get(name).cloned()
    };

    let mut adjacency: HashMap<String, HashSet<String>> = HashMap::new();
    for t in &sorted_tables {
        adjacency.insert(t.qualified_name(), HashSet::new());
    }
    for fk in foreign_keys {
        if let (Some(from_id), Some(to_id)) = (
            resolve_table_id(&fk.from_schema, &fk.from_table),
            resolve_table_id(&fk.to_schema, &fk.to_table),
        ) && from_id != to_id
        {
            adjacency
                .entry(from_id.clone())
                .or_default()
                .insert(to_id.clone());
            adjacency.entry(to_id).or_default().insert(from_id);
        }
    }

    let mut visited: HashSet<String> = HashSet::new();
    let mut connected_clusters: Vec<Vec<String>> = Vec::new();
    let mut isolated_ids: Vec<String> = Vec::new();

    for t in &sorted_tables {
        let start_id = t.qualified_name();
        if visited.contains(&start_id) {
            continue;
        }
        if adjacency
            .get(&start_id)
            .map(HashSet::is_empty)
            .unwrap_or(true)
        {
            visited.insert(start_id.clone());
            isolated_ids.push(start_id);
            continue;
        }

        let mut component: Vec<String> = Vec::new();
        let mut queue: VecDeque<String> = VecDeque::new();
        queue.push_back(start_id.clone());
        visited.insert(start_id.clone());

        while let Some(current) = queue.pop_front() {
            component.push(current.clone());
            let mut neighbors: Vec<String> = adjacency
                .get(&current)
                .into_iter()
                .flatten()
                .cloned()
                .collect();
            neighbors.sort();
            for n in neighbors {
                if visited.insert(n.clone()) {
                    queue.push_back(n);
                }
            }
        }

        let hub = component
            .iter()
            .max_by(|a, b| {
                let da = adjacency.get(*a).map(HashSet::len).unwrap_or(0);
                let db = adjacency.get(*b).map(HashSet::len).unwrap_or(0);
                da.cmp(&db).then_with(|| b.cmp(a))
            })
            .cloned()
            .unwrap_or(start_id);

        let mut ordered: Vec<String> = Vec::new();
        let mut bfs_seen: HashSet<String> = HashSet::new();
        let mut bfs_queue: VecDeque<String> = VecDeque::new();
        bfs_seen.insert(hub.clone());
        bfs_queue.push_back(hub);

        while let Some(current) = bfs_queue.pop_front() {
            ordered.push(current.clone());
            let mut neighbors: Vec<String> = adjacency
                .get(&current)
                .into_iter()
                .flatten()
                .cloned()
                .collect();
            neighbors.sort_by(|a, b| {
                let da = adjacency.get(a).map(HashSet::len).unwrap_or(0);
                let db = adjacency.get(b).map(HashSet::len).unwrap_or(0);
                db.cmp(&da).then_with(|| a.cmp(b))
            });
            for n in neighbors {
                if bfs_seen.insert(n.clone()) {
                    bfs_queue.push_back(n);
                }
            }
        }
        connected_clusters.push(ordered);
    }

    connected_clusters.sort_by(|a, b| {
        b.len().cmp(&a.len()).then_with(|| {
            let fa = a.first().map(String::as_str).unwrap_or("");
            let fb = b.first().map(String::as_str).unwrap_or("");
            fa.cmp(fb)
        })
    });

    if !isolated_ids.is_empty() {
        connected_clusters.push(isolated_ids);
    }

    let card_height = |table: &TableSchema| -> f64 {
        let visible_cols = table.columns.len().min(ERD_MAX_VISIBLE_COLUMNS);
        let has_overflow = table.columns.len() > ERD_MAX_VISIBLE_COLUMNS;
        let base = ERD_HEADER_HEIGHT + (visible_cols.max(1) as f64) * ERD_ROW_HEIGHT + 12.0;
        if has_overflow {
            base + ERD_FOOTER_HEIGHT
        } else {
            base
        }
    };

    let mut frames: Vec<ErdCardFrame> = Vec::new();
    let mut cursor_y = ERD_PADDING;
    let mut max_canvas_x = 800.0f64;

    for (cluster_idx, cluster_ids) in connected_clusters.iter().enumerate() {
        let count = cluster_ids.len();
        let cols = if count <= 3 {
            count.max(1)
        } else if count <= 6 {
            3
        } else if count <= 16 {
            4
        } else if count <= 35 {
            5
        } else {
            6
        };
        let row_count = count.div_ceil(cols);
        let mut row_y = cursor_y;

        for r in 0..row_count {
            let start_idx = r * cols;
            let end_idx = (start_idx + cols).min(count);
            let mut row_max_height = 0.0f64;
            for idx in start_idx..end_idx {
                if let Some(table) = cluster_ids.get(idx).and_then(|id| table_by_id.get(id)) {
                    row_max_height = row_max_height.max(card_height(table));
                }
            }

            for idx in start_idx..end_idx {
                let c = idx - start_idx;
                let Some(id) = cluster_ids.get(idx) else {
                    continue;
                };
                let Some(table) = table_by_id.get(id) else {
                    continue;
                };
                let h = card_height(table);
                let x = ERD_PADDING + (c as f64) * (ERD_CARD_WIDTH + ERD_HORIZONTAL_GAP);
                max_canvas_x = max_canvas_x.max(x + ERD_CARD_WIDTH + ERD_PADDING);
                frames.push(ErdCardFrame {
                    id: id.clone(),
                    x,
                    y: row_y,
                    width: ERD_CARD_WIDTH,
                    height: h,
                    cluster_index: cluster_idx as i64,
                });
            }
            row_y += row_max_height + ERD_VERTICAL_GAP;
        }
        cursor_y = row_y - ERD_VERTICAL_GAP + ERD_CLUSTER_GAP;
    }

    let max_y = frames.iter().map(|f| f.y + f.height).fold(0.0f64, f64::max);
    let canvas_height = (max_y + ERD_PADDING).max(600.0);

    ErdLayoutResult {
        frames,
        canvas_width: max_canvas_x,
        canvas_height,
    }
}

pub fn row_skew_ratio(plan_rows: f64, actual_rows: f64) -> Option<f64> {
    if !(plan_rows > 0.0 && actual_rows > 0.0) {
        return None;
    }
    let ratio = (actual_rows / plan_rows).max(plan_rows / actual_rows);
    if ratio >= 2.0 { Some(ratio) } else { None }
}

pub fn explain_severity(node: &ExplainNode) -> &'static str {
    let lower_type = node.node_type.to_ascii_lowercase();
    let has_warnings = !node.warnings.is_empty();
    let skew = row_skew_ratio(node.plan_rows, node.actual_rows).unwrap_or(1.0);
    let is_seq = lower_type.contains("seq scan") || lower_type.contains("scan table");

    if node.share_pct >= 50.0 && (is_seq || skew >= 10.0) {
        return "critical";
    }
    if has_warnings && (node.share_pct >= 35.0 || skew >= 10.0) {
        return "critical";
    }
    if has_warnings || is_seq || skew >= 5.0 || node.share_pct >= 35.0 {
        return "warning";
    }
    "normal"
}

pub fn flatten_explain_tree(root: Option<&ExplainNode>) -> Vec<ExplainFlatRow> {
    let Some(root) = root else {
        return Vec::new();
    };
    let mut result = Vec::new();
    walk_explain(
        root,
        0,
        "0".to_string(),
        None,
        true,
        Vec::new(),
        &mut result,
    );
    result
}

fn walk_explain(
    node: &ExplainNode,
    depth: i64,
    path_id: String,
    parent_id: Option<String>,
    is_last_child: bool,
    ancestors: Vec<bool>,
    out: &mut Vec<ExplainFlatRow>,
) {
    let skew = row_skew_ratio(node.plan_rows, node.actual_rows);
    let severity = explain_severity(node).to_string();
    let next_ancestors = if depth == 0 {
        Vec::new()
    } else {
        let mut next = ancestors.clone();
        next.push(!is_last_child);
        next
    };

    out.push(ExplainFlatRow {
        id: path_id.clone(),
        node: node.clone(),
        depth,
        parent_id,
        is_last_child,
        ancestor_has_more_siblings: ancestors,
        severity,
        row_skew_ratio: skew,
    });

    let total = node.children.len();
    for (idx, child) in node.children.iter().enumerate() {
        let child_is_last = idx + 1 == total;
        walk_explain(
            child,
            depth + 1,
            format!("{path_id}.{idx}"),
            Some(path_id.clone()),
            child_is_last,
            next_ancestors.clone(),
            out,
        );
    }
}

pub fn format_row_estimate(count: i64) -> String {
    if count < 0 {
        return "0".to_string();
    }
    if count >= 1_000_000 {
        return format!("{:.1}M", count as f64 / 1_000_000.0);
    }
    if count >= 1_000 {
        return format!("{:.1}k", count as f64 / 1_000.0);
    }
    count.to_string()
}

pub fn format_duration_int(ms: i64) -> String {
    if ms < 1000 {
        format!("{ms}ms")
    } else {
        format!("{:.2}s", ms as f64 / 1000.0)
    }
}

pub fn format_duration_double(ms: f64) -> String {
    if !ms.is_finite() {
        return "0ms".to_string();
    }
    if ms < 1.0 {
        return format!("{ms:.2}ms");
    }
    if ms < 1000.0 {
        return format!("{ms:.1}ms");
    }
    format!("{:.2}s", ms / 1000.0)
}

pub fn format_bytes(bytes: i64) -> String {
    if bytes <= 0 {
        return String::new();
    }
    let kb = bytes as f64 / 1024.0;
    if kb < 1024.0 {
        return format!("{:.0} KB", kb.max(1.0));
    }
    let mb = kb / 1024.0;
    if mb < 1024.0 {
        return format!("{mb:.1} MB");
    }
    format!("{:.2} GB", mb / 1024.0)
}

pub fn generate_select_sql(schema: &str, name: &str, driver: &str, limit: i64) -> String {
    let quote = |ident: &str| -> String {
        let escaped = ident.replace('"', "\"\"");
        format!("\"{escaped}\"")
    };
    let target = if driver.eq_ignore_ascii_case("sqlite") || schema.is_empty() || schema == "main" {
        quote(name)
    } else {
        format!("{}.{}", quote(schema), quote(name))
    };
    format!("SELECT *\nFROM {target}\nLIMIT {};", limit.max(1))
}

fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    let mut i = 0usize;
    let mut j = 0usize;
    while i < ab.len() && j < bb.len() {
        let ca = ab.get(i).copied().unwrap_or(0);
        let cb = bb.get(j).copied().unwrap_or(0);
        if ca.is_ascii_digit() && cb.is_ascii_digit() {
            let start_i = i;
            while ab.get(i).is_some_and(u8::is_ascii_digit) {
                i += 1;
            }
            let start_j = j;
            while bb.get(j).is_some_and(u8::is_ascii_digit) {
                j += 1;
            }
            let sa = a.get(start_i..i).unwrap_or("").trim_start_matches('0');
            let sb = b.get(start_j..j).unwrap_or("").trim_start_matches('0');
            let ord = sa.len().cmp(&sb.len()).then_with(|| sa.cmp(sb));
            if ord != Ordering::Equal {
                return ord;
            }
        } else {
            let ord = ca.to_ascii_lowercase().cmp(&cb.to_ascii_lowercase());
            if ord != Ordering::Equal {
                return ord;
            }
            i += 1;
            j += 1;
        }
    }
    ab.len().cmp(&bb.len()).then_with(|| a.cmp(b))
}

pub fn sort_rows(rows: &[Vec<Value>], column_index: i64, ascending: bool) -> Vec<Vec<Value>> {
    if column_index < 0 {
        return rows.to_vec();
    }
    let col = column_index as usize;
    let mut out = rows.to_vec();
    out.sort_by(|lhs, rhs| {
        let a = lhs.get(col).unwrap_or(&Value::Null);
        let b = rhs.get(col).unwrap_or(&Value::Null);
        match (a.is_null(), b.is_null()) {
            (true, true) => std::cmp::Ordering::Equal,
            (true, false) => std::cmp::Ordering::Greater, // Always push NULLs to bottom
            (false, true) => std::cmp::Ordering::Less,
            (false, false) => {
                let ord = if let (Some(na), Some(nb)) = (a.as_f64(), b.as_f64()) {
                    na.total_cmp(&nb)
                } else {
                    natural_cmp(&cell_display_string(a), &cell_display_string(b))
                };
                if ascending { ord } else { ord.reverse() }
            }
        }
    });
    out
}

// --- Typed UniFFI exports ---

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum EnTlDbExplainSeverity {
    Normal,
    Warning,
    Critical,
}

impl EnTlDbExplainSeverity {
    fn from_str_lossy(s: &str) -> Self {
        match s {
            "warning" => Self::Warning,
            "critical" => Self::Critical,
            _ => Self::Normal,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct EnTlDbCellFormat {
    pub display_string: String,
    pub csv_string: String,
    pub is_null: bool,
    pub is_numeric: bool,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct EnTlDbExplainSeverityInput {
    pub node_type: String,
    pub warnings: Vec<String>,
    pub plan_rows: f64,
    pub actual_rows: f64,
    pub share_pct: f64,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct EnTlDbExplainFlatRowMeta {
    pub id: String,
    pub child_path: Vec<i64>,
    pub depth: i64,
    pub parent_id: Option<String>,
    pub is_last_child: bool,
    pub ancestor_has_more_siblings: Vec<bool>,
    pub severity: EnTlDbExplainSeverity,
    pub row_skew_ratio: Option<f64>,
}

#[allow(clippy::too_many_arguments)]
fn walk_explain_meta(
    node: &ExplainNode,
    depth: i64,
    path_id: String,
    child_path: Vec<i64>,
    parent_id: Option<String>,
    is_last_child: bool,
    ancestors: Vec<bool>,
    out: &mut Vec<EnTlDbExplainFlatRowMeta>,
) {
    let skew = row_skew_ratio(node.plan_rows, node.actual_rows);
    let severity = EnTlDbExplainSeverity::from_str_lossy(explain_severity(node));
    out.push(EnTlDbExplainFlatRowMeta {
        id: path_id.clone(),
        child_path: child_path.clone(),
        depth,
        parent_id,
        is_last_child,
        ancestor_has_more_siblings: ancestors.clone(),
        severity,
        row_skew_ratio: skew,
    });
    let count = node.children.len();
    for (idx, child) in node.children.iter().enumerate() {
        let mut next_ancestors = ancestors.clone();
        if depth > 0 {
            next_ancestors.push(!is_last_child);
        }
        let mut next_child_path = child_path.clone();
        next_child_path.push(idx as i64);
        walk_explain_meta(
            child,
            depth + 1,
            format!("{path_id}.{idx}"),
            next_child_path,
            Some(path_id.clone()),
            idx + 1 == count,
            next_ancestors,
            out,
        );
    }
}

#[uniffi::export]
pub fn en_tl_db_format_cell(value_json: String) -> EnTlDbCellFormat {
    let val: Value = serde_json::from_str(&value_json).unwrap_or(Value::Null);
    EnTlDbCellFormat {
        display_string: cell_display_string(&val),
        csv_string: cell_csv_string(&val),
        is_null: val.is_null(),
        is_numeric: val.is_number(),
    }
}

#[uniffi::export]
pub fn en_tl_db_format_csv(columns: Vec<String>, rows_json: String) -> String {
    let rows: Vec<Vec<Value>> = serde_json::from_str(&rows_json).unwrap_or_default();
    format_csv(&columns, &rows)
}

#[uniffi::export]
pub fn en_tl_db_format_json(columns: Vec<String>, rows_json: String) -> String {
    let rows: Vec<Vec<Value>> = serde_json::from_str(&rows_json).unwrap_or_default();
    format_json(&columns, &rows)
}

#[uniffi::export]
pub fn en_tl_db_build_persona_schema_prompt(
    connection: Option<EnTlDbConnectionInfo>,
    schema: Option<EnTlDbSchemaGraph>,
    selected_tables: Vec<EnTlDbTableSchema>,
    sql: String,
    last_error: Option<String>,
    explain_plan_json: Option<String>,
) -> String {
    let explain_plan: Option<ExplainPlan> = explain_plan_json
        .as_deref()
        .and_then(|j| serde_json::from_str(j).ok());
    build_persona_schema_prompt(
        connection.as_ref(),
        schema.as_ref(),
        &selected_tables,
        &sql,
        last_error.as_deref(),
        explain_plan.as_ref(),
    )
}

#[uniffi::export]
pub fn en_tl_db_layout_erd(
    tables: Vec<EnTlDbTableSchema>,
    foreign_keys: Vec<EnTlDbForeignKeyEdge>,
) -> EnTlDbErdLayoutResult {
    layout_erd(&tables, &foreign_keys)
}

#[uniffi::export]
pub fn en_tl_db_flatten_explain_tree(root_json: String) -> Vec<EnTlDbExplainFlatRowMeta> {
    let Ok(root) = serde_json::from_str::<ExplainNode>(&root_json) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    walk_explain_meta(
        &root,
        0,
        "0".to_string(),
        Vec::new(),
        None,
        true,
        Vec::new(),
        &mut out,
    );
    out
}

#[uniffi::export]
pub fn en_tl_db_row_skew_ratio(plan_rows: f64, actual_rows: f64) -> Option<f64> {
    row_skew_ratio(plan_rows, actual_rows)
}

#[uniffi::export]
pub fn en_tl_db_explain_severity(input: EnTlDbExplainSeverityInput) -> EnTlDbExplainSeverity {
    let node = ExplainNode {
        node_type: input.node_type,
        relation_name: String::new(),
        alias: String::new(),
        index_name: String::new(),
        startup_cost: 0.0,
        total_cost: 0.0,
        plan_rows: input.plan_rows,
        actual_rows: input.actual_rows,
        actual_total_time_ms: 0.0,
        actual_loops: 0.0,
        shared_hit_blocks: 0,
        shared_read_blocks: 0,
        filter: String::new(),
        detail: String::new(),
        share_pct: input.share_pct,
        warnings: input.warnings,
        children: Vec::new(),
    };
    EnTlDbExplainSeverity::from_str_lossy(explain_severity(&node))
}

#[uniffi::export]
pub fn en_tl_db_format_row_estimate(count: i64) -> String {
    format_row_estimate(count)
}

#[uniffi::export]
pub fn en_tl_db_format_duration_int(ms: i64) -> String {
    format_duration_int(ms)
}

#[uniffi::export]
pub fn en_tl_db_format_duration_double(ms: f64) -> String {
    format_duration_double(ms)
}

#[uniffi::export]
pub fn en_tl_db_format_bytes(bytes: i64) -> String {
    format_bytes(bytes)
}

#[uniffi::export]
pub fn en_tl_db_generate_select_sql(
    schema: String,
    name: String,
    driver: String,
    limit: i64,
) -> String {
    generate_select_sql(&schema, &name, &driver, limit)
}

#[uniffi::export]
pub fn en_tl_db_sort_row_indices(
    rows_json: String,
    column_index: i64,
    ascending: bool,
) -> Vec<i64> {
    let rows: Vec<Vec<Value>> = serde_json::from_str(&rows_json).unwrap_or_default();
    if column_index < 0 {
        return (0..rows.len() as i64).collect();
    }
    let col = column_index as usize;
    let mut indices: Vec<usize> = (0..rows.len()).collect();
    indices.sort_by(|&li, &ri| {
        let a = rows
            .get(li)
            .and_then(|r| r.get(col))
            .unwrap_or(&Value::Null);
        let b = rows
            .get(ri)
            .and_then(|r| r.get(col))
            .unwrap_or(&Value::Null);
        match (a.is_null(), b.is_null()) {
            (true, true) => std::cmp::Ordering::Equal,
            (true, false) => std::cmp::Ordering::Greater,
            (false, true) => std::cmp::Ordering::Less,
            (false, false) => {
                let ord = if let (Some(na), Some(nb)) = (a.as_f64(), b.as_f64()) {
                    na.total_cmp(&nb)
                } else {
                    natural_cmp(&cell_display_string(a), &cell_display_string(b))
                };
                if ascending { ord } else { ord.reverse() }
            }
        }
    });
    indices.into_iter().map(|i| i as i64).collect()
}

#[uniffi::export]
pub fn en_api_db_path(
    route: String,
    id: Option<String>,
    schema: Option<String>,
    table: Option<String>,
) -> Option<String> {
    api_path(&route, id.as_deref(), schema.as_deref(), table.as_deref()).ok()
}

// MARK: - Wire DTOs & Dispatch

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ApiPathReq {
    route: String,
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    schema: Option<String>,
    #[serde(default)]
    table: Option<String>,
}

#[derive(Serialize)]
struct PathResp {
    path: String,
}

#[derive(Deserialize)]
struct CellReq {
    value: Value,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CellResp {
    display_string: String,
    csv_string: String,
    is_null: bool,
    is_numeric: bool,
}

#[derive(Deserialize)]
struct TableDataReq {
    columns: Vec<String>,
    rows: Vec<Vec<Value>>,
}

#[derive(Serialize)]
struct StringResp {
    value: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PersonaPromptReq {
    #[serde(default)]
    connection: Option<ConnectionInfo>,
    #[serde(default)]
    schema: Option<SchemaGraph>,
    #[serde(default)]
    selected_tables: Vec<TableSchema>,
    #[serde(default)]
    sql: String,
    #[serde(default)]
    last_error: Option<String>,
    #[serde(default)]
    explain_plan: Option<ExplainPlan>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ErdLayoutReq {
    tables: Vec<TableSchema>,
    foreign_keys: Vec<ForeignKeyEdge>,
}

#[derive(Deserialize)]
struct ExplainTreeReq {
    #[serde(default)]
    root: Option<ExplainNode>,
}

#[derive(Serialize)]
struct ExplainTreeResp {
    rows: Vec<ExplainFlatRow>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SkewReq {
    plan_rows: f64,
    actual_rows: f64,
}

#[derive(Serialize)]
struct OptFloatResp {
    value: Option<f64>,
}

#[derive(Deserialize)]
struct ExplainNodeReq {
    node: ExplainNode,
}

#[derive(Deserialize)]
struct IntReq {
    value: i64,
}

#[derive(Deserialize)]
struct FloatReq {
    value: f64,
}

#[derive(Deserialize)]
struct SelectSqlReq {
    schema: String,
    name: String,
    driver: String,
    limit: i64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SortRowsReq {
    rows: Vec<Vec<Value>>,
    column_index: i64,
    ascending: bool,
}

#[derive(Serialize)]
struct RowsResp {
    rows: Vec<Vec<Value>>,
}

pub fn dispatch(op: &str, input_json: &str) -> Result<String, String> {
    match op {
        "db.api_path" => {
            let req: ApiPathReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            let path = api_path(
                &req.route,
                req.id.as_deref(),
                req.schema.as_deref(),
                req.table.as_deref(),
            )?;
            serde_json::to_string(&PathResp { path }).map_err(|e| e.to_string())
        }
        "db.format_cell" => {
            let req: CellReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            let resp = CellResp {
                display_string: cell_display_string(&req.value),
                csv_string: cell_csv_string(&req.value),
                is_null: req.value.is_null(),
                is_numeric: req.value.is_number(),
            };
            serde_json::to_string(&resp).map_err(|e| e.to_string())
        }
        "db.format_csv" => {
            let req: TableDataReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&StringResp {
                value: format_csv(&req.columns, &req.rows),
            })
            .map_err(|e| e.to_string())
        }
        "db.format_json" => {
            let req: TableDataReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&StringResp {
                value: format_json(&req.columns, &req.rows),
            })
            .map_err(|e| e.to_string())
        }
        "db.build_persona_schema_prompt" => {
            let req: PersonaPromptReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            let value = build_persona_schema_prompt(
                req.connection.as_ref(),
                req.schema.as_ref(),
                &req.selected_tables,
                &req.sql,
                req.last_error.as_deref(),
                req.explain_plan.as_ref(),
            );
            serde_json::to_string(&StringResp { value }).map_err(|e| e.to_string())
        }
        "db.layout_erd" => {
            let req: ErdLayoutReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            let res = layout_erd(&req.tables, &req.foreign_keys);
            serde_json::to_string(&res).map_err(|e| e.to_string())
        }
        "db.flatten_explain_tree" => {
            let req: ExplainTreeReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            let rows = flatten_explain_tree(req.root.as_ref());
            serde_json::to_string(&ExplainTreeResp { rows }).map_err(|e| e.to_string())
        }
        "db.row_skew_ratio" => {
            let req: SkewReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&OptFloatResp {
                value: row_skew_ratio(req.plan_rows, req.actual_rows),
            })
            .map_err(|e| e.to_string())
        }
        "db.explain_severity" => {
            let req: ExplainNodeReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&StringResp {
                value: explain_severity(&req.node).to_string(),
            })
            .map_err(|e| e.to_string())
        }
        "db.format_row_estimate" => {
            let req: IntReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&StringResp {
                value: format_row_estimate(req.value),
            })
            .map_err(|e| e.to_string())
        }
        "db.format_duration_int" => {
            let req: IntReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&StringResp {
                value: format_duration_int(req.value),
            })
            .map_err(|e| e.to_string())
        }
        "db.format_duration_double" => {
            let req: FloatReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&StringResp {
                value: format_duration_double(req.value),
            })
            .map_err(|e| e.to_string())
        }
        "db.format_bytes" => {
            let req: IntReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&StringResp {
                value: format_bytes(req.value),
            })
            .map_err(|e| e.to_string())
        }
        "db.generate_select_sql" => {
            let req: SelectSqlReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&StringResp {
                value: generate_select_sql(&req.schema, &req.name, &req.driver, req.limit),
            })
            .map_err(|e| e.to_string())
        }
        "db.sort_rows" => {
            let req: SortRowsReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&RowsResp {
                rows: sort_rows(&req.rows, req.column_index, req.ascending),
            })
            .map_err(|e| e.to_string())
        }
        _ => Err(format!("unknown db op: {op}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn formats_cells_csv_and_json() {
        assert_eq!(cell_display_string(&Value::Null), "NULL");
        assert_eq!(cell_csv_string(&Value::Null), "");
        assert_eq!(cell_display_string(&json!(12.75)), "12.75");
        assert_eq!(cell_display_string(&json!([1, "two"])), "[1,\"two\"]");
        assert_eq!(
            cell_display_string(&json!({"b": true, "a": 1})),
            "{\"a\":1,\"b\":true}"
        );

        let cols = vec!["id".into(), "name".into(), "bio".into(), "score".into()];
        let rows = vec![
            vec![
                json!(1),
                json!("Alice, Jr."),
                json!("Says \"hi\"\nnow"),
                json!(98.5),
            ],
            vec![json!(2), json!("Bob"), Value::Null, json!(100)],
        ];
        assert_eq!(
            format_csv(&cols, &rows),
            "id,name,bio,score\r\n1,\"Alice, Jr.\",\"Says \"\"hi\"\"\nnow\",98.5\r\n2,Bob,,100"
        );
        let parsed: Vec<serde_json::Map<String, Value>> =
            serde_json::from_str(&format_json(&cols, &rows)).unwrap();
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[1]["bio"], Value::Null);
    }

    #[test]
    fn erd_layout_is_deterministic_and_non_overlapping() {
        let mut tables = Vec::new();
        let mut fks = Vec::new();
        for i in 0..30usize {
            tables.push(TableSchema {
                schema: "public".to_string(),
                name: format!("table_{i:03}"),
                kind: "table".to_string(),
                row_estimate: (i * 100) as i64,
                columns: vec![ColumnSchema {
                    name: "id".to_string(),
                    data_type: "uuid".to_string(),
                    nullable: false,
                    default_value: String::new(),
                    is_primary_key: true,
                    is_foreign_key: false,
                    references_table: String::new(),
                    references_column: String::new(),
                }],
                ddl: String::new(),
            });
            if i > 0 && !i.is_multiple_of(5) {
                fks.push(ForeignKeyEdge {
                    constraint_name: format!("fk_{i}"),
                    from_schema: "public".to_string(),
                    from_table: format!("table_{i:03}"),
                    from_column: "id".to_string(),
                    to_schema: "public".to_string(),
                    to_table: format!("table_{:03}", i - 1),
                    to_column: "id".to_string(),
                });
            }
        }
        let mut rev_t = tables.clone();
        rev_t.reverse();
        let mut rev_f = fks.clone();
        rev_f.reverse();

        let l1 = layout_erd(&tables, &fks);
        let l2 = layout_erd(&rev_t, &rev_f);
        assert_eq!(l1.frames, l2.frames);
        for i in 0..l1.frames.len() {
            for j in (i + 1)..l1.frames.len() {
                let a = &l1.frames[i];
                let b = &l1.frames[j];
                let ox = a.x < b.x + b.width && a.x + a.width > b.x;
                let oy = a.y < b.y + b.height && a.y + a.height > b.y;
                assert!(!(ox && oy));
            }
        }
    }

    #[test]
    fn explain_tree_and_sort_rows() {
        let leaf = ExplainNode {
            node_type: "Seq Scan".to_string(),
            relation_name: "events".to_string(),
            alias: String::new(),
            index_name: String::new(),
            startup_cost: 0.0,
            total_cost: 420.5,
            plan_rows: 100.0,
            actual_rows: 15000.0,
            actual_total_time_ms: 88.2,
            actual_loops: 1.0,
            shared_hit_blocks: 0,
            shared_read_blocks: 0,
            filter: String::new(),
            detail: String::new(),
            share_pct: 72.0,
            warnings: vec!["Seq scan".to_string()],
            children: Vec::new(),
        };
        let flat = flatten_explain_tree(Some(&leaf));
        assert_eq!(flat.len(), 1);
        assert_eq!(flat[0].severity, "critical");
        assert!((flat[0].row_skew_ratio.unwrap() - 150.0).abs() < 0.01);

        let rows = vec![vec![Value::Null], vec![json!(10)], vec![json!(2)]];
        let asc = sort_rows(&rows, 0, true);
        assert_eq!(
            asc,
            vec![vec![json!(2)], vec![json!(10)], vec![Value::Null]]
        );
        let desc = sort_rows(&rows, 0, false);
        assert_eq!(
            desc,
            vec![vec![json!(10)], vec![json!(2)], vec![Value::Null]]
        );
    }

    #[test]
    fn sql_and_path_helpers() {
        assert_eq!(
            generate_select_sql("public", "users", "postgres", 50),
            "SELECT *\nFROM \"public\".\"users\"\nLIMIT 50;"
        );
        assert_eq!(
            generate_select_sql("main", "users", "sqlite", 0),
            "SELECT *\nFROM \"users\"\nLIMIT 1;"
        );
        assert_eq!(
            api_path("browse_table", Some("c/1"), Some(""), Some("users")).unwrap(),
            "/db-studio/connections/c%2F1/tables/main/users/rows"
        );
    }
}
