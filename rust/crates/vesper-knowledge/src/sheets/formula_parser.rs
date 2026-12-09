//! Port of `server/internal/sheets/formula_parser.go`.
//!
//! Lexer, AST and recursive-descent parser for the formula language.

use super::formula::Evaluator;
use super::formula_funcs::eval_func;
use super::formula_lookup::compare_vals;
use super::formula_types::{
    ERR_DIV_ZERO, ERR_NAME, ERR_NUM, ERR_REF, ERR_VALUE, Val, err_val, format_cell_ref, num_val,
    parse_cell_ref, str_val,
};

/// How deeply formulas may nest parentheses, unary operators or calls. Go
/// grows its stack on demand; the Rust parser and evaluator recurse on the
/// thread stack, so pathological input is rejected instead.
pub(crate) const MAX_NESTING: usize = 64;

// --- Lexer ---

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TokKind {
    Eof,
    Number,
    Str,
    Ident,
    QuotedIdent,
    Plus,
    Minus,
    Star,
    Slash,
    Caret,
    Amp,
    Percent,
    Eq,
    Neq,
    Lt,
    Lte,
    Gt,
    Gte,
    LParen,
    RParen,
    Comma,
    Colon,
    Bang,
    Invalid,
}

#[derive(Debug, Clone)]
pub(crate) struct Token {
    kind: TokKind,
    text: String,
}

impl Token {
    fn new(kind: TokKind, text: impl Into<String>) -> Self {
        Self {
            kind,
            text: text.into(),
        }
    }
}

struct Lexer {
    src: Vec<char>,
    pos: usize,
}

pub(crate) fn tokenize(src: &str) -> Vec<Token> {
    let mut l = Lexer {
        src: src.chars().collect(),
        pos: 0,
    };
    let mut toks = Vec::new();
    loop {
        let tok = l.next();
        let eof = tok.kind == TokKind::Eof;
        toks.push(tok);
        if eof {
            break;
        }
    }
    toks
}

impl Lexer {
    fn at(&self, i: usize) -> Option<char> {
        self.src.get(i).copied()
    }

    fn one(&mut self, kind: TokKind, text: &str) -> Token {
        self.pos += 1;
        Token::new(kind, text)
    }

    fn two(&mut self, kind: TokKind, text: &str) -> Token {
        self.pos += 2;
        Token::new(kind, text)
    }

    fn next(&mut self) -> Token {
        while matches!(self.at(self.pos), Some(' ' | '\t' | '\n' | '\r')) {
            self.pos += 1;
        }
        let Some(ch) = self.at(self.pos) else {
            return Token::new(TokKind::Eof, "");
        };
        let next = self.at(self.pos + 1);
        match ch {
            '+' => return self.one(TokKind::Plus, "+"),
            '-' => return self.one(TokKind::Minus, "-"),
            '*' => return self.one(TokKind::Star, "*"),
            '/' => return self.one(TokKind::Slash, "/"),
            '^' => return self.one(TokKind::Caret, "^"),
            '&' => return self.one(TokKind::Amp, "&"),
            '%' => return self.one(TokKind::Percent, "%"),
            '(' => return self.one(TokKind::LParen, "("),
            ')' => return self.one(TokKind::RParen, ")"),
            ',' => return self.one(TokKind::Comma, ","),
            ':' => return self.one(TokKind::Colon, ":"),
            '!' => {
                if next == Some('=') {
                    return self.two(TokKind::Neq, "!=");
                }
                return self.one(TokKind::Bang, "!");
            }
            '=' => return self.one(TokKind::Eq, "="),
            '<' => {
                if next == Some('=') {
                    return self.two(TokKind::Lte, "<=");
                }
                if next == Some('>') {
                    return self.two(TokKind::Neq, "<>");
                }
                return self.one(TokKind::Lt, "<");
            }
            '>' => {
                if next == Some('=') {
                    return self.two(TokKind::Gte, ">=");
                }
                return self.one(TokKind::Gt, ">");
            }
            '"' => return self.read_quoted('"', TokKind::Str),
            '\'' => return self.read_quoted('\'', TokKind::QuotedIdent),
            _ => {}
        }
        if ch.is_ascii_digit() || (ch == '.' && next.is_some_and(|c| c.is_ascii_digit())) {
            return self.read_number();
        }
        if is_ident_start(ch) {
            return self.read_ident();
        }
        self.pos += 1;
        Token::new(TokKind::Invalid, ch.to_string())
    }

    /// Reads a string or quoted identifier; a doubled quote is a literal one.
    fn read_quoted(&mut self, quote: char, kind: TokKind) -> Token {
        self.pos += 1;
        let mut b = String::new();
        while let Some(ch) = self.at(self.pos) {
            if ch == quote {
                if self.at(self.pos + 1) == Some(quote) {
                    b.push(quote);
                    self.pos += 2;
                    continue;
                }
                self.pos += 1;
                return Token::new(kind, b);
            }
            b.push(ch);
            self.pos += 1;
        }
        Token::new(TokKind::Invalid, b)
    }

    fn digits(&mut self) {
        while self.at(self.pos).is_some_and(|c| c.is_ascii_digit()) {
            self.pos += 1;
        }
    }

    fn read_number(&mut self) -> Token {
        let start = self.pos;
        self.digits();
        if self.at(self.pos) == Some('.') {
            self.pos += 1;
            self.digits();
        }
        if matches!(self.at(self.pos), Some('e' | 'E')) {
            let save = self.pos;
            self.pos += 1;
            if matches!(self.at(self.pos), Some('+' | '-')) {
                self.pos += 1;
            }
            let exp_start = self.pos;
            self.digits();
            if self.pos == exp_start {
                self.pos = save;
            }
        }
        Token::new(
            TokKind::Number,
            self.src[start..self.pos].iter().collect::<String>(),
        )
    }

    fn read_ident(&mut self) -> Token {
        let start = self.pos;
        while self.at(self.pos).is_some_and(is_ident_part) {
            self.pos += 1;
        }
        Token::new(
            TokKind::Ident,
            self.src[start..self.pos].iter().collect::<String>(),
        )
    }
}

fn is_ident_start(ch: char) -> bool {
    ch.is_ascii_alphabetic() || ch == '_' || ch == '$'
}

fn is_ident_part(ch: char) -> bool {
    is_ident_start(ch) || ch.is_ascii_digit() || ch == '.'
}

// --- AST ---

#[derive(Debug, Clone)]
pub(crate) enum Expr {
    Lit(Val),
    CellRef {
        sheet: String,
        col: i64,
        row: i64,
    },
    RangeRef {
        sheet: String,
        c1: i64,
        r1: i64,
        c2: i64,
        r2: i64,
    },
    Unary {
        op: TokKind,
        expr: Box<Expr>,
    },
    PostfixPercent(Box<Expr>),
    Binary {
        op: TokKind,
        left: Box<Expr>,
        right: Box<Expr>,
    },
    Call {
        name: String,
        args: Vec<Expr>,
    },
}

impl Expr {
    pub(crate) fn eval(&self, ev: &mut Evaluator, sheet_name: &str) -> Val {
        match self {
            Expr::Lit(v) => v.clone(),
            Expr::CellRef { sheet, col, row } => {
                let target = if sheet.is_empty() { sheet_name } else { sheet };
                ev.eval_cell(target, &format_cell_ref(*col, *row))
            }
            Expr::RangeRef {
                sheet,
                c1,
                r1,
                c2,
                r2,
            } => {
                let target = if sheet.is_empty() { sheet_name } else { sheet };
                if !ev.has_sheet(target) {
                    return err_val(ERR_REF);
                }
                let (min_c, max_c) = (*c1.min(c2), *c1.max(c2));
                let (min_r, max_r) = (*r1.min(r2), *r1.max(r2));
                // Guard against runaway memory from huge ranges like A1:XFD1048576
                if (max_r - min_r + 1) * (max_c - min_c + 1) > 100_000 {
                    return err_val(ERR_VALUE);
                }
                let rows = (min_r..=max_r)
                    .map(|r| {
                        (min_c..=max_c)
                            .map(|c| ev.eval_cell(target, &format_cell_ref(c, r)))
                            .collect()
                    })
                    .collect();
                Val::Range(rows)
            }
            Expr::Unary { op, expr } => {
                let v = expr.eval(ev, sheet_name);
                if v.is_error() {
                    return v;
                }
                match v.to_number() {
                    Err(code) => err_val(code),
                    Ok(n) if *op == TokKind::Minus => num_val(-n),
                    Ok(n) => num_val(n),
                }
            }
            Expr::PostfixPercent(expr) => {
                let v = expr.eval(ev, sheet_name);
                if v.is_error() {
                    return v;
                }
                match v.to_number() {
                    Err(code) => err_val(code),
                    Ok(n) => num_val(n / 100.0),
                }
            }
            Expr::Binary { op, left, right } => eval_binary(*op, left, right, ev, sheet_name),
            Expr::Call { name, args } => eval_func(ev, sheet_name, &name.to_uppercase(), args),
        }
    }
}

fn eval_binary(op: TokKind, left: &Expr, right: &Expr, ev: &mut Evaluator, sheet: &str) -> Val {
    let lv = left.eval(ev, sheet);
    if lv.is_error() {
        return lv;
    }
    let rv = right.eval(ev, sheet);
    if rv.is_error() {
        return rv;
    }
    match op {
        TokKind::Amp => {
            let ls = match lv.to_str() {
                Ok(s) => s,
                Err(c) => return err_val(c),
            };
            let rs = match rv.to_str() {
                Ok(s) => s,
                Err(c) => return err_val(c),
            };
            return str_val(ls + &rs);
        }
        TokKind::Eq | TokKind::Neq | TokKind::Lt | TokKind::Lte | TokKind::Gt | TokKind::Gte => {
            let cmp = compare_vals(&lv, &rv);
            return Val::Bool(match op {
                TokKind::Eq => cmp == 0,
                TokKind::Neq => cmp != 0,
                TokKind::Lt => cmp < 0,
                TokKind::Lte => cmp <= 0,
                TokKind::Gt => cmp > 0,
                _ => cmp >= 0,
            });
        }
        _ => {}
    }
    let ln = match lv.to_number() {
        Ok(n) => n,
        Err(c) => return err_val(c),
    };
    let rn = match rv.to_number() {
        Ok(n) => n,
        Err(c) => return err_val(c),
    };
    let res = match op {
        TokKind::Plus => ln + rn,
        TokKind::Minus => ln - rn,
        TokKind::Star => ln * rn,
        TokKind::Slash => {
            if rn == 0.0 {
                return err_val(ERR_DIV_ZERO);
            }
            ln / rn
        }
        TokKind::Caret => ln.powf(rn),
        _ => return err_val(ERR_VALUE),
    };
    if !res.is_finite() {
        return err_val(ERR_NUM);
    }
    num_val(res)
}

// --- Parser ---

struct Parser {
    toks: Vec<Token>,
    pos: usize,
    depth: usize,
}

type PResult = Result<Expr, &'static str>;

/// Parses formula source (without the leading `=`).
pub(crate) fn parse_formula(src: &str) -> PResult {
    let mut p = Parser {
        toks: tokenize(src),
        pos: 0,
        depth: 0,
    };
    if p.peek_kind() == TokKind::Eof {
        return Ok(Expr::Lit(Val::Empty));
    }
    let e = p.parse_comparison()?;
    if p.peek_kind() != TokKind::Eof {
        return Err(ERR_VALUE);
    }
    Ok(e)
}

impl Parser {
    fn peek_kind(&self) -> TokKind {
        self.toks.get(self.pos).map_or(TokKind::Eof, |t| t.kind)
    }

    fn next(&mut self) -> Token {
        let tok = self
            .toks
            .get(self.pos)
            .cloned()
            .unwrap_or_else(|| Token::new(TokKind::Eof, ""));
        if self.pos < self.toks.len() {
            self.pos += 1;
        }
        tok
    }

    fn enter(&mut self) -> Result<(), &'static str> {
        self.depth += 1;
        if self.depth > MAX_NESTING {
            return Err(ERR_VALUE);
        }
        Ok(())
    }

    fn parse_comparison(&mut self) -> PResult {
        self.enter()?;
        let r = self.parse_comparison_inner();
        self.depth -= 1;
        r
    }

    fn parse_comparison_inner(&mut self) -> PResult {
        let mut left = self.parse_concat()?;
        loop {
            let k = self.peek_kind();
            if !matches!(
                k,
                TokKind::Eq
                    | TokKind::Neq
                    | TokKind::Lt
                    | TokKind::Lte
                    | TokKind::Gt
                    | TokKind::Gte
            ) {
                break;
            }
            self.next();
            let right = self.parse_concat()?;
            left = Expr::Binary {
                op: k,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_concat(&mut self) -> PResult {
        let mut left = self.parse_add()?;
        while self.peek_kind() == TokKind::Amp {
            self.next();
            let right = self.parse_add()?;
            left = Expr::Binary {
                op: TokKind::Amp,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_add(&mut self) -> PResult {
        let mut left = self.parse_mul()?;
        while matches!(self.peek_kind(), TokKind::Plus | TokKind::Minus) {
            let op = self.next().kind;
            let right = self.parse_mul()?;
            left = Expr::Binary {
                op,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_mul(&mut self) -> PResult {
        let mut left = self.parse_unary()?;
        while matches!(self.peek_kind(), TokKind::Star | TokKind::Slash) {
            let op = self.next().kind;
            let right = self.parse_unary()?;
            left = Expr::Binary {
                op,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_unary(&mut self) -> PResult {
        if matches!(self.peek_kind(), TokKind::Plus | TokKind::Minus) {
            self.enter()?;
            let op = self.next().kind;
            let inner = self.parse_unary();
            self.depth -= 1;
            return Ok(Expr::Unary {
                op,
                expr: Box::new(inner?),
            });
        }
        self.parse_power()
    }

    fn parse_power(&mut self) -> PResult {
        let left = self.parse_postfix()?;
        if self.peek_kind() == TokKind::Caret {
            self.next();
            self.enter()?;
            let right = self.parse_unary();
            self.depth -= 1;
            let right = right?;
            return Ok(Expr::Binary {
                op: TokKind::Caret,
                left: Box::new(left),
                right: Box::new(right),
            });
        }
        Ok(left)
    }

    fn parse_postfix(&mut self) -> PResult {
        let mut e = self.parse_primary()?;
        while self.peek_kind() == TokKind::Percent {
            self.next();
            e = Expr::PostfixPercent(Box::new(e));
        }
        Ok(e)
    }

    fn parse_primary(&mut self) -> PResult {
        let tok = self
            .toks
            .get(self.pos)
            .cloned()
            .unwrap_or_else(|| Token::new(TokKind::Eof, ""));
        match tok.kind {
            TokKind::Number => {
                self.next();
                let n: f64 = tok.text.parse().map_err(|_| ERR_VALUE)?;
                if !n.is_finite() {
                    return Err(ERR_VALUE);
                }
                Ok(Expr::Lit(num_val(n)))
            }
            TokKind::Str => {
                self.next();
                Ok(Expr::Lit(str_val(tok.text)))
            }
            TokKind::LParen => {
                self.next();
                let inner = self.parse_comparison()?;
                if self.peek_kind() != TokKind::RParen {
                    return Err(ERR_VALUE);
                }
                self.next();
                Ok(inner)
            }
            TokKind::QuotedIdent => {
                self.next();
                if self.peek_kind() != TokKind::Bang {
                    return Err(ERR_NAME);
                }
                self.next();
                self.parse_ref_after_sheet(tok.text)
            }
            TokKind::Ident => {
                self.next();
                // Cross-sheet reference: Sheet2!A1 or Sheet2!A1:B10
                if self.peek_kind() == TokKind::Bang {
                    self.next();
                    return self.parse_ref_after_sheet(tok.text);
                }
                // Function call: SUM(...)
                if self.peek_kind() == TokKind::LParen {
                    self.next();
                    let mut args = Vec::new();
                    if self.peek_kind() != TokKind::RParen {
                        loop {
                            args.push(self.parse_comparison()?);
                            if self.peek_kind() == TokKind::Comma {
                                self.next();
                                continue;
                            }
                            break;
                        }
                    }
                    if self.peek_kind() != TokKind::RParen {
                        return Err(ERR_VALUE);
                    }
                    self.next();
                    return Ok(Expr::Call {
                        name: tok.text,
                        args,
                    });
                }
                // Boolean literal
                match tok.text.to_uppercase().as_str() {
                    "TRUE" => return Ok(Expr::Lit(Val::Bool(true))),
                    "FALSE" => return Ok(Expr::Lit(Val::Bool(false))),
                    _ => {}
                }
                // Cell reference or range
                let Some((c1, r1)) = parse_cell_ref(&tok.text) else {
                    return Ok(Expr::Lit(err_val(ERR_NAME)));
                };
                if self.peek_kind() == TokKind::Colon {
                    self.next();
                    let end = self.next();
                    if end.kind != TokKind::Ident {
                        return Err(ERR_REF);
                    }
                    let (c2, r2) = parse_cell_ref(&end.text).ok_or(ERR_REF)?;
                    return Ok(Expr::RangeRef {
                        sheet: String::new(),
                        c1,
                        r1,
                        c2,
                        r2,
                    });
                }
                Ok(Expr::CellRef {
                    sheet: String::new(),
                    col: c1,
                    row: r1,
                })
            }
            _ => Err(ERR_VALUE),
        }
    }

    fn parse_ref_after_sheet(&mut self, sheet: String) -> PResult {
        let ref_tok = self.next();
        if ref_tok.kind != TokKind::Ident {
            return Err(ERR_REF);
        }
        let (c1, r1) = parse_cell_ref(&ref_tok.text).ok_or(ERR_REF)?;
        if self.peek_kind() == TokKind::Colon {
            self.next();
            let end = self.next();
            if end.kind != TokKind::Ident {
                return Err(ERR_REF);
            }
            let (c2, r2) = parse_cell_ref(&end.text).ok_or(ERR_REF)?;
            return Ok(Expr::RangeRef {
                sheet,
                c1,
                r1,
                c2,
                r2,
            });
        }
        Ok(Expr::CellRef {
            sheet,
            col: c1,
            row: r1,
        })
    }
}
