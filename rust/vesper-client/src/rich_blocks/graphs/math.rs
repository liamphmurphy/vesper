//! The safe math expression parser behind `plot`: a tokenizer and recursive-descent parser for
//! arithmetic, `^`, implicit multiplication (`2x`, `a sin(x)`) and a fixed set of functions. It
//! only builds a tree; nothing in an expression is ever executed.
//!
//! The tree comes back as an arena (`RbMathExpression::nodes`, children referenced by index) so
//! it crosses FFI as flat records; the Swift adapter rebuilds its recursive `MathAST`.

use crate::rich_blocks::RbError;

/// Longest expression accepted, in characters.
const MAX_LENGTH: usize = 256;
/// Deepest nesting of values (parentheses and function arguments) accepted.
const MAX_DEPTH: usize = 48;

const KNOWN_FUNCTIONS: &[&str] = &[
    "sin", "cos", "tan", "asin", "acos", "atan", "sinh", "cosh", "tanh", "sqrt", "abs", "ln",
    "log", "log10", "log2", "exp", "floor", "ceil", "round", "sign", "min", "max",
];
const BINARY_FUNCTIONS: &[&str] = &["min", "max"];

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbMathExpression {
    /// Every node of the tree; children are indexes into this list.
    pub nodes: Vec<RbMathNode>,
    /// The index of the root node.
    pub root: u32,
}

#[derive(Debug, Clone, PartialEq, uniffi::Enum)]
pub enum RbMathNode {
    Number {
        value: f64,
    },
    /// A variable or constant as written (`x`, `a`, `pi`, `π`).
    Variable {
        name: String,
    },
    UnaryMinus {
        operand: u32,
    },
    Binary {
        op: RbMathBinaryOp,
        lhs: u32,
        rhs: u32,
    },
    /// A known function, its name lowercased.
    Call {
        name: String,
        args: Vec<u32>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum RbMathBinaryOp {
    Add,
    Sub,
    Mul,
    Div,
    Pow,
}

#[uniffi::export]
pub fn parse_rb_math_expression(source: String) -> Result<RbMathExpression, RbError> {
    parse(&source).map_err(RbError::invalid)
}

/// The parse with its error as the message the plot shows beside a broken function.
pub(super) fn parse(source: &str) -> Result<RbMathExpression, String> {
    let trimmed = source.trim_matches(char::is_whitespace);
    if trimmed.is_empty() {
        return Err("Expression is empty.".into());
    }
    if trimmed.chars().count() > MAX_LENGTH {
        return Err("Expression is too long.".into());
    }
    // Reject obvious non-math (JavaScript) syntax before tokenizing.
    if let Some(ch) = trimmed
        .chars()
        .find(|c| matches!(c, ';' | '{' | '}' | '[' | ']' | '=' | '"' | '\'' | '`'))
    {
        return Err(format!("Unsupported character '{ch}' in math expression."));
    }
    let tokens = tokenize(trimmed)?;
    if tokens.is_empty() {
        return Err("Expression is empty.".into());
    }
    let mut parser = Parser {
        tokens: &tokens,
        index: 0,
        depth: 0,
        nodes: Vec::new(),
    };
    let root = parser.expression()?;
    if parser.index < tokens.len() {
        return Err("Unexpected token near end of expression.".into());
    }
    Ok(RbMathExpression {
        nodes: parser.nodes,
        root,
    })
}

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Number(f64),
    Ident(String),
    Op(char),
    LParen,
    RParen,
    Comma,
}

/// Swift's `Character.isNumber` reads the Unicode numeric type; `is_numeric` is the closest the
/// standard library has (it misses the few Han ideographs that carry a numeric value).
fn is_number(c: char) -> bool {
    c.is_numeric()
}

fn tokenize(s: &str) -> Result<Vec<Token>, String> {
    let chars: Vec<char> = s.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        if ch.is_whitespace() {
            i += 1;
            continue;
        }
        if is_number(ch) || (ch == '.' && chars.get(i + 1).is_some_and(|c| is_number(*c))) {
            let mut num = String::new();
            let mut has_dot = false;
            while i < chars.len() && (is_number(chars[i]) || (!has_dot && chars[i] == '.')) {
                if chars[i] == '.' {
                    has_dot = true;
                }
                num.push(chars[i]);
                i += 1;
            }
            // An exponent only when digits follow; otherwise the `e` is the constant or a name.
            if i < chars.len() && (chars[i] == 'e' || chars[i] == 'E') {
                let save = i;
                let mut exp = String::from(chars[i]);
                i += 1;
                if i < chars.len() && (chars[i] == '+' || chars[i] == '-') {
                    exp.push(chars[i]);
                    i += 1;
                }
                let mut digits = 0;
                while i < chars.len() && is_number(chars[i]) {
                    exp.push(chars[i]);
                    i += 1;
                    digits += 1;
                }
                if digits > 0 {
                    num.push_str(&exp);
                } else {
                    i = save;
                }
            }
            match num.parse::<f64>() {
                Ok(val) if val.is_finite() => out.push(Token::Number(val)),
                _ => return Err(format!("Invalid number '{num}'.")),
            }
            continue;
        }
        if ch.is_alphabetic() || ch == '_' || ch == 'π' {
            let mut ident = String::new();
            while i < chars.len()
                && (chars[i].is_alphabetic()
                    || is_number(chars[i])
                    || chars[i] == '_'
                    || chars[i] == 'π')
            {
                ident.push(chars[i]);
                i += 1;
            }
            out.push(Token::Ident(ident));
            continue;
        }
        out.push(match ch {
            '+' | '-' | '*' | '/' | '^' => Token::Op(ch),
            '(' => Token::LParen,
            ')' => Token::RParen,
            ',' => Token::Comma,
            _ => return Err(format!("Unexpected character '{ch}'.")),
        });
        i += 1;
    }
    Ok(out)
}

struct Parser<'a> {
    tokens: &'a [Token],
    index: usize,
    depth: usize,
    nodes: Vec<RbMathNode>,
}

type Parsed = Result<u32, String>;

impl Parser<'_> {
    fn push(&mut self, node: RbMathNode) -> u32 {
        self.nodes.push(node);
        (self.nodes.len() - 1) as u32
    }

    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.index)
    }

    fn expression(&mut self) -> Parsed {
        self.additive()
    }

    fn additive(&mut self) -> Parsed {
        // The Swift parser reported any failure of an expression's first term as a generic
        // syntax error (while later terms keep their own message); kept for identical messages.
        let Ok(mut left) = self.multiplicative() else {
            return Err("Invalid expression syntax.".into());
        };
        while let Some(Token::Op(ch @ ('+' | '-'))) = self.peek() {
            let op = if *ch == '+' {
                RbMathBinaryOp::Add
            } else {
                RbMathBinaryOp::Sub
            };
            self.index += 1;
            let right = self.multiplicative()?;
            left = self.push(RbMathNode::Binary {
                op,
                lhs: left,
                rhs: right,
            });
        }
        Ok(left)
    }

    fn multiplicative(&mut self) -> Parsed {
        let mut left = self.unary()?;
        loop {
            let op = match self.peek() {
                Some(Token::Op('*')) => {
                    self.index += 1;
                    RbMathBinaryOp::Mul
                }
                Some(Token::Op('/')) => {
                    self.index += 1;
                    RbMathBinaryOp::Div
                }
                // Implicit multiplication: `2x`, `a sin(x)`, `(x+1)(x-1)`.
                Some(Token::Ident(_) | Token::LParen) => RbMathBinaryOp::Mul,
                _ => break,
            };
            let right = self.unary()?;
            left = self.push(RbMathNode::Binary {
                op,
                lhs: left,
                rhs: right,
            });
        }
        Ok(left)
    }

    fn unary(&mut self) -> Parsed {
        match self.peek() {
            None => Err("Unexpected end of expression.".into()),
            Some(Token::Op('-')) => {
                self.index += 1;
                let operand = self.unary()?;
                Ok(self.push(RbMathNode::UnaryMinus { operand }))
            }
            Some(Token::Op('+')) => {
                self.index += 1;
                self.unary()
            }
            Some(_) => self.power(),
        }
    }

    fn power(&mut self) -> Parsed {
        let base = self.primary()?;
        if let Some(Token::Op('^')) = self.peek() {
            self.index += 1;
            // Right-associative, and the exponent may be negated: 2^3^2 == 2^(3^2), 2^-1.
            let exponent = self.unary()?;
            return Ok(self.push(RbMathNode::Binary {
                op: RbMathBinaryOp::Pow,
                lhs: base,
                rhs: exponent,
            }));
        }
        Ok(base)
    }

    fn primary(&mut self) -> Parsed {
        if self.index >= self.tokens.len() {
            return Err("Expected a value or variable.".into());
        }
        self.depth += 1;
        let result = self.primary_value();
        self.depth -= 1;
        result
    }

    fn primary_value(&mut self) -> Parsed {
        if self.depth > MAX_DEPTH {
            return Err("Expression nesting too deep.".into());
        }
        match self.tokens[self.index].clone() {
            Token::Number(value) => {
                self.index += 1;
                Ok(self.push(RbMathNode::Number { value }))
            }
            Token::Ident(name) => {
                self.index += 1;
                if self.peek() == Some(&Token::LParen) {
                    return self.call(name);
                }
                Ok(self.push(RbMathNode::Variable { name }))
            }
            Token::LParen => {
                self.index += 1;
                let inner = self.expression()?;
                if self.peek() != Some(&Token::RParen) {
                    return Err("Missing closing ')'.".into());
                }
                self.index += 1;
                Ok(inner)
            }
            _ => Err("Unexpected operator in expression.".into()),
        }
    }

    /// A function call; the index is on the `(` after `name`.
    fn call(&mut self, name: String) -> Parsed {
        let lower = name.to_lowercase();
        if !KNOWN_FUNCTIONS.contains(&lower.as_str()) {
            return Err(format!("Unknown function '{name}'."));
        }
        self.index += 1;
        if self.peek() == Some(&Token::RParen) {
            return Err(format!("Function '{name}' requires an argument."));
        }
        let mut args = Vec::new();
        loop {
            args.push(self.expression()?);
            if self.peek() == Some(&Token::Comma) {
                self.index += 1;
                continue;
            }
            break;
        }
        if self.peek() != Some(&Token::RParen) {
            return Err(format!("Missing closing ')' after '{name}('."));
        }
        self.index += 1;
        let expected = if BINARY_FUNCTIONS.contains(&lower.as_str()) {
            2
        } else {
            1
        };
        if args.len() != expected {
            return Err(format!("Function '{name}' expects {expected} argument(s)."));
        }
        Ok(self.push(RbMathNode::Call { name: lower, args }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The tree written as fully parenthesised text, to compare shapes at a glance.
    fn show(expr: &RbMathExpression, i: u32) -> String {
        match &expr.nodes[i as usize] {
            RbMathNode::Number { value } => format!("{value}"),
            RbMathNode::Variable { name } => name.clone(),
            RbMathNode::UnaryMinus { operand } => format!("(-{})", show(expr, *operand)),
            RbMathNode::Binary { op, lhs, rhs } => {
                let op = match op {
                    RbMathBinaryOp::Add => "+",
                    RbMathBinaryOp::Sub => "-",
                    RbMathBinaryOp::Mul => "*",
                    RbMathBinaryOp::Div => "/",
                    RbMathBinaryOp::Pow => "^",
                };
                format!("({} {op} {})", show(expr, *lhs), show(expr, *rhs))
            }
            RbMathNode::Call { name, args } => {
                let args: Vec<String> = args.iter().map(|a| show(expr, *a)).collect();
                format!("{name}({})", args.join(", "))
            }
        }
    }

    fn tree(source: &str) -> String {
        let expr = parse(source).unwrap();
        show(&expr, expr.root)
    }

    fn err(source: &str) -> String {
        parse(source).unwrap_err()
    }

    #[test]
    fn parses_precedence_implicit_products_and_calls() {
        assert_eq!(
            tree("a*sin(b*x) + 2x^2 - 1"),
            "(((a * sin((b * x))) + (2 * (x ^ 2))) - 1)"
        );
        assert_eq!(tree("2^3^2"), "(2 ^ (3 ^ 2))");
        assert_eq!(tree("2^-x"), "(2 ^ (-x))");
        assert_eq!(tree("-x^2"), "(-(x ^ 2))");
        assert_eq!(tree("+x"), "x");
        assert_eq!(tree("(x+1)(x-1)"), "((x + 1) * (x - 1))");
        assert_eq!(tree("MAX(x, 1)/π"), "(max(x, 1) / π)");
        assert_eq!(tree(".5e2 + 1.5E-1 + 3."), "((50 + 0.15) + 3)");
        // An `e` with no exponent digits is the constant.
        assert_eq!(tree("2e"), "(2 * e)");
        assert_eq!(tree("2e+x"), "((2 * e) + x)");
        assert_eq!(tree("x_1 tau"), "(x_1 * tau)");
    }

    #[test]
    fn rejects_javascript_and_bad_syntax_with_swift_messages() {
        assert_eq!(err("  "), "Expression is empty.");
        assert_eq!(err(&"x".repeat(257)), "Expression is too long.");
        assert!(parse(&"x".repeat(256)).is_ok());
        assert_eq!(
            err("process.exit(1);"),
            "Unsupported character ';' in math expression."
        );
        assert_eq!(
            err("(() => 1)()"),
            "Unsupported character '=' in math expression."
        );
        assert_eq!(err("x & y"), "Unexpected character '&'.");
        assert_eq!(err("1e999"), "Invalid number '1e999'.");
        assert_eq!(err("1.2.3"), "Unexpected token near end of expression.");
        assert_eq!(err("2 + * 3"), "Unexpected operator in expression.");
        assert_eq!(err("1 +"), "Unexpected end of expression.");
        assert_eq!(err("2 3"), "Unexpected token near end of expression.");
        // A failing first term reads as a generic syntax error; later terms keep their message.
        for (later, first) in [
            ("1 + eval(x)", "eval(x)"),
            ("1 + (x", "(x"),
            ("1 + sin()", "sin()"),
            ("1 + sin(1, 2)", "sin(1, 2)"),
            ("1 + * 3", "* 3"),
        ] {
            assert_ne!(err(later), "Invalid expression syntax.", "{later}");
            assert_eq!(err(first), "Invalid expression syntax.", "{first}");
        }
        assert_eq!(err("1 + eval(x)"), "Unknown function 'eval'.");
        assert_eq!(err("1 + (x"), "Missing closing ')'.");
        assert_eq!(err("1 + (2 3)"), "Missing closing ')'.");
        assert_eq!(err("1 + sin()"), "Function 'sin' requires an argument.");
        assert_eq!(err("1 + Sin(x"), "Missing closing ')' after 'Sin('.");
        assert_eq!(
            err("1 + sin(1, 2)"),
            "Function 'sin' expects 1 argument(s)."
        );
        assert_eq!(err("1 + min(1)"), "Function 'min' expects 2 argument(s).");
        assert_eq!(err("1 + * 3"), "Unexpected operator in expression.");
    }

    #[test]
    fn limits_nesting() {
        let ok = format!("{}x{}", "(".repeat(47), ")".repeat(47));
        assert!(parse(&ok).is_ok());
        // 48 parentheses put the innermost values at depth 49. The first of them is always its
        // expression's first term, so (as in Swift) the depth message is masked as generic.
        for deep in [
            format!("{}x{}", "(".repeat(48), ")".repeat(48)),
            format!("{}0+x{}", "0+(".repeat(48), ")".repeat(48)),
        ] {
            assert_eq!(err(&deep), "Invalid expression syntax.");
        }
    }
}
