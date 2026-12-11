//! Port of `server/internal/sheets/base_binding.go`.
//!
//! Live Knowledge Base bindings for worksheet tabs (`=BASE("Name")`), the
//! sync that fills a tab from a Base query while keeping the user's extra
//! formula columns, two-way writeback of cell edits to page frontmatter, and
//! the compact range query behind Knowledge ```` ```sheet-range ```` embeds.
//!
//! Differences from Go:
//! - `QueryJSON json.RawMessage` is a [`serde_json::Value`]; absent, `null`
//!   and `""` all count as "not provided" where Go checks for empty bytes.
//! - An object-valued property renders as compact JSON, where Go prints its
//!   `fmt.Sprint` map form.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use chrono::{DateTime, Utc};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_core::pageview;
use vesper_db::models::SheetBaseBinding;

use super::formula::evaluate_workbook;
use super::formula_format::new_sheet_id;
use super::formula_types::{
    Cell, CellFormat, Sheet, col_to_index, format_cell_ref, format_float, index_to_col,
    parse_cell_ref,
};
use super::service::{Service, WorkbookDetail, db, json_err, load_workbook, write_sheets};
use super::shared::{clean_column_list, find_evaluated_sheet, resolve_range_bounds};
use crate::wiki::{
    self, BasePropertyUpdate, BaseQueryResult, BaseRow, BaseSpec,
    bulk_update_base_properties_as_user, evaluate_base, parse_base_spec,
};

/// Links a worksheet tab to a live Knowledge Base query with optional
/// two-way frontmatter writeback.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BaseBinding {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    pub workbook_id: Uuid,
    pub sheet_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_id: Option<Uuid>,
    pub base_name: String,
    pub query_json: Value,
    pub columns: Vec<String>,
    pub two_way: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_synced_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Binds a worksheet tab to a Knowledge Base (by ID, name, `=BASE("Name")`,
/// or inline BaseSpec JSON).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BindBaseInput {
    #[serde(default)]
    pub sheet_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub base_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query_json: Option<Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub columns: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub two_way: Option<bool>,
}

/// The updated workbook detail, binding metadata, and synced row count.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BindBaseResult {
    pub workbook: WorkbookDetail,
    pub binding: BaseBinding,
    pub rows_synced: usize,
}

/// A cell edit on a Base-bound sheet to write back to Knowledge frontmatter.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BaseCellEdit {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub cell: String,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub row: i64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub column: String,
    #[serde(default)]
    pub value: Value,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub as_persona: bool,
}

fn is_zero(n: &i64) -> bool {
    *n == 0
}

/// The outcome of a single 2-way writeback edit.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct BaseCellEditResult {
    pub cell: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub page_path: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub property: String,
    /// applied|suggested|paused|refused
    pub status: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reason: String,
}

/// Summarizes a batch of 2-way writeback edits.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PushBaseEditsResult {
    pub binding_id: Uuid,
    pub sheet_name: String,
    pub results: Vec<BaseCellEditResult>,
    pub applied: usize,
    pub suggested: usize,
    pub paused: usize,
    pub refused: usize,
}

/// A compact evaluated cell for embedded Knowledge sheet-range blocks.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SheetRangeCell {
    pub r#ref: String,
    pub raw: String,
    pub value: Value,
    pub display: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub error: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<CellFormat>,
}

/// The evaluated grid slice returned for ```` ```sheet-range ```` embeds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SheetRangeResult {
    pub workbook_id: Uuid,
    pub workbook_title: String,
    pub sheet_name: String,
    pub range: String,
    pub headers: Vec<String>,
    pub rows: Vec<Vec<SheetRangeCell>>,
    pub row_count: i64,
    pub col_count: i64,
}

#[allow(clippy::expect_used)]
static BASE_FORMULA_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)^\s*=\s*BASE\s*\(\s*["']([^"']+)["']\s*\)\s*$"#).expect("base formula regex")
});

/// Extracts the base name from a `=BASE("Name")` or `=BASE('Name')` expression.
pub fn parse_base_formula(raw: &str) -> Option<String> {
    let m = BASE_FORMULA_RE.captures(raw.trim())?;
    let name = m[1].trim().to_string();
    (!name.is_empty()).then_some(name)
}

/// Go checks `len(strings.TrimSpace(string(raw))) == 0` on a `RawMessage`.
fn provided(v: &Option<Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::String(s)) => !s.trim().is_empty(),
        Some(_) => true,
    }
}

const BINDING_COLUMNS: &str = "id, workspace_id, user_id, workbook_id, sheet_name, base_id, base_name, query_json, columns_json, two_way, last_synced_at, created_at, updated_at";

fn binding_from_row(row: SheetBaseBinding) -> BaseBinding {
    // Go ignores malformed columns_json and defaults an empty query to `{}`.
    let query_json = match row.query_json {
        Value::Null => json!({}),
        v => v,
    };
    BaseBinding {
        id: row.id,
        workspace_id: row.workspace_id,
        user_id: row.user_id,
        workbook_id: row.workbook_id,
        sheet_name: row.sheet_name,
        base_id: row.base_id,
        base_name: row.base_name,
        query_json,
        columns: serde_json::from_value(row.columns_json).unwrap_or_default(),
        two_way: row.two_way,
        last_synced_at: row.last_synced_at,
        created_at: row.created_at,
        updated_at: row.updated_at,
    }
}

fn knowledge_missing() -> AppError {
    AppError::conflict("Knowledge service is not configured")
}

impl Service {
    /// Creates or updates a live Knowledge Base binding for a worksheet tab
    /// and immediately syncs rows into the sheet.
    pub async fn bind_base(
        &self,
        ws: Uuid,
        user: Uuid,
        workbook_id: Uuid,
        input: BindBaseInput,
    ) -> Result<BindBaseResult, AppError> {
        let Some(wiki) = &self.wiki else {
            return Err(knowledge_missing());
        };
        self.load_workbook_pool(ws, user, workbook_id).await?;

        let mut raw_name = input.base_name.trim().to_string();
        if let Some(parsed) = parse_base_formula(&raw_name) {
            raw_name = parsed;
        }

        let mut resolved: Option<wiki::KnowledgeBase> = None;
        let mut base_id: Option<Uuid> = None;
        let mut base_name = raw_name.clone();
        let has_query = provided(&input.query_json);

        match input.base_id {
            Some(id) if !id.is_nil() => {
                let b = wiki.get_base(ws, id).await?;
                base_id = Some(b.id);
                base_name.clone_from(&b.name);
                resolved = Some(b);
            }
            _ if !raw_name.is_empty() => match wiki.get_base_by_name(ws, &raw_name).await {
                Ok(b) => {
                    base_id = Some(b.id);
                    base_name.clone_from(&b.name);
                    resolved = Some(b);
                }
                Err(e) => {
                    if !matches!(e, AppError::NotFound) || !has_query {
                        return Err(e);
                    }
                }
            },
            _ => {}
        }

        if resolved.is_none() && !has_query {
            return Err(AppError::invalid(
                "base_name",
                "provide base_id, base_name (or =BASE(\"Name\")), or query_json",
            ));
        }

        let query_json = if has_query {
            // Validate inline BaseSpec JSON.
            let v = input.query_json.clone().unwrap_or_else(|| json!({}));
            parse_base_spec(&query_text(&v))?;
            v
        } else if let Some(b) = &resolved {
            serde_json::to_value(&b.spec).map_err(json_err)?
        } else {
            json!({})
        };

        let mut sheet_name = input.sheet_name.trim().to_string();
        if sheet_name.is_empty() {
            sheet_name = if base_name.is_empty() {
                "Base".to_string()
            } else {
                base_name.clone()
            };
        }
        let two_way = input.two_way.unwrap_or(true);
        let cols = clean_column_list(&input.columns);

        let binding_id: Uuid = sqlx::query_scalar(
            "INSERT INTO sheet_base_bindings (
workspace_id, user_id, workbook_id, sheet_name, base_id, base_name,
query_json, columns_json, two_way
)
VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
ON CONFLICT (workbook_id, sheet_name) DO UPDATE SET
base_id      = EXCLUDED.base_id,
base_name    = EXCLUDED.base_name,
query_json   = EXCLUDED.query_json,
columns_json = EXCLUDED.columns_json,
two_way      = EXCLUDED.two_way,
updated_at   = now()
RETURNING id",
        )
        .bind(ws)
        .bind(user)
        .bind(workbook_id)
        .bind(sheet_name)
        .bind(base_id)
        .bind(base_name)
        .bind(query_json)
        .bind(serde_json::to_value(&cols).map_err(json_err)?)
        .bind(two_way)
        .fetch_one(&self.pool)
        .await
        .map_err(db)?;

        Box::pin(self.sync_base_binding(ws, user, workbook_id, binding_id)).await
    }

    /// Lists all Knowledge Base bindings attached to a workbook.
    pub async fn list_base_bindings(
        &self,
        ws: Uuid,
        user: Uuid,
        workbook_id: Uuid,
    ) -> Result<Vec<BaseBinding>, AppError> {
        self.load_workbook_pool(ws, user, workbook_id).await?;
        let rows = sqlx::query_as::<_, SheetBaseBinding>(sqlx::AssertSqlSafe(format!(
            "SELECT {BINDING_COLUMNS}
FROM sheet_base_bindings
WHERE workbook_id = $1 AND workspace_id = $2 AND user_id = $3
ORDER BY created_at ASC"
        )))
        .bind(workbook_id)
        .bind(ws)
        .bind(user)
        .fetch_all(&self.pool)
        .await
        .map_err(db)?;
        Ok(rows.into_iter().map(binding_from_row).collect())
    }

    /// Removes a Knowledge Base binding from a workbook without deleting
    /// sheet data.
    pub async fn delete_base_binding(
        &self,
        ws: Uuid,
        user: Uuid,
        workbook_id: Uuid,
        binding_id: Uuid,
    ) -> Result<(), AppError> {
        let res = sqlx::query(
            "DELETE FROM sheet_base_bindings
WHERE id = $1 AND workbook_id = $2 AND workspace_id = $3 AND user_id = $4",
        )
        .bind(binding_id)
        .bind(workbook_id)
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

    /// Evaluates the bound Knowledge Base, populates the bound sheet tab
    /// while preserving any extra user formula columns beyond the bound
    /// columns, and updates `last_synced_at`.
    pub async fn sync_base_binding(
        &self,
        ws: Uuid,
        user: Uuid,
        workbook_id: Uuid,
        binding_id: Uuid,
    ) -> Result<BindBaseResult, AppError> {
        let Some(wiki) = &self.wiki else {
            return Err(knowledge_missing());
        };
        let mut binding = self
            .load_base_binding(ws, user, workbook_id, binding_id)
            .await?;

        // The saved Base wins; a deleted Base falls back to the stored query.
        let spec: BaseSpec = match binding.base_id {
            Some(id) => match wiki.get_base(ws, id).await {
                Ok(kb) => {
                    if binding.base_name.is_empty() {
                        binding.base_name = kb.name;
                    }
                    kb.spec
                }
                Err(_) => parse_base_spec(&query_text(&binding.query_json))?,
            },
            None => parse_base_spec(&query_text(&binding.query_json))?,
        };

        let res = Box::pin(pageview::person(user, async {
            let mut conn = wiki.pool.acquire().await.map_err(db)?;
            Box::pin(evaluate_base(&mut conn, ws, spec)).await
        }))
        .await?;

        let bound_cols = build_bound_columns(&binding.columns, &res);
        let bound_set: BTreeSet<String> = bound_cols.iter().map(|c| c.to_lowercase()).collect();

        let mut tx = self.pool.begin().await.map_err(db)?;
        let mut wb = load_workbook(&mut tx, ws, user, workbook_id, true).await?;

        let mut next_sheets = wb.sheets.clone();
        let target_lower = binding.sheet_name.to_lowercase();
        let sheet_idx = next_sheets
            .iter()
            .position(|s| s.name.to_lowercase() == target_lower);
        let prev_sheet = sheet_idx.map(|i| next_sheets[i].clone());

        let mut new_cells: BTreeMap<String, Cell> = BTreeMap::new();
        let header_fmt = CellFormat {
            bold: true,
            ..Default::default()
        };
        // Header row for bound columns.
        for (col_idx, col_key) in bound_cols.iter().enumerate() {
            new_cells.insert(
                format_cell_ref(col_idx as i64 + 1, 1),
                Cell {
                    raw: col_key.clone(),
                    format: Some(header_fmt.clone()),
                },
            );
        }
        // Data rows for bound columns.
        for (row_idx, row) in res.rows.iter().enumerate() {
            let r = row_idx as i64 + 2;
            for (col_idx, col_key) in bound_cols.iter().enumerate() {
                let raw = base_row_cell_raw(row, col_key);
                if raw.is_empty() {
                    continue;
                }
                new_cells.insert(
                    format_cell_ref(col_idx as i64 + 1, r),
                    Cell { raw, format: None },
                );
            }
        }

        // Keep the user's extra columns (e.g. formulas) from the existing
        // sheet: those beyond the previously bound columns, or whose header
        // isn't bound any more.
        if let Some(prev) = &prev_sheet
            && !prev.cells.is_empty()
        {
            preserve_extra_columns(
                prev,
                &binding.columns,
                &bound_set,
                bound_cols.len(),
                &mut new_cells,
            );
        }

        match sheet_idx {
            Some(i) => {
                next_sheets[i].cells = new_cells;
                if next_sheets[i].frozen_rows == 0 {
                    next_sheets[i].frozen_rows = 1;
                }
            }
            None => next_sheets.push(Sheet {
                id: new_sheet_id(&binding.sheet_name),
                name: binding.sheet_name.clone(),
                cells: new_cells,
                frozen_rows: 1,
                ..Default::default()
            }),
        }

        let (version, updated_at) =
            write_sheets(&mut tx, ws, user, workbook_id, &next_sheets).await?;
        wb.version = version;
        wb.updated_at = updated_at;
        wb.sheets = next_sheets;

        let (synced_at, binding_updated): (DateTime<Utc>, DateTime<Utc>) = sqlx::query_as(
            "UPDATE sheet_base_bindings
SET columns_json = $1, last_synced_at = now(), updated_at = now()
WHERE id = $2 AND workbook_id = $3 AND workspace_id = $4 AND user_id = $5
RETURNING last_synced_at, updated_at",
        )
        .bind(serde_json::to_value(&bound_cols).map_err(json_err)?)
        .bind(binding.id)
        .bind(workbook_id)
        .bind(ws)
        .bind(user)
        .fetch_one(&mut *tx)
        .await
        .map_err(db)?;
        binding.updated_at = binding_updated;
        binding.columns = bound_cols;
        binding.last_synced_at = Some(synced_at);
        tx.commit().await.map_err(db)?;

        let proposals = self
            .list_proposals_for_workbook(ws, user, &wb, "pending")
            .await?;
        Ok(BindBaseResult {
            workbook: WorkbookDetail {
                evaluated: evaluate_workbook(&wb.sheets),
                workbook: wb,
                proposals,
            },
            binding,
            rows_synced: res.rows.len(),
        })
    }

    /// Writes edited cells on a two-way Base-bound sheet back to the
    /// corresponding Knowledge page frontmatter properties, respecting
    /// Knowledge page controls.
    pub async fn push_base_cell_edits(
        &self,
        ws: Uuid,
        user: Uuid,
        workbook_id: Uuid,
        sheet_name: &str,
        edits: &[BaseCellEdit],
    ) -> Result<PushBaseEditsResult, AppError> {
        let Some(wiki) = &self.wiki else {
            return Err(knowledge_missing());
        };
        if edits.is_empty() {
            return Err(AppError::invalid("edits", "must contain at least one edit"));
        }
        let binding = self
            .load_base_binding_by_sheet(ws, user, workbook_id, sheet_name)
            .await?;
        if !binding.two_way {
            return Err(AppError::conflict(format!(
                "two-way writeback is disabled for binding {:?}",
                binding.sheet_name
            )));
        }
        let wb = self.load_workbook_pool(ws, user, workbook_id).await?;
        let bound_lower = binding.sheet_name.to_lowercase();
        let target = wb
            .sheets
            .iter()
            .find(|s| s.name.to_lowercase() == bound_lower)
            .ok_or_else(|| {
                AppError::invalid(
                    "sheet_name",
                    format!("bound sheet {:?} not found in workbook", binding.sheet_name),
                )
            })?;

        // Header column index -> property key; find the _page_path column.
        let mut col_headers: BTreeMap<i64, String> = BTreeMap::new();
        let mut path_col = 0;
        for (r, cell) in &target.cells {
            let Some((c, row)) = parse_cell_ref(r) else {
                continue;
            };
            if row != 1 {
                continue;
            }
            let h = cell.raw.trim();
            if h.is_empty() {
                continue;
            }
            col_headers.insert(c, h.to_string());
            if h.eq_ignore_ascii_case("_page_path") {
                path_col = c;
            }
        }
        if path_col == 0 {
            return Err(AppError::conflict(format!(
                "bound sheet {:?} is missing the _page_path column",
                binding.sheet_name
            )));
        }

        const READ_ONLY: [&str; 10] = [
            "_page_path",
            "title",
            "folder",
            "audience",
            "kind",
            "word_count",
            "reading_minutes",
            "updated_at",
            "updated_age_days",
            "property_count",
        ];

        let mut out = PushBaseEditsResult {
            binding_id: binding.id,
            sheet_name: binding.sheet_name.clone(),
            results: Vec::with_capacity(edits.len()),
            applied: 0,
            suggested: 0,
            paused: 0,
            refused: 0,
        };

        for ed in edits {
            let mut res = BaseCellEditResult::default();
            let Some((col, row, cell_ref)) = resolve_edit_coord(ed, &col_headers) else {
                res.cell.clone_from(&ed.cell);
                refuse(&mut out, res, "invalid cell or column/row coordinate");
                continue;
            };
            res.cell = cell_ref;
            if row <= 1 {
                refuse(&mut out, res, "header row cannot be written back");
                continue;
            }
            let prop_key = col_headers.get(&col).cloned().unwrap_or_default();
            if prop_key.is_empty() {
                refuse(&mut out, res, "column has no bound property header");
                continue;
            }
            res.property.clone_from(&prop_key);
            if READ_ONLY.contains(&prop_key.to_lowercase().as_str()) {
                refuse(&mut out, res, &format!("column {prop_key:?} is read-only"));
                continue;
            }
            let page_path = target
                .cells
                .get(&format_cell_ref(path_col, row))
                .map(|c| c.raw.trim().to_string())
                .unwrap_or_default();
            if page_path.is_empty() {
                refuse(&mut out, res, "row has no _page_path");
                continue;
            }
            res.page_path.clone_from(&page_path);

            let opened = pageview::person(user, async {
                let mut conn = wiki.pool.acquire().await.map_err(db)?;
                wiki::open_page(&mut conn, ws, &page_path).await
            })
            .await;
            let page = match opened {
                Ok((a, _)) => a,
                Err(e) => {
                    refuse(&mut out, res, &format!("cannot open page: {e}"));
                    continue;
                }
            };

            // Respect Knowledge page controls when edits come from a persona.
            if ed.as_persona {
                if page.persona_paused {
                    res.status = "paused".into();
                    res.reason = "persona edits are paused on this page".into();
                    out.paused += 1;
                    out.results.push(res);
                    continue;
                }
                if !page.persona_direct {
                    res.status = "suggested".into();
                    res.reason = "page requires human review for persona edits".into();
                    out.suggested += 1;
                    out.results.push(res);
                    continue;
                }
            }

            let mut upd = BasePropertyUpdate {
                page_id: page.id,
                ..Default::default()
            };
            if ed.value.is_null() || ed.value.as_str() == Some("") {
                upd.unset = vec![prop_key.clone()];
            } else {
                let mut set = Map::new();
                set.insert(prop_key.clone(), coerce_property_value(&ed.value));
                upd.set = set;
            }
            if let Err(e) =
                Box::pin(bulk_update_base_properties_as_user(wiki, ws, user, &[upd])).await
            {
                refuse(&mut out, res, &e.to_string());
                continue;
            }
            res.status = "applied".into();
            out.applied += 1;
            out.results.push(res);
        }
        Ok(out)
    }

    /// Evaluates a workbook and returns a compact grid for an A1 range (or
    /// the full used range when `range_a1` is empty), powering Knowledge
    /// ```` ```sheet-range ```` embeds.
    pub async fn query_sheet_range(
        &self,
        ws: Uuid,
        user: Uuid,
        workbook_id: Uuid,
        sheet_name: &str,
        range_a1: &str,
    ) -> Result<SheetRangeResult, AppError> {
        let wb = self.load_workbook_pool(ws, user, workbook_id).await?;
        let ev = evaluate_workbook(&wb.sheets);

        // Allow "SheetName!A1:D10" in range_a1 if sheet_name was omitted.
        let mut sheet_name = sheet_name.to_string();
        let mut r_spec = range_a1.trim().to_string();
        if let Some(idx) = r_spec.find('!')
            && idx > 0
        {
            let prefix = r_spec[..idx]
                .trim()
                .trim_matches(|c| c == '\'' || c == '"')
                .to_string();
            if sheet_name.is_empty() {
                sheet_name = prefix;
            }
            r_spec = r_spec[idx + 1..].trim().to_string();
        }

        let target = find_evaluated_sheet(&ev, &sheet_name)?;
        let (c1, r1, c2, r2) = resolve_range_bounds(target, &r_spec)?;
        if c1 == 0 || r1 == 0 || c2 < c1 || r2 < r1 {
            return Ok(SheetRangeResult {
                workbook_id: wb.id,
                workbook_title: wb.title,
                sheet_name: target.name.clone(),
                range: r_spec,
                headers: Vec::new(),
                rows: Vec::new(),
                row_count: 0,
                col_count: 0,
            });
        }

        let headers = (c1..=c2)
            .map(|c| match target.cells.get(&format_cell_ref(c, r1)) {
                Some(ec) if !ec.display.trim().is_empty() => ec.display.clone(),
                _ => index_to_col(c),
            })
            .collect();
        let rows = (r1..=r2)
            .map(|r| {
                (c1..=c2)
                    .map(|c| {
                        let reference = format_cell_ref(c, r);
                        match target.cells.get(&reference) {
                            Some(ec) => SheetRangeCell {
                                r#ref: reference,
                                raw: ec.raw.clone(),
                                value: ec.value.clone(),
                                display: ec.display.clone(),
                                error: ec.error.clone(),
                                format: ec.format.clone(),
                            },
                            None => SheetRangeCell {
                                r#ref: reference,
                                ..Default::default()
                            },
                        }
                    })
                    .collect()
            })
            .collect();
        Ok(SheetRangeResult {
            workbook_id: wb.id,
            workbook_title: wb.title,
            sheet_name: target.name.clone(),
            range: format!("{}:{}", format_cell_ref(c1, r1), format_cell_ref(c2, r2)),
            headers,
            rows,
            row_count: r2 - r1 + 1,
            col_count: c2 - c1 + 1,
        })
    }

    async fn load_base_binding(
        &self,
        ws: Uuid,
        user: Uuid,
        workbook_id: Uuid,
        binding_id: Uuid,
    ) -> Result<BaseBinding, AppError> {
        sqlx::query_as::<_, SheetBaseBinding>(sqlx::AssertSqlSafe(format!(
            "SELECT {BINDING_COLUMNS}
FROM sheet_base_bindings
WHERE id = $1 AND workbook_id = $2 AND workspace_id = $3 AND user_id = $4"
        )))
        .bind(binding_id)
        .bind(workbook_id)
        .bind(ws)
        .bind(user)
        .fetch_optional(&self.pool)
        .await
        .map_err(db)?
        .map(binding_from_row)
        .ok_or(AppError::NotFound)
    }

    async fn load_base_binding_by_sheet(
        &self,
        ws: Uuid,
        user: Uuid,
        workbook_id: Uuid,
        sheet_name: &str,
    ) -> Result<BaseBinding, AppError> {
        sqlx::query_as::<_, SheetBaseBinding>(sqlx::AssertSqlSafe(format!(
            "SELECT {BINDING_COLUMNS}
FROM sheet_base_bindings
WHERE workbook_id = $1 AND workspace_id = $2 AND user_id = $3 AND lower(sheet_name) = lower($4)"
        )))
        .bind(workbook_id)
        .bind(ws)
        .bind(user)
        .bind(sheet_name.trim())
        .fetch_optional(&self.pool)
        .await
        .map_err(db)?
        .map(binding_from_row)
        .ok_or(AppError::NotFound)
    }
}

fn refuse(out: &mut PushBaseEditsResult, mut res: BaseCellEditResult, reason: &str) {
    res.status = "refused".into();
    res.reason = reason.to_string();
    out.refused += 1;
    out.results.push(res);
}

/// A query as the text `parse_base_spec` takes: JSON, or a string holding
/// YAML/JSON.
fn query_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// Copies the user's extra columns of `prev` into `new_cells`, re-packed to
/// start right after the bound columns.
fn preserve_extra_columns(
    prev: &Sheet,
    prev_columns: &[String],
    bound_set: &BTreeSet<String>,
    bound_count: usize,
    new_cells: &mut BTreeMap<String, Cell>,
) {
    let header_of = |c: i64| {
        prev.cells
            .get(&format_cell_ref(c, 1))
            .map(|cell| cell.raw.trim().to_lowercase())
            .unwrap_or_default()
    };
    let mut prev_bound_count = prev_columns.len() as i64;
    if prev_bound_count == 0 {
        // Infer previously bound columns from row-1 headers that are bound.
        for (r, cell) in &prev.cells {
            if let Some((c, row)) = parse_cell_ref(r)
                && row == 1
                && bound_set.contains(&cell.raw.trim().to_lowercase())
                && c > prev_bound_count
            {
                prev_bound_count = c;
            }
        }
    }

    let mut extra_cols = BTreeSet::new();
    for r in prev.cells.keys() {
        let Some((c, row)) = parse_cell_ref(r) else {
            continue;
        };
        if c > prev_bound_count {
            // Skip it if its row-1 header is bound now.
            let hdr = header_of(c);
            if !hdr.is_empty() && bound_set.contains(&hdr) {
                continue;
            }
            extra_cols.insert(c);
        } else if row == 1 {
            let hdr = header_of(c);
            if !hdr.is_empty() && !bound_set.contains(&hdr) {
                extra_cols.insert(c);
            }
        }
    }
    if extra_cols.is_empty() {
        return;
    }
    let col_map: BTreeMap<i64, i64> = extra_cols
        .iter()
        .enumerate()
        .map(|(idx, old)| (*old, bound_count as i64 + idx as i64 + 1))
        .collect();
    for (r, cell) in &prev.cells {
        let Some((c, row)) = parse_cell_ref(r) else {
            continue;
        };
        if let Some(new_col) = col_map.get(&c) {
            new_cells.insert(format_cell_ref(*new_col, row), cell.clone());
        }
    }
}

pub(super) fn build_bound_columns(explicit: &[String], res: &BaseQueryResult) -> Vec<String> {
    let mut seen: BTreeSet<String> = ["_page_path", "title"].map(String::from).into();
    let mut cols = vec!["_page_path".to_string(), "title".to_string()];
    let mut add = |key: &str| {
        let k = key.trim();
        if !k.is_empty() && seen.insert(k.to_lowercase()) {
            cols.push(k.to_string());
        }
    };
    if !explicit.is_empty() {
        for c in explicit {
            add(c);
        }
        return cols;
    }
    for c in res.columns.iter().filter(|c| !c.hidden) {
        add(&c.key);
    }
    for p in &res.discovered_properties {
        add(p);
    }
    cols
}

fn base_row_cell_raw(row: &BaseRow, col_key: &str) -> String {
    match col_key.to_lowercase().as_str() {
        "_page_path" => return row.path.clone(),
        "title" => return row.title.clone(),
        "folder" => return row.folder.clone(),
        "audience" => return row.audience.clone(),
        "summary" => return row.summary.clone(),
        "kind" => return row.kind.clone(),
        "tags" => return row.tags.join(", "),
        "word_count" => return row.word_count.to_string(),
        "updated_at" => return row.updated_at.format("%Y-%m-%d").to_string(),
        _ => {}
    }
    for source in [&row.computed, &row.properties] {
        if let Some(v) = source.get(col_key)
            && !v.is_null()
        {
            return format_any_as_cell_raw(v);
        }
    }
    String::new()
}

pub(super) fn format_any_as_cell_raw(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Bool(true) => "TRUE".into(),
        Value::Bool(false) => "FALSE".into(),
        Value::Number(n) => match (n.as_i64(), n.as_u64(), n.as_f64()) {
            (Some(i), _, _) => i.to_string(),
            (_, Some(u), _) => u.to_string(),
            (_, _, Some(f)) => format_float(f),
            _ => n.to_string(),
        },
        Value::Array(items) => items
            .iter()
            .map(|i| format_any_as_cell_raw(i).trim().to_string())
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(", "),
        other => other.to_string(),
    }
}

/// The column, row and canonical ref an edit addresses, if valid.
pub(super) fn resolve_edit_coord(
    ed: &BaseCellEdit,
    col_headers: &BTreeMap<i64, String>,
) -> Option<(i64, i64, String)> {
    if !ed.cell.trim().is_empty() {
        let (c, r) = parse_cell_ref(&ed.cell)?;
        return Some((c, r, format_cell_ref(c, r)));
    }
    if ed.row <= 0 || ed.column.trim().is_empty() {
        return None;
    }
    let col_key = ed.column.trim();
    // Match by header name first, then by column letter (e.g. "C").
    if let Some((c, _)) = col_headers
        .iter()
        .find(|(_, h)| h.to_lowercase() == col_key.to_lowercase())
    {
        return Some((*c, ed.row, format_cell_ref(*c, ed.row)));
    }
    let c = col_to_index(col_key)?;
    Some((c, ed.row, format_cell_ref(c, ed.row)))
}

/// Turns a cell's text into the property value it most likely means: bool,
/// integer, float, else the string itself.
pub(super) fn coerce_property_value(v: &Value) -> Value {
    let Value::String(s) = v else {
        return v.clone();
    };
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return Value::String(String::new());
    }
    if trimmed.eq_ignore_ascii_case("true") {
        return Value::Bool(true);
    }
    if trimmed.eq_ignore_ascii_case("false") {
        return Value::Bool(false);
    }
    if let Ok(i) = trimmed.parse::<i64>() {
        return Value::from(i);
    }
    if let Ok(f) = trimmed.parse::<f64>()
        && let Some(n) = serde_json::Number::from_f64(f)
    {
        return Value::Number(n);
    }
    Value::String(s.clone())
}
