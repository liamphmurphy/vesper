//! Helpers `server/internal/sheets` shares between its Go files
//! (`cleanColumnList`, `findEvaluatedSheet`, `resolveRangeBounds` from
//! `base_binding.go`, `normalizeAmountString` from `feeds.go`), kept here so
//! the files that port them don't depend on each other.

use std::collections::HashSet;

use vesper_core::error::AppError;

use super::formula_types::{EvaluatedSheet, EvaluatedWorkbook, parse_cell_ref};

/// Trims, drops blanks and drops case-insensitive duplicates, keeping order.
pub(crate) fn clean_column_list(cols: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(cols.len());
    for c in cols {
        let k = c.trim();
        if k.is_empty() {
            continue;
        }
        if seen.insert(k.to_lowercase()) {
            out.push(k.to_string());
        }
    }
    out
}

/// The named sheet (by name or id), or the first when `sheet_name` is blank.
pub(crate) fn find_evaluated_sheet<'a>(
    ev: &'a EvaluatedWorkbook,
    sheet_name: &str,
) -> Result<&'a EvaluatedSheet, AppError> {
    let Some(first) = ev.sheets.first() else {
        return Err(AppError::invalid("sheet", "workbook has no sheets"));
    };
    let name = sheet_name.trim();
    if name.is_empty() {
        return Ok(first);
    }
    let lower = name.to_lowercase();
    ev.sheets
        .iter()
        .find(|es| es.name.to_lowercase() == lower || es.id == name)
        .ok_or_else(|| AppError::invalid("sheet", format!("sheet {name:?} not found")))
}

/// 1-based `(c1, r1, c2, r2)` of an A1 range; the used bounds when blank
/// (all zero for an empty sheet).
pub(crate) fn resolve_range_bounds(
    es: &EvaluatedSheet,
    range_a1: &str,
) -> Result<(i64, i64, i64, i64), AppError> {
    let spec = range_a1.trim();
    if spec.is_empty() {
        if es.cells.is_empty() {
            return Ok((0, 0, 0, 0));
        }
        let (mut min_c, mut min_r) = (1i64 << 30, 1i64 << 30);
        let (mut max_c, mut max_r) = (0, 0);
        for r in es.cells.keys() {
            let Some((c, row)) = parse_cell_ref(r) else {
                continue;
            };
            min_c = min_c.min(c);
            min_r = min_r.min(row);
            max_c = max_c.max(c);
            max_r = max_r.max(row);
        }
        if max_c == 0 || max_r == 0 {
            return Ok((0, 0, 0, 0));
        }
        return Ok((min_c, min_r, max_c, max_r));
    }
    let bad = || AppError::invalid("range", format!("invalid A1 range {range_a1:?}"));
    let parts: Vec<&str> = spec.split(':').collect();
    match parts.as_slice() {
        [one] => {
            let (c, r) = parse_cell_ref(one).ok_or_else(bad)?;
            Ok((c, r, c, r))
        }
        [a, b] => {
            let (c1, r1) = parse_cell_ref(a).ok_or_else(bad)?;
            let (c2, r2) = parse_cell_ref(b).ok_or_else(bad)?;
            Ok((c1.min(c2), r1.min(r2), c1.max(c2), r1.max(r2)))
        }
        _ => Err(bad()),
    }
}

/// Normalizes a money string ("(12.50)", "$1,000", "5-", "+3") to a signed
/// two-decimal number; an unparsable string comes back unchanged.
pub(crate) fn normalize_amount_string(raw: &str) -> String {
    let mut s = raw.trim().to_string();
    if s.is_empty() {
        return String::new();
    }
    let mut neg = false;
    if s.starts_with('(') && s.ends_with(')') && s.len() >= 2 {
        neg = true;
        s = s[1..s.len() - 1].to_string();
    }
    if let Some(rest) = s.strip_suffix('-') {
        neg = true;
        s = rest.to_string();
    }
    let mut s = s.trim().replace(['$', ',', ' '], "");
    if let Some(rest) = s.strip_prefix('-') {
        neg = true;
        s = rest.to_string();
    } else if let Some(rest) = s.strip_prefix('+') {
        s = rest.to_string();
    }
    let Ok(mut f) = s.parse::<f64>() else {
        return raw.to_string();
    };
    if neg && f > 0.0 {
        f = -f;
    }
    format!("{f:.2}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn amounts_normalize_to_signed_two_decimals() {
        assert_eq!(normalize_amount_string("(12.5)"), "-12.50");
        assert_eq!(normalize_amount_string("$1,000"), "1000.00");
        assert_eq!(normalize_amount_string("5-"), "-5.00");
        assert_eq!(normalize_amount_string("+3"), "3.00");
        assert_eq!(normalize_amount_string("abc"), "abc");
        assert_eq!(normalize_amount_string("  "), "");
    }

    #[test]
    fn column_lists_dedupe_case_insensitively() {
        let cols = ["Date ", "date", "", "Amount"].map(String::from);
        assert_eq!(clean_column_list(&cols), vec!["Date", "Amount"]);
    }
}
