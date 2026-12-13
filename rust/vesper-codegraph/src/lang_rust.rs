use tree_sitter::{Node, Parser};

use crate::protocol::{ParsedFile, Symbol};
use crate::util::{
    RefCollector, first_line_signature, leading_doc_comment, node_text, push_unique, split_lines,
    strip_generic_type_name,
};

fn is_rust_call_skip(sym: &str) -> bool {
    matches!(
        sym,
        "Some"
            | "None"
            | "Ok"
            | "Err"
            | "Box"
            | "Vec"
            | "String"
            | "clone"
            | "to_string"
            | "into"
            | "from"
            | "unwrap"
            | "expect"
            | "unwrap_or"
            | "unwrap_or_default"
            | "is_some"
            | "is_none"
            | "is_ok"
            | "is_err"
            | "as_ref"
            | "as_str"
            | "iter"
            | "into_iter"
            | "collect"
            | "len"
            | "is_empty"
            | "push"
    )
}

pub fn parse(rel_path: &str, content: &str) -> ParsedFile {
    let mut pf = ParsedFile {
        path: rel_path.to_string(),
        language: "rust".to_string(),
        package: String::new(),
        imports: Vec::new(),
        symbols: Vec::new(),
        references: Vec::new(),
    };

    let mut parser = Parser::new();
    if parser
        .set_language(&tree_sitter_rust::LANGUAGE.into())
        .is_err()
    {
        return pf;
    }
    let Some(tree) = parser.parse(content, None) else {
        return pf;
    };

    let lines = split_lines(content);
    let mut refs = RefCollector::new();
    let mut impl_stack: Vec<String> = Vec::new();
    walk_rust(
        tree.root_node(),
        content,
        rel_path,
        &lines,
        &mut impl_stack,
        "",
        &mut pf,
        &mut refs,
    );

    pf.references = refs.refs;
    pf
}

#[allow(clippy::too_many_arguments)]
fn walk_rust(
    node: Node<'_>,
    src: &str,
    rel_path: &str,
    lines: &[&str],
    impl_stack: &mut Vec<String>,
    caller: &str,
    pf: &mut ParsedFile,
    refs: &mut RefCollector,
) {
    match node.kind() {
        "use_declaration" => {
            if let Some(arg) = node.child_by_field_name("argument") {
                let raw = node_text(arg, src).trim().trim_end_matches(';').to_string();
                push_unique(&mut pf.imports, raw);
            }
            return;
        }
        "struct_item" | "enum_item" => {
            let kind = if node.kind() == "struct_item" {
                "struct"
            } else {
                "enum"
            };
            if let Some(name_node) = node.child_by_field_name("name") {
                let name = node_text(name_node, src).trim().to_string();
                pf.symbols.push(Symbol {
                    name,
                    kind: kind.to_string(),
                    container: String::new(),
                    signature: first_line_signature(node, src),
                    doc: leading_doc_comment(node, lines),
                    file: rel_path.to_string(),
                    line: node.start_position().row + 1,
                    end_line: node.end_position().row + 1,
                    exported: is_rust_exported(node, src),
                    language: "rust".to_string(),
                    implements: Vec::new(),
                    methods: Vec::new(),
                });
            }
            return;
        }
        "trait_item" => {
            if let Some(name_node) = node.child_by_field_name("name") {
                let name = node_text(name_node, src).trim().to_string();
                let mut methods = Vec::new();
                if let Some(body) = node.child_by_field_name("body") {
                    collect_rust_trait_methods(body, src, &mut methods);
                }
                pf.symbols.push(Symbol {
                    name,
                    kind: "interface".to_string(),
                    container: String::new(),
                    signature: first_line_signature(node, src),
                    doc: leading_doc_comment(node, lines),
                    file: rel_path.to_string(),
                    line: node.start_position().row + 1,
                    end_line: node.end_position().row + 1,
                    exported: is_rust_exported(node, src),
                    language: "rust".to_string(),
                    implements: Vec::new(),
                    methods,
                });
            }
            return;
        }
        "type_item" => {
            if let Some(name_node) = node.child_by_field_name("name") {
                let name = node_text(name_node, src).trim().to_string();
                pf.symbols.push(Symbol {
                    name,
                    kind: "type".to_string(),
                    container: impl_stack.last().cloned().unwrap_or_default(),
                    signature: first_line_signature(node, src),
                    doc: leading_doc_comment(node, lines),
                    file: rel_path.to_string(),
                    line: node.start_position().row + 1,
                    end_line: node.end_position().row + 1,
                    exported: is_rust_exported(node, src),
                    language: "rust".to_string(),
                    implements: Vec::new(),
                    methods: Vec::new(),
                });
            }
            return;
        }
        "const_item" | "static_item" => {
            if let Some(name_node) = node.child_by_field_name("name") {
                let name = node_text(name_node, src).trim().to_string();
                pf.symbols.push(Symbol {
                    name,
                    kind: "const".to_string(),
                    container: impl_stack.last().cloned().unwrap_or_default(),
                    signature: first_line_signature(node, src),
                    doc: leading_doc_comment(node, lines),
                    file: rel_path.to_string(),
                    line: node.start_position().row + 1,
                    end_line: node.end_position().row + 1,
                    exported: is_rust_exported(node, src),
                    language: "rust".to_string(),
                    implements: Vec::new(),
                    methods: Vec::new(),
                });
            }
            return;
        }
        "impl_item" => {
            let target_type = node
                .child_by_field_name("type")
                .map(|n| strip_generic_type_name(node_text(n, src)))
                .unwrap_or_default();
            let trait_name = node
                .child_by_field_name("trait")
                .map(|n| strip_generic_type_name(node_text(n, src)))
                .unwrap_or_default();

            if !target_type.is_empty() && !trait_name.is_empty() {
                let line = node.start_position().row + 1;
                refs.add(
                    &trait_name,
                    "",
                    rel_path,
                    line,
                    &target_type,
                    "conformance",
                    lines,
                );
                // Emitting an `extension` symbol lets the indexer's existing extension-conformance
                // propagator attach the trait to the base struct/enum automatically.
                pf.symbols.push(Symbol {
                    name: target_type.clone(),
                    kind: "extension".to_string(),
                    container: String::new(),
                    signature: first_line_signature(node, src),
                    doc: leading_doc_comment(node, lines),
                    file: rel_path.to_string(),
                    line,
                    end_line: node.end_position().row + 1,
                    exported: true,
                    language: "rust".to_string(),
                    implements: vec![trait_name],
                    methods: Vec::new(),
                });
            }

            if !target_type.is_empty() {
                impl_stack.push(target_type.clone());
                if let Some(body) = node.child_by_field_name("body") {
                    let mut c = body.walk();
                    for ch in body.named_children(&mut c) {
                        walk_rust(ch, src, rel_path, lines, impl_stack, &target_type, pf, refs);
                    }
                }
                impl_stack.pop();
                return;
            }
        }
        "function_item" => {
            if let Some(name_node) = node.child_by_field_name("name") {
                let name = node_text(name_node, src).trim().to_string();
                let container = impl_stack.last().cloned().unwrap_or_default();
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
                    exported: is_rust_exported(node, src),
                    language: "rust".to_string(),
                    implements: Vec::new(),
                    methods: Vec::new(),
                });
                if let Some(body) = node.child_by_field_name("body") {
                    walk_rust(
                        body,
                        src,
                        rel_path,
                        lines,
                        impl_stack,
                        &next_caller,
                        pf,
                        refs,
                    );
                }
                return;
            }
        }
        "call_expression" => {
            if let Some(func) = node.child_by_field_name("function") {
                let line = func.start_position().row + 1;
                match func.kind() {
                    "identifier" => {
                        let sym = node_text(func, src).trim();
                        if !is_rust_call_skip(sym) {
                            refs.add(sym, "", rel_path, line, caller, "call", lines);
                        }
                    }
                    "field_expression" => {
                        let field = func
                            .child_by_field_name("field")
                            .map(|n| node_text(n, src).trim())
                            .unwrap_or("");
                        let obj = func
                            .child_by_field_name("value")
                            .map(|n| rust_expr_tail(n, src))
                            .unwrap_or_default();
                        if !field.is_empty() && !is_rust_call_skip(field) {
                            refs.add(field, &obj, rel_path, line, caller, "call", lines);
                        }
                    }
                    "scoped_identifier" => {
                        let name = func
                            .child_by_field_name("name")
                            .map(|n| node_text(n, src).trim())
                            .unwrap_or("");
                        let path = func
                            .child_by_field_name("path")
                            .map(|n| strip_generic_type_name(node_text(n, src)))
                            .unwrap_or_default();
                        if !name.is_empty() && !is_rust_call_skip(name) {
                            refs.add(name, &path, rel_path, line, caller, "call", lines);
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
        walk_rust(ch, src, rel_path, lines, impl_stack, caller, pf, refs);
    }
}

fn is_rust_exported(node: Node<'_>, src: &str) -> bool {
    let mut c = node.walk();
    for ch in node.named_children(&mut c) {
        if ch.kind() == "visibility_modifier" {
            let vis = node_text(ch, src).trim();
            return vis == "pub";
        }
    }
    false
}

fn collect_rust_trait_methods(body: Node<'_>, src: &str, out: &mut Vec<String>) {
    let mut c = body.walk();
    for ch in body.named_children(&mut c) {
        if (ch.kind() == "function_signature_item" || ch.kind() == "function_item")
            && let Some(name) = ch.child_by_field_name("name")
        {
            push_unique(out, node_text(name, src).trim().to_string());
        }
    }
}

fn rust_expr_tail(node: Node<'_>, src: &str) -> String {
    match node.kind() {
        "identifier" | "self" => node_text(node, src).trim().to_string(),
        "field_expression" => node
            .child_by_field_name("field")
            .map(|n| node_text(n, src).trim().to_string())
            .unwrap_or_default(),
        _ => String::new(),
    }
}
