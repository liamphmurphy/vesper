use super::*;
use controls::{State, chip};
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
use tabletop::{RbHandout, RbHandoutStyle, RbHandoutStyle::*};

const STYLES: [RbHandoutStyle; 7] = [Wanted, Letter, Parchment, Newspaper, Shard, Note, Telegram];

pub(in crate::shell::rich) fn handout(
    base: Div,
    v: &RbHandout,
    state: &Entity<State>,
    s: &State,
    window: &mut Window,
    cx: &mut App,
) -> Div {
    let (index, style) = selected_style(v.style, s.index);
    let picker_state = state.clone();
    let picker = Button::new("paper-style")
        .small()
        .label(label(style))
        .accessibility_label(format!("Handout style, {}", label(style)))
        .dropdown_menu(move |mut menu, _, _| {
            for (i, style) in STYLES.into_iter().enumerate() {
                let state = picker_state.clone();
                menu = menu.item(
                    PopupMenuItem::new(label(style))
                        .checked(i == index)
                        .on_click(move |_, w, cx| {
                            state.update(cx, |s, cx| {
                                s.index = i + 1;
                                cx.notify();
                            });
                            w.refresh();
                        }),
                );
            }
            menu
        });

    let (background, border, ink) = match style {
        Wanted | Parchment => (0xe4c497, 0xe5c595, 0x452d22),
        Letter => (0xf5eedd, 0xddd1b9, 0x332e29),
        Newspaper => (0xe0dcd1, 0xada698, 0x27251f),
        Shard => (0x112125, 0x286554, 0x69f0cb),
        Note => (0xffeea6, 0xffeea6, 0x332e29),
        Telegram => (0xeddb9a, 0xa48c4b, 0x332d21),
    };
    let ink = gpui::rgb(ink);
    let centered = matches!(style, Wanted | Parchment | Newspaper);
    let typewriter = matches!(style, Shard | Telegram);
    let title = v.title.as_deref().unwrap_or("Handout");
    let heading = v.heading.as_deref().or(v.title.as_deref());
    let picture = v
        .image
        .as_ref()
        .and_then(|id| replies::note_picture(id, 0, window, cx));
    let has_picture = picture.as_ref().is_some_and(|(image, _)| image.is_some());
    let mut paper = stack()
        .relative()
        .gap(px(9.))
        .py(px(22.))
        .px(relative(0.06))
        .rounded(px(8.))
        .border_1()
        .bg(gpui::rgb(background))
        .border_color(gpui::rgb(border))
        .text_color(ink)
        .font_family(if typewriter { "Menlo" } else { "Georgia" })
        .when(centered, |p| p.items_center().text_center());

    if matches!(style, Wanted | Telegram) {
        let inset = if style == Wanted { 10. } else { 3. };
        let line = ink.opacity(0.62);
        for offset in [inset, inset + 3.] {
            paper = paper.child(
                div()
                    .absolute()
                    .top(px(offset))
                    .bottom(px(offset))
                    .left(px(offset))
                    .right(px(offset))
                    .border_1()
                    .border_color(line),
            );
        }
    }
    if matches!(style, Wanted | Parchment) {
        let base = gpui::rgb(background);
        paper = paper.bg(linear_gradient(
            20.,
            linear_color_stop(base, 0.),
            linear_color_stop(gpui::rgb(0xffedc6), 1.),
        ));
    }
    if matches!(style, Shard | Note) {
        let (spacing, line_color) = if style == Shard {
            (4., ink.opacity(0.06))
        } else {
            (28., gpui::rgb(0x7294ae).opacity(0.28))
        };
        paper = paper.child(
            canvas(
                |_, _, _| (),
                move |bounds, (), window, _| {
                    let mut y = bounds.top() + px(spacing);
                    while y < bounds.bottom() {
                        window.paint_quad(fill(
                            Bounds::new(point(bounds.left(), y), size(bounds.size.width, px(1.))),
                            line_color,
                        ));
                        y += px(spacing);
                    }
                },
            )
            .absolute()
            .inset_0(),
        );
    }

    let masthead = v.subheading.as_deref().unwrap_or(match style {
        Parchment => "✦",
        _ => label(style),
    });
    paper = paper
        .child(rule(masthead.to_uppercase(), ink))
        .when(style == Wanted, |p| {
            p.child(
                strong("WANTED")
                    .pt(px(5.))
                    .text_size(px(32.))
                    .line_height(px(36.)),
            )
        })
        .children((style != Wanted).then_some(heading).flatten().map(|t| {
            strong(t.to_owned())
                .pt(px(5.))
                .text_size(px(if style == Shard { 23. } else { 32. }))
                .line_height(px(37.))
        }))
        .when(
            matches!(style, Wanted | Parchment | Newspaper | Shard) && !has_picture,
            |p| {
                static SHARD_SEAL: LazyLock<Arc<Image>> =
                    LazyLock::new(|| svg_art(&SEAL.replace("currentColor", "#69f0cb")));
                let art = if style == Shard { &*SHARD_SEAL } else { seal() };
                p.child(
                    div().w_full().flex().justify_center().py(px(1.)).child(
                        img(art.clone())
                            .size(px(102.))
                            .object_fit(ObjectFit::Contain),
                    ),
                )
            },
        )
        .children(picture.map(|(image, load)| {
            match image {
                Some(image) => img(image)
                    .w_full()
                    .h(px(102.))
                    .object_fit(ObjectFit::Contain)
                    .into_any_element(),
                None => load,
            }
        }))
        .children(
            (style == Wanted)
                .then_some(heading)
                .flatten()
                .filter(|t| !t.eq_ignore_ascii_case("wanted"))
                .map(|t| strong(t.to_owned()).text_size(px(23.)).line_height(px(28.))),
        )
        .child(
            div()
                .w_full()
                .max_w(px(485.))
                .font_family(if typewriter { "Menlo" } else { "Georgia" })
                .text_size(px(if typewriter { 14. } else { 17. }))
                .line_height(px(if matches!(style, Letter | Note) {
                    28.
                } else {
                    25.
                }))
                .when(matches!(style, Letter | Note), |p| p.italic())
                .child(nested(v.body.clone()).text_color(ink)),
        )
        .children(
            v.signature
                .as_ref()
                .map(|t| div().w_full().text_right().pt(px(7.)).child(t.clone())),
        )
        .children(v.reward.as_ref().map(|t| rule(t.clone(), ink)))
        .children(
            v.footer
                .as_ref()
                .map(|t| div().text_size(px(12.)).child(t.clone())),
        )
        .children(
            v.image
                .as_ref()
                .filter(|url| safe_link(url))
                .map(|url| plans::external("handout-image", "View image", url)),
        );

    let subtitle = v
        .signature
        .as_deref()
        .map(|s| s.trim_start_matches(['—', '–', '-', ' ']))
        .filter(|s| !s.is_empty())
        .map_or_else(|| "Prop".to_owned(), |issuer| format!("Prop · {issuer}"));
    base.child(
        row()
            .child(card_heading(title, Some(subtitle)))
            .child(picker),
    )
    .child(paper)
    .child(
        row()
            .justify_between()
            .child(muted(format!("Style {} of {}", index + 1, STYLES.len())))
            .child(chip(
                "next-style",
                "Next style ›",
                false,
                state,
                move |s| {
                    s.index = (index + 1) % STYLES.len() + 1;
                },
            )),
    )
}

fn rule(text: String, color: Rgba) -> Div {
    row()
        .w_full()
        .flex_nowrap()
        .gap(px(10.))
        .text_center()
        .font_family(".SystemUIFont")
        .child(div().flex_1().h(px(1.)).bg(color.opacity(0.7)))
        .child(
            strong(text)
                .max_w(relative(0.84))
                .text_size(px(11.))
                .line_height(px(16.)),
        )
        .child(div().flex_1().h(px(1.)).bg(color.opacity(0.7)))
}

fn label(style: RbHandoutStyle) -> &'static str {
    match style {
        Wanted => "Wanted",
        Letter => "Letter",
        Parchment => "Parchment",
        Newspaper => "Newspaper",
        Shard => "Shard",
        Note => "Note",
        Telegram => "Telegram",
    }
}

fn selected_style(default: RbHandoutStyle, selection: usize) -> (usize, RbHandoutStyle) {
    let index = selection
        .checked_sub(1)
        .filter(|i| *i < STYLES.len())
        .unwrap_or_else(|| {
            STYLES
                .iter()
                .position(|style| *style == default)
                .unwrap_or(0)
        });
    (index, STYLES[index])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn styles_open_at_the_fence_format_and_cycle_in_study_order() {
        let (mut index, initial) = selected_style(Note, 0);
        assert_eq!(initial, Note);
        for expected in [Telegram, Wanted, Letter, Parchment, Newspaper, Shard, Note] {
            let (next, style) = selected_style(Note, (index + 1) % STYLES.len() + 1);
            assert_eq!(style, expected);
            index = next;
        }
    }
}
