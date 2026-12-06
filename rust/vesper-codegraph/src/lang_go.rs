use tree_sitter::{Node, Parser};

use crate::protocol::{ParsedFile, Symbol};
use crate::util::{
    RefCollector, first_line_signature, leading_doc_comment, node_text, push_unique, split_lines,
    strip_generic_type_name,
};

fn is_go_builtin(name: &str) -> bool {
    matches!(
        name,
        "any"
            | "append"
            | "bool"
            | "byte"
            | "cap"
            | "clear"
            | "close"
            | "comparable"
            | "complex"
            | "complex64"
            | "complex128"
            | "copy"
            | "delete"
            | "error"
            | "false"
            | "float32"
            | "float64"
            | "imag"
            | "int"
            | "int8"
            | "int16"
            | "int32"
            | "int64"
            | "iota"
            | "len"
            | "make"
            | "max"
            | "min"
            | "new"
            | "nil"
            | "panic"
            | "print"
            | "println"
            | "real"
            | "recover"
            | "rune"
            | "string"
            | "true"
            | "uint"
            | "uint8"
            | "uint16"
            | "uint32"
            | "uint64"
            | "uintptr"
    )
}

fn is_go_exported(name: &str) -> bool {
    name.chars().next().is_some_and(|c| c.is_uppercase())
}

pub fn parse(rel_path: &str, content: &str) -> ParsedFile {
    let mut pf = ParsedFile {
        path: rel_path.to_string(),
        language: "go".to_string(),
        package: String::new(),
        imports: Vec::new(),
        symbols: Vec::new(),
        references: Vec::new(),
    };

    let mut parser = Parser::new();
    if parser
        .set_language(&tree_sitter_go::LANGUAGE.into())
        .is_err()
    {
        return pf;
    }
    let Some(tree) = parser.parse(content, None) else {
        return pf;
    };

    let lines = split_lines(content);
    let mut refs = RefCollector::new();
    let root = tree.root_node();

    let mut cursor = root.walk();
    for child in root.named_children(&mut cursor) {
        match child.kind() {
            "package_clause" => {
                if let Some(pkg_node) = child.named_child(0) {
                    let pkg = node_text(pkg_node, content).trim().to_string();
                    if !pkg.is_empty() {
                        pf.package = pkg.clone();
                        pf.symbols.push(Symbol {
                            name: pkg.clone(),
                            kind: "package".to_string(),
                            container: String::new(),
                            signature: format!("package {pkg}"),
                            doc: leading_doc_comment(child, &lines),
                            file: rel_path.to_string(),
                            line: child.start_position().row + 1,
                            end_line: 0,
                            exported: true,
                            language: "go".to_string(),
                            implements: Vec::new(),
                            methods: Vec::new(),
                        });
                    }
                }
            }
            "import_declaration" => {
                collect_go_imports(child, content, &mut pf.imports);
            }
            "function_declaration" => {
                if let Some(name_node) = child.child_by_field_name("name") {
                    let name = node_text(name_node, content).trim().to_string();
                    if !name.is_empty() {
                        pf.symbols.push(Symbol {
                            name: name.clone(),
                            kind: "func".to_string(),
                            container: String::new(),
                            signature: first_line_signature(child, content),
                            doc: leading_doc_comment(child, &lines),
                            file: rel_path.to_string(),
                            line: child.start_position().row + 1,
                            end_line: child.end_position().row + 1,
                            exported: is_go_exported(&name),
                            language: "go".to_string(),
                            implements: Vec::new(),
                            methods: Vec::new(),
                        });
                        if let Some(params) = child.child_by_field_name("parameters") {
                            collect_go_type_refs(
                                params, content, rel_path, &name, &lines, &mut refs,
                            );
                        }
                        if let Some(result) = child.child_by_field_name("result") {
                            collect_go_type_refs(
                                result, content, rel_path, &name, &lines, &mut refs,
                            );
                        }
                        if let Some(body) = child.child_by_field_name("body") {
                            collect_go_body_refs(body, content, rel_path, &name, &lines, &mut refs);
                        }
                    }
                }
            }
            "method_declaration" => {
                if let Some(name_node) = child.child_by_field_name("name") {
                    let name = node_text(name_node, content).trim().to_string();
                    let container = child
                        .child_by_field_name("receiver")
                        .map(|r| extract_go_receiver_type(r, content))
                        .unwrap_or_default();
                    let caller = if container.is_empty() {
                        name.clone()
                    } else {
                        format!("{container}.{name}")
                    };
                    if !name.is_empty() {
                        pf.symbols.push(Symbol {
                            name: name.clone(),
                            kind: "method".to_string(),
                            container: container.clone(),
                            signature: first_line_signature(child, content),
                            doc: leading_doc_comment(child, &lines),
                            file: rel_path.to_string(),
                            line: child.start_position().row + 1,
                            end_line: child.end_position().row + 1,
                            exported: is_go_exported(&name),
                            language: "go".to_string(),
                            implements: Vec::new(),
                            methods: Vec::new(),
                        });
                        if let Some(params) = child.child_by_field_name("parameters") {
                            collect_go_type_refs(
                                params, content, rel_path, &caller, &lines, &mut refs,
                            );
                        }
                        if let Some(result) = child.child_by_field_name("result") {
                            collect_go_type_refs(
                                result, content, rel_path, &caller, &lines, &mut refs,
                            );
                        }
                        if let Some(body) = child.child_by_field_name("body") {
                            collect_go_body_refs(
                                body, content, rel_path, &caller, &lines, &mut refs,
                            );
                        }
                    }
                }
            }
            "type_declaration" => {
                let decl_doc = leading_doc_comment(child, &lines);
                let mut tc = child.walk();
                for spec in child.named_children(&mut tc) {
                    if spec.kind() != "type_spec" && spec.kind() != "type_alias" {
                        continue;
                    }
                    let Some(name_node) = spec.child_by_field_name("name") else {
                        continue;
                    };
                    let name = node_text(name_node, content).trim().to_string();
                    if name.is_empty() {
                        continue;
                    }
                    let type_node = spec.child_by_field_name("type");
                    let mut kind = "type";
                    let mut methods = Vec::new();
                    if let Some(tn) = type_node {
                        match tn.kind() {
                            "struct_type" => {
                                kind = "struct";
                                collect_go_type_refs(
                                    tn, content, rel_path, &name, &lines, &mut refs,
                                );
                            }
                            "interface_type" => {
                                kind = "interface";
                                extract_go_interface_methods(tn, content, &mut methods);
                                collect_go_type_refs(
                                    tn, content, rel_path, &name, &lines, &mut refs,
                                );
                            }
                            _ => {
                                collect_go_type_refs(
                                    tn, content, rel_path, &name, &lines, &mut refs,
                                );
                            }
                        }
                    }
                    let doc = {
                        let spec_doc = leading_doc_comment(spec, &lines);
                        if spec_doc.is_empty() {
                            decl_doc.clone()
                        } else {
                            spec_doc
                        }
                    };
                    pf.symbols.push(Symbol {
                        name: name.clone(),
                        kind: kind.to_string(),
                        container: String::new(),
                        signature: first_line_signature(spec, content),
                        doc,
                        file: rel_path.to_string(),
                        line: spec.start_position().row + 1,
                        end_line: spec.end_position().row + 1,
                        exported: is_go_exported(&name),
                        language: "go".to_string(),
                        implements: Vec::new(),
                        methods,
                    });
                }
            }
            "const_declaration" | "var_declaration" => {
                let kind = if child.kind() == "const_declaration" {
                    "const"
                } else {
                    "var"
                };
                let decl_doc = leading_doc_comment(child, &lines);
                collect_go_value_specs(
                    child,
                    kind,
                    &decl_doc,
                    content,
                    rel_path,
                    &lines,
                    &mut pf.symbols,
                );
            }
            _ => {}
        }
    }

    pf.references = refs.refs;
    pf
}

fn collect_go_imports(node: Node<'_>, src: &str, out: &mut Vec<String>) {
    if node.kind() == "import_spec" {
        if let Some(path_node) = node.child_by_field_name("path") {
            let raw = node_text(path_node, src)
                .trim()
                .trim_matches('"')
                .trim_matches('`');
            push_unique(out, raw.to_string());
        }
        return;
    }
    let mut c = node.walk();
    for ch in node.named_children(&mut c) {
        collect_go_imports(ch, src, out);
    }
}

fn extract_go_receiver_type(recv: Node<'_>, src: &str) -> String {
    let mut c = recv.walk();
    for ch in recv.named_children(&mut c) {
        if ch.kind() == "parameter_declaration"
            && let Some(ty) = ch.child_by_field_name("type")
        {
            return strip_generic_type_name(node_text(ty, src));
        }
    }
    String::new()
}

fn extract_go_interface_methods(iface: Node<'_>, src: &str, out: &mut Vec<String>) {
    let mut c = iface.walk();
    for ch in iface.named_children(&mut c) {
        if ch.kind() == "method_elem" || ch.kind() == "method_spec" {
            if let Some(name_node) = ch.child_by_field_name("name") {
                push_unique(out, node_text(name_node, src).trim().to_string());
            } else if let Some(first) = ch.named_child(0)
                && first.kind() == "field_identifier"
            {
                push_unique(out, node_text(first, src).trim().to_string());
            }
        }
    }
}

fn collect_go_value_specs(
    node: Node<'_>,
    kind: &str,
    decl_doc: &str,
    src: &str,
    rel_path: &str,
    lines: &[&str],
    out: &mut Vec<Symbol>,
) {
    if node.kind() == "const_spec" || node.kind() == "var_spec" {
        let spec_doc = leading_doc_comment(node, lines);
        let doc = if spec_doc.is_empty() {
            decl_doc.to_string()
        } else {
            spec_doc
        };
        let sig = first_line_signature(node, src);
        let mut c = node.walk();
        for ch in node.children_by_field_name("name", &mut c) {
            let name = node_text(ch, src).trim().to_string();
            if name.is_empty() || name == "_" {
                continue;
            }
            out.push(Symbol {
                name: name.clone(),
                kind: kind.to_string(),
                container: String::new(),
                signature: sig.clone(),
                doc: doc.clone(),
                file: rel_path.to_string(),
                line: ch.start_position().row + 1,
                end_line: node.end_position().row + 1,
                exported: is_go_exported(&name),
                language: "go".to_string(),
                implements: Vec::new(),
                methods: Vec::new(),
            });
        }
        return;
    }
    let mut c = node.walk();
    for ch in node.named_children(&mut c) {
        collect_go_value_specs(ch, kind, decl_doc, src, rel_path, lines, out);
    }
}

fn collect_go_type_refs(
    node: Node<'_>,
    src: &str,
    rel_path: &str,
    caller: &str,
    lines: &[&str],
    refs: &mut RefCollector,
) {
    match node.kind() {
        "type_identifier" => {
            let name = node_text(node, src).trim();
            if !is_go_builtin(name) {
                refs.add(
                    name,
                    "",
                    rel_path,
                    node.start_position().row + 1,
                    caller,
                    "type_ref",
                    lines,
                );
            }
            return;
        }
        "qualified_type" => {
            let pkg = node
                .child_by_field_name("package")
                .map(|n| node_text(n, src).trim())
                .unwrap_or("");
            let name = node
                .child_by_field_name("name")
                .map(|n| node_text(n, src).trim())
                .unwrap_or("");
            if !name.is_empty() && !is_go_builtin(name) {
                refs.add(
                    name,
                    pkg,
                    rel_path,
                    node.start_position().row + 1,
                    caller,
                    "type_ref",
                    lines,
                );
            }
            return;
        }
        _ => {}
    }
    let mut c = node.walk();
    for ch in node.named_children(&mut c) {
        collect_go_type_refs(ch, src, rel_path, caller, lines, refs);
    }
}

fn collect_go_body_refs(
    node: Node<'_>,
    src: &str,
    rel_path: &str,
    caller: &str,
    lines: &[&str],
    refs: &mut RefCollector,
) {
    match node.kind() {
        "call_expression" => {
            if let Some(func) = node.child_by_field_name("function") {
                match func.kind() {
                    "identifier" => {
                        let name = node_text(func, src).trim();
                        if !is_go_builtin(name) {
                            refs.add(
                                name,
                                "",
                                rel_path,
                                func.start_position().row + 1,
                                caller,
                                "call",
                                lines,
                            );
                        }
                    }
                    "selector_expression" => {
                        let field = func
                            .child_by_field_name("field")
                            .map(|n| node_text(n, src).trim())
                            .unwrap_or("");
                        let container = func
                            .child_by_field_name("operand")
                            .map(|op| last_selector_ident(op, src))
                            .unwrap_or_default();
                        if !field.is_empty() && !is_go_builtin(field) {
                            refs.add(
                                field,
                                &container,
                                rel_path,
                                func.start_position().row + 1,
                                caller,
                                "call",
                                lines,
                            );
                        }
                    }
                    _ => {}
                }
            }
        }
        "composite_literal" => {
            if let Some(ty) = node.child_by_field_name("type") {
                collect_go_type_refs(ty, src, rel_path, caller, lines, refs);
            }
        }
        _ => {}
    }
    let mut c = node.walk();
    for ch in node.named_children(&mut c) {
        collect_go_body_refs(ch, src, rel_path, caller, lines, refs);
    }
}

fn last_selector_ident(node: Node<'_>, src: &str) -> String {
    match node.kind() {
        "identifier" | "field_identifier" => node_text(node, src).trim().to_string(),
        "selector_expression" => node
            .child_by_field_name("field")
            .map(|f| node_text(f, src).trim().to_string())
            .unwrap_or_default(),
        _ => String::new(),
    }
}
