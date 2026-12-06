use tree_sitter::{Node, Parser};

use crate::protocol::{ParsedFile, Symbol};
use crate::util::{
    RefCollector, first_line_signature, leading_doc_comment, node_text, push_unique, split_lines,
    strip_generic_type_name,
};

fn is_swift_call_skip(sym: &str) -> bool {
    matches!(
        sym,
        "if" | "guard"
            | "switch"
            | "for"
            | "while"
            | "repeat"
            | "return"
            | "catch"
            | "throw"
            | "throws"
            | "rethrows"
            | "try"
            | "as"
            | "is"
            | "in"
            | "where"
            | "case"
            | "default"
            | "defer"
            | "do"
            | "else"
            | "init"
            | "deinit"
            | "func"
            | "class"
            | "struct"
            | "enum"
            | "actor"
            | "protocol"
            | "extension"
            | "typealias"
            | "import"
            | "let"
            | "var"
            | "mutating"
            | "override"
            | "private"
            | "fileprivate"
            | "internal"
            | "public"
            | "open"
            | "static"
            | "final"
            | "weak"
            | "unowned"
            | "lazy"
            | "super"
            | "self"
            | "Self"
            | "nil"
            | "true"
            | "false"
            | "print"
            | "debugPrint"
            | "assert"
            | "precondition"
            | "fatalError"
            | "type"
            | "available"
            | "selector"
            | "keyPath"
            | "sizeof"
            | "associatedtype"
            | "subscript"
            | "get"
            | "set"
            | "willSet"
            | "didSet"
            | "async"
            | "await"
    )
}

pub fn parse(rel_path: &str, content: &str) -> ParsedFile {
    let mut pf = ParsedFile {
        path: rel_path.to_string(),
        language: "swift".to_string(),
        package: String::new(),
        imports: Vec::new(),
        symbols: Vec::new(),
        references: Vec::new(),
    };

    let mut parser = Parser::new();
    if parser
        .set_language(&tree_sitter_swift::LANGUAGE.into())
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
    walk_swift(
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
fn walk_swift(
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
        "import_declaration" => {
            if let Some(mod_name) = extract_swift_import_module(node, src) {
                push_unique(&mut pf.imports, mod_name);
            }
            return;
        }
        "protocol_declaration" => {
            let name = find_swift_decl_name(node, src);
            if !name.is_empty() {
                let implements = extract_swift_inheritance(node, src);
                let mut methods = Vec::new();
                collect_swift_protocol_methods(node, src, &mut methods);
                let line = node.start_position().row + 1;
                for parent in &implements {
                    refs.add(parent, "", rel_path, line, &name, "conformance", lines);
                }
                pf.symbols.push(Symbol {
                    name: name.clone(),
                    kind: "protocol".to_string(),
                    container: type_stack.last().cloned().unwrap_or_default(),
                    signature: first_line_signature(node, src),
                    doc: leading_doc_comment(node, lines),
                    file: rel_path.to_string(),
                    line,
                    end_line: node.end_position().row + 1,
                    exported: is_swift_exported(node, src),
                    language: "swift".to_string(),
                    implements,
                    methods,
                });
            }
            return;
        }
        "class_declaration" => {
            let kind = swift_type_kind(node, src);
            let name = find_swift_decl_name(node, src);
            if !name.is_empty() {
                let implements = extract_swift_inheritance(node, src);
                let line = node.start_position().row + 1;
                for parent in &implements {
                    refs.add(parent, "", rel_path, line, &name, "conformance", lines);
                }
                let container = if kind == "extension" {
                    String::new()
                } else {
                    type_stack.last().cloned().unwrap_or_default()
                };
                pf.symbols.push(Symbol {
                    name: name.clone(),
                    kind: kind.to_string(),
                    container,
                    signature: first_line_signature(node, src),
                    doc: leading_doc_comment(node, lines),
                    file: rel_path.to_string(),
                    line,
                    end_line: node.end_position().row + 1,
                    exported: is_swift_exported(node, src),
                    language: "swift".to_string(),
                    implements,
                    methods: Vec::new(),
                });
                type_stack.push(name.clone());
                let mut c = node.walk();
                for ch in node.named_children(&mut c) {
                    walk_swift(ch, src, rel_path, lines, type_stack, &name, pf, refs);
                }
                type_stack.pop();
                return;
            }
        }
        "function_declaration" | "init_declaration" => {
            let is_init = node.kind() == "init_declaration";
            let name = if is_init {
                "init".to_string()
            } else {
                find_swift_func_name(node, src)
            };
            if !name.is_empty() {
                let container = type_stack.last().cloned().unwrap_or_default();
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
                    exported: is_swift_exported(node, src),
                    language: "swift".to_string(),
                    implements: Vec::new(),
                    methods: Vec::new(),
                });
                let mut c = node.walk();
                for ch in node.named_children(&mut c) {
                    walk_swift(ch, src, rel_path, lines, type_stack, &next_caller, pf, refs);
                }
                return;
            }
        }
        "typealias_declaration" => {
            let name = find_swift_decl_name(node, src);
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
                    exported: is_swift_exported(node, src),
                    language: "swift".to_string(),
                    implements: Vec::new(),
                    methods: Vec::new(),
                });
            }
            return;
        }
        "call_expression" => {
            extract_swift_call_ref(node, src, rel_path, caller, lines, refs);
        }
        _ => {}
    }

    let mut c = node.walk();
    for ch in node.named_children(&mut c) {
        walk_swift(ch, src, rel_path, lines, type_stack, caller, pf, refs);
    }
}

fn extract_swift_import_module(node: Node<'_>, src: &str) -> Option<String> {
    let mut c = node.walk();
    for ch in node.named_children(&mut c) {
        if ch.kind() == "identifier" {
            let text = node_text(ch, src).trim();
            let root_mod = text.split('.').next().unwrap_or(text).trim();
            if !root_mod.is_empty() {
                return Some(root_mod.to_string());
            }
        }
    }
    None
}

fn swift_type_kind(node: Node<'_>, src: &str) -> &'static str {
    let mut c = node.walk();
    for ch in node.children(&mut c) {
        match node_text(ch, src).trim() {
            "struct" => return "struct",
            "enum" => return "enum",
            "actor" => return "actor",
            "extension" => return "extension",
            "class" => return "class",
            _ => {}
        }
    }
    "class"
}

fn is_swift_exported(node: Node<'_>, src: &str) -> bool {
    let mut c = node.walk();
    for ch in node.named_children(&mut c) {
        if ch.kind() == "modifiers" {
            let text = node_text(ch, src);
            for tok in text.split_whitespace() {
                if tok == "private" || tok == "fileprivate" {
                    return false;
                }
            }
        }
    }
    true
}

fn find_swift_decl_name(node: Node<'_>, src: &str) -> String {
    if let Some(n) = node.child_by_field_name("name") {
        return strip_generic_type_name(node_text(n, src));
    }
    let mut c = node.walk();
    for ch in node.named_children(&mut c) {
        match ch.kind() {
            "type_identifier" | "simple_identifier" => {
                return strip_generic_type_name(node_text(ch, src));
            }
            "user_type" => {
                return strip_generic_type_name(node_text(ch, src));
            }
            _ => {}
        }
    }
    String::new()
}

fn find_swift_func_name(node: Node<'_>, src: &str) -> String {
    if let Some(n) = node.child_by_field_name("name") {
        return node_text(n, src).trim().to_string();
    }
    let mut c = node.walk();
    for ch in node.named_children(&mut c) {
        if ch.kind() == "simple_identifier" {
            return node_text(ch, src).trim().to_string();
        }
    }
    String::new()
}

fn extract_swift_inheritance(node: Node<'_>, src: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut c = node.walk();
    for ch in node.named_children(&mut c) {
        if ch.kind() == "inheritance_specifier" {
            let name = strip_generic_type_name(node_text(ch, src));
            push_unique(&mut out, name);
        }
    }
    out
}

fn collect_swift_protocol_methods(node: Node<'_>, src: &str, out: &mut Vec<String>) {
    if node.kind() == "protocol_function_declaration" || node.kind() == "function_declaration" {
        let name = find_swift_func_name(node, src);
        push_unique(out, name);
        return;
    }
    let mut c = node.walk();
    for ch in node.named_children(&mut c) {
        collect_swift_protocol_methods(ch, src, out);
    }
}

fn extract_swift_call_ref(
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
        "simple_identifier" => {
            let sym = node_text(callee, src).trim();
            if !is_swift_call_skip(sym) {
                refs.add(sym, "", rel_path, line, caller, "call", lines);
            }
        }
        "navigation_expression" => {
            let target = callee
                .child_by_field_name("target")
                .or_else(|| callee.named_child(0));
            let suffix = callee
                .child_by_field_name("suffix")
                .or_else(|| callee.named_child(1));
            let sym = suffix
                .map(|s| node_text(s, src).trim().trim_start_matches('.').to_string())
                .unwrap_or_default();
            let container = target.map(|t| swift_expr_tail(t, src)).unwrap_or_default();
            if !sym.is_empty() && !is_swift_call_skip(&sym) {
                refs.add(&sym, &container, rel_path, line, caller, "call", lines);
            }
        }
        _ => {}
    }
}

fn swift_expr_tail(node: Node<'_>, src: &str) -> String {
    match node.kind() {
        "simple_identifier" => node_text(node, src).trim().to_string(),
        "navigation_expression" => node
            .child_by_field_name("suffix")
            .or_else(|| node.named_child(1))
            .map(|s| node_text(s, src).trim().trim_start_matches('.').to_string())
            .unwrap_or_default(),
        _ => String::new(),
    }
}
