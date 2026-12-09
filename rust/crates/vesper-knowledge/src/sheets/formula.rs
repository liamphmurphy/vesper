//! Port of `server/internal/sheets/formula.go`.
//!
//! The workbook evaluator: lazy per-cell evaluation with a cache and cycle
//! detection.

use std::collections::{BTreeMap, HashMap};

use chrono::{DateTime, Utc};

use super::formula_format::format_value;
use super::formula_parser::parse_formula;
use super::formula_types::{
    Cell, ERR_CIRC, ERR_REF, ERR_VALUE, EvaluatedCell, EvaluatedSheet, EvaluatedWorkbook, Sheet,
    Val, err_val, normalize_cell_ref, num_val, parse_cell_ref, parse_numeric_literal, str_val,
};

/// How many cells may be mid-evaluation at once (a chain of formulas that
/// each reference the next). Go recurses on a growable stack; here the thread
/// stack bounds it, so a longer chain evaluates to `#VALUE!`.
const MAX_CELL_DEPTH: usize = 400;

#[derive(Clone, Copy, PartialEq, Eq)]
enum EvalState {
    Visiting,
    Done,
}

type CellKey = (String, String);

pub(crate) struct Evaluator {
    sheets_by_name: HashMap<String, Sheet>,
    state: HashMap<CellKey, EvalState>,
    cache: HashMap<CellKey, Val>,
    /// e.g. "percent", "currency:$" for raw literals.
    implied_kind: HashMap<CellKey, &'static str>,
    depth: usize,
    pub(crate) now: fn() -> DateTime<Utc>,
}

impl Evaluator {
    pub(crate) fn new(sheets: &[Sheet]) -> Self {
        let mut sheets_by_name = HashMap::with_capacity(sheets.len());
        for s in sheets {
            let cells: BTreeMap<String, Cell> = s
                .cells
                .iter()
                .filter_map(|(k, c)| normalize_cell_ref(k).map(|nk| (nk, c.clone())))
                .collect();
            let mut ns = s.clone();
            ns.cells = cells;
            sheets_by_name.insert(s.name.to_lowercase(), ns);
        }
        Self {
            sheets_by_name,
            state: HashMap::new(),
            cache: HashMap::new(),
            implied_kind: HashMap::new(),
            depth: 0,
            now: Utc::now,
        }
    }

    pub(crate) fn has_sheet(&self, name: &str) -> bool {
        self.sheets_by_name.contains_key(&name.to_lowercase())
    }

    pub(crate) fn eval_cell(&mut self, sheet_name: &str, reference: &str) -> Val {
        let Some(norm_ref) = normalize_cell_ref(reference) else {
            return err_val(ERR_REF);
        };
        let Some(sheet) = self.sheets_by_name.get(&sheet_name.to_lowercase()) else {
            return err_val(ERR_REF);
        };
        let key = (sheet.name.to_lowercase(), norm_ref.clone());
        match self.state.get(&key) {
            Some(EvalState::Done) => return self.cache.get(&key).cloned().unwrap_or_default(),
            Some(EvalState::Visiting) => return err_val(ERR_CIRC),
            None => {}
        }
        let sheet_display = sheet.name.clone();
        let cell = match sheet.cells.get(&norm_ref) {
            Some(c) if !c.raw.is_empty() => c.clone(),
            _ => {
                self.state.insert(key.clone(), EvalState::Done);
                self.cache.insert(key, Val::Empty);
                return Val::Empty;
            }
        };
        if self.depth >= MAX_CELL_DEPTH {
            return err_val(ERR_VALUE);
        }
        self.state.insert(key.clone(), EvalState::Visiting);
        self.depth += 1;
        let v = self.eval_raw(&sheet_display, &key, &cell);
        self.depth -= 1;
        self.state.insert(key.clone(), EvalState::Done);
        self.cache.insert(key, v.clone());
        v
    }

    fn eval_raw(&mut self, sheet_name: &str, key: &CellKey, cell: &Cell) -> Val {
        let raw = cell.raw.as_str();
        if raw.is_empty() {
            return Val::Empty;
        }
        if let Some(formula) = raw.strip_prefix('=') {
            let ast = match parse_formula(formula.trim()) {
                Ok(a) => a,
                Err(code) => return err_val(code),
            };
            return match ast.eval(self, sheet_name) {
                Val::Range(rows) => {
                    if rows.len() == 1 && rows[0].len() == 1 {
                        rows[0][0].clone()
                    } else {
                        err_val(ERR_VALUE)
                    }
                }
                v => v,
            };
        }
        if let Some(rest) = raw.strip_prefix('\'') {
            return str_val(rest);
        }
        if cell.format.as_ref().is_some_and(|f| f.kind == "text") {
            return str_val(raw);
        }
        match raw.trim().to_uppercase().as_str() {
            "TRUE" => return Val::Bool(true),
            "FALSE" => return Val::Bool(false),
            _ => {}
        }
        if let Some((n, implied)) = parse_numeric_literal(raw) {
            if !implied.is_empty() {
                self.implied_kind.insert(key.clone(), implied);
            }
            return num_val(n);
        }
        str_val(raw)
    }

    fn to_evaluated_cell(
        &self,
        sheet_name: &str,
        reference: &str,
        cell: &Cell,
        v: &Val,
    ) -> EvaluatedCell {
        let mut ec = EvaluatedCell {
            raw: cell.raw.clone(),
            value: serde_json::Value::Null,
            display: String::new(),
            error: String::new(),
            format: cell.format.clone(),
        };
        if let Val::Error(code) = v {
            ec.error = (*code).to_string();
            ec.display = (*code).to_string();
            return ec;
        }
        ec.value = v.to_any();
        let mut fmt_spec = cell.format.clone();
        if fmt_spec
            .as_ref()
            .is_none_or(|f| f.kind.is_empty() || f.kind == "auto")
        {
            let key = (sheet_name.to_lowercase(), reference.to_string());
            if let Some(implied) = self.implied_kind.get(&key) {
                let mut cp = fmt_spec.clone().unwrap_or_default();
                if *implied == "percent" {
                    cp.kind = "percent".into();
                    fmt_spec = Some(cp);
                } else if let Some(sym) = implied.strip_prefix("currency:") {
                    cp.kind = "currency".into();
                    cp.currency = sym.to_string();
                    fmt_spec = Some(cp);
                }
            }
        }
        ec.display = format_value(&ec.value, fmt_spec.as_ref());
        ec
    }
}

/// Evaluates every cell in every sheet deterministically.
pub fn evaluate_workbook(sheets: &[Sheet]) -> EvaluatedWorkbook {
    let mut ev = Evaluator::new(sheets);
    let mut out = EvaluatedWorkbook {
        sheets: Vec::with_capacity(sheets.len()),
    };
    for s in sheets {
        let mut es = EvaluatedSheet {
            id: s.id.clone(),
            name: s.name.clone(),
            cells: BTreeMap::new(),
            column_widths: s.column_widths.clone(),
            frozen_rows: s.frozen_rows,
            frozen_cols: s.frozen_cols,
            row_count: 0,
            col_count: 0,
        };
        let mut refs: Vec<String> = s
            .cells
            .keys()
            .filter_map(|k| normalize_cell_ref(k))
            .collect();
        refs.sort();
        let (mut max_r, mut max_c) = (0, 0);
        let sheet_data = ev.sheets_by_name.get(&s.name.to_lowercase()).cloned();
        for r in &refs {
            let Some(cell) = sheet_data.as_ref().and_then(|d| d.cells.get(r)).cloned() else {
                continue;
            };
            if cell.raw.is_empty() && cell.format.is_none() {
                continue;
            }
            if let Some((c, row)) = parse_cell_ref(r) {
                max_r = max_r.max(row);
                max_c = max_c.max(c);
            }
            let v = ev.eval_cell(&s.name, r);
            let evaluated = ev.to_evaluated_cell(&s.name, r, &cell, &v);
            es.cells.insert(r.clone(), evaluated);
        }
        es.row_count = max_r;
        es.col_count = max_c;
        out.sheets.push(es);
    }
    out
}

/// Evaluates an ad-hoc formula string in the context of a workbook and sheet.
pub fn evaluate_formula(sheets: &[Sheet], sheet_name: &str, formula: &str) -> EvaluatedCell {
    let mut ev = Evaluator::new(sheets);
    let sheet_name = if sheet_name.is_empty() {
        sheets.first().map_or("", |s| s.name.as_str())
    } else {
        sheet_name
    };
    let raw = if formula.trim().starts_with('=') {
        formula.to_string()
    } else {
        format!("={formula}")
    };
    let cell = Cell { raw, format: None };
    let key = (sheet_name.to_lowercase(), "__eval__".to_string());
    let v = ev.eval_raw(sheet_name, &key, &cell);
    ev.to_evaluated_cell(sheet_name, "__eval__", &cell, &v)
}
