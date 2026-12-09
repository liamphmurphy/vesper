//! Port of `server/internal/sheets/formula_lookup.go`.
//!
//! Helpers shared by the built-in functions: number collection, value
//! comparison, criteria matching, IRR, and the lookup functions.

use super::formula_types::{
    ERR_NA, ERR_REF, ERR_VALUE, Val, err_val, num_val, parse_numeric_literal,
};

type FResult = Result<Val, &'static str>;

pub(crate) fn collect_numbers(
    vals: &[Val],
    ignore_errors_in_ranges: bool,
) -> Result<Vec<f64>, &'static str> {
    let mut out = Vec::new();
    for v in vals {
        match v {
            Val::Range(rows) => {
                for cell in rows.iter().flatten() {
                    match cell {
                        Val::Error(code) => {
                            if ignore_errors_in_ranges {
                                continue;
                            }
                            return Err(code);
                        }
                        Val::Number(n) => out.push(*n),
                        _ => {}
                    }
                }
            }
            Val::Error(code) => {
                if ignore_errors_in_ranges {
                    continue;
                }
                return Err(code);
            }
            Val::Empty => {}
            Val::Number(n) => out.push(*n),
            Val::Bool(b) => out.push(if *b { 1.0 } else { 0.0 }),
            Val::Str(s) => {
                if ignore_errors_in_ranges {
                    if let Some((n, _)) = parse_numeric_literal(s) {
                        out.push(n);
                    }
                    continue;
                }
                out.push(v.to_number()?);
            }
        }
    }
    Ok(out)
}

pub(crate) fn flatten_vals(v: &Val) -> Vec<Val> {
    match v {
        Val::Range(rows) => rows.iter().flatten().cloned().collect(),
        other => vec![other.clone()],
    }
}

pub(crate) fn compare_vals(a: &Val, b: &Val) -> i32 {
    // Empty coerced to 0 when compared with number, "" when compared with
    // string, false when compared with bool.
    let (mut a, mut b) = (a.clone(), b.clone());
    if matches!(a, Val::Empty) && matches!(b, Val::Empty) {
        return 0;
    }
    if matches!(a, Val::Empty) {
        a = match b {
            Val::Number(_) => Val::Number(0.0),
            Val::Str(_) => Val::Str(String::new()),
            Val::Bool(_) => Val::Bool(false),
            _ => a,
        };
    } else if matches!(b, Val::Empty) {
        b = match a {
            Val::Number(_) => Val::Number(0.0),
            Val::Str(_) => Val::Str(String::new()),
            Val::Bool(_) => Val::Bool(false),
            _ => b,
        };
    }
    match (&a, &b) {
        (Val::Number(x), Val::Number(y)) => {
            if (x - y).abs() < 1e-12 {
                0
            } else if x < y {
                -1
            } else {
                1
            }
        }
        (Val::Str(x), Val::Str(y)) => match x.to_lowercase().cmp(&y.to_lowercase()) {
            std::cmp::Ordering::Less => -1,
            std::cmp::Ordering::Greater => 1,
            std::cmp::Ordering::Equal => 0,
        },
        (Val::Bool(x), Val::Bool(y)) => match (x, y) {
            (x, y) if x == y => 0,
            (false, true) => -1,
            _ => 1,
        },
        _ => {
            // Cross-type order: number < string < bool (Excel convention)
            let rank = |v: &Val| match v {
                Val::Number(_) => 1,
                Val::Str(_) => 2,
                Val::Bool(_) => 3,
                _ => 0,
            };
            rank(&a).cmp(&rank(&b)) as i32
        }
    }
}

pub(crate) fn matches_criteria(cell: &Val, crit: &Val) -> bool {
    if cell.is_error() {
        return false;
    }
    if let Val::Str(s) = crit {
        let (op, rhs) = if let Some(r) = s.strip_prefix(">=") {
            (">=", r)
        } else if let Some(r) = s.strip_prefix("<=") {
            ("<=", r)
        } else if let Some(r) = s.strip_prefix("<>") {
            ("<>", r)
        } else if let Some(r) = s.strip_prefix("!=") {
            ("<>", r)
        } else if let Some(r) = s.strip_prefix('>') {
            (">", r)
        } else if let Some(r) = s.strip_prefix('<') {
            ("<", r)
        } else if let Some(r) = s.strip_prefix('=') {
            ("=", r)
        } else {
            ("", "")
        };
        if !op.is_empty() {
            let target = if rhs.is_empty() {
                Val::Empty
            } else if let Some((n, _)) = parse_numeric_literal(rhs) {
                num_val(n)
            } else if rhs.eq_ignore_ascii_case("TRUE") {
                Val::Bool(true)
            } else if rhs.eq_ignore_ascii_case("FALSE") {
                Val::Bool(false)
            } else {
                Val::Str(rhs.to_string())
            };
            // For numeric inequality operators, non-numeric cells don't match
            if matches!(op, ">" | ">=" | "<" | "<=")
                && matches!(target, Val::Number(_))
                && !matches!(cell, Val::Number(_))
            {
                return false;
            }
            if op == "=" && matches!(target, Val::Str(_)) && rhs.contains(['*', '?']) {
                let cs = cell.to_str().unwrap_or_default();
                return wildcard_match(&cs.to_lowercase(), &rhs.to_lowercase());
            }
            let cmp = compare_vals(cell, &target);
            return match op {
                "=" => cmp == 0,
                "<>" => cmp != 0,
                ">" => cmp > 0,
                ">=" => cmp >= 0,
                "<" => cmp < 0,
                _ => cmp <= 0,
            };
        }
        if s.contains(['*', '?']) {
            let Val::Str(cs) = cell else {
                return false;
            };
            return wildcard_match(&cs.to_lowercase(), &s.to_lowercase());
        }
    }
    compare_vals(cell, crit) == 0
}

pub(crate) fn wildcard_match(text: &str, pattern: &str) -> bool {
    let tr: Vec<char> = text.chars().collect();
    let pr: Vec<char> = pattern.chars().collect();
    let (mut ti, mut pi) = (0, 0);
    let mut star_idx: Option<usize> = None;
    let mut match_idx = 0;
    while ti < tr.len() {
        if pi < pr.len() && (pr[pi] == '?' || pr[pi] == tr[ti]) {
            ti += 1;
            pi += 1;
        } else if pi < pr.len() && pr[pi] == '*' {
            star_idx = Some(pi);
            match_idx = ti;
            pi += 1;
        } else if let Some(s) = star_idx {
            pi = s + 1;
            match_idx += 1;
            ti = match_idx;
        } else {
            return false;
        }
    }
    while pi < pr.len() && pr[pi] == '*' {
        pi += 1;
    }
    pi == pr.len()
}

pub(crate) fn compute_irr(cfs: &[f64], guess: f64) -> Option<f64> {
    if cfs.len() < 2 {
        return None;
    }
    let has_pos = cfs.iter().any(|c| *c > 0.0);
    let has_neg = cfs.iter().any(|c| *c < 0.0);
    if !has_pos || !has_neg {
        return None;
    }
    let npv_at = |r: f64| -> (f64, f64) {
        let (mut f, mut df) = (0.0, 0.0);
        for (i, cf) in cfs.iter().enumerate() {
            let t = i as f64;
            let denom = (1.0 + r).powf(t);
            f += cf / denom;
            if i > 0 {
                df -= t * cf / (denom * (1.0 + r));
            }
        }
        (f, df)
    };
    // Newton-Raphson
    let mut r = guess;
    if r <= -0.9999 {
        r = 0.1;
    }
    for _ in 0..100 {
        let (f, df) = npv_at(r);
        if f.abs() < 1e-10 {
            return Some(r);
        }
        if df.abs() < 1e-14 {
            break;
        }
        let next = r - f / df;
        if !next.is_finite() || next <= -1.0 {
            break;
        }
        if (next - r).abs() < 1e-10 {
            return Some(next);
        }
        r = next;
    }
    // Fallback bisection on [-0.99, 10.0]
    let (mut lo, mut hi) = (-0.99, 10.0);
    let mut flo = npv_at(lo).0;
    let fhi = npv_at(hi).0;
    if flo * fhi > 0.0 {
        return None;
    }
    for _ in 0..200 {
        let mid = (lo + hi) / 2.0;
        let fmid = npv_at(mid).0;
        if fmid.abs() < 1e-10 || (hi - lo) < 1e-10 {
            return Some(mid);
        }
        if flo * fmid <= 0.0 {
            hi = mid;
        } else {
            lo = mid;
            flo = fmid;
        }
    }
    Some((lo + hi) / 2.0)
}

pub(crate) fn eval_vlookup(vals: &[Val]) -> FResult {
    if vals.len() < 3 || vals.len() > 4 {
        return Ok(err_val(ERR_VALUE));
    }
    let lookup = &vals[0];
    if lookup.is_error() {
        return Ok(lookup.clone());
    }
    let table = &vals[1];
    if table.is_error() {
        return Ok(table.clone());
    }
    let Val::Range(rows) = table else {
        return Ok(err_val(ERR_VALUE));
    };
    if rows.is_empty() {
        return Ok(err_val(ERR_VALUE));
    }
    let col_idx = vals[2].to_number()? as i64;
    if col_idx < 1 {
        return Ok(err_val(ERR_VALUE));
    }
    let col_idx = col_idx as usize;
    if col_idx > rows[0].len() {
        return Ok(err_val(ERR_REF));
    }
    let approx = if vals.len() == 4 {
        vals[3].to_bool()?
    } else {
        true
    };
    if !approx {
        for row in rows {
            if compare_vals(&row[0], lookup) == 0 {
                return Ok(row[col_idx - 1].clone());
            }
        }
        return Ok(err_val(ERR_NA));
    }
    let mut best: Option<usize> = None;
    for (i, row) in rows.iter().enumerate() {
        let cmp = compare_vals(&row[0], lookup);
        if cmp == 0 {
            return Ok(row[col_idx - 1].clone());
        }
        if cmp < 0 {
            best = Some(i);
        } else {
            break;
        }
    }
    match best {
        Some(i) => Ok(rows[i][col_idx - 1].clone()),
        None => Ok(err_val(ERR_NA)),
    }
}

pub(crate) fn eval_xlookup(vals: &[Val]) -> FResult {
    if vals.len() < 3 || vals.len() > 6 {
        return Ok(err_val(ERR_VALUE));
    }
    for v in &vals[..3] {
        if v.is_error() {
            return Ok(v.clone());
        }
    }
    let lookup = &vals[0];
    let lookup_arr = flatten_vals(&vals[1]);
    let return_arr = flatten_vals(&vals[2]);
    if lookup_arr.len() != return_arr.len() || lookup_arr.is_empty() {
        return Ok(err_val(ERR_VALUE));
    }
    let fallback = if vals.len() >= 4 {
        vals[3].clone()
    } else {
        err_val(ERR_NA)
    };
    let match_mode = if vals.len() >= 5 {
        vals[4].to_number()? as i64
    } else {
        0
    };
    let search_mode = if vals.len() >= 6 {
        vals[5].to_number()? as i64
    } else {
        1
    };
    let n = lookup_arr.len();
    let indices: Vec<usize> = if search_mode == -1 {
        (0..n).rev().collect()
    } else {
        (0..n).collect()
    };
    match match_mode {
        0 => {
            for &idx in &indices {
                if compare_vals(&lookup_arr[idx], lookup) == 0 {
                    return Ok(return_arr[idx].clone());
                }
            }
        }
        2 => {
            let pat = lookup.to_str().unwrap_or_default().to_lowercase();
            for &idx in &indices {
                let s = lookup_arr[idx].to_str().unwrap_or_default();
                if wildcard_match(&s.to_lowercase(), &pat) {
                    return Ok(return_arr[idx].clone());
                }
            }
        }
        -1 => {
            let mut best: Option<usize> = None;
            for &idx in &indices {
                let cmp = compare_vals(&lookup_arr[idx], lookup);
                if cmp == 0 {
                    return Ok(return_arr[idx].clone());
                }
                if cmp < 0
                    && best.is_none_or(|b| compare_vals(&lookup_arr[idx], &lookup_arr[b]) > 0)
                {
                    best = Some(idx);
                }
            }
            if let Some(b) = best {
                return Ok(return_arr[b].clone());
            }
        }
        1 => {
            let mut best: Option<usize> = None;
            for &idx in &indices {
                let cmp = compare_vals(&lookup_arr[idx], lookup);
                if cmp == 0 {
                    return Ok(return_arr[idx].clone());
                }
                if cmp > 0
                    && best.is_none_or(|b| compare_vals(&lookup_arr[idx], &lookup_arr[b]) < 0)
                {
                    best = Some(idx);
                }
            }
            if let Some(b) = best {
                return Ok(return_arr[b].clone());
            }
        }
        _ => return Ok(err_val(ERR_VALUE)),
    }
    Ok(fallback)
}

pub(crate) fn eval_index(vals: &[Val]) -> FResult {
    if vals.len() < 2 || vals.len() > 3 {
        return Ok(err_val(ERR_VALUE));
    }
    let arr = &vals[0];
    if arr.is_error() {
        return Ok(arr.clone());
    }
    let Val::Range(rows) = arr else {
        return Ok(err_val(ERR_VALUE));
    };
    if rows.is_empty() {
        return Ok(err_val(ERR_VALUE));
    }
    let mut row_num = vals[1].to_number()? as i64;
    let mut col_num = 1;
    if vals.len() == 3 {
        col_num = vals[2].to_number()? as i64;
    } else if rows.len() == 1 && rows[0].len() > 1 {
        // 1D horizontal range: INDEX(A1:E1, 3) -> col 3, row 1
        col_num = row_num;
        row_num = 1;
    }
    if row_num < 1 || row_num as usize > rows.len() {
        return Ok(err_val(ERR_REF));
    }
    let row = &rows[row_num as usize - 1];
    if col_num < 1 || col_num as usize > row.len() {
        return Ok(err_val(ERR_REF));
    }
    Ok(row[col_num as usize - 1].clone())
}

pub(crate) fn eval_match(vals: &[Val]) -> FResult {
    if vals.len() < 2 || vals.len() > 3 {
        return Ok(err_val(ERR_VALUE));
    }
    let lookup = &vals[0];
    if lookup.is_error() {
        return Ok(lookup.clone());
    }
    if vals[1].is_error() {
        return Ok(vals[1].clone());
    }
    let arr = flatten_vals(&vals[1]);
    let match_type = if vals.len() == 3 {
        vals[2].to_number()? as i64
    } else {
        1
    };
    match match_type {
        0 => {
            if let Val::Str(l) = lookup
                && l.contains(['*', '?'])
            {
                let pat = l.to_lowercase();
                for (i, item) in arr.iter().enumerate() {
                    if let Val::Str(s) = item
                        && wildcard_match(&s.to_lowercase(), &pat)
                    {
                        return Ok(num_val((i + 1) as f64));
                    }
                }
                return Ok(err_val(ERR_NA));
            }
            for (i, item) in arr.iter().enumerate() {
                if compare_vals(item, lookup) == 0 {
                    return Ok(num_val((i + 1) as f64));
                }
            }
            Ok(err_val(ERR_NA))
        }
        1 | -1 => {
            let mut best: Option<usize> = None;
            for (i, item) in arr.iter().enumerate() {
                let cmp = compare_vals(item, lookup);
                if cmp == 0 {
                    return Ok(num_val((i + 1) as f64));
                }
                let keep = if match_type == 1 { cmp < 0 } else { cmp > 0 };
                if keep {
                    best = Some(i);
                } else {
                    break;
                }
            }
            match best {
                Some(b) => Ok(num_val((b + 1) as f64)),
                None => Ok(err_val(ERR_NA)),
            }
        }
        _ => Ok(err_val(ERR_VALUE)),
    }
}
