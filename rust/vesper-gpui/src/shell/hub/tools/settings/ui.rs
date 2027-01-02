use super::*;

impl Workspace {
    pub(super) fn pref_tab(&self) -> usize {
        let p = &self.hub.tools.prefs;
        p.tabs.get(p.page).copied().unwrap_or_default()
    }
    pub(super) fn set_pref_tab(&mut self, i: usize, cx: &mut Cx) {
        let p = &mut self.hub.tools.prefs;
        if p.tabs.get(p.page).copied().unwrap_or_default() != i {
            p.target = None;
            p.destination = None;
        }
        p.tabs.insert(p.page, i);
        cx.notify()
    }
    pub(super) fn switch_pref_tab(&mut self, i: usize, w: &mut Window, cx: &mut Cx) {
        let previous = self.pref_tab();
        self.set_pref_tab(i, cx);
        if self.hub.tools.prefs.page == "runners"
            && (i == 2 || i == 3 || previous == 3)
            && previous != i
        {
            self.refresh_hub(w, cx)
        }
    }
    pub(super) fn pref_tabs(&self, labels: &[&str], cx: &Cx) -> Div {
        strip().children(labels.iter().enumerate().map(|(i, name)| {
            strip_tab(("pref-tab", i), (*name).to_owned(), self.pref_tab() == i)
                .on_click(cx.listener(move |s, _, w, cx| s.switch_pref_tab(i, w, cx)))
        }))
    }
    pub(super) fn pref_filter(&self, _cx: &Cx) -> Div {
        div().w_full().min_w(rems(9.)).child(
            Input::new(&self.hub.tools.prefs.search)
                .prefix(hig::icon(Glyph::Search, MUTED, 15.))
                .aria_label("Filter list"),
        )
    }
}
pub(super) fn pref_body() -> Div {
    stack().gap_5().w_full()
}
pub(super) fn pref_group() -> Div {
    panel().w_full().flex_none()
}
pub(super) fn pref_row() -> Div {
    row()
        .flex_wrap()
        .px(px(20.))
        .py(px(12.))
        .min_h(px(56.))
        .gap_3()
}
pub(super) fn setting(title: &str, hint: impl Into<SharedString>) -> Div {
    let hint = hint.into();
    stack()
        .flex_1()
        .min_w(rems(10.))
        .gap_1()
        .child(label(title.to_owned()).text_size(rems(0.875)))
        .when(!hint.is_empty(), |v| v.child(meta(hint)))
}
pub(super) fn pref_button(b: Button) -> Button {
    b.bg(rgb(hig::HOVER))
        .border_1()
        .border_color(rgb(hig::LINE))
        .rounded(px(8.))
        .text_size(rems(13. / 16.))
        .min_h(rems(2.))
        .px_3()
}
pub(super) fn pref_switch(id: impl Into<ElementId>, name: &str, on: bool) -> Button {
    Button::new(id)
        .ghost()
        .small()
        .p_0()
        .accessibility_label(format!("{name} · {}", if on { "On" } else { "Off" }))
        .child(
            div()
                .flex()
                .items_center()
                .w(px(36.))
                .h(px(20.))
                .rounded_full()
                .px(px(3.))
                .bg(rgb(if on { BLUE } else { BORDER }))
                .when(on, |v| v.justify_end())
                .child(div().size(px(14.)).rounded_full().bg(rgb(if on {
                    hig::SUNKEN
                } else {
                    TEXT
                }))),
        )
}
fn status_icon(color: u32) -> Glyph {
    match color {
        GREEN => Glyph::CircleCheck,
        RED => Glyph::CircleAlert,
        GOLD => Glyph::TriangleAlert,
        BLUE => Glyph::Info,
        _ => Glyph::Clock,
    }
}
pub(super) fn pref_status(text: impl Into<SharedString>, color: u32) -> Div {
    row()
        .gap_1()
        .child(hig::icon(status_icon(color), color, 14.))
        .child(meta(text).text_color(rgb(color)))
}
pub(super) fn pref_header(text: impl Into<SharedString>) -> Div {
    row().flex_wrap().child(section_title(text).flex_1())
}
pub(super) fn pref_hint(text: impl Into<SharedString>, color: u32) -> Div {
    row()
        .items_start()
        .child(hig::icon(
            if color == MUTED || color == BLUE {
                Glyph::Info
            } else {
                status_icon(color)
            },
            color,
            15.,
        ))
        .child(meta(text).text_color(rgb(color)).flex_1().min_w_0())
}
