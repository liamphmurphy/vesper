use super::*;
pub(in crate::shell) use vesper_client_chat::chat::composer_modes::CcChatSendMode as Mode;
use vesper_client_chat::chat::composer_modes::{
    cc_chat_composer_text_only_validation_error, cc_chat_send_mode_meta,
};

const MODES: [(Mode, Glyph, &str); 4] = [
    (Mode::Queue, Glyph::Clock, "queue-followup"),
    (Mode::Steer, Glyph::Compass, "steer-turn"),
    (Mode::Aside, Glyph::GitBranch, "ask-aside"),
    (Mode::Interrupt, Glyph::Zap, "interrupt-turn"),
];

impl Workspace {
    pub(in crate::shell) fn steer_available(&self, i: usize) -> bool {
        let d = &self.pages[i];
        let harness = d
            .current_harness
            .as_deref()
            .or(d.extra["harness"].as_str())
            .or(d.options.harness.as_deref());
        self.models.as_array().into_iter().flatten().any(|g| {
            harness.is_some()
                && g["harness"].as_str() == harness
                && g["capabilities"]["steer"] == true
        })
    }

    pub(in crate::shell) fn mode_issue(&self, i: usize) -> Option<String> {
        let d = &self.pages[i];
        if !d.session.as_ref().is_some_and(|s| s.busy) || d.pending_send() {
            return None;
        }
        if d.mode == Mode::Steer && !self.steer_available(i) {
            return Some("Live steering unavailable. Choose Queue or Interrupt.".into());
        }
        cc_chat_composer_text_only_validation_error(
            d.mode,
            !d.options.files.is_empty(),
            !d.options.context_refs.is_empty(),
            d.options.research,
        )
    }

    pub(in crate::shell) fn choose_mode(
        &mut self,
        i: usize,
        mode: Mode,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let d = &mut self.pages[i];
        if !d.session.as_ref().is_some_and(|s| s.busy) || d.pending_send() || d.mutating {
            return;
        }
        d.mode = mode;
        self.refresh_speaker(i, w, cx);
        self.pages[i].editor.update(cx, |s, cx| s.focus(w, cx));
        cx.notify()
    }

    pub(in crate::shell) fn mode_key(
        &mut self,
        i: usize,
        dock: Option<bool>,
        event: &KeyDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = &event.keystroke;
        if key.modifiers.alt
            && !key.modifiers.control
            && !key.modifiers.platform
            && !key.modifiers.shift
            && let Some((mode, _, _)) = key
                .key
                .parse::<usize>()
                .ok()
                .and_then(|n| n.checked_sub(1))
                .and_then(|n| MODES.get(n))
            && self.pages[i].session.as_ref().is_some_and(|s| s.busy)
            && !dock.map_or_else(
                || self.pages[i].editor.read(cx).is_composing(),
                |k| self.dock(k).composer.read(cx).is_composing(),
            )
        {
            if let Some(k) = dock {
                self.choose_dock_mode(i, k, *mode, w, cx)
            } else {
                self.choose_mode(i, *mode, w, cx)
            }
            cx.stop_propagation();
        }
    }

    pub(in crate::shell) fn mode_buttons(
        &self,
        i: usize,
        dock: Option<bool>,
        cx: &mut Context<Self>,
    ) -> Div {
        let d = &self.pages[i];
        let live = self.steer_available(i);
        style::segmented_bar()
            .flex_wrap()
            .children(MODES.into_iter().enumerate().map(|(n, (mode, icon, id))| {
                let meta = cc_chat_send_mode_meta(mode);
                let active = dock.map_or(d.mode, |k| self.dock(k).mode) == mode;
                let hint = if mode == Mode::Steer && !live {
                    "Live steering unavailable. Choose Queue or Interrupt.".into()
                } else {
                    meta.hint
                };
                Button::new((id, i))
                    .debug_selector(move || id.into())
                    .small()
                    .ghost()
                    .rounded(px(6.))
                    .icon(icon)
                    .accessibility_label(format!(
                        "{}{} · {hint}",
                        meta.label,
                        if active { " selected" } else { "" }
                    ))
                    .tooltip(format!("{} · {hint} (⌥{})", meta.label, n + 1))
                    .text_color(rgb(if active {
                        if mode == Mode::Interrupt {
                            style::ORANGE
                        } else {
                            TEXT
                        }
                    } else {
                        MUTED
                    }))
                    .when(active, |b| {
                        b.label(meta.label)
                            .font_weight(FontWeight::SEMIBOLD)
                            .bg(rgb(if mode == Mode::Interrupt {
                                style::CAUTION
                            } else {
                                style::SELECTED
                            }))
                    })
                    .disabled(d.mutating || d.interruptions.stopping())
                    .on_click(cx.listener(move |ws, _, w, cx| {
                        if let Some(k) = dock {
                            ws.choose_dock_mode(i, k, mode, w, cx)
                        } else {
                            ws.choose_mode(i, mode, w, cx)
                        }
                    }))
            }))
    }
}

impl Workspace {
    /// Personal chats keep the selected delivery mode legible even when the editor wraps.
    /// Docks and Spaces continue to expose all four shortcuts directly.
    pub(super) fn personal_mode(&self, i: usize, cx: &Context<Self>) -> impl IntoElement + use<> {
        let doc = &self.pages[i];
        let active = doc.mode;
        let editor = doc.editor.entity_id();
        let owner = cx.weak_entity();
        let live = self.steer_available(i);
        let still = self.hub.appearance.still || cx.reduce_motion();
        let meta = cc_chat_send_mode_meta(active);
        let button = Button::new(("choose-mode", i))
            .small()
            .ghost()
            .debug_selector(|| "choose-mode".into())
            .accessibility_label(format!("Delivery mode, {}", meta.label))
            .tooltip(meta.hint)
            .label(meta.label)
            .child(Icon::new(IconName::ChevronDown).size(px(12.)))
            .disabled(doc.mutating || doc.interruptions.stopping())
            .bg(rgb(style::SELECTED))
            .text_color(rgb(if active == Mode::Interrupt {
                style::ORANGE
            } else {
                TEXT
            }));
        bubble::popup(
            ("delivery-mode", i),
            true,
            button,
            still,
            move |state, w, _| {
                let list = div()
                    .id("delivery-choices")
                    .max_h((w.viewport_size().height - px(126.)).max(px(112.)))
                    .overflow_y_scroll()
                    .children(MODES.into_iter().enumerate().map(|(n, (mode, icon, key))| {
                        let item = cc_chat_send_mode_meta(mode);
                        let hint = if mode == Mode::Steer && !live {
                            "Unavailable during this reply".to_string()
                        } else {
                            item.hint
                        };
                        let popup = state.clone();
                        let owner = owner.clone();
                        Button::new(key)
                            .debug_selector(move || key.into())
                            .ghost()
                            .small()
                            .w_full()
                            .h_auto()
                            .py_2()
                            .justify_start()
                            .icon(icon)
                            .accessibility_label(format!("{} · {} · ⌥{}", item.label, hint, n + 1))
                            .tooltip(hint.clone())
                            .when(mode == active, |b| b.bg(rgb(style::SELECTED)))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .items_start()
                                    .child(
                                        div()
                                            .when(mode == Mode::Interrupt, |v| {
                                                v.text_color(rgb(style::ORANGE))
                                            })
                                            .child(item.label),
                                    )
                                    .child(
                                        div()
                                            .whitespace_normal()
                                            .text_xs()
                                            .text_color(rgb(MUTED))
                                            .child(hint),
                                    ),
                            )
                            .when(active == mode, |b| b.child(Icon::new(IconName::Check)))
                            .child(format!("⌥{}", n + 1))
                            .on_click(move |_, w, cx| {
                                bubble::dismiss(&popup, w, cx);
                                let _ = owner.update(cx, |ws, cx| {
                                    if ws.nav.current() == i
                                        && ws.pages.get(i).is_some_and(|d| {
                                            d.editor.entity_id() == editor
                                                && !d.interruptions.stopping()
                                        })
                                    {
                                        ws.choose_mode(i, mode, w, cx)
                                    }
                                });
                            })
                    }));
                div()
                    .w(rems(21.)
                        .to_pixels(w.rem_size())
                        .min(w.viewport_size().width - px(40.)))
                    .child(list)
            },
        )
    }
}
