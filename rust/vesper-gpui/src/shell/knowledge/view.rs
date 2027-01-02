use super::*;
use crate::shell::style as hig;
use gpui_component::Icon;
use gpui_kit_assets::IconName as Glyph;

impl Workspace {
    pub(in crate::shell) fn toggle_note_panel(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.overlay_sidebar = false;
        self.knowledge.panel = !self.knowledge.panel;
        if self.knowledge.panel {
            self.refresh_note_panels(w, cx)
        }
        cx.notify()
    }
    pub(in crate::shell) fn note_folder(&self) -> String {
        vesper_client_knowledge::core::shell::parent_of(
            self.knowledge.page["path"].as_str().unwrap_or(""),
        )
    }
    pub(in crate::shell) fn note_actions(&self, cx: &Context<Self>) -> Div {
        let k = &self.knowledge;
        let path = k.page["path"].as_str().unwrap_or("").to_string();
        let icon = |id, icon| {
            tool(id, Icon::new(icon).size(px(15.)))
                .w(px(28.))
                .h(px(28.))
        };
        div()
            .flex()
            .items_center()
            .flex_shrink_0()
            .when(k.graph_open, |v| {
                v.child(
                    icon("Back to Knowledge", Glyph::ArrowLeft)
                        .on_click(cx.listener(|ws, _, w, cx| ws.leave_graph(w, cx))),
                )
            })
            .when(k.id.is_some() && !k.graph_open, |v| {
                v.when_some(k.page["audience"].as_str(), |v, a| {
                    v.child(div().text_xs().mr_1().child(match a {
                        "private" => "Private",
                        "shared" => "Shared",
                        "agent" => "Persona",
                        _ => "",
                    }))
                })
                .when_some(
                    k.page["canvas_id"]
                        .as_str()
                        .filter(|s| valid(s))
                        .map(str::to_owned),
                    |v, cid| {
                        v.child(
                            Button::new("open-linked-canvas")
                                .ghost()
                                .small()
                                .label("Open Canvas")
                                .on_click(cx.listener(move |ws, _, w, cx| {
                                    ws.hub_open(&format!("/canvases/{cid}"), w, cx)
                                })),
                        )
                    },
                )
                .when(!path.is_empty(), |v| {
                    v.child(
                        icon("Copy wiki link", Glyph::Link).on_click(move |_, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(format!("[[{path}]]")))
                        }),
                    )
                })
            })
            .when(!k.graph_open && !k.loading, |v| v.child(self.note_menu(cx)))
    }

    fn conflict_banner(&self, remote: &Value, cx: &mut Context<Self>) -> Div {
        let editor = self.knowledge.editor.clone();
        let version = remote["seq"].as_u64().unwrap_or_default();
        div()
            .flex()
            .flex_col()
            .gap_2()
            .px_4()
            .py_2()
            .bg(rgb(hig::CAUTION))
            .text_xs()
            .child(format!(
                "The server has version {version}. Your draft is below. Autosave is paused."
            ))
            .child(
                div()
                    .id("incoming-note")
                    .max_h(px(120.))
                    .overflow_y_scroll()
                    .p_2()
                    .bg(rgb(BG))
                    .child(body(remote).to_owned()),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .flex_wrap()
                    .child(
                        Button::new("three-way-merge")
                            .small()
                            .primary()
                            .label("3-Way Merge…")
                            .debug_selector(|| "kn-conflict-3way".into())
                            .on_click(
                                cx.listener(|ws, _, w, cx| ws.open_three_way_merge_sheet(w, cx)),
                            ),
                    )
                    .child(
                        Button::new("copy-draft")
                            .small()
                            .ghost()
                            .label("Copy my draft")
                            .on_click(move |_, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(
                                    editor.read(cx).value().to_string(),
                                ))
                            }),
                    )
                    .child(
                        Button::new("keep-copy")
                            .small()
                            .ghost()
                            .label("Save as a copy")
                            .on_click(cx.listener(|ws, _, w, cx| {
                                let page = &ws.knowledge.page;
                                let title = format!(
                                    "{} (copy)",
                                    page["title"].as_str().unwrap_or("Untitled")
                                );
                                let folder = vesper_client_knowledge::core::shell::parent_of(
                                    page["path"].as_str().unwrap_or(""),
                                );
                                ws.go_note(Destination::Copy(title, folder), w, cx)
                            })),
                    )
                    .child(
                        Button::new("resolve-local")
                            .small()
                            .ghost()
                            .label("Save my version")
                            .on_click(
                                cx.listener(|ws, _, w, cx| ws.confirm_resolution(true, w, cx)),
                            ),
                    )
                    .child(
                        Button::new("resolve-remote")
                            .small()
                            .ghost()
                            .label("Use server version")
                            .on_click(
                                cx.listener(|ws, _, w, cx| ws.confirm_resolution(false, w, cx)),
                            ),
                    ),
            )
    }

    fn open_three_way_merge_sheet(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(remote) = self.knowledge.conflict.clone() else {
            return;
        };
        let local = self.knowledge.editor.read(cx).value().to_string();
        let base = if self.knowledge.base_body.is_empty() {
            body(&self.knowledge.page).to_owned()
        } else {
            self.knowledge.base_body.clone()
        };
        let theirs = body(&remote).to_owned();
        let initial_merged = match kn_folder_sync_merge_markdown_three_way(
            Some(base.clone()),
            local.clone(),
            theirs.clone(),
        ) {
            KnMarkdownMergeOutcome::Clean { merged_content } => merged_content,
            KnMarkdownMergeOutcome::Conflict { .. } => {
                build_conflict_markers(&base, &local, &theirs)
            }
        };
        let seq = remote["seq"].as_u64().unwrap_or_default();
        let sheet = crate::shell::hub::Sheet::new(
            format!("3-Way Merge · Server v{seq}"),
            "Review the common base and server version, edit the merged Markdown below, then save.",
        )
        .area("Common base", base, w, cx)
        .area("Server version", theirs, w, cx)
        .area("Merged result (editable)", initial_merged, w, cx)
        .action("Save merged version", move |ws, fields, w, cx| {
            let Some(merged_text) = fields.get(2).cloned() else {
                return Err("Missing merged text".into());
            };
            ws.knowledge.conflict = None;
            ws.knowledge.page = remote.clone();
            ws.knowledge.base_body = body(&ws.knowledge.page).to_owned();
            ws.close_sheet(cx);
            ws.set_note_markdown(merged_text, w, cx);
            ws.save_note(w, cx);
            Ok(())
        });
        self.show_sheet(sheet, w, cx);
    }

    fn confirm_resolution(&mut self, keep: bool, w: &mut Window, cx: &mut Context<Self>) {
        let Some(remote) = self.knowledge.conflict.clone() else {
            return;
        };
        let changes = self.knowledge.changes;
        let choice = w.prompt(
            PromptLevel::Warning,
            if keep {
                "Replace the server text with your draft?"
            } else {
                "Discard your unsaved text and use the server version?"
            },
            None,
            &["Cancel", "Continue"],
            cx,
        );
        cx.spawn_in(w, async move |this, cx| {
            if matches!(choice.await, Ok(1)) {
                let _ = this.update_in(cx, |ws, w, cx| {
                    if ws.knowledge.changes != changes
                        || ws.knowledge.conflict.as_ref() != Some(&remote)
                    {
                        return;
                    }
                    if keep {
                        ws.knowledge.conflict = None;
                        ws.knowledge.page = remote;
                        ws.save_note(w, cx);
                    } else {
                        ws.present_note(remote, None, w, cx)
                    }
                    cx.notify()
                });
            }
        })
        .detach()
    }

    pub(in crate::shell) fn note_panel_visible(&self) -> bool {
        let k = &self.knowledge;
        k.panel && !k.graph_open && !k.loading
    }

    pub(in crate::shell) fn knowledge_screen(&self, cx: &mut Context<Self>) -> Div {
        let k = &self.knowledge;

        let panel = self.note_progress;
        let mut main = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .overflow_hidden();
        if let Some(e) = &k.error {
            main = main.child(
                div()
                    .flex()
                    .gap_2()
                    .items_center()
                    .px_4()
                    .py_2()
                    .bg(rgb(hig::NEGATIVE))
                    .text_xs()
                    .child(div().flex_1().min_w_0().child(e.clone()))
                    .when(k.id.is_some() || k.restoring.is_some(), |v| {
                        v.child(
                            Button::new("retry-kn")
                                .small()
                                .label("Refresh")
                                .on_click(cx.listener(|ws, _, w, cx| ws.reload_note(w, cx))),
                        )
                    })
                    .child(tool("Dismiss error", Glyph::X).on_click(cx.listener(
                        |ws, _, _, cx| {
                            ws.knowledge.error = None;
                            cx.notify()
                        },
                    ))),
            );
        }
        if let Some(notice) = &k.notice {
            main = main.child(
                div()
                    .flex()
                    .gap_2()
                    .items_center()
                    .px_4()
                    .py_1()
                    .bg(rgb(hig::POSITIVE))
                    .text_xs()
                    .child(div().flex_1().min_w_0().child(notice.clone()))
                    .child(tool("Dismiss notice", Glyph::X).on_click(cx.listener(
                        |ws, _, _, cx| {
                            ws.knowledge.notice = None;
                            cx.notify();
                        },
                    ))),
            );
        }
        if k.loading {
            main = main.child(div().p_5().text_color(rgb(MUTED)).child("Opening page…"));
        } else if k.graph_open {
            main = main.child(self.knowledge_graph(cx));
        } else if k.id.is_none() {
            main = main.child(self.knowledge_home(cx));
        } else if k.pdf_target.is_some() {
            main = main.child(self.render_knowledge_pdf(false, cx));
        } else {
            if let Some(remote) = &k.conflict {
                main = main.child(self.conflict_banner(remote, cx))
            }
            main = main
                .child(self.note_editor(cx))
                .child(self.note_assets(cx))
                .child(
                    div()
                        .flex()
                        .justify_between()
                        .text_xs()
                        .text_color(rgb(MUTED))
                        .px_4()
                        .py_1()
                        .border_t_1()
                        .border_color(rgb(hig::LINE))
                        .child(format!(
                            "{} words",
                            k.editor.read(cx).value().split_whitespace().count()
                        ))
                        .child(format!(
                            "Version {}",
                            k.page["seq"].as_u64().unwrap_or_default()
                        )),
                );
        }
        let mut screen = div()
            .relative()
            .flex()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .overflow_hidden();
        if k.editable() && !k.graph_open && !k.loading {
            screen = screen.on_drop(cx.listener(|ws, paths: &ExternalPaths, w, cx| {
                ws.drop_note_files(paths.paths().to_vec(), w, cx)
            }));
        }
        screen.child(main).when(panel > 0., |v| {
            v.child(
                style::sliding_pane(320., panel)
                    .when(self.pane_width <= 720., |p| {
                        p.absolute().right_0().top_0().occlude().shadow_xl()
                    })
                    .child(
                        div()
                            .w(px(320.))
                            .flex_shrink_0()
                            .h_full()
                            .child(self.knowledge_panels(cx)),
                    ),
            )
        })
    }
}

pub(super) fn build_conflict_markers(base: &str, local: &str, remote: &str) -> String {
    let base_lines: Vec<&str> = base.lines().collect();
    let local_lines: Vec<&str> = local.lines().collect();
    let remote_lines: Vec<&str> = remote.lines().collect();
    let mut prefix = 0usize;
    while prefix < base_lines.len()
        && prefix < local_lines.len()
        && prefix < remote_lines.len()
        && local_lines[prefix] == remote_lines[prefix]
    {
        prefix += 1;
    }
    let mut suffix = 0usize;
    while suffix < base_lines.len().saturating_sub(prefix)
        && suffix < local_lines.len().saturating_sub(prefix)
        && suffix < remote_lines.len().saturating_sub(prefix)
        && local_lines[local_lines.len() - 1 - suffix]
            == remote_lines[remote_lines.len() - 1 - suffix]
    {
        suffix += 1;
    }
    let mut out = Vec::new();
    out.extend(local_lines[..prefix].iter().copied());
    let local_mid = &local_lines[prefix..local_lines.len() - suffix];
    let remote_mid = &remote_lines[prefix..remote_lines.len() - suffix];
    if local_mid == remote_mid {
        out.extend(local_mid.iter().copied());
    } else {
        out.push("<<<<<<< Local draft");
        out.extend(local_mid.iter().copied());
        out.push("=======");
        out.extend(remote_mid.iter().copied());
        out.push(">>>>>>> Server version");
    }
    out.extend(local_lines[local_lines.len() - suffix..].iter().copied());
    out.join("\n")
}
