use super::*;

pub(super) fn message(
    id: usize,
    author: &str,
    body: &str,
    streaming: bool,
) -> impl IntoElement + use<> {
    let badge = div()
        .flex()
        .items_center()
        .justify_center()
        .size(px(36.))
        .flex_shrink_0()
        .rounded_full();
    let avatar = match author {
        "Vesper" => badge
            .bg(rgb(0x363636))
            .child(IconName::Info)
            .into_any_element(),
        "Nova" | "Judy" => character::nova(id, streaming, false).into_any_element(),
        other => badge
            .bg(rgb(0x225d52))
            .child(other.chars().take(1).collect::<String>())
            .into_any_element(),
    };
    let name = div()
        .font_weight(FontWeight::SEMIBOLD)
        .mb_1()
        .child(author.to_owned());
    let text = div()
        .debug_selector(|| format!("body-{id}"))
        .child(TextView::markdown(("message", id), body.to_owned()).selectable(true));
    let row = div()
        .flex()
        .gap(px(10.))
        .w_full()
        .max_w(px(768.))
        .text_size(px(15.));
    let row = if author == "You" {
        row.justify_end().child(
            div()
                .min_w_0()
                .px_4()
                .py(px(9.))
                .rounded(px(16.))
                .bg(rgb(0x303743))
                .border_1()
                .border_color(rgb(0x344960))
                .child(text),
        )
    } else {
        let markdown = body.to_owned();
        row.child(avatar).child(
            div()
                .flex_1()
                .min_w_0()
                .child(name.text_size(px(13.)))
                .child(text)
                .when(!streaming, |v| {
                    v.child(
                        Button::new(("copy", id))
                            .ghost()
                            .small()
                            .icon(IconName::Copy)
                            .accessibility_label("Copy message")
                            .tooltip("Copy message")
                            .on_click(move |_, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(markdown.clone()))
                            }),
                    )
                }),
        )
    };
    div().mb_5().flex().justify_center().child(row)
}
