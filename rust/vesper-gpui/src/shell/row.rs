use super::*;

pub(super) fn message(
    account: &account::Account,
    id: usize,
    author: &str,
    body: &str,
    streaming: bool,
    meta: &Value,
    appearance: hub::Appearance,
    log: Div,
) -> impl IntoElement + use<> {
    let diameter = match appearance.avatar {
        1 => 24.,
        2 => 48.,
        _ => 36.,
    };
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
    let row = div()
        .flex()
        .gap(px(10.))
        .w_full()
        .max_w(px(if appearance.wide { 980. } else { 758. }))
        .text_size(px(match appearance.font {
            1 => 13.,
            2 => 17.,
            _ => 15.,
        }));
    let row = if author == "You" {
        row.justify_end()
            .child(
                div()
                    .min_w_0()
                    .max_w(px(490.))
                    .px_4()
                    .py(px(12.))
                    .rounded(px(16.))
                    .bg(rgb(if appearance.contrast {
                        0x214f80
                    } else {
                        0x2c3747
                    }))
                    .border_1()
                    .border_color(rgb(0x3b506a))
                    .child(text),
            )
            .child(account.portrait(diameter))
    } else {
        row.child(character::avatar(
            id,
            author,
            meta,
            streaming && !appearance.still,
            diameter,
        ))
        .child(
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
