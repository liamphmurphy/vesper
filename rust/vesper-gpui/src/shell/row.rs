use super::*;

pub(super) fn message(
    id: usize,
    author: &str,
    body: &str,
    streaming: bool,
    meta: &Value,
    appearance: hub::Appearance,
) -> impl IntoElement + use<> {
    let avatar = character::avatar(
        id,
        author,
        meta,
        streaming && !appearance.still,
        match appearance.avatar {
            1 => 24.,
            2 => 48.,
            _ => 36.,
        },
    );
    let name = div()
        .font_weight(FontWeight::SEMIBOLD)
        .mb_1()
        .flex()
        .items_center()
        .gap_2()
        .child(author.to_owned())
        .when_some(
            meta["created_at"]
                .as_str()
                .and_then(|t| t.parse::<jiff::Timestamp>().ok()),
            |v, t| {
                v.child(
                    div().text_xs().text_color(rgb(MUTED)).child(
                        t.to_zoned(jiff::tz::TimeZone::system())
                            .strftime("%b %-d")
                            .to_string(),
                    ),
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
        .max_w(px(if appearance.wide { 980. } else { 768. }))
        .text_size(px(match appearance.font {
            1 => 13.,
            2 => 17.,
            _ => 15.,
        }));
    let row = if author == "You" {
        row.justify_end().child(
            div()
                .min_w_0()
                .px_4()
                .py(px(9.))
                .rounded(px(16.))
                .bg(rgb(if appearance.contrast {
                    0x214f80
                } else {
                    0x303743
                }))
                .border_1()
                .border_color(rgb(0x344960))
                .child(text),
        )
    } else {
        row.child(avatar).child(
            div()
                .flex_1()
                .min_w_0()
                .child(name.text_size(px(13.)))
                .child(text),
        )
    };
    div().w_full().mb_1().flex().justify_center().child(row)
}
