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
                        Button::new("copy-draft")
                            .small()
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
                            .label("Save my version")
                            .on_click(
                                cx.listener(|ws, _, w, cx| ws.confirm_resolution(true, w, cx)),
                            ),
                    )
                    .child(
                        Button::new("resolve-remote")
                            .small()
                            .label("Use server version")
                            .on_click(
                                cx.listener(|ws, _, w, cx| ws.confirm_resolution(false, w, cx)),
                            ),
                    ),
            )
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
        k.panel && k.id.is_some() && !k.graph_open && !k.loading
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
        if k.loading {
            main = main.child(div().p_5().text_color(rgb(MUTED)).child("Opening page…"));
        } else if k.graph_open {
            main = main.child(self.knowledge_graph(cx));
        } else if k.id.is_none() {
            main = main.child(self.knowledge_home(cx));
        } else if !k.editable() {
            main=main.child(div().p_5().child("This document has a dedicated editor in the Mac app. Its source is read-only here."))
                .child(div().id("kn-source").flex_1().p_5().overflow_y_scroll().child(body(&k.page).to_string()));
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
