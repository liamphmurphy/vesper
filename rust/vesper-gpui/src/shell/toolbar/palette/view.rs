use super::*;
use crate::shell::style as hig;
fn row() -> Div {
    div().flex().items_center().gap_2()
}
fn snippet(s: &str) -> Div {
    let mut v = div()
        .flex()
        .flex_col()
        .gap_2()
        .mt_4()
        .text_size(px(13.))
        .line_height(px(20.))
        .text_color(rgb(crate::shell::TEXT));
    for line in s.lines() {
        let line = line.trim();
        if let Some((mark, label)) = line.split_once("] ")
            && matches!(mark, "- [x" | "- [X" | "- [ ")
        {
            let (icon, color) = if mark == "- [ " {
                (Glyph::CircleAlert, ORANGE)
            } else {
                (Glyph::CircleCheck, GREEN)
            };
            v = v.child(
                row()
                    .child(style::icon(icon, color, 15.))
                    .child(label.to_owned()),
            );
        } else if !line.is_empty() {
            v = v.child(
                div()
                    .when(line.starts_with('#'), |d| {
                        d.font_weight(FontWeight::SEMIBOLD).mt_2()
                    })
                    .child(line.trim_start_matches('#').trim_start().to_owned()),
            );
        }
    }
    v
}
fn key(s: &'static str) -> Div {
    div()
        .rounded(px(5.))
        .border_1()
        .border_color(rgb(crate::shell::BORDER))
        .text_color(rgb(crate::shell::MUTED))
        .text_size(px(12.))
        .px_1()
        .child(s)
}
impl Workspace {
    pub(in crate::shell) fn palette_view(
        &self,
        p: &Palette,
        w: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let width = f32::from(w.viewport_size().width);
        let height = f32::from(w.viewport_size().height);
        let rows = self.palette_rows(p, cx);
        let active = p.selected.min(rows.len().saturating_sub(1));
        let detail = rows.get(active);
        let mut list = div()
            .id("palette-list")
            .flex()
            .flex_col()
            .p_2()
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_y_scroll()
            .track_scroll(&p.scroll);
        let mut last = "";
        for (i, h) in rows.iter().enumerate() {
            let (icon, color) = h.icon();
            let group = if h.kind == "Commands" {
                "Commands"
            } else if p.query.is_empty() {
                "Recent"
            } else {
                "Results"
            };
            let target = h.target.clone();
            let selected = i == active;
            let item = row()
                .id(("palette-option", i))
                .role(Role::Button)
                .aria_label(h.title.clone())
                .gap_3()
                .h(px(54.))
                .px(px(11.))
                .rounded(px(7.))
                .cursor_pointer()
                .border_l_2()
                .border_color(if selected {
                    rgb(BLUE)
                } else {
                    rgb(BG).opacity(0.)
                })
                .when(selected, |v| v.bg(rgb(SELECTED)))
                .when(!selected, |v| v.hover(|e| e.bg(rgb(hig::HOVER))))
                .child(style::tile(icon, color, 30.))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .gap(px(2.))
                        .child(
                            div()
                                .truncate()
                                .text_size(rems(13.5 / 16.))
                                .text_color(rgb(TEXT))
                                .font_weight(if selected {
                                    FontWeight::SEMIBOLD
                                } else {
                                    FontWeight::MEDIUM
                                })
                                .child(h.title.clone()),
                        )
                        .child(
                            div()
                                .truncate()
                                .text_size(rems(12. / 16.))
                                .text_color(rgb(if selected { crate::shell::MUTED } else { SOFT }))
                                .child(h.subtitle()),
                        ),
                )
                .on_mouse_move(cx.listener(move |s, _, _, cx| {
                    if let Some(p) = s.palette.as_mut()
                        && p.selected != i
                    {
                        p.selected = i;
                        cx.notify()
                    }
                }))
                .on_click(cx.listener(move |s, _, w, cx| s.choose_hit(target.clone(), w, cx)));
            list = list.child(
                div()
                    .flex_none()
                    .when(last != group, |v| {
                        v.child(
                            div()
                                .text_size(rems(12. / 16.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(SOFT))
                                .mx_3()
                                .my_2()
                                .child(group),
                        )
                    })
                    .child(item),
            );
            last = group;
        }
        if rows.is_empty() {
            list = list.child(div().p_4().text_color(rgb(MUTED)).child(if p.pending {
                "Searching…"
            } else if p.error {
                "Search unavailable"
            } else if p.query.is_empty() {
                "Type to search"
            } else {
                "No matches"
            }))
        }
        let mut body = div()
            .flex()
            .min_h_0()
            .h(px((height - 225.).clamp(80., 410.)))
            .child(list);
        if width >= 650. {
            let mut preview = div()
                .id("palette-detail")
                .overflow_y_scroll()
                .h_full()
                .w(relative(0.47))
                .p(px(22.))
                .bg(rgb(BG))
                .border_l_1()
                .border_color(rgb(LINE));
            if let Some(h) = detail {
                let (icon, color) = h.icon();
                let target = h.target.clone();
                preview = preview
                    .child(
                        row()
                            .child(style::tile(icon, color, 32.))
                            .child(div().text_color(rgb(MUTED)).text_xs().child(h.kind))
                            .child(div().flex_1())
                            .child(tool("Open result", Glyph::ArrowUpRight).on_click(
                                cx.listener(move |s, _, w, cx| s.choose_hit(target.clone(), w, cx)),
                            )),
                    )
                    .child(
                        div()
                            .mt_4()
                            .text_size(px(20.))
                            .font_weight(FontWeight::BOLD)
                            .child(h.title.clone()),
                    )
                    .child(
                        div()
                            .mt_1()
                            .text_xs()
                            .text_color(rgb(SOFT))
                            .child(h.meta.clone()),
                    )
                    .child(snippet(&h.preview));
            }
            body = body.child(preview);
        }
        let mut scopes = row()
            .id("palette-scopes")
            .px_4()
            .pb_3()
            .gap(px(6.))
            .overflow_x_scroll();
        for scope in [
            Scope::All,
            Scope::Chats,
            Scope::Knowledge,
            Scope::Spaces,
            Scope::Library,
            Scope::Commands,
            Scope::View,
        ] {
            if (p.mode == Mode::Scoped) != (scope == Scope::View) && scope != Scope::All {
                continue;
            }
            let label = scope.label();
            let active = scope == p.scope;
            scopes = scopes.child(
                style::quiet_filter_chip(label, label, active)
                    .when(scope == Scope::All, |d| {
                        d.icon(Icon::new(Glyph::Globe).size(px(13.)))
                    })
                    .accessibility_label(if active {
                        format!("{label}, selected")
                    } else {
                        label.to_owned()
                    })
                    .on_click(cx.listener(move |s, _, w, cx| {
                        if let Some(p) = s.palette.as_mut() {
                            p.scope = scope;
                            p.mode = if scope == Scope::View {
                                Mode::Scoped
                            } else {
                                Mode::All
                            };
                            p.editor.update(cx, |e, cx| {
                                e.set_placeholder(
                                    if scope == Scope::View {
                                        "Search current view"
                                    } else {
                                        "Search all of Vesper"
                                    },
                                    w,
                                    cx,
                                );
                                e.focus(w, cx)
                            });
                            s.update_palette(w, cx)
                        }
                    })),
            )
        }
        let mut footer = row()
            .h(px(48.))
            .px_4()
            .border_t_1()
            .border_color(rgb(LINE))
            .text_xs()
            .text_color(rgb(MUTED))
            .child(key("↑"))
            .child(key("↓"))
            .child("Navigate");
        if p.error {
            footer = footer
                .child(
                    div()
                        .text_color(rgb(ORANGE))
                        .child(if p.query.chars().count() > 500 {
                            "500 character limit"
                        } else {
                            "Search failed"
                        }),
                )
                .child(
                    Button::new("retry-search")
                        .small()
                        .ghost()
                        .label("Retry")
                        .on_click(cx.listener(|s, _, w, cx| s.update_palette(w, cx))),
                )
        } else if p.pending {
            footer = footer.child("Searching…")
        } else if width > 600. && p.mode == Mode::All {
            footer = footer
                .child(div().ml_3().child(key(if cfg!(target_os = "macos") {
                    "⇧⌘K"
                } else {
                    "Ctrl+Shift+K"
                })))
                .child("Current view")
        }
        footer = footer.child(div().flex_1());
        if let Some(h) = detail {
            let target = h.target.clone();
            footer = footer.child(
                Button::new("open-search-result")
                    .small()
                    .ghost()
                    .label("Open")
                    .child(key("↵"))
                    .on_click(cx.listener(move |s, _, w, cx| s.choose_hit(target.clone(), w, cx))),
            )
        }
        let panel = div()
            .id("command-palette")
            .w(px((width - 28.).clamp(220., 812.)))
            .flex()
            .flex_col()
            .rounded(px(14.))
            .overflow_hidden()
            .occlude()
            .shadow_xl()
            .bg(rgb(crate::shell::SURFACE))
            .border_1()
            .border_color(rgb(crate::shell::BORDER))
            .capture_key_down(cx.listener(Self::palette_key))
            .child(
                row()
                    .px_5()
                    .py(px(7.))
                    .child(style::icon(Glyph::Search, BLUE, 20.))
                    .child(
                        div().flex_1().child(
                            Input::new(&p.editor)
                                .appearance(false)
                                .focus_bordered(false)
                                .large()
                                .text_size(rems(18. / 16.))
                                .aria_label("Search commands and pages"),
                        ),
                    )
                    .child(
                        Button::new("close-palette")
                            .ghost()
                            .small()
                            .tooltip("Close")
                            .accessibility_label("Close command palette")
                            .child(key("esc"))
                            .on_click(cx.listener(|s, _, w, cx| s.dismiss_palette(w, cx))),
                    ),
            )
            .when(matches!(p.mode, Mode::All | Mode::Scoped), |v| {
                v.child(scopes)
            })
            .child(body.border_t_1().border_color(rgb(LINE)))
            .child(footer);
        let still = self.hub.appearance.still || cx.reduce_motion();
        div()
            .absolute()
            .inset_0()
            .occlude()
            .bg(if crate::shell::palette::dark() {
                rgb(hig::SUNKEN).opacity(0.68)
            } else {
                rgb(TEXT).opacity(0.32)
            })
            .flex()
            .justify_center()
            .items_start()
            .pt(px((height * 0.13).min((height - 560.).max(10.))))
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .id("dismiss-palette")
                    .on_click(cx.listener(|s, _, w, cx| s.dismiss_palette(w, cx))),
            )
            .child(if still {
                panel.into_any_element()
            } else {
                panel
                    .relative()
                    .with_animation(
                        "palette-enter",
                        Animation::new(std::time::Duration::from_millis(180))
                            .with_easing(style::ease_out_cubic),
                        |v, t| v.opacity(t).top(px(9. * (1. - t))),
                    )
                    .into_any_element()
            })
    }
}
