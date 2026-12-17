//! Shared sizing for All tools. Use rems for copy and physical points for gutters.
use super::*;

pub(super) fn title_text(s: impl Into<SharedString>) -> Div {
    label(s).text_size(rems(21. / 16.)).min_w_0()
}
pub(super) fn section_title(s: impl Into<SharedString>) -> Div {
    label(s).text_size(rems(1.))
}
pub(super) fn meta(s: impl Into<SharedString>) -> Div {
    muted(s).text_size(rems(13. / 16.))
}
pub(super) fn rule() -> Div {
    div().h(px(1.)).w_full().flex_none().bg(rgb(BORDER))
}
pub(super) fn panel() -> Div {
    stack()
        .rounded(px(12.))
        .bg(rgb(SURFACE))
        .border_1()
        .border_color(rgb(BORDER))
}
pub(super) fn strip() -> Div {
    row()
        .flex_wrap()
        .gap_3()
        .border_b_1()
        .border_color(rgb(BORDER))
}
pub(super) fn strip_tab(
    id: impl Into<ElementId>,
    text: impl Into<SharedString>,
    active: bool,
) -> Button {
    button(id, text)
        .rounded_none()
        .min_h(rems(2.4))
        .text_size(rems(13. / 16.))
        .text_color(rgb(MUTED))
        .when(active, |b| {
            b.border_b_2()
                .border_color(rgb(BLUE))
                .text_color(rgb(BLUE))
                .font_weight(FontWeight::SEMIBOLD)
        })
}
pub(super) fn inspector() -> Div {
    stack()
        .bg(rgb(hig::CHROME))
        .border_l_1()
        .border_color(rgb(BORDER))
        .p_5()
        .gap_4()
}
impl Workspace {
    pub(in crate::shell) fn toggle_tool_details(&mut self, cx: &mut Cx) {
        if let Some(route) = self.route() {
            let open = &mut self.hub.tools.details;
            if open.contains(&route) {
                open.retain(|r| *r != route)
            } else {
                open.push(route)
            }
            cx.notify()
        }
    }
    pub(super) fn roomy(&self, cx: &Cx) -> bool {
        self.pane_width
            >= 840. * (f32::from(gpui_component::Theme::global(cx).font_size) / 16.).max(1.)
    }
}
