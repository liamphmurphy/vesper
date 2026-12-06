use tree_sitter::{Node, Parser};

use crate::protocol::{ParsedFile, Symbol};
use crate::util::{
    RefCollector, first_line_signature, leading_doc_comment, node_text, push_unique, split_lines,
    strip_generic_type_name,
};

fn is_ts_call_skip(sym: &str) -> bool {
    matches!(
        sym,
        "if" | "else"
            | "for"
            | "while"
            | "do"
            | "switch"
            | "case"
            | "default"
            | "catch"
            | "try"
            | "finally"
            | "return"
            | "throw"
            | "new"
            | "typeof"
            | "instanceof"
            | "void"
            | "delete"
            | "in"
            | "of"
            | "await"
            | "yield"
            | "import"
            | "export"
            | "from"
            | "function"
            | "class"
            | "interface"
            | "type"
            | "enum"
            | "const"
            | "let"
            | "var"
            | "super"
            | "this"
            | "true"
            | "false"
            | "null"
            | "undefined"
            | "as"
            | "extends"
            | "implements"
            | "async"
            | "static"
            | "public"
            | "private"
            | "protected"
            | "readonly"
            | "abstract"
            | "override"
            | "get"
            | "set"
            | "constructor"
            | "require"
            | "console"
            | "log"
    )
}

pub fn parse(rel_path: &str, lang: &str, is_tsx: bool, content: &str) -> ParsedFile {
    let mut pf = ParsedFile {
        path: rel_path.to_string(),
        language: lang.to_string(),
        package: String::new(),
        imports: Vec::new(),
        symbols: Vec::new(),
        references: Vec::new(),
    };

    let mut parser = Parser::new();
    let ts_lang = match (lang, is_tsx) {
        ("ts", true) => tree_sitter_typescript::LANGUAGE_TSX.into(),
        ("ts", false) => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
        _ => tree_sitter_javascript::LANGUAGE.into(),
    };
    if parser.set_language(&ts_lang).is_err() {
        return pf;
    }
    let Some(tree) = parser.parse(content, None) else {
        return pf;
    };

    let lines = split_lines(content);
    let mut refs = RefCollector::new();
    let mut class_stack: Vec<String> = Vec::new();
    walk_ts(
        tree.root_node(),
        content,
        rel_path,
        lang,
        &lines,
        &mut class_stack,
        "",
        false,
        &mut pf,
        &mut refs,
    );

    pf.references = refs.refs;
    pf
}

#[allow(clippy::too_many_arguments)]
fn walk_ts(
    node: Node<'_>,
    src: &str,
    rel_path: &str,
    lang: &str,
    lines: &[&str],
    class_stack: &mut Vec<String>,
    caller: &str,
    exported_ctx: bool,
    pf: &mut ParsedFile,
    refs: &mut RefCollector,
) {
    match node.kind() {
        "import_statement" => {
            if let Some(source) = node.child_by_field_name("source") {
                push_unique(&mut pf.imports, unquote_ts_string(node_text(source, src)));
            }
            return;
        }
        "export_statement" => {
            if let Some(source) = node.child_by_field_name("source") {
                push_unique(&mut pf.imports, unquote_ts_string(node_text(source, src)));
            }
            let mut c = node.walk();
            for ch in node.named_children(&mut c) {
                walk_ts(
                    ch,
                    src,
                    rel_path,
                    lang,
                    lines,
                    class_stack,
                    caller,
                    true,
                    pf,
                    refs,
                );
            }
            return;
        }
        "interface_declaration" => {
            if let Some(name_node) = node.child_by_field_name("name") {
                let name = node_text(name_node, src).trim().to_string();
                let mut methods = Vec::new();
                if let Some(body) = node.child_by_field_name("body") {
                    collect_ts_interface_methods(body, src, &mut methods);
                }
                let implements = extract_ts_heritage(node, src);
                let line = node.start_position().row + 1;
                for parent in &implements {
                    refs.add(parent, "", rel_path, line, &name, "conformance", lines);
                }
                pf.symbols.push(Symbol {
                    name,
                    kind: "interface".to_string(),
                    container: String::new(),
                    signature: first_line_signature(node, src),
                    doc: leading_doc_comment(doc_anchor(node), lines),
                    file: rel_path.to_string(),
                    line,
                    end_line: node.end_position().row + 1,
                    exported: exported_ctx,
                    language: lang.to_string(),
                    implements,
                    methods,
                });
            }
            return;
        }
        "type_alias_declaration" => {
            if let Some(name_node) = node.child_by_field_name("name") {
                let name = node_text(name_node, src).trim().to_string();
                pf.symbols.push(Symbol {
                    name,
                    kind: "type".to_string(),
                    container: String::new(),
                    signature: first_line_signature(node, src),
                    doc: leading_doc_comment(doc_anchor(node), lines),
                    file: rel_path.to_string(),
                    line: node.start_position().row + 1,
                    end_line: node.end_position().row + 1,
                    exported: exported_ctx,
                    language: lang.to_string(),
                    implements: Vec::new(),
                    methods: Vec::new(),
                });
            }
            return;
        }
        "enum_declaration" => {
            if let Some(name_node) = node.child_by_field_name("name") {
                let name = node_text(name_node, src).trim().to_string();
                pf.symbols.push(Symbol {
                    name,
                    kind: "enum".to_string(),
                    container: String::new(),
                    signature: first_line_signature(node, src),
                    doc: leading_doc_comment(doc_anchor(node), lines),
                    file: rel_path.to_string(),
                    line: node.start_position().row + 1,
                    end_line: node.end_position().row + 1,
                    exported: exported_ctx,
                    language: lang.to_string(),
                    implements: Vec::new(),
                    methods: Vec::new(),
                });
            }
            return;
        }
        "class_declaration" | "abstract_class_declaration" => {
            if let Some(name_node) = node.child_by_field_name("name") {
                let name = node_text(name_node, src).trim().to_string();
                let implements = extract_ts_heritage(node, src);
                let line = node.start_position().row + 1;
                for parent in &implements {
                    refs.add(parent, "", rel_path, line, &name, "conformance", lines);
                }
                pf.symbols.push(Symbol {
                    name: name.clone(),
                    kind: "class".to_string(),
                    container: String::new(),
                    signature: first_line_signature(node, src),
                    doc: leading_doc_comment(doc_anchor(node), lines),
                    file: rel_path.to_string(),
                    line,
                    end_line: node.end_position().row + 1,
                    exported: exported_ctx,
                    language: lang.to_string(),
                    implements,
                    methods: Vec::new(),
                });
                class_stack.push(name.clone());
                if let Some(body) = node.child_by_field_name("body") {
                    let mut c = body.walk();
                    for ch in body.named_children(&mut c) {
                        walk_ts(
                            ch,
                            src,
                            rel_path,
                            lang,
                            lines,
                            class_stack,
                            &name,
                            false,
                            pf,
                            refs,
                        );
                    }
                }
                class_stack.pop();
                return;
            }
        }
        "method_definition" => {
            if let Some(name_node) = node.child_by_field_name("name") {
                let name = node_text(name_node, src).trim().to_string();
                let container = class_stack.last().cloned().unwrap_or_default();
                let next_caller = if container.is_empty() {
                    name.clone()
                } else {
                    format!("{container}.{name}")
                };
                if !name.is_empty() {
                    pf.symbols.push(Symbol {
                        name,
                        kind: "method".to_string(),
                        container,
                        signature: first_line_signature(node, src),
                        doc: leading_doc_comment(node, lines),
                        file: rel_path.to_string(),
                        line: node.start_position().row + 1,
                        end_line: node.end_position().row + 1,
                        exported: !node_text(node, src).trim_start().starts_with("private"),
                        language: lang.to_string(),
                        implements: Vec::new(),
                        methods: Vec::new(),
                    });
                    if let Some(body) = node.child_by_field_name("body") {
                        walk_ts(
                            body,
                            src,
                            rel_path,
                            lang,
                            lines,
                            class_stack,
                            &next_caller,
                            false,
                            pf,
                            refs,
                        );
                    }
                }
                return;
            }
        }
        "function_declaration" => {
            if let Some(name_node) = node.child_by_field_name("name") {
                let name = node_text(name_node, src).trim().to_string();
                if !name.is_empty() {
                    pf.symbols.push(Symbol {
                        name: name.clone(),
                        kind: "func".to_string(),
                        container: String::new(),
                        signature: first_line_signature(node, src),
                        doc: leading_doc_comment(doc_anchor(node), lines),
                        file: rel_path.to_string(),
                        line: node.start_position().row + 1,
                        end_line: node.end_position().row + 1,
                        exported: exported_ctx,
                        language: lang.to_string(),
                        implements: Vec::new(),
                        methods: Vec::new(),
                    });
                    if let Some(body) = node.child_by_field_name("body") {
                        walk_ts(
                            body,
                            src,
                            rel_path,
                            lang,
                            lines,
                            class_stack,
                            &name,
                            false,
                            pf,
                            refs,
                        );
                    }
                }
                return;
            }
        }
        "lexical_declaration" | "variable_declaration" => {
            let is_top_level = class_stack.is_empty() && caller.is_empty();
            let is_const = node_text(node, src).trim_start().starts_with("const");
            let mut c = node.walk();
            for ch in node.named_children(&mut c) {
                if ch.kind() != "variable_declarator" {
                    continue;
                }
                let name_opt = ch
                    .child_by_field_name("name")
                    .filter(|n| n.kind() == "identifier")
                    .map(|n| node_text(n, src).trim().to_string());
                let val_opt = ch.child_by_field_name("value");

                if is_top_level
                    && let Some(name) = name_opt
                    && !name.is_empty()
                {
                    let is_fn_val = val_opt.is_some_and(|v| {
                        matches!(v.kind(), "arrow_function" | "function_expression")
                    });
                    if is_fn_val {
                        pf.symbols.push(Symbol {
                            name: name.clone(),
                            kind: "func".to_string(),
                            container: String::new(),
                            signature: first_line_signature(node, src),
                            doc: leading_doc_comment(doc_anchor(node), lines),
                            file: rel_path.to_string(),
                            line: node.start_position().row + 1,
                            end_line: node.end_position().row + 1,
                            exported: exported_ctx,
                            language: lang.to_string(),
                            implements: Vec::new(),
                            methods: Vec::new(),
                        });
                        if let Some(v) = val_opt {
                            walk_ts(
                                v,
                                src,
                                rel_path,
                                lang,
                                lines,
                                class_stack,
                                &name,
                                false,
                                pf,
                                refs,
                            );
                        }
                        continue;
                    }
                    if exported_ctx {
                        pf.symbols.push(Symbol {
                            name: name.clone(),
                            kind: if is_const { "const" } else { "var" }.to_string(),
                            container: String::new(),
                            signature: first_line_signature(node, src),
                            doc: leading_doc_comment(doc_anchor(node), lines),
                            file: rel_path.to_string(),
                            line: node.start_position().row + 1,
                            end_line: node.end_position().row + 1,
                            exported: true,
                            language: lang.to_string(),
                            implements: Vec::new(),
                            methods: Vec::new(),
                        });
                    }
                }
                if let Some(v) = val_opt {
                    walk_ts(
                        v,
                        src,
                        rel_path,
                        lang,
                        lines,
                        class_stack,
                        caller,
                        false,
                        pf,
                        refs,
                    );
                }
            }
            return;
        }
        "call_expression" => {
            // Capture `require('...')` and dynamic `import('...')` as imports too.
            if let Some(func) = node.child_by_field_name("function") {
                let func_text = node_text(func, src).trim();
                if func_text == "require" || func.kind() == "import" {
                    if let Some(args) = node.child_by_field_name("arguments")
                        && let Some(first_arg) = args.named_child(0)
                        && first_arg.kind() == "string"
                    {
                        push_unique(
                            &mut pf.imports,
                            unquote_ts_string(node_text(first_arg, src)),
                        );
                    }
                } else {
                    extract_ts_call_ref(func, src, rel_path, caller, lines, refs);
                }
            }
        }
        _ => {}
    }

    let mut c = node.walk();
    for ch in node.named_children(&mut c) {
        walk_ts(
            ch,
            src,
            rel_path,
            lang,
            lines,
            class_stack,
            caller,
            false,
            pf,
            refs,
        );
    }
}

fn doc_anchor(node: Node<'_>) -> Node<'_> {
    if let Some(parent) = node.parent()
        && parent.kind() == "export_statement"
    {
        return parent;
    }
    node
}

fn unquote_ts_string(s: &str) -> String {
    s.trim()
        .trim_matches('"')
        .trim_matches('\'')
        .trim_matches('`')
        .to_string()
}

fn collect_ts_interface_methods(body: Node<'_>, src: &str, out: &mut Vec<String>) {
    let mut c = body.walk();
    for ch in body.named_children(&mut c) {
        if ch.kind() == "method_signature"
            && let Some(name) = ch.child_by_field_name("name")
        {
            push_unique(out, node_text(name, src).trim().to_string());
        }
    }
}

fn extract_ts_heritage(node: Node<'_>, src: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut c = node.walk();
    for ch in node.named_children(&mut c) {
        if ch.kind() == "class_heritage" || ch.kind() == "extends_type_clause" {
            collect_heritage_types(ch, src, &mut out);
        }
    }
    out
}

fn collect_heritage_types(node: Node<'_>, src: &str, out: &mut Vec<String>) {
    match node.kind() {
        "type_identifier" | "identifier" => {
            let name = strip_generic_type_name(node_text(node, src));
            push_unique(out, name);
            return;
        }
        "generic_type" => {
            if let Some(n) = node.child_by_field_name("name") {
                push_unique(out, strip_generic_type_name(node_text(n, src)));
            }
            return;
        }
        _ => {}
    }
    let mut c = node.walk();
    for ch in node.named_children(&mut c) {
        collect_heritage_types(ch, src, out);
    }
}

fn extract_ts_call_ref(
    func: Node<'_>,
    src: &str,
    rel_path: &str,
    caller: &str,
    lines: &[&str],
    refs: &mut RefCollector,
) {
    let line = func.start_position().row + 1;
    match func.kind() {
        "identifier" => {
            let sym = node_text(func, src).trim();
            if !is_ts_call_skip(sym) {
                refs.add(sym, "", rel_path, line, caller, "call", lines);
            }
        }
        "member_expression" => {
            let prop = func
                .child_by_field_name("property")
                .map(|n| node_text(n, src).trim())
                .unwrap_or("");
            let obj = func
                .child_by_field_name("object")
                .map(|n| ts_expr_tail(n, src))
                .unwrap_or_default();
            if !prop.is_empty() && !is_ts_call_skip(prop) {
                refs.add(prop, &obj, rel_path, line, caller, "call", lines);
            }
        }
        _ => {}
    }
}

fn ts_expr_tail(node: Node<'_>, src: &str) -> String {
    match node.kind() {
        "identifier" => node_text(node, src).trim().to_string(),
        "member_expression" => node
            .child_by_field_name("property")
            .map(|n| node_text(n, src).trim().to_string())
            .unwrap_or_default(),
        _ => String::new(),
    }
}
