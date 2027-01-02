use super::*;
use gpui_kit_assets::IconName as Glyph;
use style::{BLUE, GREEN, ORANGE};

impl Outgoing {
    pub(in crate::shell) fn can_cancel(&self) -> bool {
        self.cancel.is_some()
    }

    fn file_tile(&self, index: usize) -> Div {
        let file = &self.saved.draft.choices.files[index];
        let name = file.name();
        let current = self.uploaded.len() == index;
        let done = index < self.uploaded.len();
        let failed = current && matches!(self.state, State::Failed(_));
        let status = match self.state {
            State::Uploading { bytes, total } if current && total > 0 => {
                format!("{}% · Uploading", (100 * bytes / total).min(99))
            }
            State::Uploading { .. } if current => "Preparing…".into(),
            _ if failed => "Upload interrupted".into(),
            _ if done => {
                let kind = name.rsplit_once('.').map_or_else(
                    || "Uploaded".into(),
                    |(_, ext)| ext.chars().take(8).collect::<String>().to_uppercase(),
                );
                match self.sizes.get(index).copied().filter(|n| *n > 0) {
                    Some(n) if n >= 1024 * 1024 => {
                        format!("{:.1} MB · {kind}", n as f32 / 1048576.)
                    }
                    Some(n) => format!("{} KB · {kind}", n.div_ceil(1024)),
                    None => kind,
                }
            }
            _ => "Waiting".into(),
        };
        div()
            .min_w_0()
            .w(px(252.))
            .max_w_full()
            .flex()
            .items_center()
            .gap_2()
            .p_2()
            .rounded(px(10.))
            .border_1()
            .border_color(rgb(if failed { ORANGE } else { BORDER }))
            .bg(rgb(SURFACE))
            .child(match composer::paste::preview(file) {
                Some(p) => p
                    .size(px(37.))
                    .object_fit(ObjectFit::Cover)
                    .rounded_md()
                    .into_any_element(),
                None => style::tile(Glyph::FileText, GREEN, 37.).into_any_element(),
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .truncate()
                            .text_size(px(13.))
                            .font_weight(FontWeight::MEDIUM)
                            .child(name.to_owned()),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(rgb(if failed { ORANGE } else { MUTED }))
                            .child(status),
                    )
                    .when(current, |v| {
                        v.when_some(
                            match self.state {
                                State::Uploading { bytes, total } if total > 0 => {
                                    Some(bytes as f32 / total as f32)
                                }
                                _ => None,
                            },
                            |v, fraction| {
                                v.child(
                                    div()
                                        .w_full()
                                        .h(px(3.))
                                        .rounded_full()
                                        .bg(rgb(BORDER))
                                        .child(
                                            div()
                                                .h_full()
                                                .rounded_full()
                                                .w(relative(fraction))
                                                .bg(rgb(BLUE)),
                                        ),
                                )
                            },
                        )
                    }),
            )
            .when(done, |v| {
                v.child(style::icon(Glyph::CircleCheck, GREEN, 16.))
            })
            .when(failed, |v| {
                v.child(style::icon(Glyph::CircleAlert, ORANGE, 16.))
            })
    }
}

impl Workspace {
    pub(in crate::shell) fn outgoing_row(
        &self,
        i: usize,
        o: &Outgoing,
        cx: &mut Context<Self>,
    ) -> Div {
        let d = &self.pages[i];
        let files = &o.saved.draft.choices.files;
        let ready = d
            .session
            .as_ref()
            .is_some_and(|s| s.ready() && s.proposal.is_none())
            && !d.archived
            && !d.mutating;
        let mut status = div()
            .w_full()
            .flex()
            .flex_wrap()
            .justify_end()
            .items_center()
            .gap_2()
            .text_size(px(12.))
            .text_color(rgb(MUTED));
        let error = matches!(o.state, State::Failed(_) | State::Unconfirmed);
        status = match o.state {
            State::Failed("Attachment upload failed") => status
                .text_color(rgb(ORANGE))
                .child("Message unsent · Your files are kept"),
            State::Failed(message) => status
                .text_color(rgb(ORANGE))
                .child(format!("Message unsent · {message}")),
            State::Unconfirmed => status
                .text_color(rgb(ORANGE))
                .child("Delivery uncertain · Check this chat before retrying"),
            State::Sending | State::Posting => status.child("Sending…"),
            State::Uploading { .. } => status
                .child(format!(
                    "Uploading file {} of {}",
                    o.uploaded.len() + 1,
                    files.len()
                ))
                .child(
                    Button::new(("cancel-upload", i))
                        .ghost()
                        .small()
                        .label("Cancel")
                        .accessibility_label("Cancel upload")
                        .debug_selector(|| "cancel-upload".into())
                        .disabled(!o.can_cancel())
                        .on_click(cx.listener(move |ws, _, _, cx| {
                            ws.pages[i].cancel_upload();
                            cx.notify();
                        })),
                ),
            State::Accepted => status,
        };
        if error && !d.editing_unsent() {
            let action = if o.state == State::Unconfirmed {
                "Check status"
            } else if o.uploaded.len() < files.len() {
                "Retry file"
            } else {
                "Retry"
            };
            status = status
                .child(
                    Button::new(("retry-send", i))
                        .ghost()
                        .small()
                        .label(action)
                        .text_color(rgb(ORANGE))
                        .icon(Glyph::RefreshCw)
                        .debug_selector(|| "retry-send".into())
                        .disabled(!ready || (o.state == State::Unconfirmed && o.saved.id.is_none()))
                        .on_click(cx.listener(move |ws, _, _, cx| ws.pages[i].retry_unsent(cx))),
                )
                .when(o.state == State::Unconfirmed, |v| {
                    v.child(
                        Button::new(("recover-send", i))
                            .ghost()
                            .small()
                            .label("Recover draft…")
                            .disabled(d.pasting > 0)
                            .on_click(cx.listener(move |ws, _, w, cx| ws.recover_send(i, w, cx))),
                    )
                })
                .when(o.state != State::Unconfirmed, |v| {
                    v.child(
                        Button::new(("edit-unsent", i))
                            .ghost()
                            .small()
                            .label("Edit draft")
                            .text_color(rgb(ORANGE))
                            .disabled(d.pasting > 0)
                            .debug_selector(|| "edit-unsent".into())
                            .on_click(
                                cx.listener(move |ws, _, w, cx| ws.pages[i].edit_unsent(w, cx)),
                            ),
                    )
                });
        }
        let appearance = self.hub.appearance;
        div().w_full().flex().justify_center().mb_4().child(
            div()
                .w_full()
                .max_w(px(appearance.column()))
                .flex()
                .flex_col()
                .items_end()
                .gap_2()
                .child(
                    div()
                        .min_w_0()
                        .max_w(px(if files.is_empty() { 490. } else { 562. }))
                        .px_4()
                        .py(px(10.))
                        .rounded(px(16.))
                        .rounded_br(px(4.))
                        .bg(rgb(style::SELECTED))
                        .when(appearance.contrast, |v| {
                            v.border_1().border_color(rgb(BLUE))
                        })
                        .text_size(px(appearance.content_scale()
                            * match appearance.font {
                                1 => 13.,
                                2 => 17.,
                                _ => 15.,
                            }))
                        .debug_selector(|| "outgoing-message".into())
                        .child(rich::body(
                            d.page
                                .messages
                                .len()
                                .saturating_sub(usize::from(o.accepted())),
                            &o.saved.body,
                            false,
                        ))
                        .when(!files.is_empty(), |v| {
                            v.child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .gap_2()
                                    .mt_2()
                                    .children((0..files.len()).map(|j| o.file_tile(j))),
                            )
                        }),
                )
                .when(!o.accepted(), |v| v.child(status)),
        )
    }

    fn recover_send(&mut self, i: usize, w: &mut Window, cx: &mut Context<Self>) {
        let Some(original) = self.pages[i].outgoing.as_ref() else {
            return;
        };
        let key = original.saved.id.clone();
        let chat = self.pages[i].existing.clone();
        let epoch = self.account.epoch;
        let decision=w.prompt(PromptLevel::Warning,"Recover this message as a draft?",Some("Delivery is uncertain. Check the conversation before resending to avoid a duplicate. Your next draft will be kept. Nothing will be sent now."),&["Cancel","Recover draft"],cx);
        cx.spawn_in(w, async move |this, cx| {
            if let Ok(1) = decision.await {
                let _ = this.update_in(cx, |ws, w, cx| {
                    if ws.account.epoch == epoch
                        && let Some(d) = ws.pages.get_mut(i)
                        && d.existing == chat
                        && d.pasting == 0
                        && let Some(o) = &mut d.outgoing
                        && o.saved.id == key
                        && o.state == State::Unconfirmed
                    {
                        o.state = State::Failed("Delivery uncertain");
                        d.edit_unsent(w, cx);
                    }
                });
            }
        })
        .detach();
    }

    pub(in crate::shell) fn discard_unsent(
        &mut self,
        i: usize,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let decision = w.prompt(
            PromptLevel::Warning,
            "Discard this unsent message?",
            Some("The message and its attachments will be removed. Your next draft will be kept."),
            &["Cancel", "Discard"],
            cx,
        );
        let epoch = self.account.epoch;
        cx.spawn_in(w, async move |this, cx| {
            if let Ok(1) = decision.await {
                let _ = this.update_in(cx, |ws, w, cx| {
                    if epoch == ws.account.epoch
                        && let Some(d) = ws.pages.get_mut(i)
                        && d.outgoing.as_ref().is_some_and(|o| {
                            matches!(o.state, State::Failed(_)) && o.saved.next.is_some()
                        })
                    {
                        d.edit_unsent(w, cx);
                        d.outgoing = None;
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }
}
