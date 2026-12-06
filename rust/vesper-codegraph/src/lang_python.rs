use tree_sitter::{Node, Parser};

use crate::protocol::{ParsedFile, Symbol};
use crate::util::{
    MAX_DOC_CHARS, RefCollector, clip_runes, first_line_signature, leading_doc_comment, node_text,
    push_unique, split_lines, strip_generic_type_name,
};

fn is_python_builtin(sym: &str) -> bool {
    matches!(
        sym,
        "abs"
            | "all"
            | "any"
            | "bool"
            | "bytes"
            | "callable"
            | "chr"
            | "classmethod"
            | "dict"
            | "dir"
            | "enumerate"
            | "filter"
            | "float"
            | "frozenset"
            | "getattr"
            | "hasattr"
            | "hash"
            | "id"
            | "input"
            | "int"
            | "isinstance"
            | "issubclass"
            | "iter"
            | "len"
            | "list"
            | "map"
            | "max"
            | "min"
            | "next"
            | "object"
            | "open"
            | "ord"
            | "pow"
            | "print"
            | "property"
            | "range"
            | "repr"
            | "reversed"
            | "round"
            | "set"
            | "setattr"
            | "slice"
            | "sorted"
            | "staticmethod"
            | "str"
            | "sum"
            | "super"
            | "tuple"
            | "type"
            | "vars"
            | "zip"
    )
}

pub fn parse(rel_path: &str, content: &str) -> ParsedFile {
    let mut pf = ParsedFile {
        path: rel_path.to_string(),
        language: "python".to_string(),
        package: String::new(),
        imports: Vec::new(),
        symbols: Vec::new(),
        references: Vec::new(),
    };

    let mut parser = Parser::new();
    if parser
        .set_language(&tree_sitter_python::LANGUAGE.into())
        .is_err()
    {
        return pf;
    }
    let Some(tree) = parser.parse(content, None) else {
        return pf;
    };

    let lines = split_lines(content);
    let mut refs = RefCollector::new();
    let mut class_stack: Vec<String> = Vec::new();
    walk_python(
        tree.root_node(),
        content,
        rel_path,
        &lines,
        &mut class_stack,
        "",
        &mut pf,
        &mut refs,
    );

    pf.references = refs.refs;
    pf
}

#[allow(clippy::too_many_arguments)]
fn walk_python(
    node: Node<'_>,
    src: &str,
    rel_path: &str,
    lines: &[&str],
    class_stack: &mut Vec<String>,
    caller: &str,
    pf: &mut ParsedFile,
    refs: &mut RefCollector,
) {
    match node.kind() {
        "import_statement" => {
            let mut c = node.walk();
            for ch in node.named_children(&mut c) {
                match ch.kind() {
                    "dotted_name" => {
                        push_unique(&mut pf.imports, node_text(ch, src).trim().to_string())
                    }
                    "aliased_import" => {
                        if let Some(name) = ch.child_by_field_name("name") {
                            push_unique(&mut pf.imports, node_text(name, src).trim().to_string());
                        }
                    }
                    _ => {}
                }
            }
            return;
        }
        "import_from_statement" => {
            if let Some(module_node) = node.child_by_field_name("module_name") {
                push_unique(
                    &mut pf.imports,
                    node_text(module_node, src).trim().to_string(),
                );
            }
            return;
        }
        "decorated_definition" => {
            if let Some(def) = node.child_by_field_name("definition") {
                walk_python(def, src, rel_path, lines, class_stack, caller, pf, refs);
            }
            return;
        }
        "class_definition" => {
            if let Some(name_node) = node.child_by_field_name("name") {
                let name = node_text(name_node, src).trim().to_string();
                let mut implements = Vec::new();
                if let Some(supers) = node.child_by_field_name("superclasses") {
                    let mut sc = supers.walk();
                    for arg in supers.named_children(&mut sc) {
                        if arg.kind() == "keyword_argument" {
                            continue;
                        }
                        let base = strip_generic_type_name(node_text(arg, src));
                        if base != "object" && !base.is_empty() {
                            push_unique(&mut implements, base);
                        }
                    }
                }
                let line = node.start_position().row + 1;
                for base in &implements {
                    refs.add(base, "", rel_path, line, &name, "conformance", lines);
                }
                let doc = extract_python_doc(node, src, lines);
                pf.symbols.push(Symbol {
                    name: name.clone(),
                    kind: "class".to_string(),
                    container: class_stack.last().cloned().unwrap_or_default(),
                    signature: first_line_signature_py(node, src),
                    doc,
                    file: rel_path.to_string(),
                    line,
                    end_line: node.end_position().row + 1,
                    exported: !name.starts_with('_'),
                    language: "python".to_string(),
                    implements,
                    methods: Vec::new(),
                });
                class_stack.push(name.clone());
                if let Some(body) = node.child_by_field_name("body") {
                    let mut c = body.walk();
                    for ch in body.named_children(&mut c) {
                        walk_python(ch, src, rel_path, lines, class_stack, &name, pf, refs);
                    }
                }
                class_stack.pop();
                return;
            }
        }
        "function_definition" => {
            if let Some(name_node) = node.child_by_field_name("name") {
                let name = node_text(name_node, src).trim().to_string();
                let container = class_stack.last().cloned().unwrap_or_default();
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
                let doc = extract_python_doc(node, src, lines);
                pf.symbols.push(Symbol {
                    name: name.clone(),
                    kind: kind.to_string(),
                    container,
                    signature: first_line_signature_py(node, src),
                    doc,
                    file: rel_path.to_string(),
                    line: node.start_position().row + 1,
                    end_line: node.end_position().row + 1,
                    exported: !name.starts_with('_') || name == "__init__",
                    language: "python".to_string(),
                    implements: Vec::new(),
                    methods: Vec::new(),
                });
                if let Some(body) = node.child_by_field_name("body") {
                    walk_python(
                        body,
                        src,
                        rel_path,
                        lines,
                        class_stack,
                        &next_caller,
                        pf,
                        refs,
                    );
                }
                return;
            }
        }
        "assignment" if class_stack.is_empty() && caller.is_empty() => {
            if let Some(left) = node.child_by_field_name("left")
                && left.kind() == "identifier"
            {
                let name = node_text(left, src).trim().to_string();
                let is_upper_const = name.len() >= 2
                    && name
                        .chars()
                        .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
                    && name.chars().any(|c| c.is_ascii_uppercase());
                if is_upper_const {
                    pf.symbols.push(Symbol {
                        name: name.clone(),
                        kind: "const".to_string(),
                        container: String::new(),
                        signature: first_line_signature(node, src),
                        doc: leading_doc_comment(node, lines),
                        file: rel_path.to_string(),
                        line: node.start_position().row + 1,
                        end_line: node.end_position().row + 1,
                        exported: !name.starts_with('_'),
                        language: "python".to_string(),
                        implements: Vec::new(),
                        methods: Vec::new(),
                    });
                }
            }
        }
        "call" => {
            if let Some(func) = node.child_by_field_name("function") {
                let line = func.start_position().row + 1;
                match func.kind() {
                    "identifier" => {
                        let sym = node_text(func, src).trim();
                        if !is_python_builtin(sym) {
                            refs.add(sym, "", rel_path, line, caller, "call", lines);
                        }
                    }
                    "attribute" => {
                        let attr = func
                            .child_by_field_name("attribute")
                            .map(|n| node_text(n, src).trim())
                            .unwrap_or("");
                        let obj = func
                            .child_by_field_name("object")
                            .map(|n| py_expr_tail(n, src))
                            .unwrap_or_default();
                        if !attr.is_empty() && !is_python_builtin(attr) {
                            refs.add(attr, &obj, rel_path, line, caller, "call", lines);
                        }
                    }
                    _ => {}
                }
            }
        }
        _ => {}
    }

    let mut c = node.walk();
    for ch in node.named_children(&mut c) {
        walk_python(ch, src, rel_path, lines, class_stack, caller, pf, refs);
    }
}

fn first_line_signature_py(node: Node<'_>, src: &str) -> String {
    let raw = node_text(node, src);
    let head = raw.lines().next().unwrap_or(raw).trim_end_matches(':');
    clip_runes(head, crate::util::MAX_SIG_CHARS)
}

fn extract_python_doc(node: Node<'_>, src: &str, lines: &[&str]) -> String {
    if let Some(body) = node.child_by_field_name("body")
        && let Some(first) = body.named_child(0)
        && first.kind() == "expression_statement"
        && let Some(str_node) = first.named_child(0)
        && str_node.kind() == "string"
    {
        let raw = node_text(str_node, src).trim();
        let inner = raw
            .trim_start_matches("\"\"\"")
            .trim_start_matches("'''")
            .trim_start_matches('"')
            .trim_start_matches('\'')
            .trim_end_matches("\"\"\"")
            .trim_end_matches("'''")
            .trim_end_matches('"')
            .trim_end_matches('\'')
            .trim();
        let doc_lines: Vec<String> = inner.lines().map(|l| l.trim().to_string()).collect();
        let formatted = crate::util::format_doc_lines(&doc_lines);
        if !formatted.is_empty() {
            return clip_runes(&formatted, MAX_DOC_CHARS);
        }
    }
    let anchor = node
        .parent()
        .filter(|p| p.kind() == "decorated_definition")
        .unwrap_or(node);
    leading_doc_comment(anchor, lines)
}

fn py_expr_tail(node: Node<'_>, src: &str) -> String {
    match node.kind() {
        "identifier" => node_text(node, src).trim().to_string(),
        "attribute" => node
            .child_by_field_name("attribute")
            .map(|n| node_text(n, src).trim().to_string())
            .unwrap_or_default(),
        _ => String::new(),
    }
}
