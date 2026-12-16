use super::*;
use crate::shell::style as hig;

pub(super) fn message(
    id: usize,
    author: &str,
    body: &str,
    streaming: bool,
    meta: &Value,
    appearance: hub::Appearance,
    log: Div,
) -> impl IntoElement + use<> {
    let avatar = character::avatar(
        id,
        author,
        meta,
        streaming && !appearance.still,
        appearance.diameter(),
    );
    let name = div()
        .font_weight(FontWeight::SEMIBOLD)
        .mb(px(7.))
        .flex()
        .items_center()
        .gap_2()
        .child(author.to_owned())
        .when_some(
            meta["created_at"]
                .as_str()
                .and_then(|t| t.parse::<jiff::Timestamp>().ok()),
            |v, t| {
                let local = t.to_zoned(jiff::tz::TimeZone::system());
                let fmt = if local.date() == jiff::Zoned::now().date() {
                    "%-I:%M %p"
                } else {
                    "%b %-d"
                };
                v.child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::NORMAL)
                        .text_color(rgb(style::SOFT))
                        .child(local.strftime(fmt).to_string()),
                )
            },
        );
    let text = div()
        .debug_selector(|| format!("body-{id}"))
        .child(rich::body(id, body, streaming));
    let reading_scale = appearance.content_scale();
    let row = div()
        .flex()
        .gap(px(10.))
        .w_full()
        .max_w(px(appearance.column()))
        .text_size(px(reading_scale
            * match appearance.font {
                1 => 13.,
                2 => 17.,
                _ => 15.,
            }));
    let row = if author == "You" {
        row.justify_end().child(
            div()
                .min_w_0()
                .max_w(px(490.))
                .px_4()
                .py(px(9.))
                .rounded(px(16.))
                .rounded_br(px(4.))
                .bg(rgb(hig::SELECTED))
                .when(appearance.contrast, |v| {
                    v.border_1()
                        .border_color(rgb(hig::BLUE))
                        .font_weight(FontWeight::MEDIUM)
                })
                .child(text),
        )
    } else {
        row.child(avatar).child(
            div()
                .flex_1()
                .min_w_0()
                .child(name.text_size(px(14.)))
                .child(log)
                .child(text),
        )
    };
    div().w_full().mb_1().flex().justify_center().child(row)
}
