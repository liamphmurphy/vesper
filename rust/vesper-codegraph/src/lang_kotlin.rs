use tree_sitter::{Node, Parser};

use crate::protocol::{ParsedFile, Symbol};
use crate::util::{
    RefCollector, first_line_signature, leading_doc_comment, node_text, push_unique, split_lines,
    strip_generic_type_name,
};

fn is_kotlin_call_skip(sym: &str) -> bool {
    matches!(
        sym,
        "if" | "else"
            | "when"
            | "for"
            | "while"
            | "do"
            | "return"
            | "throw"
            | "try"
            | "catch"
            | "finally"
            | "println"
            | "print"
            | "require"
            | "check"
            | "error"
            | "listOf"
            | "mapOf"
            | "setOf"
            | "mutableListOf"
            | "mutableMapOf"
            | "emptyList"
            | "emptyMap"
            | "let"
            | "also"
            | "apply"
            | "run"
            | "with"
    )
}

pub fn parse(rel_path: &str, content: &str) -> ParsedFile {
    let mut pf = ParsedFile {
        path: rel_path.to_string(),
        language: "kotlin".to_string(),
        package: String::new(),
        imports: Vec::new(),
        symbols: Vec::new(),
        references: Vec::new(),
    };

    let mut parser = Parser::new();
    if parser
        .set_language(&tree_sitter_kotlin_ng::LANGUAGE.into())
        .is_err()
    {
        return pf;
    }
    let Some(tree) = parser.parse(content, None) else {
        return pf;
    };

    let lines = split_lines(content);
    let mut refs = RefCollector::new();
    let mut type_stack: Vec<String> = Vec::new();
    walk_kotlin(
        tree.root_node(),
        content,
        rel_path,
        &lines,
        &mut type_stack,
        "",
        &mut pf,
        &mut refs,
    );

    pf.references = refs.refs;
    pf
}

#[allow(clippy::too_many_arguments)]
fn walk_kotlin(
    node: Node<'_>,
    src: &str,
    rel_path: &str,
    lines: &[&str],
    type_stack: &mut Vec<String>,
    caller: &str,
    pf: &mut ParsedFile,
    refs: &mut RefCollector,
) {
    match node.kind() {
        "package_header" => {
            let text = node_text(node, src)
                .trim()
                .trim_start_matches("package")
                .trim()
                .to_string();
            if !text.is_empty() {
                pf.package = text;
            }
            return;
        }
        "import" | "import_header" => {
            let text = node_text(node, src)
                .trim()
                .trim_start_matches("import")
                .split_whitespace()
                .next()
                .unwrap_or("")
                .to_string();
            push_unique(&mut pf.imports, text);
            return;
        }
        "class_declaration" | "object_declaration" => {
            let kind = kotlin_type_kind(node, src);
            let name = find_kotlin_type_name(node, src);
            if !name.is_empty() {
                let implements = extract_kotlin_supertypes(node, src);
                let mut methods = Vec::new();
                if kind == "interface" {
                    collect_kotlin_interface_methods(node, src, &mut methods);
                }
                let line = node.start_position().row + 1;
                for parent in &implements {
                    refs.add(parent, "", rel_path, line, &name, "conformance", lines);
                }
                pf.symbols.push(Symbol {
                    name: name.clone(),
                    kind: kind.to_string(),
                    container: type_stack.last().cloned().unwrap_or_default(),
                    signature: first_line_signature(node, src),
                    doc: leading_doc_comment(node, lines),
                    file: rel_path.to_string(),
                    line,
                    end_line: node.end_position().row + 1,
                    exported: is_kotlin_exported(node, src),
                    language: "kotlin".to_string(),
                    implements,
                    methods,
                });
                type_stack.push(name.clone());
                let mut c = node.walk();
                for ch in node.named_children(&mut c) {
                    walk_kotlin(ch, src, rel_path, lines, type_stack, &name, pf, refs);
                }
                type_stack.pop();
                return;
            }
        }
        "type_alias" => {
            let name = find_kotlin_type_name(node, src);
            if !name.is_empty() {
                pf.symbols.push(Symbol {
                    name,
                    kind: "type".to_string(),
                    container: type_stack.last().cloned().unwrap_or_default(),
                    signature: first_line_signature(node, src),
                    doc: leading_doc_comment(node, lines),
                    file: rel_path.to_string(),
                    line: node.start_position().row + 1,
                    end_line: node.end_position().row + 1,
                    exported: is_kotlin_exported(node, src),
                    language: "kotlin".to_string(),
                    implements: Vec::new(),
                    methods: Vec::new(),
                });
            }
            return;
        }
        "function_declaration" => {
            let (recv, name) = find_kotlin_func_name(node, src);
            if !name.is_empty() {
                let container = if !recv.is_empty() {
                    recv
                } else {
                    type_stack.last().cloned().unwrap_or_default()
                };
                let kind = if container.is_empty() {
                    "func"
                } else {
                    "method"
                };
                let next_caller = if container.is_empty() {
                    name.clone()
                } else {
                    format!("{container}.{name}")
                };
                pf.symbols.push(Symbol {
                    name,
                    kind: kind.to_string(),
                    container,
                    signature: first_line_signature(node, src),
                    doc: leading_doc_comment(node, lines),
                    file: rel_path.to_string(),
                    line: node.start_position().row + 1,
                    end_line: node.end_position().row + 1,
                    exported: is_kotlin_exported(node, src),
                    language: "kotlin".to_string(),
                    implements: Vec::new(),
                    methods: Vec::new(),
                });
                let mut c = node.walk();
                for ch in node.named_children(&mut c) {
                    walk_kotlin(ch, src, rel_path, lines, type_stack, &next_caller, pf, refs);
                }
                return;
            }
        }
        "property_declaration" if type_stack.is_empty() && caller.is_empty() => {
            let raw = node_text(node, src);
            let is_val = raw.contains("val ");
            if let Some(name) = find_kotlin_property_name(node, src) {
                pf.symbols.push(Symbol {
                    name,
                    kind: if is_val { "const" } else { "var" }.to_string(),
                    container: String::new(),
                    signature: first_line_signature(node, src),
                    doc: leading_doc_comment(node, lines),
                    file: rel_path.to_string(),
                    line: node.start_position().row + 1,
                    end_line: node.end_position().row + 1,
                    exported: is_kotlin_exported(node, src),
                    language: "kotlin".to_string(),
                    implements: Vec::new(),
                    methods: Vec::new(),
                });
            }
            return;
        }
        "call_expression" => {
            extract_kotlin_call_ref(node, src, rel_path, caller, lines, refs);
        }
        _ => {}
    }

    let mut c = node.walk();
    for ch in node.named_children(&mut c) {
        walk_kotlin(ch, src, rel_path, lines, type_stack, caller, pf, refs);
    }
}

fn kotlin_type_kind(node: Node<'_>, src: &str) -> &'static str {
    if node.kind() == "object_declaration" {
        return "class";
    }
    let header = first_line_signature(node, src);
    for tok in header.split_whitespace() {
        match tok {
            "interface" => return "interface",
            "enum" => return "enum",
            "class" => return "class",
            _ => {}
        }
    }
    "class"
}

fn is_kotlin_exported(node: Node<'_>, src: &str) -> bool {
    let mut c = node.walk();
    for ch in node.named_children(&mut c) {
        if ch.kind() == "modifiers" {
            let text = node_text(ch, src);
            for tok in text.split_whitespace() {
                if tok == "private" || tok == "protected" {
                    return false;
                }
            }
        }
    }
    true
}

fn find_kotlin_type_name(node: Node<'_>, src: &str) -> String {
    let mut c = node.walk();
    for ch in node.named_children(&mut c) {
        if ch.kind() == "identifier"
            || ch.kind() == "type_identifier"
            || ch.kind() == "simple_identifier"
        {
            return node_text(ch, src).trim().to_string();
        }
    }
    String::new()
}

fn find_kotlin_func_name(node: Node<'_>, src: &str) -> (String, String) {
    let mut recv = String::new();
    let mut name = String::new();
    let mut c = node.walk();
    for ch in node.named_children(&mut c) {
        match ch.kind() {
            "receiver_type" | "user_type" | "nullable_type" if name.is_empty() => {
                recv = strip_generic_type_name(node_text(ch, src));
            }
            "identifier" | "simple_identifier" => {
                name = node_text(ch, src).trim().to_string();
                break;
            }
            "function_value_parameters" => break,
            _ => {}
        }
    }
    (recv, name)
}

fn find_kotlin_property_name(node: Node<'_>, src: &str) -> Option<String> {
    let mut c = node.walk();
    for ch in node.named_children(&mut c) {
        if ch.kind() == "variable_declaration" {
            let mut vc = ch.walk();
            for vch in ch.named_children(&mut vc) {
                if vch.kind() == "identifier" || vch.kind() == "simple_identifier" {
                    return Some(node_text(vch, src).trim().to_string());
                }
            }
        }
    }
    None
}

fn extract_kotlin_supertypes(node: Node<'_>, src: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut c = node.walk();
    for ch in node.named_children(&mut c) {
        if ch.kind() == "delegation_specifier" || ch.kind() == "delegation_specifiers" {
            collect_kotlin_delegation(ch, src, &mut out);
        }
    }
    out
}

fn collect_kotlin_delegation(node: Node<'_>, src: &str, out: &mut Vec<String>) {
    if node.kind() == "delegation_specifier" {
        let raw = node_text(node, src);
        let name = strip_generic_type_name(raw);
        push_unique(out, name);
        return;
    }
    let mut c = node.walk();
    for ch in node.named_children(&mut c) {
        collect_kotlin_delegation(ch, src, out);
    }
}

fn collect_kotlin_interface_methods(node: Node<'_>, src: &str, out: &mut Vec<String>) {
    if node.kind() == "function_declaration" {
        let (_, name) = find_kotlin_func_name(node, src);
        push_unique(out, name);
        return;
    }
    let mut c = node.walk();
    for ch in node.named_children(&mut c) {
        if ch.kind() == "class_body" || ch.kind() == "function_declaration" {
            collect_kotlin_interface_methods(ch, src, out);
        }
    }
}

fn extract_kotlin_call_ref(
    node: Node<'_>,
    src: &str,
    rel_path: &str,
    caller: &str,
    lines: &[&str],
    refs: &mut RefCollector,
) {
    let Some(callee) = node.named_child(0) else {
        return;
    };
    let line = callee.start_position().row + 1;
    match callee.kind() {
        "identifier" | "simple_identifier" => {
            let sym = node_text(callee, src).trim();
            if !is_kotlin_call_skip(sym) {
                refs.add(sym, "", rel_path, line, caller, "call", lines);
            }
        }
        "navigation_expression" => {
            let count = callee.named_child_count();
            if count >= 2
                && let Ok(last_idx) = u32::try_from(count - 1)
                && let Some(target) = callee.named_child(0)
                && let Some(suffix) = callee.named_child(last_idx)
            {
                let sym = node_text(suffix, src).trim().trim_start_matches('.');
                let container = node_text(target, src)
                    .trim()
                    .rsplit('.')
                    .next()
                    .unwrap_or("")
                    .trim();
                if !sym.is_empty() && !is_kotlin_call_skip(sym) {
                    refs.add(sym, container, rel_path, line, caller, "call", lines);
                }
            }
        }
        _ => {}
    }
}
