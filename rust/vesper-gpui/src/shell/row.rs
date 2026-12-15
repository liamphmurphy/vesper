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
        "You" => badge
            .bg(rgb(0x363636))
            .child(IconName::CircleUser)
            .into_any_element(),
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
    div()
        .mb_6()
        .flex()
        .gap_3()
        .child(avatar)
        .child(div().flex_1().min_w_0().child(name).child(text))
}
