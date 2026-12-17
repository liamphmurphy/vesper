//! Persistence, mutations, CSV I/O, formula evaluation and agent edit
//! proposals for Native Sheets workbooks.
//!
//! Functions that run inside the caller's transaction take `&mut PgConnection` (`&mut *tx`).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_db::models::{SheetProposal, SheetWorkbook};

use super::formula::{evaluate_formula, evaluate_workbook};
use super::formula_format::{export_csv, import_csv, new_sheet_id};
use super::formula_types::{
    Cell, CellFormat, EvaluatedCell, EvaluatedWorkbook, Sheet, Workbook, col_to_index,
    format_cell_ref, normalize_cell_ref, parse_cell_ref,
};
use super::ports::{LocalCategorizer, SavedRequestRunner};
use crate::wiki;

pub(crate) fn db(e: sqlx::Error) -> AppError {
    AppError::internal(e)
}

pub(crate) fn json_err(e: serde_json::Error) -> AppError {
    AppError::internal(e)
}

/// Persistence, mutations, CSV I/O, formula evaluation, and agent edit
/// proposals for Native Sheets workbooks.
#[derive(Clone)]
pub struct Service {
    pub pool: PgPool,
    /// Needed by Base bindings; they report a conflict without it.
    pub wiki: Option<wiki::Service>,
    /// Port for the HTTP Client service; see [`SavedRequestRunner`].
    pub http_client: Option<Arc<dyn SavedRequestRunner>>,
    /// Port for the local categorizer; see [`LocalCategorizer`].
    pub local_categorizer: Option<Arc<dyn LocalCategorizer>>,
}

impl Service {
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool,
            wiki: None,
            http_client: None,
            local_categorizer: None,
        }
    }
}

fn is_zero_i64(n: &i64) -> bool {
    *n == 0
}

/// A single atomic mutation applied to a workbook's sheets.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SheetOp {
    /// set_cell|clear_cell|set_format|add_sheet|rename_sheet|delete_sheet|insert_rows|delete_rows|set_column_width|import_csv
    #[serde(default)]
    pub op: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub sheet: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub cell: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub raw: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<CellFormat>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub new_name: String,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub row: i64,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub count: i64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub column: String,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub width: i64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub csv: String,
}

/// A single cell's before/after state for proposal previews.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct CellDiff {
    pub sheet: String,
    pub cell: String,
    pub old_raw: String,
    pub new_raw: String,
    pub old_display: String,
    pub new_display: String,
    /// added|modified|removed
    pub kind: String,
}

/// A staged set of [`SheetOp`]s proposed for human review before applying.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Proposal {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub workbook_id: Uuid,
    pub user_id: Uuid,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub persona_id: Option<Uuid>,
    pub summary: String,
    pub ops: Vec<SheetOp>,
    /// pending|applied|rejected
    pub status: String,
    pub base_version: i32,
    pub created_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decided_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub diff: Vec<CellDiff>,
}

impl Proposal {
    fn from_row(row: SheetProposal) -> Result<Self, AppError> {
        let ops = decode_ops(&row.ops_json)?;
        Ok(Self::with_ops(row, ops))
    }

    fn with_ops(row: SheetProposal, ops: Vec<SheetOp>) -> Self {
        Self {
            id: row.id,
            workspace_id: row.workspace_id,
            workbook_id: row.workbook_id,
            user_id: row.user_id,
            session_id: row.session_id,
            persona_id: row.persona_id,
            summary: row.summary,
            ops,
            status: row.status,
            base_version: row.base_version,
            created_at: row.created_at,
            decided_at: row.decided_at,
            diff: Vec::new(),
        }
    }
}

fn decode_ops(v: &serde_json::Value) -> Result<Vec<SheetOp>, AppError> {
    if v.is_null() {
        return Ok(Vec::new());
    }
    serde_json::from_value(v.clone()).map_err(json_err)
}

/// A lightweight listing entry for a workbook.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkbookSummary {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space_id: Option<Uuid>,
    pub title: String,
    pub description: String,
    pub version: i32,
    pub sheet_count: usize,
    pub sheet_names: Vec<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// The workbook, its evaluated sheets, and pending proposals.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkbookDetail {
    pub workbook: Workbook,
    pub evaluated: EvaluatedWorkbook,
    pub proposals: Vec<Proposal>,
}

/// Filters workbook listings.
#[derive(Debug, Clone, Default)]
pub struct ListWorkbooksFilter {
    pub space_id: Option<Uuid>,
    pub query: String,
    pub limit: i64,
}

/// Configures a new workbook.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CreateWorkbookInput {
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space_id: Option<Uuid>,
    #[serde(default)]
    pub sheets: Vec<Sheet>,
}

/// Updates workbook metadata fields.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UpdateWorkbookMetaInput {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space_id: Option<Uuid>,
    #[serde(default)]
    pub clear_space: bool,
}

/// Applies one or more [`SheetOp`]s to a workbook.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MutateWorkbookInput {
    #[serde(default)]
    pub base_version: i32,
    #[serde(default)]
    pub ops: Vec<SheetOp>,
}

/// Imports CSV text into a named sheet (replacing or adding it).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ImportCsvInput {
    #[serde(default)]
    pub sheet_name: String,
    #[serde(default)]
    pub csv: String,
    #[serde(default)]
    pub base_version: i32,
}

/// Stages a set of ops as a pending proposal.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CreateProposalInput {
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub ops: Vec<SheetOp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub persona_id: Option<Uuid>,
}

/// Returned when a proposal is applied to a workbook.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApplyProposalResult {
    pub workbook: WorkbookDetail,
    pub proposal: Proposal,
}

// --- Pure Sheet Mutation & Diff Engine ---

/// Applies a sequence of [`SheetOp`]s to a deep copy of `sheets`.
pub fn apply_ops(sheets: &[Sheet], ops: &[SheetOp]) -> Result<Vec<Sheet>, AppError> {
    let mut out = sheets.to_vec();
    for (i, op) in ops.iter().enumerate() {
        apply_one_op(&mut out, op).map_err(|msg| AppError::invalid(format!("ops[{i}]"), msg))?;
    }
    Ok(out)
}

fn find_idx(sheets: &[Sheet], name: &str) -> Option<usize> {
    if name.is_empty() && !sheets.is_empty() {
        return Some(0);
    }
    let lower = name.to_lowercase();
    sheets
        .iter()
        .position(|s| s.name.to_lowercase() == lower || s.id == name)
}

fn sheet_idx(sheets: &[Sheet], name: &str) -> Result<usize, String> {
    find_idx(sheets, name).ok_or_else(|| format!("sheet {name:?} not found"))
}

fn cell_ref(raw: &str) -> Result<String, String> {
    normalize_cell_ref(raw).ok_or_else(|| format!("invalid cell reference {raw:?}"))
}

fn apply_one_op(sheets: &mut Vec<Sheet>, op: &SheetOp) -> Result<(), String> {
    match op.op.trim().to_lowercase().as_str() {
        "set_cell" => {
            let idx = sheet_idx(sheets, &op.sheet)?;
            let r = cell_ref(&op.cell)?;
            let existing = sheets[idx].cells.get(&r).cloned().unwrap_or_default();
            let mut cell = Cell {
                raw: op.raw.clone(),
                format: existing.format,
            };
            if let Some(f) = &op.format {
                cell.format = Some(f.clone());
            }
            if cell.raw.is_empty() && cell.format.is_none() {
                sheets[idx].cells.remove(&r);
            } else {
                sheets[idx].cells.insert(r, cell);
            }
            Ok(())
        }
        "clear_cell" => {
            let idx = sheet_idx(sheets, &op.sheet)?;
            let r = cell_ref(&op.cell)?;
            sheets[idx].cells.remove(&r);
            Ok(())
        }
        "set_format" => {
            let idx = sheet_idx(sheets, &op.sheet)?;
            let r = cell_ref(&op.cell)?;
            let mut cell = sheets[idx].cells.get(&r).cloned().unwrap_or_default();
            cell.format = op.format.clone();
            if cell.raw.is_empty() && cell.format.is_none() {
                sheets[idx].cells.remove(&r);
            } else {
                sheets[idx].cells.insert(r, cell);
            }
            Ok(())
        }
        "add_sheet" => {
            let mut name = op.name.trim();
            if name.is_empty() {
                name = op.sheet.trim();
            }
            if name.is_empty() {
                return Err("sheet name is required".into());
            }
            if sheets
                .iter()
                .any(|s| s.name.to_lowercase() == name.to_lowercase())
            {
                return Err(format!("sheet {name:?} already exists"));
            }
            sheets.push(Sheet {
                id: new_sheet_id(name),
                name: name.to_string(),
                ..Default::default()
            });
            Ok(())
        }
        "rename_sheet" => {
            let target = if op.sheet.is_empty() {
                &op.name
            } else {
                &op.sheet
            };
            let idx = sheet_idx(sheets, target)?;
            let new_name = op.new_name.trim();
            if new_name.is_empty() {
                return Err("new_name is required".into());
            }
            let lower = new_name.to_lowercase();
            if sheets
                .iter()
                .enumerate()
                .any(|(i, s)| i != idx && s.name.to_lowercase() == lower)
            {
                return Err(format!("sheet {new_name:?} already exists"));
            }
            sheets[idx].name = new_name.to_string();
            Ok(())
        }
        "delete_sheet" => {
            let target = if op.sheet.is_empty() {
                &op.name
            } else {
                &op.sheet
            };
            let idx = sheet_idx(sheets, target)?;
            if sheets.len() <= 1 {
                return Err("cannot delete the last sheet in a workbook".into());
            }
            sheets.remove(idx);
            Ok(())
        }
        "insert_rows" | "delete_rows" => {
            let idx = sheet_idx(sheets, &op.sheet)?;
            if op.row < 1 {
                return Err("row must be >= 1".into());
            }
            let count = if op.count <= 0 { 1 } else { op.count };
            let insert = op.op.trim().eq_ignore_ascii_case("insert_rows");
            let mut next = BTreeMap::new();
            for (r, cell) in std::mem::take(&mut sheets[idx].cells) {
                let Some((c, mut row)) = parse_cell_ref(&r) else {
                    continue;
                };
                if insert {
                    if row >= op.row {
                        row += count;
                    }
                } else {
                    if row >= op.row && row < op.row + count {
                        continue;
                    }
                    if row >= op.row + count {
                        row -= count;
                    }
                }
                next.insert(format_cell_ref(c, row), cell);
            }
            sheets[idx].cells = next;
            Ok(())
        }
        "set_column_width" => {
            let idx = sheet_idx(sheets, &op.sheet)?;
            let col = op.column.trim().to_uppercase();
            if col_to_index(&col).is_none() {
                return Err(format!("invalid column {:?}", op.column));
            }
            if op.width < 20 || op.width > 2000 {
                return Err("width must be between 20 and 2000".into());
            }
            sheets[idx].column_widths.insert(col, op.width);
            Ok(())
        }
        "import_csv" => {
            let mut name = op.sheet.trim();
            if name.is_empty() {
                name = op.name.trim();
            }
            if name.is_empty() {
                name = "Imported";
            }
            let mut imported = import_csv(name, &op.csv)?;
            let lower = name.to_lowercase();
            match sheets.iter().position(|s| s.name.to_lowercase() == lower) {
                Some(idx) => {
                    imported.id = sheets[idx].id.clone();
                    imported.name = sheets[idx].name.clone();
                    sheets[idx] = imported;
                }
                None => sheets.push(imported),
            }
            Ok(())
        }
        _ => Err(format!("unsupported op {:?}", op.op)),
    }
}

/// Computes cell-level diffs (raw and evaluated display) between two sheet states.
pub fn compute_cell_diffs(before: &[Sheet], after: &[Sheet]) -> Vec<CellDiff> {
    let ev_before = evaluate_workbook(before);
    let ev_after = evaluate_workbook(after);

    let before_by_name: BTreeMap<String, _> = ev_before
        .sheets
        .iter()
        .map(|s| (s.name.to_lowercase(), s))
        .collect();
    let after_by_name: BTreeMap<String, _> = ev_after
        .sheets
        .iter()
        .map(|s| (s.name.to_lowercase(), s))
        .collect();

    let mut seen = BTreeSet::new();
    let mut order = Vec::new();
    for s in ev_after.sheets.iter().chain(ev_before.sheets.iter()) {
        let k = s.name.to_lowercase();
        if seen.insert(k.clone()) {
            order.push(k);
        }
    }

    let mut diffs = Vec::new();
    for sk in order {
        let bs = before_by_name.get(&sk);
        let as_ = after_by_name.get(&sk);
        let display_name = as_
            .map(|s| s.name.clone())
            .filter(|n| !n.is_empty())
            .or_else(|| bs.map(|s| s.name.clone()))
            .unwrap_or_default();
        let mut refs = BTreeSet::new();
        if let Some(b) = bs {
            refs.extend(b.cells.keys().cloned());
        }
        if let Some(a) = as_ {
            refs.extend(a.cells.keys().cloned());
        }
        // Refs sort as strings; a BTreeSet<String> does too.
        for r in refs {
            let bc = bs.and_then(|s| s.cells.get(&r));
            let ac = as_.and_then(|s| s.cells.get(&r));
            match (bc, ac) {
                (None, Some(a)) => diffs.push(CellDiff {
                    sheet: display_name.clone(),
                    cell: r,
                    new_raw: a.raw.clone(),
                    new_display: a.display.clone(),
                    kind: "added".into(),
                    ..Default::default()
                }),
                (Some(b), None) => diffs.push(CellDiff {
                    sheet: display_name.clone(),
                    cell: r,
                    old_raw: b.raw.clone(),
                    old_display: b.display.clone(),
                    kind: "removed".into(),
                    ..Default::default()
                }),
                (Some(b), Some(a)) if b.raw != a.raw || b.display != a.display => {
                    diffs.push(CellDiff {
                        sheet: display_name.clone(),
                        cell: r,
                        old_raw: b.raw.clone(),
                        new_raw: a.raw.clone(),
                        old_display: b.display.clone(),
                        new_display: a.display.clone(),
                        kind: "modified".into(),
                    });
                }
                _ => {}
            }
        }
    }
    diffs
}

pub(crate) fn normalize_sheets(sheets: &[Sheet]) -> Result<Vec<Sheet>, AppError> {
    if sheets.is_empty() {
        return Ok(vec![Sheet {
            id: new_sheet_id("Sheet1"),
            name: "Sheet1".into(),
            ..Default::default()
        }]);
    }
    let mut seen = BTreeSet::new();
    let mut out = Vec::with_capacity(sheets.len());
    for (i, s) in sheets.iter().enumerate() {
        let mut name = s.name.trim().to_string();
        if name.is_empty() {
            name = format!("Sheet{}", i + 1);
        }
        if !seen.insert(name.to_lowercase()) {
            return Err(AppError::invalid(
                "sheets",
                format!("duplicate sheet name {name:?}"),
            ));
        }
        let mut id = s.id.trim().to_string();
        if id.is_empty() {
            id = new_sheet_id(&name);
        }
        let mut cells = BTreeMap::new();
        for (k, c) in &s.cells {
            let Some(nk) = normalize_cell_ref(k) else {
                return Err(AppError::invalid(
                    "sheets",
                    format!("invalid cell ref {k:?} in sheet {name:?}"),
                ));
            };
            cells.insert(nk, c.clone());
        }
        out.push(Sheet {
            id,
            name,
            cells,
            column_widths: s.column_widths.clone(),
            frozen_rows: s.frozen_rows,
            frozen_cols: s.frozen_cols,
        });
    }
    Ok(out)
}

// --- Database Methods ---

const WORKBOOK_COLUMNS: &str = "id, workspace_id, user_id, space_id, title, description, sheets_json, version, created_at, updated_at";
const PROPOSAL_COLUMNS: &str = "id, workspace_id, workbook_id, user_id, session_id, persona_id, summary, ops_json, status, base_version, created_at, decided_at";

pub(crate) fn workbook_from_row(row: SheetWorkbook) -> Result<Workbook, AppError> {
    let sheets: Vec<Sheet> = if row.sheets_json.is_null() {
        Vec::new()
    } else {
        serde_json::from_value(row.sheets_json).map_err(json_err)?
    };
    Ok(Workbook {
        id: row.id,
        workspace_id: row.workspace_id,
        user_id: row.user_id,
        space_id: row.space_id,
        title: row.title,
        description: row.description,
        sheets,
        version: row.version,
        created_at: row.created_at,
        updated_at: row.updated_at,
    })
}

pub(crate) fn sheets_value(sheets: &[Sheet]) -> Result<serde_json::Value, AppError> {
    serde_json::to_value(sheets).map_err(json_err)
}

/// Loads a workbook the user owns, optionally locked for update.
pub(crate) async fn load_workbook(
    conn: &mut PgConnection,
    ws: Uuid,
    user: Uuid,
    id: Uuid,
    for_update: bool,
) -> Result<Workbook, AppError> {
    let mut q = format!(
        "SELECT {WORKBOOK_COLUMNS} FROM sheet_workbooks WHERE id = $1 AND workspace_id = $2 AND user_id = $3"
    );
    if for_update {
        q.push_str(" FOR UPDATE");
    }
    let row = sqlx::query_as::<_, SheetWorkbook>(sqlx::AssertSqlSafe(q.as_str()))
        .bind(id)
        .bind(ws)
        .bind(user)
        .fetch_optional(&mut *conn)
        .await
        .map_err(db)?
        .ok_or(AppError::NotFound)?;
    workbook_from_row(row)
}

impl Service {
    pub(crate) async fn load_workbook_pool(
        &self,
        ws: Uuid,
        user: Uuid,
        id: Uuid,
    ) -> Result<Workbook, AppError> {
        let mut conn = self.pool.acquire().await.map_err(db)?;
        load_workbook(&mut conn, ws, user, id, false).await
    }

    pub(crate) async fn detail(
        &self,
        ws: Uuid,
        user: Uuid,
        wb: Workbook,
    ) -> Result<WorkbookDetail, AppError> {
        let proposals = self
            .list_proposals_for_workbook(ws, user, &wb, "pending")
            .await?;
        Ok(WorkbookDetail {
            evaluated: evaluate_workbook(&wb.sheets),
            workbook: wb,
            proposals,
        })
    }

    /// Lists workbooks owned by the user in the workspace.
    pub async fn list_workbooks(
        &self,
        ws: Uuid,
        user: Uuid,
        filter: &ListWorkbooksFilter,
    ) -> Result<Vec<WorkbookSummary>, AppError> {
        let limit = if filter.limit <= 0 {
            50
        } else {
            filter.limit.min(200)
        };
        let mut wheres = vec!["workspace_id = $1".to_string(), "user_id = $2".to_string()];
        let mut n = 2;
        if filter.space_id.is_some() {
            n += 1;
            wheres.push(format!("space_id = ${n}"));
        }
        let query = filter.query.trim();
        if !query.is_empty() {
            n += 1;
            wheres.push(format!("(title ILIKE ${n} OR description ILIKE ${n})"));
        }
        let sql = format!(
            "SELECT {WORKBOOK_COLUMNS} FROM sheet_workbooks WHERE {} ORDER BY updated_at DESC LIMIT ${}",
            wheres.join(" AND "),
            n + 1
        );
        let mut q = sqlx::query_as::<_, SheetWorkbook>(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(ws)
            .bind(user);
        if let Some(space) = filter.space_id {
            q = q.bind(space);
        }
        if !query.is_empty() {
            q = q.bind(format!("%{query}%"));
        }
        let rows = q.bind(limit).fetch_all(&self.pool).await.map_err(db)?;
        Ok(rows
            .into_iter()
            .map(|row| {
                // A malformed sheets_json is ignored here.
                let sheets: Vec<Sheet> =
                    serde_json::from_value(row.sheets_json).unwrap_or_default();
                WorkbookSummary {
                    id: row.id,
                    workspace_id: row.workspace_id,
                    user_id: row.user_id,
                    space_id: row.space_id,
                    title: row.title,
                    description: row.description,
                    version: row.version,
                    sheet_count: sheets.len(),
                    sheet_names: sheets.into_iter().map(|s| s.name).collect(),
                    created_at: row.created_at,
                    updated_at: row.updated_at,
                }
            })
            .collect())
    }

    /// Creates a new workbook with optional starter sheets or a default Sheet1.
    pub async fn create_workbook(
        &self,
        ws: Uuid,
        user: Uuid,
        input: CreateWorkbookInput,
    ) -> Result<WorkbookDetail, AppError> {
        let title = input.title.trim();
        if title.is_empty() {
            return Err(AppError::invalid("title", "must not be empty"));
        }
        let sheets = normalize_sheets(&input.sheets)?;
        let row = sqlx::query_as::<_, SheetWorkbook>(sqlx::AssertSqlSafe(format!(
            "INSERT INTO sheet_workbooks (workspace_id, user_id, space_id, title, description, sheets_json)
VALUES ($1, $2, $3, $4, $5, $6)
RETURNING {WORKBOOK_COLUMNS}"
        )))
        .bind(ws)
        .bind(user)
        .bind(input.space_id)
        .bind(title)
        .bind(input.description.trim())
        .bind(sheets_value(&sheets)?)
        .fetch_one(&self.pool)
        .await
        .map_err(db)?;
        let wb = workbook_from_row(row)?;
        Ok(WorkbookDetail {
            evaluated: evaluate_workbook(&wb.sheets),
            workbook: wb,
            proposals: Vec::new(),
        })
    }

    /// Fetches a workbook, evaluates all formulas, and includes pending
    /// proposals with diffs.
    pub async fn get_workbook(
        &self,
        ws: Uuid,
        user: Uuid,
        id: Uuid,
    ) -> Result<WorkbookDetail, AppError> {
        let wb = self.load_workbook_pool(ws, user, id).await?;
        self.detail(ws, user, wb).await
    }

    /// Updates title, description, or space_id.
    pub async fn update_workbook_meta(
        &self,
        ws: Uuid,
        user: Uuid,
        id: Uuid,
        input: UpdateWorkbookMetaInput,
    ) -> Result<WorkbookDetail, AppError> {
        let mut wb = self.load_workbook_pool(ws, user, id).await?;
        if let Some(t) = &input.title {
            let t = t.trim();
            if t.is_empty() {
                return Err(AppError::invalid("title", "must not be empty"));
            }
            wb.title = t.to_string();
        }
        if let Some(d) = &input.description {
            wb.description = d.trim().to_string();
        }
        if input.clear_space {
            wb.space_id = None;
        } else if input.space_id.is_some() {
            wb.space_id = input.space_id;
        }
        let updated_at: DateTime<Utc> = sqlx::query_scalar(
            "UPDATE sheet_workbooks
SET title = $1, description = $2, space_id = $3, updated_at = now()
WHERE id = $4 AND workspace_id = $5 AND user_id = $6
RETURNING updated_at",
        )
        .bind(&wb.title)
        .bind(&wb.description)
        .bind(wb.space_id)
        .bind(id)
        .bind(ws)
        .bind(user)
        .fetch_optional(&self.pool)
        .await
        .map_err(db)?
        .ok_or(AppError::NotFound)?;
        wb.updated_at = updated_at;
        self.detail(ws, user, wb).await
    }

    /// Deletes a workbook and cascades its proposals.
    pub async fn delete_workbook(&self, ws: Uuid, user: Uuid, id: Uuid) -> Result<(), AppError> {
        let res = sqlx::query(
            "DELETE FROM sheet_workbooks
WHERE id = $1 AND workspace_id = $2 AND user_id = $3",
        )
        .bind(id)
        .bind(ws)
        .bind(user)
        .execute(&self.pool)
        .await
        .map_err(db)?;
        if res.rows_affected() == 0 {
            return Err(AppError::NotFound);
        }
        Ok(())
    }

    /// Applies ops atomically with optional optimistic version checking.
    pub async fn mutate_workbook(
        &self,
        ws: Uuid,
        user: Uuid,
        id: Uuid,
        input: MutateWorkbookInput,
    ) -> Result<WorkbookDetail, AppError> {
        if input.ops.is_empty() {
            return Err(AppError::invalid(
                "ops",
                "must contain at least one operation",
            ));
        }
        let mut tx = self.pool.begin().await.map_err(db)?;
        let mut wb = load_workbook(&mut tx, ws, user, id, true).await?;
        if input.base_version > 0 && wb.version != input.base_version {
            return Err(AppError::conflict_field(
                "base_version",
                format!(
                    "workbook version mismatch: expected {}, current {}",
                    input.base_version, wb.version
                ),
            ));
        }
        let next = apply_ops(&wb.sheets, &input.ops)?;
        let (version, updated_at) = write_sheets(&mut tx, ws, user, id, &next).await?;
        wb.version = version;
        wb.updated_at = updated_at;
        wb.sheets = next;
        tx.commit().await.map_err(db)?;
        self.detail(ws, user, wb).await
    }

    /// Imports CSV content into a named sheet of a workbook.
    pub async fn import_csv_into_workbook(
        &self,
        ws: Uuid,
        user: Uuid,
        id: Uuid,
        input: ImportCsvInput,
    ) -> Result<WorkbookDetail, AppError> {
        let mut name = input.sheet_name.trim().to_string();
        if name.is_empty() {
            name = "Imported".into();
        }
        self.mutate_workbook(
            ws,
            user,
            id,
            MutateWorkbookInput {
                base_version: input.base_version,
                ops: vec![SheetOp {
                    op: "import_csv".into(),
                    sheet: name,
                    csv: input.csv,
                    ..Default::default()
                }],
            },
        )
        .await
    }

    /// Evaluates the workbook and exports the requested sheet (or first
    /// sheet) as CSV: `(file name, csv text)`.
    pub async fn export_sheet_csv(
        &self,
        ws: Uuid,
        user: Uuid,
        id: Uuid,
        sheet_name: &str,
    ) -> Result<(String, String), AppError> {
        let wb = self.load_workbook_pool(ws, user, id).await?;
        let ev = evaluate_workbook(&wb.sheets);
        let Some(first) = ev.sheets.first() else {
            return Ok(("sheet.csv".into(), String::new()));
        };
        let mut target = first;
        if !sheet_name.trim().is_empty() {
            let lower = sheet_name.to_lowercase();
            target = ev
                .sheets
                .iter()
                .find(|es| es.name.to_lowercase() == lower || es.id == sheet_name)
                .ok_or_else(|| {
                    AppError::invalid("sheet", format!("sheet {sheet_name:?} not found"))
                })?;
        }
        let csv_text = export_csv(target);
        let mut safe = sanitize_filename(&format!("{}-{}", wb.title, target.name));
        if safe.is_empty() {
            safe = "sheet".into();
        }
        Ok((format!("{safe}.csv"), csv_text))
    }

    /// Stages a set of ops as a pending proposal and computes a cell-level
    /// diff preview.
    pub async fn create_proposal(
        &self,
        ws: Uuid,
        user: Uuid,
        workbook_id: Uuid,
        input: CreateProposalInput,
    ) -> Result<Proposal, AppError> {
        if input.ops.is_empty() {
            return Err(AppError::invalid(
                "ops",
                "must contain at least one operation",
            ));
        }
        let wb = self.load_workbook_pool(ws, user, workbook_id).await?;
        let next = apply_ops(&wb.sheets, &input.ops)?;
        let diffs = compute_cell_diffs(&wb.sheets, &next);
        let ops_json = serde_json::to_value(&input.ops).map_err(json_err)?;
        let row = sqlx::query_as::<_, SheetProposal>(sqlx::AssertSqlSafe(format!(
            "INSERT INTO sheet_proposals (workspace_id, workbook_id, user_id, session_id, persona_id, summary, ops_json, status, base_version)
VALUES ($1, $2, $3, $4, $5, $6, $7, 'pending', $8)
RETURNING {PROPOSAL_COLUMNS}"
        )))
        .bind(ws)
        .bind(workbook_id)
        .bind(user)
        .bind(input.session_id)
        .bind(input.persona_id)
        .bind(input.summary.trim())
        .bind(ops_json)
        .bind(wb.version)
        .fetch_one(&self.pool)
        .await
        .map_err(db)?;
        let mut prop = Proposal::from_row(row)?;
        prop.diff = diffs;
        Ok(prop)
    }

    /// Lists proposals for a workbook, optionally filtered by status.
    pub async fn list_proposals(
        &self,
        ws: Uuid,
        user: Uuid,
        workbook_id: Uuid,
        status: &str,
    ) -> Result<Vec<Proposal>, AppError> {
        let wb = self.load_workbook_pool(ws, user, workbook_id).await?;
        self.list_proposals_for_workbook(ws, user, &wb, status)
            .await
    }

    /// Applies a pending proposal inside a transaction, bumping the workbook
    /// version and marking the proposal applied.
    pub async fn apply_proposal(
        &self,
        ws: Uuid,
        user: Uuid,
        workbook_id: Uuid,
        proposal_id: Uuid,
        reviewed_version: Option<i32>,
    ) -> Result<ApplyProposalResult, AppError> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        let mut wb = load_workbook(&mut tx, ws, user, workbook_id, true).await?;
        // Check under the workbook lock. A separate preflight GET can race a write.
        if reviewed_version.is_some_and(|version| version != wb.version) {
            return Err(AppError::conflict(
                "Workbook changed. Review the updated proposal again.",
            ));
        }
        let row = lock_proposal(&mut tx, ws, user, workbook_id, proposal_id).await?;
        let mut prop = Proposal::from_row(row)?;
        if prop.status != "pending" {
            return Err(AppError::conflict(format!(
                "proposal is already {}",
                prop.status
            )));
        }
        let next = apply_ops(&wb.sheets, &prop.ops)?;
        let diffs = compute_cell_diffs(&wb.sheets, &next);
        let (version, updated_at) = write_sheets(&mut tx, ws, user, workbook_id, &next).await?;
        wb.version = version;
        wb.updated_at = updated_at;
        wb.sheets = next;

        let decided = decide_proposal(&mut tx, proposal_id, "applied").await?;
        prop.status = "applied".into();
        prop.decided_at = Some(decided);
        prop.diff = diffs;
        tx.commit().await.map_err(db)?;

        let workbook = self.detail(ws, user, wb).await?;
        Ok(ApplyProposalResult {
            workbook,
            proposal: prop,
        })
    }

    /// Marks a pending proposal as rejected.
    pub async fn reject_proposal(
        &self,
        ws: Uuid,
        user: Uuid,
        workbook_id: Uuid,
        proposal_id: Uuid,
    ) -> Result<Proposal, AppError> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        let row = lock_proposal(&mut tx, ws, user, workbook_id, proposal_id).await?;
        let mut prop = Proposal::from_row(row)?;
        if prop.status != "pending" {
            return Err(AppError::conflict(format!(
                "proposal is already {}",
                prop.status
            )));
        }
        let decided = decide_proposal(&mut tx, proposal_id, "rejected").await?;
        prop.status = "rejected".into();
        prop.decided_at = Some(decided);
        tx.commit().await.map_err(db)?;
        Ok(prop)
    }

    /// Evaluates a formula expression against a stored workbook without
    /// mutating it.
    pub async fn evaluate_formula(
        &self,
        ws: Uuid,
        user: Uuid,
        workbook_id: Uuid,
        sheet_name: &str,
        formula: &str,
    ) -> Result<EvaluatedCell, AppError> {
        if formula.trim().is_empty() {
            return Err(AppError::invalid("formula", "must not be empty"));
        }
        let wb = self.load_workbook_pool(ws, user, workbook_id).await?;
        Ok(evaluate_formula(&wb.sheets, sheet_name, formula))
    }

    pub(crate) async fn list_proposals_for_workbook(
        &self,
        ws: Uuid,
        user: Uuid,
        wb: &Workbook,
        status: &str,
    ) -> Result<Vec<Proposal>, AppError> {
        let st = status.trim();
        let mut sql = format!(
            "SELECT {PROPOSAL_COLUMNS} FROM sheet_proposals WHERE workbook_id = $1 AND workspace_id = $2 AND user_id = $3"
        );
        if !st.is_empty() {
            if !matches!(st, "pending" | "applied" | "rejected") {
                return Err(AppError::invalid(
                    "status",
                    "must be pending, applied, or rejected",
                ));
            }
            sql.push_str(" AND status = $4");
        }
        sql.push_str(" ORDER BY created_at DESC");
        let mut q = sqlx::query_as::<_, SheetProposal>(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(wb.id)
            .bind(ws)
            .bind(user);
        if !st.is_empty() {
            q = q.bind(st);
        }
        let rows = q.fetch_all(&self.pool).await.map_err(db)?;
        Ok(rows
            .into_iter()
            .map(|row| {
                // Malformed ops are ignored here.
                let ops = decode_ops(&row.ops_json).unwrap_or_default();
                let mut p = Proposal::with_ops(row, ops);
                if p.status == "pending"
                    && let Ok(next) = apply_ops(&wb.sheets, &p.ops)
                {
                    p.diff = compute_cell_diffs(&wb.sheets, &next);
                }
                p
            })
            .collect())
    }
}

/// Persists `sheets` and bumps the version: `(version, updated_at)`.
pub(crate) async fn write_sheets(
    conn: &mut PgConnection,
    ws: Uuid,
    user: Uuid,
    id: Uuid,
    sheets: &[Sheet],
) -> Result<(i32, DateTime<Utc>), AppError> {
    sqlx::query_as(
        "UPDATE sheet_workbooks
SET sheets_json = $1, version = version + 1, updated_at = now()
WHERE id = $2 AND workspace_id = $3 AND user_id = $4
RETURNING version, updated_at",
    )
    .bind(sheets_value(sheets)?)
    .bind(id)
    .bind(ws)
    .bind(user)
    .fetch_one(conn)
    .await
    .map_err(db)
}

async fn lock_proposal(
    conn: &mut PgConnection,
    ws: Uuid,
    user: Uuid,
    workbook_id: Uuid,
    proposal_id: Uuid,
) -> Result<SheetProposal, AppError> {
    sqlx::query_as::<_, SheetProposal>(sqlx::AssertSqlSafe(format!(
        "SELECT {PROPOSAL_COLUMNS}
FROM sheet_proposals
WHERE id = $1 AND workbook_id = $2 AND workspace_id = $3 AND user_id = $4
FOR UPDATE"
    )))
    .bind(proposal_id)
    .bind(workbook_id)
    .bind(ws)
    .bind(user)
    .fetch_optional(conn)
    .await
    .map_err(db)?
    .ok_or(AppError::NotFound)
}

async fn decide_proposal(
    conn: &mut PgConnection,
    proposal_id: Uuid,
    status: &str,
) -> Result<DateTime<Utc>, AppError> {
    // `status` is one of two literals below, inlined in the SQL.
    let sql = if status == "applied" {
        "UPDATE sheet_proposals SET status = 'applied', decided_at = now() WHERE id = $1 RETURNING decided_at"
    } else {
        "UPDATE sheet_proposals SET status = 'rejected', decided_at = now() WHERE id = $1 RETURNING decided_at"
    };
    sqlx::query_scalar(sql)
        .bind(proposal_id)
        .fetch_one(conn)
        .await
        .map_err(db)
}

pub(crate) fn sanitize_filename(name: &str) -> String {
    let mut b = String::new();
    for r in name.trim().to_lowercase().chars() {
        if r.is_ascii_lowercase() || r.is_ascii_digit() || r == '-' || r == '_' {
            b.push(r);
        } else if r == ' ' && !b.is_empty() && !b.ends_with('-') {
            b.push('-');
        }
    }
    b.trim_matches('-').to_string()
}
