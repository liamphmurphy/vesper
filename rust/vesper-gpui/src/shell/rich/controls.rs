use super::*;
use frame::ink as rgb;
use interactive::ask::{RbAsk, RbAskAnswer as Answer, RbAskFieldKind as Kind};
use std::collections::{HashMap, HashSet};
mod ask;
mod quiz;
pub(super) use ask::{ask, submitted_ask};
pub(super) use quiz::quiz;

use vesper_client_chat::chat::cards::{cc_chat_choice_prompt, cc_chat_choices_chosen_option};

#[derive(Clone, Default)]
pub(super) struct State {
    pub source: bool,
    pub ui_tabs: HashMap<usize, usize>,
    pub ui_children: HashMap<usize, Entity<State>>,
    pub ui_reset: usize,
    pub ui_values: vesper_client_rich_blocks::composed::Values,
    pub ui_units: HashMap<usize, bool>,
    pub adjusted: Option<Arc<visual::Diagram>>,
    pub large: bool,
    pub fullscreen_height: f32,
    pub zoom: f32,
    pub cursor: Option<usize>,
    pub highlight: Option<(usize, usize)>,
    pub pinned: bool,
    pub isolate: Option<usize>,
    pub export: Option<bool>,
    pub index: usize,
    pub expanded: Option<bool>,
    pub toggled: HashSet<usize>,
    pub sort: Option<(usize, bool)>,
    pub page: usize,
    answers: HashMap<String, Answer>,
    quiz_ratings: HashMap<usize, usize>,
}

pub(super) fn chip(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    selected: bool,
    state: &Entity<State>,
    action: impl Fn(&mut State) + 'static,
) -> Button {
    let state = state.clone();
    Button::new(id)
        .small()
        .label(label)
        .when(selected, frame::primary)
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            state.update(cx, |s, cx| {
                action(s);
                cx.notify();
            });
        })
}

pub(super) fn fenced(code: &str, language: Option<&str>) -> String {
    // A nested example can itself contain any number of backticks.
    let longest = code.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let delimiter = "`".repeat((longest + 1).max(3));
    let lang = language
        .filter(|s| {
            s.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '+' | '#' | '.'))
        })
        .unwrap_or("");
    format!("{delimiter}{lang}\n{code}\n{delimiter}")
}

pub(super) fn tabs(
    base: Div,
    labels: impl Iterator<Item = String>,
    state: &Entity<State>,
    s: &State,
) -> Div {
    base.child(
        div().flex().flex_wrap().gap_1().children(
            labels.enumerate().map(|(i, label)| {
                chip(("tab", i), label, i == s.index, state, move |s| s.index = i)
            }),
        ),
    )
}

fn choice_prompt(label: &str) -> Option<String> {
    let text = cc_chat_choice_prompt(label.to_owned());
    (text != cc_chat_choice_prompt(String::new())).then_some(text)
}

fn split_recommended(label: &str) -> (&str, bool) {
    let trimmed = label.trim();
    const SUFFIX: &str = "(recommended)";
    if trimmed.len() > SUFFIX.len()
        && trimmed[trimmed.len() - SUFFIX.len()..].eq_ignore_ascii_case(SUFFIX)
    {
        let title = trimmed[..trimmed.len() - SUFFIX.len()].trim_end();
        if !title.is_empty() {
            return (title, true);
        }
    }
    (trimmed, false)
}

pub(super) fn choices(
    base: Div,
    v: &cards::RbChoicesCard,
    reply: Option<&Reply>,
    next: Option<String>,
) -> Div {
    let chosen = cc_chat_choices_chosen_option(v.clone(), next);
    let answered = chosen.is_some();
    let all_compact = v.options.iter().all(|o| o.detail.is_empty());
    let question = if v.question.trim().is_empty() {
        "Choose an option".to_owned()
    } else {
        v.question.clone()
    };
    let subtitle = match chosen.as_deref() {
        Some(label) => format!("Answered · {}", split_recommended(label).0),
        None => format!(
            "{} options · Click to draft, ⌥-click to send",
            v.options.len()
        ),
    };

    let header = div()
        .w_full()
        .min_w_0()
        .flex()
        .items_start()
        .justify_between()
        .gap(px(10.))
        .px(px(16.))
        .pt(px(14.))
        .pb(px(12.))
        .border_b_1()
        .border_color(rgb(BORDER))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(3.))
                .child(
                    div()
                        .text_size(px(15.))
                        .line_height(px(21.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(question),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .line_height(px(16.))
                        .text_color(rgb(MUTED))
                        .child(subtitle),
                ),
        )
        .when(answered, |d| d.child(card_pill("✓ Chosen", hig::GREEN)));

    let rows =
        div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .children(v.options.iter().enumerate().map(|(i, opt)| {
                let is_chosen = chosen.as_ref() == Some(&opt.label);
                let is_dimmed = answered && !is_chosen;
                let (title, recommended) = split_recommended(&opt.label);
                let prompt = (!answered)
                    .then(|| reply.zip(choice_prompt(&opt.label)))
                    .flatten();
                let interactive = prompt.is_some();

                let index_badge = div()
                    .flex_none()
                    .size(px(22.))
                    .when(!all_compact, |d| d.mt(px(1.)))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(if is_chosen {
                        rgb(hig::GREEN)
                    } else {
                        rgb(BORDER)
                    })
                    .bg(if is_chosen {
                        rgb(hig::GREEN)
                    } else {
                        rgb(hig::RAISED)
                    })
                    .text_color(if is_chosen {
                        rgb(hig::SUNKEN)
                    } else {
                        rgb(MUTED)
                    })
                    .text_size(px(11.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(if is_chosen {
                        "✓".to_owned()
                    } else {
                        (i + 1).to_string()
                    });

                let title_row = div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(7.))
                    .child(
                        div()
                            .min_w_0()
                            .text_size(px(14.))
                            .line_height(px(19.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(title.to_owned()),
                    )
                    .when(recommended, |d| {
                        d.child(card_pill("Recommended", hig::BLUE))
                    });

                let body = div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .child(title_row)
                    .when(!opt.detail.is_empty(), |d| {
                        d.child(
                            div()
                                .w_full()
                                .min_w_0()
                                .text_size(px(13.))
                                .line_height(px(19.))
                                .text_color(rgb(MUTED))
                                .child(opt.detail.clone()),
                        )
                    });

                let trailing = div()
                    .flex_none()
                    .self_center()
                    .when(is_chosen, |d| d.child(card_pill("Chosen", hig::GREEN)))
                    .when(!answered, |d| {
                        d.text_size(px(15.)).text_color(rgb(MUTED)).child("›")
                    });

                let mut row = div()
                    .id(("choice-row", i))
                    .w_full()
                    .min_w_0()
                    .flex()
                    .when(all_compact, |d| d.items_center().py(px(10.)))
                    .when(!all_compact, |d| d.items_start().py(px(12.)))
                    .px(px(16.))
                    .gap(px(12.))
                    .when(i > 0, |d| d.border_t_1().border_color(rgb(BORDER)))
                    .when(is_chosen, |d| {
                        d.bg(rgb(hig::SELECTED))
                            .border_l(px(3.))
                            .border_color(rgb(hig::BLUE))
                            .pl(px(13.))
                    })
                    .when(is_dimmed, |d| d.opacity(0.48))
                    .child(index_badge)
                    .child(body)
                    .child(trailing);

                if let Some((target, text)) = prompt {
                    let target = target.clone();
                    row = row
                        .cursor_pointer()
                        .hover(|s| s.bg(rgb(hig::RAISED)))
                        .on_click(move |event, w, cx| {
                            cx.stop_propagation();
                            target.send_choice(&text, event.modifiers().alt, w, cx);
                        });
                } else if !interactive {
                    row = row.cursor_default();
                }
                row
            }));

    base.p_0().gap_0().child(
        div()
            .w_full()
            .min_w_0()
            .rounded(px(15.))
            .overflow_hidden()
            .flex()
            .flex_col()
            .child(header)
            .child(rows),
    )
}

pub(super) fn card_heading(title: impl Into<SharedString>, subtitle: String) -> Div {
    div()
        .flex_1()
        .min_w(px(140.))
        .flex()
        .flex_col()
        .gap(px(4.))
        .child(
            div()
                .text_size(px(19.))
                .line_height(px(24.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(title.into()),
        )
        .when(!subtitle.is_empty(), |d| d.child(muted(subtitle)))
}

pub(super) fn card_row() -> Div {
    div()
        .w_full()
        .min_w_0()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(9.))
}

pub(super) fn card_line() -> Div {
    card_row()
        .py(px(11.))
        .border_b_1()
        .border_color(rgb(BORDER))
}

pub(super) fn card_footer() -> Div {
    card_row()
        .gap(px(10.))
        .pt(px(12.))
        .border_t_1()
        .border_color(rgb(BORDER))
}

pub(super) fn card_box() -> Div {
    div()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(9.))
        .rounded(px(11.))
        .border_1()
        .border_color(rgb(BORDER))
        .bg(rgb(hig::RAISED))
        .p(px(12.))
}

pub(super) fn card_pill(label: impl Into<SharedString>, color: u32) -> Div {
    div()
        .flex_none()
        .rounded(px(6.))
        .bg(rgb(color).opacity(0.10))
        .text_color(rgb(color))
        .font_weight(FontWeight::MEDIUM)
        .text_size(px(11.))
        .px(px(7.))
        .py(px(3.))
        .child(label.into())
}

pub(super) fn caption(label: impl Into<SharedString>, color: u32) -> Div {
    div()
        .text_size(px(10.5))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(color))
        .child(label.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn choice_replies_match_chat_without_mentions_or_link_markup() {
        assert_eq!(
            choice_prompt("  [@Ada] `plan`  ").as_deref(),
            Some("Going with: Ada plan")
        );
        assert_eq!(choice_prompt(" @[] "), None);
    }

    #[test]
    fn split_recommended_extracts_trailing_marker_without_dropping_label() {
        assert_eq!(split_recommended("Hybrid (Recommended)"), ("Hybrid", true));
        assert_eq!(
            split_recommended("One PR (recommended)  "),
            ("One PR", true)
        );
        assert_eq!(
            split_recommended("Vesper-owned only"),
            ("Vesper-owned only", false)
        );
        assert_eq!(split_recommended("(Recommended)"), ("(Recommended)", false));
    }

    use super::ask::pick;

    #[test]
    fn single_replaces_and_multi_toggles() {
        for (multi, expected) in [
            (false, vec!["b".into()]),
            (true, vec!["a".into(), "b".into()]),
        ] {
            assert_eq!(
                pick(vec!["a".into()], "b", multi),
                Answer::Choices { values: expected }
            );
        }
        assert_eq!(
            pick(vec!["b".into()], "b", true),
            Answer::Choices { values: vec![] }
        );
    }
}
