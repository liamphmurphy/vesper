//! Inspect Rust syntax in changed desktop files so formatting and string
//! contents don't affect the checks. Only report newly added expressions.
use std::{collections::BTreeSet, fs, path::Path};

use anyhow::{Context, Result};
use proc_macro2::Span;
use syn::visit::{self, Visit};
use syn::{Expr, ExprCall, ExprMethodCall, Lit};

use crate::glob::match_any_glob;

pub fn run(root: &Path) -> Result<bool> {
    let mut passed = true;
    for (path, lines) in crate::lint_vendor::collect_git_diff(root)? {
        let Some(rel) = path.strip_prefix("rust/vesper-gpui/src/") else {
            continue;
        };
        if !rel.ends_with(".rs")
            || match_any_glob(&["**/*_tests.rs", "**/tests.rs", "**/tests/**"], rel)
        {
            continue;
        }
        let file = root.join(&path);
        if file.is_symlink() {
            continue;
        }
        let source = fs::read_to_string(&file).with_context(|| format!("read {path}"))?;
        let changed = lines.iter().map(|(line, _)| *line).collect();
        for (line, reason) in
            check(rel, &source, changed).with_context(|| format!("parse {path}"))?
        {
            eprintln!("{path}:{line} [desktop HIG] {reason}");
            passed = false;
        }
    }
    Ok(passed)
}

struct Review<'a> {
    source: Vec<&'a str>,
    changed: BTreeSet<usize>,
    palette: bool,
    findings: Vec<(usize, &'static str)>,
}

fn check(rel: &str, source: &str, changed: BTreeSet<usize>) -> Result<Vec<(usize, &'static str)>> {
    let mut review = Review {
        source: source.lines().collect(),
        changed,
        palette: matches!(rel, "shell/palette.rs" | "shell/style.rs"),
        findings: Vec::new(),
    };
    review.visit_file(&syn::parse_file(source)?);
    Ok(review.findings)
}

fn called(call: &ExprCall, name: &str) -> bool {
    matches!(&*call.func, Expr::Path(p) if p.path.segments.last().is_some_and(|s| s.ident == name))
}

impl Review<'_> {
    fn report(&mut self, at: Span, reason: &'static str) {
        let line = at.start().line;
        if self.changed.contains(&line) {
            self.findings.push((line, reason));
        }
    }

    // Mark a literal belonging to the rendered content, e.g. a user's slide,
    // on the line with the literal. Keep this exception local to that line.
    fn content(&self, at: Span) -> bool {
        self.source[at.start().line - 1]
            .split_once("// hig-content: ")
            .is_some_and(|(_, reason)| !reason.trim().is_empty())
    }
}

impl<'ast> Visit<'ast> for Review<'_> {
    fn visit_item_mod(&mut self, module: &'ast syn::ItemMod) {
        if module.ident != "tests" {
            visit::visit_item_mod(self, module);
        }
    }

    fn visit_item_fn(&mut self, function: &'ast syn::ItemFn) {
        if !function
            .attrs
            .iter()
            .any(|a| a.path().segments.last().is_some_and(|s| s.ident == "test"))
        {
            visit::visit_item_fn(self, function);
        }
    }

    fn visit_expr_call(&mut self, call: &'ast ExprCall) {
        if !self.palette
            && (called(call, "rgb") || called(call, "rgba"))
            && let Some(Expr::Lit(color)) = call.args.first()
            && let Lit::Int(value) = &color.lit
            && !self.content(value.span())
        {
            self.report(
                value.span(),
                "Use a semantic palette role for UI colors (see shell/style.rs).",
            );
        }
        visit::visit_expr_call(self, call);
    }

    fn visit_expr_method_call(&mut self, outer: &'ast ExprMethodCall) {
        // Visit a builder chain once. Labels can appear before or after icons.
        let mut method = outer;
        let mut icon = None;
        let mut named = false;
        loop {
            if method.method == "icon" {
                icon = Some(method.method.span());
            }
            if method.method == "label" || method.method == "accessibility_label" {
                named = true;
            }
            if method.method == "text_size"
                && let Some(Expr::Call(px)) = method.args.first()
                && called(px, "px")
                && let Some(Expr::Lit(size)) = px.args.first()
            {
                let number = match &size.lit {
                    Lit::Float(v) => v.base10_parse::<f32>().ok(),
                    Lit::Int(v) => v.base10_parse::<f32>().ok(),
                    _ => None,
                };
                let at = size.lit.span();
                if number.is_some_and(|pt| pt < 12.) && !self.content(at) {
                    self.report(at, "Use at least 12 pt for UI text at default scale.");
                }
            }
            for arg in &method.args {
                self.visit_expr(arg);
            }
            match &*method.receiver {
                Expr::MethodCall(inner) => method = inner,
                receiver => {
                    if let Some(at) = icon
                        && !named
                        && let Expr::Call(call) = receiver
                        && called(call, "new")
                        && let Expr::Path(p) = &*call.func
                        && p.path
                            .segments
                            .iter()
                            .rev()
                            .nth(1)
                            .is_some_and(|s| s.ident == "Button")
                    {
                        self.report(
                            at,
                            "Give the shared Button a visible label or accessibility_label.",
                        );
                    }
                    self.visit_expr(receiver);
                    break;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks_new_code_and_nested_controls_across_lines() {
        let source = r#"fn view() {
    div().bg(rgb(0x111111))
        .child(Button::new("go").icon(
            Glyph::Arrow
        ))
        .text_size(px(
            11.5
        ))
        .border_color(gpui::rgba(0x113355ff));
}"#;
        let errors = check("shell/card.rs", source, [3, 7, 9].into()).unwrap();
        let mut lines: Vec<_> = errors.iter().map(|e| e.0).collect();
        lines.sort_unstable();
        assert_eq!(lines, [3, 7, 9]);
    }

    #[test]
    fn respects_content_and_shared_roles_and_ignores_examples() {
        let source = r#"fn view() {
    let caption = "rgb(0xffffff)";
    // .text_size(px(10.))
    div().bg(rgb(BG)).text_size(px(12.))
        .child(Button::new("go").icon(glyph).accessibility_label("Go"))
        .child(Button::new("go").label("Go").icon(glyph))
        .child(div().bg(rgb(0x112233))); // hig-content: slide fill
}
#[gpui::test] fn sample() { div().text_size(px(9.)); }
#[cfg(test)] mod tests { fn sample() { rgb(0); } }"#;
        assert!(
            check("shell/card.rs", source, (1..=12).collect())
                .unwrap()
                .is_empty()
        );
        let role = "fn paint(){ rgb(0xabcdef); }";
        assert!(
            check("shell/palette.rs", role, [1].into())
                .unwrap()
                .is_empty()
        );
        assert_eq!(check("shell/card.rs", role, [1].into()).unwrap().len(), 1);
    }
}
