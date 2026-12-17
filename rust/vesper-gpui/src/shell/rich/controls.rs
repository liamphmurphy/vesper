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
    pub adjusted: Option<Arc<visual::Diagram>>,
    pub large: bool,
    pub cursor: Option<usize>,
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
        .when(selected, |b| frame::primary(b))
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

pub(super) fn choices(
    base: Div,
    v: &cards::RbChoicesCard,
    reply: Option<&Reply>,
    next: Option<String>,
) -> Div {
    let chosen = cc_chat_choices_chosen_option(v.clone(), next);
    base.child(v.question.clone())
        .children(v.options.iter().enumerate().map(|(i, opt)| {
            let mut button = Button::new(("choice", i))
                .small()
                .label(opt.label.clone())
                .when(chosen.as_ref() == Some(&opt.label), |b| b.primary());
            button = match (reply, choice_prompt(&opt.label)) {
                (Some(r), Some(text)) if chosen.is_none() => r.bind(button, text),
                _ => button.disabled(true),
            };
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(button)
                .child(muted(opt.detail.clone()))
        }))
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
    div().flex().flex_wrap().items_center().gap(px(9.))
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
