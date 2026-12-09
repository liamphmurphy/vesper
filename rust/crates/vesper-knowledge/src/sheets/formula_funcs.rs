//! Port of `server/internal/sheets/formula_funcs.go`.
//!
//! The built-in worksheet functions.

use super::formula::Evaluator;
use super::formula_format::format_text_pattern;
use super::formula_lookup::{
    collect_numbers, compute_irr, eval_index, eval_match, eval_vlookup, eval_xlookup, flatten_vals,
    matches_criteria,
};
use super::formula_parser::Expr;
use super::formula_types::{
    ERR_DIV_ZERO, ERR_NA, ERR_NAME, ERR_NUM, ERR_VALUE, Val, err_val, num_val, str_val,
};

type FResult = Result<Val, &'static str>;

/// Evaluates a built-in function call. An `Err` is the error code the call
/// evaluates to.
pub(crate) fn eval_func(ev: &mut Evaluator, sheet_name: &str, name: &str, args: &[Expr]) -> Val {
    match eval_func_inner(ev, sheet_name, name, args) {
        Ok(v) => v,
        Err(code) => err_val(code),
    }
}

fn eval_func_inner(ev: &mut Evaluator, sheet_name: &str, name: &str, args: &[Expr]) -> FResult {
    // Lazy / short-circuiting functions first.
    match name {
        "IF" => {
            if args.len() < 2 || args.len() > 3 {
                return Err(ERR_VALUE);
            }
            let cv = args[0].eval(ev, sheet_name);
            if let Val::Error(c) = cv {
                return Err(c);
            }
            if cv.to_bool()? {
                return Ok(args[1].eval(ev, sheet_name));
            }
            if args.len() == 3 {
                return Ok(args[2].eval(ev, sheet_name));
            }
            return Ok(Val::Bool(false));
        }
        "IFS" => {
            if args.len() < 2 || !args.len().is_multiple_of(2) {
                return Err(ERR_VALUE);
            }
            for pair in args.chunks(2) {
                let cv = pair[0].eval(ev, sheet_name);
                if let Val::Error(c) = cv {
                    return Err(c);
                }
                if cv.to_bool()? {
                    return Ok(pair[1].eval(ev, sheet_name));
                }
            }
            return Err(ERR_NA);
        }
        "IFERROR" => {
            if args.len() != 2 {
                return Err(ERR_VALUE);
            }
            let v = args[0].eval(ev, sheet_name);
            if v.is_error() {
                return Ok(args[1].eval(ev, sheet_name));
            }
            return Ok(v);
        }
        _ => {}
    }

    // Eagerly evaluate all arguments for remaining functions.
    let vals: Vec<Val> = args.iter().map(|a| a.eval(ev, sheet_name)).collect();

    match name {
        // --- Aggregation & Statistics ---
        "SUM" => Ok(num_val(collect_numbers(&vals, false)?.iter().sum())),
        "AVERAGE" | "AVG" => {
            let nums = collect_numbers(&vals, false)?;
            if nums.is_empty() {
                return Err(ERR_DIV_ZERO);
            }
            Ok(num_val(nums.iter().sum::<f64>() / nums.len() as f64))
        }
        "MIN" => {
            let nums = collect_numbers(&vals, false)?;
            Ok(num_val(
                nums.iter().copied().reduce(f64::min).unwrap_or(0.0),
            ))
        }
        "MAX" => {
            let nums = collect_numbers(&vals, false)?;
            Ok(num_val(
                nums.iter().copied().reduce(f64::max).unwrap_or(0.0),
            ))
        }
        "COUNT" => Ok(num_val(collect_numbers(&vals, true)?.len() as f64)),
        "COUNTA" => {
            let count = vals
                .iter()
                .map(|v| match v {
                    Val::Range(rows) => rows
                        .iter()
                        .flatten()
                        .filter(|c| !matches!(c, Val::Empty))
                        .count(),
                    Val::Empty => 0,
                    _ => 1,
                })
                .sum::<usize>();
            Ok(num_val(count as f64))
        }
        "COUNTIF" => {
            if vals.len() != 2 {
                return Err(ERR_VALUE);
            }
            for v in &vals {
                if let Val::Error(c) = v {
                    return Err(c);
                }
            }
            let crit = &vals[1];
            let count = flatten_vals(&vals[0])
                .iter()
                .filter(|cell| matches_criteria(cell, crit))
                .count();
            Ok(num_val(count as f64))
        }
        "SUMIF" => {
            if vals.len() < 2 || vals.len() > 3 {
                return Err(ERR_VALUE);
            }
            for v in &vals {
                if let Val::Error(c) = v {
                    return Err(c);
                }
            }
            let crit_cells = flatten_vals(&vals[0]);
            let sum_cells = if vals.len() == 3 {
                flatten_vals(&vals[2])
            } else {
                crit_cells.clone()
            };
            let crit = &vals[1];
            let mut total = 0.0;
            for (i, cell) in crit_cells.iter().enumerate() {
                let Some(sc) = sum_cells.get(i) else {
                    break;
                };
                if matches_criteria(cell, crit) {
                    match sc {
                        Val::Error(c) => return Err(c),
                        Val::Number(n) => total += n,
                        _ => {}
                    }
                }
            }
            Ok(num_val(total))
        }
        "MEDIAN" => {
            let mut nums = collect_numbers(&vals, false)?;
            if nums.is_empty() {
                return Err(ERR_NUM);
            }
            nums.sort_by(f64::total_cmp);
            let mid = nums.len() / 2;
            if nums.len() % 2 == 1 {
                Ok(num_val(nums[mid]))
            } else {
                Ok(num_val((nums[mid - 1] + nums[mid]) / 2.0))
            }
        }
        "STDEV" => {
            let nums = collect_numbers(&vals, false)?;
            if nums.len() < 2 {
                return Err(ERR_DIV_ZERO);
            }
            let mean = nums.iter().sum::<f64>() / nums.len() as f64;
            let sq: f64 = nums.iter().map(|n| (n - mean) * (n - mean)).sum();
            Ok(num_val((sq / (nums.len() - 1) as f64).sqrt()))
        }

        // --- Logic ---
        "AND" => logic_fold(&vals, true),
        "OR" => logic_fold(&vals, false),
        "NOT" => {
            if vals.len() != 1 {
                return Err(ERR_VALUE);
            }
            Ok(Val::Bool(!vals[0].to_bool()?))
        }

        // --- Math ---
        "ROUND" => {
            if vals.is_empty() || vals.len() > 2 {
                return Err(ERR_VALUE);
            }
            let n = vals[0].to_number()?;
            let digits = if vals.len() == 2 {
                vals[1].to_number()?
            } else {
                0.0
            };
            let pow = 10f64.powf(digits.trunc());
            Ok(num_val((n * pow).round() / pow))
        }
        "FLOOR" | "CEIL" | "CEILING" => {
            if vals.is_empty() || vals.len() > 2 {
                return Err(ERR_VALUE);
            }
            let n = vals[0].to_number()?;
            let mut sig = 1.0;
            if vals.len() == 2 {
                sig = vals[1].to_number()?;
                if sig == 0.0 {
                    return Ok(num_val(0.0));
                }
            }
            if name == "FLOOR" {
                Ok(num_val((n / sig).floor() * sig))
            } else {
                Ok(num_val((n / sig).ceil() * sig))
            }
        }
        "ABS" => {
            if vals.len() != 1 {
                return Err(ERR_VALUE);
            }
            Ok(num_val(vals[0].to_number()?.abs()))
        }
        "SQRT" => {
            if vals.len() != 1 {
                return Err(ERR_VALUE);
            }
            let n = vals[0].to_number()?;
            if n < 0.0 {
                return Err(ERR_NUM);
            }
            Ok(num_val(n.sqrt()))
        }
        "POW" | "POWER" => {
            if vals.len() != 2 {
                return Err(ERR_VALUE);
            }
            let res = vals[0].to_number()?.powf(vals[1].to_number()?);
            if !res.is_finite() {
                return Err(ERR_NUM);
            }
            Ok(num_val(res))
        }
        "MOD" => {
            if vals.len() != 2 {
                return Err(ERR_VALUE);
            }
            let n = vals[0].to_number()?;
            let d = vals[1].to_number()?;
            if d == 0.0 {
                return Err(ERR_DIV_ZERO);
            }
            // Excel MOD(n, d) = n - d * floor(n/d)
            Ok(num_val(n - d * (n / d).floor()))
        }

        // --- Financial ---
        "NPV" => {
            if vals.len() < 2 {
                return Err(ERR_VALUE);
            }
            let rate = vals[0].to_number()?;
            if rate == -1.0 {
                return Err(ERR_DIV_ZERO);
            }
            let cfs = collect_numbers(&vals[1..], false)?;
            let npv: f64 = cfs
                .iter()
                .enumerate()
                .map(|(i, cf)| cf / (1.0 + rate).powf((i + 1) as f64))
                .sum();
            Ok(num_val(npv))
        }
        "PMT" => {
            if vals.len() < 3 || vals.len() > 5 {
                return Err(ERR_VALUE);
            }
            let rate = vals[0].to_number()?;
            let nper = vals[1].to_number()?;
            let pv = vals[2].to_number()?;
            let fv = opt_num(&vals, 3)?;
            let pay_type = opt_num(&vals, 4)?;
            if nper == 0.0 {
                return Err(ERR_DIV_ZERO);
            }
            if rate == 0.0 {
                return Ok(num_val(-(pv + fv) / nper));
            }
            let pvif = (1.0 + rate).powf(nper);
            let mut pmt = rate / (pvif - 1.0) * -(pv * pvif + fv);
            if pay_type != 0.0 {
                pmt /= 1.0 + rate;
            }
            Ok(num_val(pmt))
        }
        "FV" => {
            if vals.len() < 3 || vals.len() > 5 {
                return Err(ERR_VALUE);
            }
            let rate = vals[0].to_number()?;
            let nper = vals[1].to_number()?;
            let pmt = vals[2].to_number()?;
            let pv = opt_num(&vals, 3)?;
            let pay_type = opt_num(&vals, 4)?;
            if rate == 0.0 {
                return Ok(num_val(-(pv + pmt * nper)));
            }
            let pvif = (1.0 + rate).powf(nper);
            let t = if pay_type != 0.0 { 1.0 } else { 0.0 };
            Ok(num_val(
                -(pv * pvif + pmt * (1.0 + rate * t) * (pvif - 1.0) / rate),
            ))
        }
        "PV" => {
            if vals.len() < 3 || vals.len() > 5 {
                return Err(ERR_VALUE);
            }
            let rate = vals[0].to_number()?;
            let nper = vals[1].to_number()?;
            let pmt = vals[2].to_number()?;
            let fv = opt_num(&vals, 3)?;
            let pay_type = opt_num(&vals, 4)?;
            if rate == 0.0 {
                return Ok(num_val(-(fv + pmt * nper)));
            }
            let pvif = (1.0 + rate).powf(nper);
            let t = if pay_type != 0.0 { 1.0 } else { 0.0 };
            Ok(num_val(
                -(fv + pmt * (1.0 + rate * t) * (pvif - 1.0) / rate) / pvif,
            ))
        }
        "IRR" => {
            if vals.is_empty() || vals.len() > 2 {
                return Err(ERR_VALUE);
            }
            let cfs = collect_numbers(&vals[..1], false)?;
            let guess = if vals.len() == 2 {
                vals[1].to_number()?
            } else {
                0.1
            };
            match compute_irr(&cfs, guess) {
                Some(rate) => Ok(num_val(rate)),
                None => Err(ERR_NUM),
            }
        }

        // --- Lookup ---
        "VLOOKUP" => eval_vlookup(&vals),
        "XLOOKUP" => eval_xlookup(&vals),
        "INDEX" => eval_index(&vals),
        "MATCH" => eval_match(&vals),

        // --- Text ---
        "CONCAT" | "CONCATENATE" => {
            let mut b = String::new();
            for v in &vals {
                match v {
                    Val::Range(rows) => {
                        for cell in rows.iter().flatten() {
                            b.push_str(&cell.to_str()?);
                        }
                    }
                    other => b.push_str(&other.to_str()?),
                }
            }
            Ok(str_val(b))
        }
        "LEN" => {
            if vals.len() != 1 {
                return Err(ERR_VALUE);
            }
            Ok(num_val(vals[0].to_str()?.chars().count() as f64))
        }
        "LOWER" => {
            if vals.len() != 1 {
                return Err(ERR_VALUE);
            }
            Ok(str_val(vals[0].to_str()?.to_lowercase()))
        }
        "UPPER" => {
            if vals.len() != 1 {
                return Err(ERR_VALUE);
            }
            Ok(str_val(vals[0].to_str()?.to_uppercase()))
        }
        "TRIM" => {
            if vals.len() != 1 {
                return Err(ERR_VALUE);
            }
            let s = vals[0].to_str()?;
            Ok(str_val(s.split_whitespace().collect::<Vec<_>>().join(" ")))
        }
        "LEFT" | "RIGHT" => {
            if vals.is_empty() || vals.len() > 2 {
                return Err(ERR_VALUE);
            }
            let s = vals[0].to_str()?;
            let n = if vals.len() == 2 {
                vals[1].to_number()? as i64
            } else {
                1
            };
            if n < 0 {
                return Err(ERR_VALUE);
            }
            let runes: Vec<char> = s.chars().collect();
            let n = (n as usize).min(runes.len());
            let slice = if name == "LEFT" {
                &runes[..n]
            } else {
                &runes[runes.len() - n..]
            };
            Ok(str_val(slice.iter().collect::<String>()))
        }
        "MID" => {
            if vals.len() != 3 {
                return Err(ERR_VALUE);
            }
            let s = vals[0].to_str()?;
            let start = vals[1].to_number()? as i64;
            let count = vals[2].to_number()? as i64;
            if start < 1 || count < 0 {
                return Err(ERR_VALUE);
            }
            let runes: Vec<char> = s.chars().collect();
            let idx = (start - 1) as usize;
            if idx >= runes.len() {
                return Ok(str_val(""));
            }
            let end = idx.saturating_add(count as usize).min(runes.len());
            Ok(str_val(runes[idx..end].iter().collect::<String>()))
        }
        "TEXT" => {
            if vals.len() != 2 {
                return Err(ERR_VALUE);
            }
            if let Val::Error(c) = vals[0] {
                return Err(c);
            }
            let pattern = vals[1].to_str()?;
            Ok(str_val(format_text_pattern(&vals[0], &pattern)))
        }

        // --- Date / Time ---
        "TODAY" => {
            if !vals.is_empty() {
                return Err(ERR_VALUE);
            }
            Ok(str_val((ev.now)().format("%Y-%m-%d").to_string()))
        }
        "NOW" => {
            if !vals.is_empty() {
                return Err(ERR_VALUE);
            }
            Ok(str_val((ev.now)().format("%Y-%m-%d %H:%M:%S").to_string()))
        }
        _ => Err(ERR_NAME),
    }
}

/// An optional numeric argument at `i`, 0 when absent.
fn opt_num(vals: &[Val], i: usize) -> Result<f64, &'static str> {
    match vals.get(i) {
        Some(v) => v.to_number(),
        None => Ok(0.0),
    }
}

/// AND (`all` = true) and OR (`all` = false) over scalars and ranges. Blank
/// and text cells inside ranges are skipped.
fn logic_fold(vals: &[Val], all: bool) -> FResult {
    if vals.is_empty() {
        return Err(ERR_VALUE);
    }
    let mut has_bool = false;
    let mut check = |v: &Val| -> Result<Option<bool>, &'static str> {
        let b = v.to_bool()?;
        has_bool = true;
        // Short-circuit result when the decisive value is seen.
        Ok((b != all).then_some(b))
    };
    for v in vals {
        match v {
            Val::Range(rows) => {
                for cell in rows.iter().flatten() {
                    if let Val::Error(c) = cell {
                        return Err(c);
                    }
                    if matches!(cell, Val::Empty | Val::Str(_)) {
                        continue;
                    }
                    if let Some(b) = check(cell)? {
                        return Ok(Val::Bool(b));
                    }
                }
            }
            other => {
                if let Some(b) = check(other)? {
                    return Ok(Val::Bool(b));
                }
            }
        }
    }
    if !has_bool {
        return Err(ERR_VALUE);
    }
    Ok(Val::Bool(all))
}
