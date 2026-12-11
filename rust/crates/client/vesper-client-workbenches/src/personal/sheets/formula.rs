//! Pure-Rust spreadsheet A1 range expansion and formula evaluation (`formula.*`).

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::grid::{cell_ref, parse_cell_ref};

const MAX_EXPANDED_CELLS: usize = 10_000;
const MAX_EVAL_DEPTH: usize = 32;

pub fn dispatch(op: &str, input_json: &str) -> Result<String, String> {
    match op {
        "formula.expand_range" => {
            #[derive(Deserialize)]
            struct Req {
                range: String,
            }
            #[derive(Serialize)]
            struct Res {
                refs: Vec<String>,
                rows: usize,
                cols: usize,
            }
            let req: Req = serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            let (refs, rows, cols) = expand_range(&req.range)?;
            serde_json::to_string(&Res { refs, rows, cols }).map_err(|e| e.to_string())
        }
        "formula.evaluate" => {
            #[derive(Deserialize)]
            struct Req {
                formula: String,
                #[serde(default)]
                cells: HashMap<String, Value>,
            }
            let req: Req = serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            let out = evaluate_formula(&req.formula, &req.cells);
            serde_json::to_string(&out).map_err(|e| e.to_string())
        }
        _ => Err(format!("unknown formula op: {op}")),
    }
}

/// Output of evaluating a spreadsheet formula.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EvalOutcome {
    pub value: Option<f64>,
    pub display: String,
    pub error: Option<String>,
}

impl EvalOutcome {
    fn ok(value: f64) -> Self {
        if !value.is_finite() {
            return Self::err("#NUM!");
        }
        let normalized = if value == 0.0 { 0.0 } else { value };
        let display = format_number(normalized);
        Self {
            value: Some(normalized),
            display,
            error: None,
        }
    }

    fn err(code: &str) -> Self {
        Self {
            value: None,
            display: code.to_string(),
            error: Some(code.to_string()),
        }
    }
}

fn format_number(v: f64) -> String {
    if v.fract() == 0.0 && v.abs() < 1e15 {
        format!("{}", v as i64)
    } else {
        format!("{v}")
    }
}

/// Expands an A1 range (e.g. `"A1:C5"`, `"$B$2:$C$4"`, `"C5:A1"`, or single cell `"A1"`)
/// into row-major canonical A1 cell references plus `(rows, cols)` dimensions.
pub fn expand_range(range: &str) -> Result<(Vec<String>, usize, usize), String> {
    let trimmed = range.trim();
    if trimmed.is_empty() {
        return Err("empty range".to_string());
    }
    let parts: Vec<&str> = trimmed.split(':').collect();
    let (start, end) = match parts.as_slice() {
        [single] => {
            let coord =
                parse_cell_ref(single).ok_or_else(|| format!("invalid cell ref: {single}"))?;
            (coord, coord)
        }
        [a, b] => {
            let c1 = parse_cell_ref(a).ok_or_else(|| format!("invalid start ref: {a}"))?;
            let c2 = parse_cell_ref(b).ok_or_else(|| format!("invalid end ref: {b}"))?;
            (c1, c2)
        }
        _ => return Err(format!("invalid range: {range}")),
    };

    let min_col = start.0.min(end.0);
    let max_col = start.0.max(end.0);
    let min_row = start.1.min(end.1);
    let max_row = start.1.max(end.1);

    let cols = usize::try_from(max_col.saturating_sub(min_col).saturating_add(1))
        .map_err(|_| "range too large".to_string())?;
    let rows = usize::try_from(max_row.saturating_sub(min_row).saturating_add(1))
        .map_err(|_| "range too large".to_string())?;

    let total = rows
        .checked_mul(cols)
        .ok_or_else(|| "range too large".to_string())?;
    if total > MAX_EXPANDED_CELLS {
        return Err(format!(
            "range exceeds maximum of {MAX_EXPANDED_CELLS} cells"
        ));
    }

    let mut refs = Vec::with_capacity(total);
    for row in min_row..=max_row {
        for col in min_col..=max_col {
            refs.push(cell_ref(col, row));
        }
    }
    Ok((refs, rows, cols))
}

/// Evaluates a spreadsheet formula (with or without leading `=`) against a map of cell values.
pub fn evaluate_formula(formula: &str, cells: &HashMap<String, Value>) -> EvalOutcome {
    let normalized_cells = normalize_cells(cells);
    let mut visiting = HashSet::new();
    match eval_expr_str(formula, &normalized_cells, &mut visiting, 0) {
        Ok(v) => EvalOutcome::ok(v),
        Err(code) => EvalOutcome::err(&code),
    }
}

fn normalize_cells(cells: &HashMap<String, Value>) -> HashMap<String, Value> {
    let mut out = HashMap::with_capacity(cells.len());
    for (k, v) in cells {
        if let Some((col, row)) = parse_cell_ref(k) {
            out.insert(cell_ref(col, row), v.clone());
        } else {
            out.insert(k.trim().to_ascii_uppercase(), v.clone());
        }
    }
    out
}

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Number(f64),
    Ident(String),
    Plus,
    Minus,
    Star,
    Slash,
    Caret,
    LParen,
    RParen,
    Comma,
    Colon,
}

fn tokenize(input: &str) -> Result<Vec<Token>, String> {
    let bytes = input.as_bytes();
    let mut tokens = Vec::new();
    let mut i = 0;

    while let Some(&b) = bytes.get(i) {
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        match b {
            b'+' => {
                tokens.push(Token::Plus);
                i += 1;
            }
            b'-' => {
                tokens.push(Token::Minus);
                i += 1;
            }
            b'*' => {
                tokens.push(Token::Star);
                i += 1;
            }
            b'/' => {
                tokens.push(Token::Slash);
                i += 1;
            }
            b'^' => {
                tokens.push(Token::Caret);
                i += 1;
            }
            b'(' => {
                tokens.push(Token::LParen);
                i += 1;
            }
            b')' => {
                tokens.push(Token::RParen);
                i += 1;
            }
            b',' => {
                tokens.push(Token::Comma);
                i += 1;
            }
            b':' => {
                tokens.push(Token::Colon);
                i += 1;
            }
            b'0'..=b'9' | b'.' => {
                let start = i;
                let mut saw_dot = b == b'.';
                i += 1;
                while let Some(&c) = bytes.get(i) {
                    if c.is_ascii_digit() {
                        i += 1;
                    } else if c == b'.' && !saw_dot {
                        saw_dot = true;
                        i += 1;
                    } else {
                        break;
                    }
                }
                let slice = input.get(start..i).ok_or_else(|| "#ERROR!".to_string())?;
                let num = slice.parse::<f64>().map_err(|_| "#VALUE!".to_string())?;
                if !num.is_finite() {
                    return Err("#NUM!".to_string());
                }
                tokens.push(Token::Number(num));
            }
            b'A'..=b'Z' | b'a'..=b'z' | b'$' | b'_' => {
                let start = i;
                i += 1;
                while let Some(&c) = bytes.get(i) {
                    if c.is_ascii_alphanumeric() || c == b'$' || c == b'_' {
                        i += 1;
                    } else {
                        break;
                    }
                }
                let slice = input.get(start..i).ok_or_else(|| "#ERROR!".to_string())?;
                tokens.push(Token::Ident(slice.to_string()));
            }
            _ => return Err("#ERROR!".to_string()),
        }
    }

    Ok(tokens)
}

fn eval_expr_str(
    formula: &str,
    cells: &HashMap<String, Value>,
    visiting: &mut HashSet<String>,
    depth: usize,
) -> Result<f64, String> {
    if depth > MAX_EVAL_DEPTH {
        return Err("#CYCLE!".to_string());
    }
    let trimmed = formula.trim();
    let expr = trimmed.strip_prefix('=').unwrap_or(trimmed).trim();
    if expr.is_empty() {
        return Ok(0.0);
    }
    let tokens = tokenize(expr)?;
    let mut parser = Parser {
        tokens: &tokens,
        pos: 0,
        cells,
        visiting,
        depth,
    };
    let val = parser.parse_additive()?;
    if parser.pos != parser.tokens.len() {
        return Err("#ERROR!".to_string());
    }
    if !val.is_finite() {
        return Err("#NUM!".to_string());
    }
    Ok(val)
}

struct Parser<'a> {
    tokens: &'a [Token],
    pos: usize,
    cells: &'a HashMap<String, Value>,
    visiting: &'a mut HashSet<String>,
    depth: usize,
}

impl Parser<'_> {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.pos)
    }

    fn peek_at(&self, offset: usize) -> Option<&Token> {
        self.tokens.get(self.pos.saturating_add(offset))
    }

    fn next(&mut self) -> Option<Token> {
        let tok = self.tokens.get(self.pos).cloned()?;
        self.pos += 1;
        Some(tok)
    }

    fn parse_additive(&mut self) -> Result<f64, String> {
        let mut lhs = self.parse_multiplicative()?;
        while let Some(tok) = self.peek() {
            match tok {
                Token::Plus => {
                    self.pos += 1;
                    let rhs = self.parse_multiplicative()?;
                    lhs += rhs;
                }
                Token::Minus => {
                    self.pos += 1;
                    let rhs = self.parse_multiplicative()?;
                    lhs -= rhs;
                }
                _ => break,
            }
        }
        Ok(lhs)
    }

    fn parse_multiplicative(&mut self) -> Result<f64, String> {
        let mut lhs = self.parse_power()?;
        while let Some(tok) = self.peek() {
            match tok {
                Token::Star => {
                    self.pos += 1;
                    let rhs = self.parse_power()?;
                    lhs *= rhs;
                }
                Token::Slash => {
                    self.pos += 1;
                    let rhs = self.parse_power()?;
                    if rhs == 0.0 {
                        return Err("#DIV/0!".to_string());
                    }
                    lhs /= rhs;
                }
                _ => break,
            }
        }
        Ok(lhs)
    }

    fn parse_power(&mut self) -> Result<f64, String> {
        let base = self.parse_unary()?;
        if matches!(self.peek(), Some(Token::Caret)) {
            self.pos += 1;
            let exp = self.parse_power()?;
            let res = base.powf(exp);
            if !res.is_finite() {
                return Err("#NUM!".to_string());
            }
            return Ok(res);
        }
        Ok(base)
    }

    fn parse_unary(&mut self) -> Result<f64, String> {
        match self.peek() {
            Some(Token::Plus) => {
                self.pos += 1;
                self.parse_unary()
            }
            Some(Token::Minus) => {
                self.pos += 1;
                Ok(-self.parse_unary()?)
            }
            _ => self.parse_primary(),
        }
    }

    fn parse_primary(&mut self) -> Result<f64, String> {
        match self.next() {
            Some(Token::Number(n)) => Ok(n),
            Some(Token::LParen) => {
                let v = self.parse_additive()?;
                if !matches!(self.next(), Some(Token::RParen)) {
                    return Err("#ERROR!".to_string());
                }
                Ok(v)
            }
            Some(Token::Ident(name)) => {
                if matches!(self.peek(), Some(Token::LParen)) {
                    self.pos += 1;
                    self.parse_function_call(&name)
                } else {
                    self.resolve_cell_number(&name)?
                        .ok_or_else(|| "#VALUE!".to_string())
                }
            }
            _ => Err("#ERROR!".to_string()),
        }
    }

    fn parse_function_call(&mut self, name: &str) -> Result<f64, String> {
        let mut values: Vec<f64> = Vec::new();
        if !matches!(self.peek(), Some(Token::RParen)) {
            loop {
                // Detect A1:B5 range argument: Ident Colon Ident followed by Comma or RParen.
                if let (
                    Some(Token::Ident(start_ref)),
                    Some(Token::Colon),
                    Some(Token::Ident(end_ref)),
                ) = (self.peek(), self.peek_at(1), self.peek_at(2))
                    && matches!(self.peek_at(3), Some(Token::Comma) | Some(Token::RParen))
                {
                    let range_str = format!("{start_ref}:{end_ref}");
                    self.pos += 3;
                    let (refs, _, _) = expand_range(&range_str).map_err(|_| "#REF!".to_string())?;
                    for r in refs {
                        if let Some(v) = self.resolve_cell_optional_numeric(&r)? {
                            values.push(v);
                        }
                    }
                } else {
                    values.push(self.parse_additive()?);
                }

                match self.peek() {
                    Some(Token::Comma) => {
                        self.pos += 1;
                    }
                    Some(Token::RParen) => break,
                    _ => return Err("#ERROR!".to_string()),
                }
            }
        }
        if !matches!(self.next(), Some(Token::RParen)) {
            return Err("#ERROR!".to_string());
        }

        let upper = name.to_ascii_uppercase();
        match upper.as_str() {
            "SUM" => Ok(values.iter().sum()),
            "AVERAGE" | "AVG" => {
                if values.is_empty() {
                    Err("#DIV/0!".to_string())
                } else {
                    Ok(values.iter().sum::<f64>() / (values.len() as f64))
                }
            }
            "MIN" => Ok(values.iter().copied().min_by(f64::total_cmp).unwrap_or(0.0)),
            "MAX" => Ok(values.iter().copied().max_by(f64::total_cmp).unwrap_or(0.0)),
            "COUNT" => Ok(values.len() as f64),
            "ABS" => {
                let first = values
                    .first()
                    .copied()
                    .ok_or_else(|| "#VALUE!".to_string())?;
                Ok(first.abs())
            }
            "ROUND" => {
                let x = values
                    .first()
                    .copied()
                    .ok_or_else(|| "#VALUE!".to_string())?;
                let digits = values.get(1).copied().unwrap_or(0.0).trunc() as i32;
                let factor = 10_f64.powi(digits.clamp(-12, 12));
                if !factor.is_finite() || factor == 0.0 {
                    return Err("#NUM!".to_string());
                }
                Ok((x * factor).round() / factor)
            }
            _ => Err("#NAME?".to_string()),
        }
    }

    /// Resolves a cell reference used directly in an arithmetic expression (empty cell -> 0.0).
    fn resolve_cell_number(&mut self, raw_ref: &str) -> Result<Option<f64>, String> {
        let Some((col, row)) = parse_cell_ref(raw_ref) else {
            return Err("#NAME?".to_string());
        };
        let canonical = cell_ref(col, row);
        let Some(val) = self.cells.get(&canonical) else {
            return Ok(Some(0.0));
        };
        self.eval_cell_value(&canonical, val, true)
    }

    /// Resolves a cell inside a range aggregate (`SUM`/`AVERAGE`/`COUNT`/etc.): blank/text cells are skipped.
    fn resolve_cell_optional_numeric(&mut self, canonical: &str) -> Result<Option<f64>, String> {
        let Some(val) = self.cells.get(canonical) else {
            return Ok(None);
        };
        self.eval_cell_value(canonical, val, false)
    }

    fn eval_cell_value(
        &mut self,
        canonical: &str,
        val: &Value,
        blank_as_zero: bool,
    ) -> Result<Option<f64>, String> {
        match val {
            Value::Null => Ok(if blank_as_zero { Some(0.0) } else { None }),
            Value::Number(n) => Ok(n.as_f64().filter(|f| f.is_finite())),
            Value::Bool(b) => Ok(Some(if *b { 1.0 } else { 0.0 })),
            Value::String(s) => {
                let t = s.trim();
                if t.is_empty() {
                    return Ok(if blank_as_zero { Some(0.0) } else { None });
                }
                if t.starts_with('=') {
                    if !self.visiting.insert(canonical.to_string()) {
                        return Err("#CYCLE!".to_string());
                    }
                    let res = eval_expr_str(t, self.cells, self.visiting, self.depth + 1);
                    self.visiting.remove(canonical);
                    return res.map(Some);
                }
                let cleaned = t.replace([',', '$'], "");
                if let Ok(num) = cleaned.parse::<f64>()
                    && num.is_finite()
                {
                    return Ok(Some(num));
                }
                if blank_as_zero {
                    Err("#VALUE!".to_string())
                } else {
                    Ok(None)
                }
            }
            _ => Ok(None),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn expand_range_works_and_handles_reversed_and_anchored() {
        let (refs, rows, cols) = expand_range("A1:C2").unwrap();
        assert_eq!(rows, 2);
        assert_eq!(cols, 3);
        assert_eq!(refs, vec!["A1", "B1", "C1", "A2", "B2", "C2"]);

        let (rev, r2, c2) = expand_range("$B$3:$A$2").unwrap();
        assert_eq!((r2, c2), (2, 2));
        assert_eq!(rev, vec!["A2", "B2", "A3", "B3"]);

        let (single, r3, c3) = expand_range("D4").unwrap();
        assert_eq!((r3, c3), (1, 1));
        assert_eq!(single, vec!["D4"]);

        assert!(expand_range("").is_err());
        assert!(expand_range("A1:B2:C3").is_err());
        assert!(expand_range("A1:XFD1000").is_err());
    }

    #[test]
    fn evaluate_arithmetic_precedence_and_errors() {
        let empty = HashMap::new();
        assert_eq!(evaluate_formula("=1 + 2 * 3", &empty).value, Some(7.0));
        assert_eq!(evaluate_formula("=(1 + 2) * 3", &empty).value, Some(9.0));
        assert_eq!(evaluate_formula("=-5 + 2^3", &empty).value, Some(3.0));
        assert_eq!(evaluate_formula("=10 / 4", &empty).display, "2.5");
        assert_eq!(
            evaluate_formula("=1 / 0", &empty).error.as_deref(),
            Some("#DIV/0!")
        );
        assert_eq!(
            evaluate_formula("=FOO(1)", &empty).error.as_deref(),
            Some("#NAME?")
        );
    }

    #[test]
    fn evaluate_aggregates_cell_refs_and_cycles() {
        let mut cells = HashMap::new();
        cells.insert("A1".to_string(), json!(10));
        cells.insert("A2".to_string(), json!(20));
        cells.insert("A3".to_string(), json!(30));
        cells.insert("A4".to_string(), json!("note"));
        cells.insert("B1".to_string(), json!("=A1*2"));
        cells.insert("C1".to_string(), json!("=C2"));
        cells.insert("C2".to_string(), json!("=C1"));

        assert_eq!(evaluate_formula("=SUM(A1:A4)", &cells).value, Some(60.0));
        assert_eq!(
            evaluate_formula("=AVERAGE(A1:A4)", &cells).value,
            Some(20.0)
        );
        assert_eq!(evaluate_formula("=MIN(A1:A4)", &cells).value, Some(10.0));
        assert_eq!(evaluate_formula("=MAX(A1:A4)", &cells).value, Some(30.0));
        assert_eq!(evaluate_formula("=COUNT(A1:A4)", &cells).value, Some(3.0));
        assert_eq!(evaluate_formula("=B1 + A2", &cells).value, Some(40.0));
        assert_eq!(
            evaluate_formula("=ROUND(12.345, 2)", &cells).value,
            Some(12.35)
        );
        assert_eq!(evaluate_formula("=ABS(-7)", &cells).value, Some(7.0));
        assert_eq!(
            evaluate_formula("=C1", &cells).error.as_deref(),
            Some("#CYCLE!")
        );
    }

    #[test]
    fn dispatch_formula_ops() {
        let exp = dispatch("formula.expand_range", r#"{"range":"A1:B2"}"#).unwrap();
        assert!(exp.contains("B2"));

        let ev = dispatch(
            "formula.evaluate",
            r#"{"formula":"=SUM(A1:A2)","cells":{"A1":5,"A2":7}}"#,
        )
        .unwrap();
        let parsed: EvalOutcome = serde_json::from_str(&ev).unwrap();
        assert_eq!(parsed.value, Some(12.0));
        assert_eq!(parsed.display, "12");
    }
}
