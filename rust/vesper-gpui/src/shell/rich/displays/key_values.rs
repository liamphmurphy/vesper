use super::*;
use crate::shell::rich::frame::ink as rgb;
use gpui_kit_assets::IconName;

pub(in crate::shell::rich) fn kv(
    base: Div,
    v: &data::RbKvSpec,
    state: &Entity<State>,
    s: &State,
) -> Div {
    let use_mono = s.expanded.unwrap_or(false);
    let header = card_header(
        v.title.as_deref().unwrap_or("Key values"),
        v.subtitle.clone(),
    )
    .child(
        chip("kv-mono", "Mono", use_mono, state, |s| {
            s.expanded = Some(!s.expanded.unwrap_or(false));
        })
        .toggled(use_mono),
    );
    base.child(header).children(
        v.items
            .chunk_by(|a, b| a.section == b.section)
            .map(|items| {
                div()
                    .flex()
                    .flex_col()
                    .gap(px(7.))
                    .children(items[0].section.clone().map(muted))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(px(10.))
                            .children(items.iter().map(|item| field_tile(item, use_mono))),
                    )
            }),
    )
}

fn field_tile(item: &data::RbKvItem, use_mono: bool) -> Button {
    let value = item.value.clone();
    let tone = field_tone(item);
    Button::new(("kv-value", item.id as usize))
        .ghost()
        .accessibility_label(format!("Copy {}", item.key))
        .h_auto()
        .flex_basis(relative(0.48))
        .flex_grow_1()
        .min_w(px(150.))
        .max_w_full()
        .px(px(12.))
        .py(px(12.))
        .rounded(px(11.))
        .border_1()
        .border_color(rgb(BORDER))
        .bg(rgb(TEXT).opacity(0.04))
        .child(
            card_row()
                .whitespace_normal()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(muted(item.key.clone()))
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .line_height(px(20.))
                                .text_size(px(14.))
                                .when(tone != MUTED, |d| d.text_color(rgb(tone)))
                                .when(use_mono || item.mono, |d| d.font_family("Menlo"))
                                .child(value.clone()),
                        ),
                )
                .child(hig::icon(IconName::Copy, MUTED, 15.)),
        )
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            cx.write_to_clipboard(ClipboardItem::new_string(value.clone()));
        })
}

fn field_tone(item: &data::RbKvItem) -> u32 {
    status_tone(item.tone.as_deref().unwrap_or(&item.value))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_kv_tones_override_the_value_and_legacy_statuses_still_have_color() {
        let v = data::parse_rb_kv(
            r#"{"items":[{"key":"First","value":"Ready","tone":"warning"},{"key":"Second","value":"Published"},{"key":"Third","value":42}]}"#.into(),
        ).unwrap();
        assert_eq!(field_tone(&v.items[0]), hig::ORANGE);
        assert_eq!(field_tone(&v.items[1]), hig::GREEN);
        assert_eq!(field_tone(&v.items[2]), MUTED);
    }
}
