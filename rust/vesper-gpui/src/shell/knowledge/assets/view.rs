use super::*;
use crate::shell::style as hig;

fn action(label: &'static str, glyph: Glyph) -> Button {
    tool(label, Icon::new(glyph).size(px(14.)))
        .w(px(26.))
        .h(px(25.))
}

impl Workspace {
    pub(in crate::shell) fn note_assets(&self, cx: &mut Context<Self>) -> Div {
        let a = &self.knowledge.assets;
        let mut panel = div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .min_w_0()
            .text_xs()
            .text_color(rgb(MUTED));
        if a.cards.is_empty() && a.uploading.is_none() && a.pending.is_empty() && a.error.is_none()
        {
            return panel;
        }
        panel = panel
            .border_t_1()
            .border_color(rgb(hig::LINE))
            .bg(rgb(SIDE))
            .px_3()
            .py_1();
        let row = || div().flex().items_center().min_w_0().gap_1();
        let label = || div().flex_1().min_w_0().truncate();
        if let Some(message) = &a.uploading {
            panel = panel.child(
                row()
                    .h(px(26.))
                    .child(Icon::new(Glyph::Paperclip).size(px(13.)))
                    .child(label().child(message.clone())),
            );
        }
        if !a.pending.is_empty() {
            panel = panel.child(
                row()
                    .child(label().child(format!(
                        "{} uploaded · Choose an insertion point",
                        a.pending.len()
                    )))
                    .child(
                        Button::new("insert-uploads")
                            .small()
                            .label("Insert here")
                            .on_click(cx.listener(|ws, _, w, cx| ws.insert_note_files(w, cx))),
                    )
                    .child(
                        action("Leave in attachments", Glyph::X).on_click(cx.listener(
                            |ws, _, _, cx| {
                                ws.knowledge.assets.pending.clear();
                                cx.notify();
                            },
                        )),
                    ),
            );
        }
        if let Some(error) = &a.error {
            panel = panel.child(
                row()
                    .child(label().text_color(rgb(hig::RED)).child(error.clone()))
                    .child(
                        action("Dismiss attachment error", Glyph::X).on_click(cx.listener(
                            |ws, _, _, cx| {
                                ws.knowledge.assets.error = None;
                                cx.notify();
                            },
                        )),
                    ),
            );
        }
        let Some(card) = a.selected() else {
            return panel;
        };
        let count = a.cards.len();
        let mut header = row()
            .child(
                action(
                    if a.collapsed {
                        "Show embeds"
                    } else {
                        "Hide embeds"
                    },
                    if a.collapsed {
                        Glyph::ChevronRight
                    } else {
                        Glyph::ChevronDown
                    },
                )
                .on_click(cx.listener(|ws, _, w, cx| {
                    let a = &mut ws.knowledge.assets;
                    a.collapsed = !a.collapsed;
                    ws.preview_note_asset(w, cx);
                    cx.notify();
                })),
            )
            .child(
                label()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(TEXT))
                    .child(card.title.clone()),
            );
        if count > 1 {
            let step = |forward: bool| {
                action(
                    if forward {
                        "Next embed"
                    } else {
                        "Previous embed"
                    },
                    if forward {
                        Glyph::ChevronRight
                    } else {
                        Glyph::ChevronLeft
                    },
                )
                .on_click(cx.listener(move |ws, _, w, cx| {
                    let a = &mut ws.knowledge.assets;
                    let n = a.cards.len();
                    if n == 0 {
                        return;
                    }
                    a.index = (a.index + if forward { 1 } else { n - 1 }) % n;
                    ws.preview_note_asset(w, cx);
                    cx.notify();
                }))
            };
            header = header
                .child(step(false))
                .child(format!("{} / {count}", a.index + 1))
                .child(step(true));
        }
        if let Some(id) = &card.asset {
            if let Some(path) = a.saved.get(id) {
                if download::can_open(path) {
                    header = header.child(
                        action("Open saved copy", Glyph::ExternalLink)
                            .on_click(cx.listener(|ws, _, _, cx| ws.show_note_copy(true, cx))),
                    );
                }
                header = header.child(
                    action("Reveal saved copy", Glyph::FolderOpen)
                        .on_click(cx.listener(|ws, _, _, cx| ws.show_note_copy(false, cx))),
                );
            }
            header = header.child(
                action("Download a copy…", Glyph::ArrowDown)
                    .disabled(a.downloading.is_some())
                    .on_click(cx.listener(|ws, _, w, cx| ws.download_note_asset(w, cx))),
            );
        } else if let Some(target) = card.page.clone() {
            header = header.child(
                Button::new("open-embedded-page")
                    .small()
                    .ghost()
                    .label("Open page")
                    .on_click(
                        cx.listener(move |ws, _, w, cx| ws.follow_wiki(target.clone(), w, cx)),
                    ),
            );
        }
        panel = panel.child(header);
        if a.collapsed {
            return panel;
        }
        let mut detail = card.detail.clone();
        if let Some(id) = &card.asset {
            if a.downloading.as_ref() == Some(id) {
                detail.push_str(" · Downloading…");
            } else if let Some(path) = a.saved.get(id) {
                detail.push_str(&format!(" · Saved to {}", path.display()));
            }
            if let Some((key, state)) = &a.picture
                && key == id
            {
                match state {
                    Picture::Loading => detail.push_str(" · Loading…"),
                    Picture::Failed(msg) => {
                        detail.push_str(&format!(" · {msg}"));
                        panel = panel.child(
                            Button::new("retry-kn-picture")
                                .small()
                                .ghost()
                                .label("Retry preview")
                                .on_click(cx.listener(|ws, _, w, cx| {
                                    ws.knowledge.assets.picture = None;
                                    ws.preview_note_asset(w, cx);
                                    cx.notify();
                                })),
                        );
                    }
                    Picture::Ready(data) => {
                        panel = panel.child(
                            div()
                                .mx_6()
                                .my_1()
                                .rounded_md()
                                .overflow_hidden()
                                .bg(rgb(SURFACE))
                                .child(
                                    img(data.clone())
                                        .w_full()
                                        .h(px(112.))
                                        .object_fit(ObjectFit::Contain),
                                ),
                        );
                    }
                }
            }
        }
        panel.child(div().pl(px(30.)).pb_1().truncate().child(detail))
    }
}
