use super::*;
use crate::shell::rich::frame::ink as rgb;
use data::{RbHttpSpec, RbJsonTree, RbJsonTreeKind as Kind, RbJsonTreeNode, RbJsonTreeSpec};
use gpui_kit_assets::IconName;
use std::collections::HashSet;

pub(in crate::shell::rich) fn json_tree(
    base: Div,
    v: &RbJsonTreeSpec,
    state: &Entity<State>,
    s: &State,
    window: &mut Window,
    cx: &mut App,
) -> Div {
    let input = window.use_state(cx, |w, cx| {
        InputState::new(w, cx).placeholder("Find key or value")
    });
    let query = input.read(cx).value().trim().to_lowercase();
    let mut branches = v
        .tree
        .nodes
        .iter()
        .enumerate()
        .filter(|(i, node)| *i != v.tree.root as usize && !node.children.is_empty());
    let expandable = branches.clone().next().is_some();
    let all_open = branches.all(|(i, _)| s.expanded.unwrap_or(false) ^ s.toggled.contains(&i));
    let label = if all_open {
        "Collapse all"
    } else {
        "Expand all"
    };
    let header = card_header(
        v.title.as_deref().unwrap_or("JSON tree"),
        Some("Filter by path or value".into()),
    )
    .when(expandable, |header| {
        let input = input.clone();
        let state = state.clone();
        header.child(
            Button::new("json-bulk")
                .small()
                .label(label)
                .on_click(move |_, w, cx| {
                    cx.stop_propagation();
                    input.update(cx, |input, cx| input.set_value("", w, cx));
                    state.update(cx, |s, cx| {
                        s.expanded = Some(!all_open);
                        s.toggled.clear();
                        cx.notify();
                    });
                }),
        )
    });
    base.child(header)
        .child(
            Input::new(&input)
                .aria_label("Find key or value")
                .cleanable(true),
        )
        .child(filtered_json(&v.tree, false, state, s, &query))
}

fn filtered_json(
    tree: &RbJsonTree,
    default_open: bool,
    state: &Entity<State>,
    s: &State,
    query: &str,
) -> Div {
    if query.is_empty() {
        return json_rows(tree, default_open, state, s);
    }
    let matches = matching_nodes(tree, query);
    if matches.is_empty() {
        muted("No matching paths".into())
    } else {
        div().child(pair_table(
            "Path",
            "Value",
            matches.into_iter().map(|n| (n.path.clone(), json_value(n))),
        ))
    }
}

fn matching_nodes<'a>(tree: &'a RbJsonTree, query: &str) -> Vec<&'a RbJsonTreeNode> {
    let mut pending = vec![tree.root];
    let mut matches = Vec::new();
    while let Some(id) = pending.pop() {
        let Some(node) = tree.nodes.get(id as usize) else {
            continue;
        };
        if node.children.is_empty()
            && (node.path.to_lowercase().contains(query)
                || node
                    .scalar_display
                    .as_ref()
                    .is_some_and(|value| value.to_lowercase().contains(query))
                || json_value(node).to_lowercase().contains(query))
        {
            matches.push(node);
        }
        pending.extend(node.children.iter().rev().copied());
    }
    matches
}

fn json_value(n: &RbJsonTreeNode) -> String {
    let value = n.scalar_display.as_deref().unwrap_or("");
    match n.kind {
        Kind::Object => format!("{{ }} {}", n.children.len()),
        Kind::Array => format!("[ ] {}", n.children.len()),
        Kind::String => {
            // The tree's display value has outer quotes, with literal interior characters.
            let unquoted = value
                .strip_prefix('"')
                .and_then(|v| v.strip_suffix('"'))
                .unwrap_or(value);
            serde_json::to_string(unquoted).unwrap_or_else(|_| value.to_owned())
        }
        _ => value.to_owned(),
    }
}

fn json_rows(tree: &RbJsonTree, default_open: bool, state: &Entity<State>, s: &State) -> Div {
    let Some(root) = tree.nodes.get(tree.root as usize) else {
        return div();
    };
    let mut stack: Vec<_> = root.children.iter().rev().map(|&id| (id, 0usize)).collect();
    if stack.is_empty() {
        stack.push((tree.root, 0));
    }
    let mut rows = div().id("json-rows").max_h(px(390.)).overflow_y_scroll();
    while let Some((id, depth)) = stack.pop() {
        let i = id as usize;
        let Some(node) = tree.nodes.get(i) else {
            continue;
        };
        let label = node.key.as_deref().unwrap_or("$");
        let value = json_value(node);
        let row = card_row()
            .gap(px(11.))
            .pl(px(10. + depth.min(16) as f32 * 14.))
            .pr(px(10.));
        if node.children.is_empty() {
            let color = match node.kind {
                Kind::String => hig::GREEN,
                Kind::Number | Kind::Bool => hig::ORANGE,
                _ => MUTED,
            };
            rows = rows.child(
                row.py(px(1.))
                    .child(div().text_color(rgb(hig::BLUE)).child(label.to_owned()))
                    .child(div().min_w_0().text_color(rgb(color)).child(value)),
            );
        } else {
            let open = s.expanded.unwrap_or(default_open) ^ s.toggled.contains(&i);
            if open {
                stack.extend(node.children.iter().rev().map(|&child| (child, depth + 1)));
            }
            rows = rows.child(
                row.child(
                    chip(
                        ("json-branch", i),
                        format!("{label}  {value}"),
                        false,
                        state,
                        move |s| toggle_branch(s, i),
                    )
                    .ghost()
                    .h(px(26.))
                    .pl_0()
                    .pr(px(7.))
                    .icon(if open {
                        IconName::ChevronDown
                    } else {
                        IconName::ChevronRight
                    })
                    .aria_expanded(open),
                ),
            );
        }
    }
    code_panel().child(style::contain_scroll("scroll-json-rows", rows))
}

fn toggle_branch(s: &mut State, i: usize) {
    if !s.toggled.insert(i) {
        s.toggled.remove(&i);
    }
}

pub(in crate::shell::rich) fn http(
    base: Div,
    v: &RbHttpSpec,
    source: &str,
    state: &Entity<State>,
    s: &State,
    window: &mut Window,
    cx: &mut App,
) -> Div {
    let search = window.use_keyed_state("http-search", cx, |w, cx| {
        InputState::new(w, cx).placeholder("Find in response")
    });
    let query = if s.large {
        search.read(cx).value().trim().to_lowercase()
    } else {
        String::new()
    };
    let metrics = [
        v.duration_ms.map(|ms| format!("{ms} ms")),
        v.size_bytes.map(|bytes| format!("{bytes} B")),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" · ");
    let headers_tab = s.index == 1;
    let header = card_header(
        v.title.as_deref().unwrap_or("HTTP"),
        (!metrics.is_empty()).then_some(metrics),
    )
    .when_some(v.status, |header, code| {
        let reason = u16::try_from(code)
            .ok()
            .and_then(|n| reqwest::StatusCode::from_u16(n).ok())
            .and_then(|status| status.canonical_reason());
        let label = reason.map_or_else(|| code.to_string(), |reason| format!("{code} {reason}"));
        let color = match code {
            200..=299 => hig::GREEN,
            300..=399 => hig::BLUE,
            400..=499 => hig::ORANGE,
            500..=599 => hig::RED,
            _ => MUTED,
        };
        header.child(pill(label, color))
    });
    let displayed = if headers_tab {
        Some(
            v.headers
                .iter()
                .map(|h| format!("{}: {}", h.name, h.value))
                .collect::<Vec<_>>()
                .join("\n"),
        )
        .filter(|text| !text.is_empty())
    } else {
        body_copy(v, source)
    };
    base.child(header)
        .child(
            card_row()
                .py(px(5.))
                .border_b_1()
                .border_color(rgb(BORDER))
                .child(pill(v.method.clone(), MUTED))
                .child(mono().flex_1().min_w_0().child(v.url.clone()))
                .child(copy("http-url", "Copy URL", v.url.clone())),
        )
        .child(
            card_row()
                .flex_wrap()
                .child(
                    segment_bar()
                        .child(segment("http-body", "Body", !headers_tab, state, |s| {
                            s.index = 0
                        }))
                        .child(segment(
                            "http-headers",
                            format!("Headers ({})", v.headers.len()),
                            headers_tab,
                            state,
                            |s| s.index = 1,
                        )),
                )
                .child(div().flex_1())
                .when(!headers_tab && displayed.is_some(), |d| {
                    d.child(
                        chip("http-search-toggle", "", s.large, state, |s| {
                            s.large = !s.large
                        })
                        .icon(IconName::Search)
                        .tooltip("Find in response")
                        .accessibility_label("Find in response"),
                    )
                })
                .children(
                    displayed.map(|text| copy("http-copy-data", "Copy displayed data", text)),
                ),
        )
        .when(!headers_tab && s.large, |d| {
            d.child(
                Input::new(&search)
                    .aria_label("Find in response")
                    .cleanable(true),
            )
        })
        .child(if headers_tab {
            if v.headers.is_empty() {
                muted("No headers".into())
            } else {
                div().child(pair_table(
                    "Name",
                    "Value",
                    v.headers.iter().map(|h| (h.name.clone(), h.value.clone())),
                ))
            }
        } else if let Some(tree) = &v.json_body {
            filtered_json(tree, true, state, s, &query)
        } else if let Some(body) = &v.text_body {
            code_panel().child(style::contain_scroll(
                "scroll-http-text",
                div()
                    .id("http-text")
                    .px(px(10.))
                    .max_h(px(390.))
                    .overflow_scroll()
                    .child(filter_body(body, &query)),
            ))
        } else {
            muted("No response body".into())
        })
}

fn filter_body(body: &str, query: &str) -> String {
    if query.is_empty() {
        return body.to_owned();
    }
    let lines = body
        .lines()
        .filter(|line| line.to_lowercase().contains(query))
        .collect::<Vec<_>>();
    if lines.is_empty() {
        "No matching lines".into()
    } else {
        lines.join("\n")
    }
}

fn body_copy(v: &RbHttpSpec, source: &str) -> Option<String> {
    if v.json_body.is_none() {
        return v.text_body.clone();
    }
    let mut raw: serde_json::Value = serde_json::from_str(source.trim()).ok()?;
    let body = raw.get_mut("body")?.take();
    let json = match body {
        serde_json::Value::String(s) => serde_json::from_str(&s).ok()?,
        value => value,
    };
    serde_json::to_string_pretty(&json).ok()
}

fn pair_table(
    left: &str,
    right: &str,
    pairs: impl IntoIterator<Item = (String, String)>,
) -> impl IntoElement {
    let row = |a: String, b: String| {
        div()
            .flex()
            .gap(px(9.))
            .border_b_1()
            .border_color(rgb(BORDER))
            .children([a, b].into_iter().enumerate().map(|(i, text)| {
                div()
                    .flex_1()
                    .min_w_0()
                    .px(px(9.))
                    .py(px(10.))
                    .when(i == 1, |d| d.flex_grow(2.))
                    .child(text)
            }))
    };
    style::contain_scroll(
        "scroll-key-value-table",
        div()
            .id("key-value-table")
            .max_h(px(390.))
            .overflow_y_scroll()
            .text_size(px(13.))
            .child(
                row(left.into(), right.into())
                    .text_color(rgb(MUTED))
                    .text_size(px(12.))
                    .font_weight(FontWeight::MEDIUM),
            )
            .children(pairs.into_iter().map(|(a, b)| row(a, b))),
    )
}

pub(in crate::shell::rich) fn file_tree(
    base: Div,
    v: &comparisons::RbTreeSpec,
    state: &Entity<State>,
    s: &State,
) -> Div {
    let root_ids: HashSet<_> = v.roots.iter().copied().collect();
    let folders = v.nodes.iter().filter(|n| n.is_folder).count();
    let files = v.nodes.len().saturating_sub(folders);
    let all_open = v
        .nodes
        .iter()
        .enumerate()
        .filter(|(_, n)| !n.children.is_empty())
        .all(|(i, _)| file_branch_open(s, i, root_ids.contains(&(i as u32))));
    let mut rows = div()
        .id("file-tree-rows")
        .max_h(px(390.))
        .overflow_y_scroll();
    let mut stack: Vec<_> = v
        .roots
        .iter()
        .rev()
        .map(|&id| (id, 0usize, String::new()))
        .collect();
    while let Some((id, depth, parent)) = stack.pop() {
        let i = id as usize;
        let Some(node) = v.nodes.get(i) else { continue };
        let path = file_path(&parent, &node.label);
        let open = file_branch_open(s, i, depth == 0);
        let row = card_row()
            .gap(px(9.))
            .pl(px(if depth == 0 {
                0.
            } else {
                48. + 14. * (depth - 1).min(14) as f32
            }))
            .py(px(if depth == 0 && node.is_folder { 9. } else { 4. }))
            .when(depth == 0 && v.roots.first() != Some(&id), |d| {
                d.mt(px(6.)).border_t_1().border_color(rgb(BORDER))
            });
        let icon = hig::icon(
            if node.is_folder {
                IconName::Folder
            } else {
                IconName::File
            },
            if node.is_folder { hig::BLUE } else { MUTED },
            16.,
        );
        if node.is_folder {
            let branch =
                Button::new(("file-branch", i))
                    .small()
                    .ghost()
                    .w_full()
                    .h_auto()
                    .accessibility_label(node.label.clone())
                    .child(
                        card_row()
                            .child(div().w(px(15.)).children((!node.children.is_empty()).then(
                                || {
                                    hig::icon(
                                        if open {
                                            IconName::ChevronDown
                                        } else {
                                            IconName::ChevronRight
                                        },
                                        MUTED,
                                        14.,
                                    )
                                },
                            )))
                            .child(icon)
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .child(node.label.clone()),
                            )
                            .children(node.annotation.clone().map(muted))
                            .child(muted(node.children.len().to_string())),
                    );
            let branch = if node.children.is_empty() {
                branch.disabled(true)
            } else {
                let state = state.clone();
                branch.aria_expanded(open).on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    state.update(cx, |s, cx| {
                        toggle_branch(s, i);
                        cx.notify();
                    });
                })
            };
            rows = rows.child(row.child(branch));
            if open {
                stack.extend(
                    node.children
                        .iter()
                        .rev()
                        .map(|&child| (child, depth + 1, path.clone())),
                );
            }
        } else {
            rows = rows.child(
                row.child(icon)
                    .child(
                        mono()
                            .flex_1()
                            .min_w_0()
                            .child(node.label.clone())
                            .children(node.annotation.clone().map(muted)),
                    )
                    .child(copy(("file-path", i), "Copy path", path)),
            );
        }
    }
    base.child(
        card_header(
            v.title.as_deref().unwrap_or("File tree"),
            Some(format!(
                "{folders} {} · {files} {}",
                if folders == 1 { "folder" } else { "folders" },
                if files == 1 { "file" } else { "files" }
            )),
        )
        .when(v.nodes.iter().any(|n| !n.children.is_empty()), |header| {
            header.child(chip(
                "file-bulk",
                if all_open {
                    "Collapse all"
                } else {
                    "Expand all"
                },
                false,
                state,
                move |s| {
                    s.expanded = Some(!all_open);
                    s.toggled.clear();
                },
            ))
        }),
    )
    .child(style::contain_scroll("scroll-file-tree-rows", rows))
}

fn file_branch_open(s: &State, i: usize, root: bool) -> bool {
    s.expanded.unwrap_or(root) ^ s.toggled.contains(&i)
}

fn file_path(parent: &str, label: &str) -> String {
    if parent.is_empty() || parent.ends_with('/') {
        format!("{parent}{label}")
    } else {
        format!("{parent}/{label}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_search_reads_closed_paths_and_escaped_values() {
        let spec = data::parse_rb_json_tree(
            r#"{"meta":{"photo":{"width":1800}},"tags":["coast","a\"b"]}"#.into(),
            None,
        )
        .unwrap();
        let result = matching_nodes(&spec.tree, "photo.width");
        assert_eq!(
            result.iter().map(|n| n.path.as_str()).collect::<Vec<_>>(),
            ["$.meta.photo.width"]
        );
        assert_eq!(matching_nodes(&spec.tree, "coast")[0].path, "$.tags[0]");
        assert_eq!(
            json_value(matching_nodes(&spec.tree, "tags[1]")[0]),
            r#""a\"b""#
        );
        assert!(matching_nodes(&spec.tree, "missing").is_empty());
    }

    #[test]
    fn http_search_keeps_original_line_text_and_clear_restores_body() {
        let raw = "Dawn\r\nNorth HEAD\r\nInlet\n";
        assert_eq!(filter_body(raw, "head"), "North HEAD");
        assert_eq!(filter_body(raw, ""), raw);
    }

    #[test]
    fn http_copy_preserves_json_and_plain_body() {
        let json_string = r#"{"method":"GET","url":"/x","body":"{\"n\":18446744073709551615}"}"#;
        let body = data::parse_rb_http(json_string.into()).unwrap();
        assert_eq!(
            body_copy(&body, json_string).as_deref(),
            Some("{\n  \"n\": 18446744073709551615\n}")
        );

        let text = r#"{"method":"GET","url":"/x","body":"literal\n  text"}"#;
        let body = data::parse_rb_http(text.into()).unwrap();
        assert_eq!(body_copy(&body, text).as_deref(), Some("literal\n  text"));
    }

    #[test]
    fn paths_keep_root_notation_and_exclude_annotations() {
        assert_eq!(file_path(&file_path(".", "src"), "lib.rs"), "./src/lib.rs");
        assert_eq!(file_path("/", "README"), "/README");
        let v = comparisons::parse_rb_tree("src/\n  lib.rs — private".into(), None).unwrap();
        assert_eq!(
            file_path(&v.nodes[0].label, &v.nodes[1].label),
            "src/lib.rs"
        );
        assert_eq!(v.nodes[1].annotation.as_deref(), Some("private"));
    }

    #[test]
    fn bulk_expansion_remains_individually_overridable() {
        let mut s = State::default();
        assert!(file_branch_open(&s, 0, true));
        assert!(!file_branch_open(&s, 1, false));
        s.expanded = Some(true);
        assert!(file_branch_open(&s, 1, false));
        toggle_branch(&mut s, 1);
        assert!(!file_branch_open(&s, 1, false));
    }
}
