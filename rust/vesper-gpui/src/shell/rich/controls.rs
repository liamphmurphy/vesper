use super::*;
use interactive::ask::{RbAsk, RbAskAnswer as Answer, RbAskFieldKind as Kind};
use std::collections::{HashMap, HashSet};
use vesper_client_chat::chat::cards::{
    cc_chat_choice_prompt, cc_chat_choices_chosen_option, cc_chat_recommend_summarize_prompt,
};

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
        .when(selected, |b| b.primary())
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

pub(super) fn recommend(
    base: Div,
    v: &cards::RbRecommendCard,
    reply: Option<&Reply>,
    cx: &App,
) -> Div {
    let url = v.url.clone();
    let base = base.child(v.note.clone()).child(muted(url.clone()));
    if !safe_link(&url) {
        return base;
    }
    let save = reply.and_then(|r| r.save_link("save-recommendation".into(), &url, cx));
    let prompt =
        cc_chat_recommend_summarize_prompt(url.clone(), None, v.youtube_video_id.is_some());
    base.child(
        div()
            .flex()
            .gap_2()
            .child(
                Button::new("open")
                    .small()
                    .label("Open link")
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        cx.open_url(&url);
                    }),
            )
            .children(save)
            .children(reply.map(|r| {
                r.bind(
                    Button::new("summary")
                        .small()
                        .label("Draft summary request"),
                    prompt,
                )
            })),
    )
}

pub(super) fn quiz(
    base: Div,
    v: &interactive::quiz::RbQuiz,
    state: &Entity<State>,
    s: &State,
    reply: Option<&Reply>,
    cx: &App,
) -> Div {
    let Some(card) = v.cards.get(s.index) else {
        return base.child(nested(v.markdown_fallback()));
    };
    let revealed = s.expanded.unwrap_or_default();
    let mut base = base;
    if let Some(target) = reply
        && let Some(message) = target.message.clone()
    {
        use std::hash::{Hash, Hasher};
        let mut hash = DefaultHasher::new();
        (&card.front, &card.back, &card.card_id, &v.deck).hash(&mut hash);
        let key = (message, hash.finish());
        let receipt = target
            .owner
            .upgrade()
            .and_then(|ws| ws.read(cx).hub.quiz_receipts.get(&key).cloned());
        if let Some(note) = receipt.as_ref() {
            base = base.child(muted(note.clone()))
        }
        if revealed && receipt.is_none_or(|note| note.starts_with("Retry")) {
            let mut bar = div().flex().flex_wrap().gap_1();
            for (rating, label) in ["Add to deck", "Again", "Hard", "Good", "Easy"]
                .into_iter()
                .enumerate()
            {
                let (path, data) = if let Some(id) = &card.card_id {
                    if rating == 0
                        || id.is_empty()
                        || !id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
                    {
                        continue;
                    }
                    (
                        format!("/api/v1/retention/cards/{id}/review"),
                        serde_json::json!({"rating":rating,"duration_ms":0}),
                    )
                } else {
                    if rating != 0 {
                        continue;
                    }
                    (
                        "/api/v1/retention/cards".to_string(),
                        serde_json::json!({"front":card.front,"back":card.back,"deck":v.deck.as_deref().unwrap_or("Chat")}),
                    )
                };
                let target = target.clone();
                let key = key.clone();
                bar = bar.child(
                    Button::new(("quiz-grade", rating))
                        .small()
                        .label(label)
                        .on_click(move |_, w, cx| {
                            cx.stop_propagation();
                            let key = key.clone();
                            let _ = target.owner.update(cx, |ws, cx| {
                                if target.current(ws).is_none()
                                    || ws
                                        .hub
                                        .quiz_receipts
                                        .get(&key)
                                        .is_some_and(|x| !x.starts_with("Retry"))
                                {
                                    return;
                                }
                                ws.hub.quiz_receipts.insert(key.clone(), "Saving…".into());
                                cx.notify();
                                ws.request(
                                    vesper_transport::Method::POST,
                                    path.clone(),
                                    Some(data.clone()),
                                    w,
                                    cx,
                                    move |ws, r, _, cx| {
                                        let note = match r {
                                            Ok(_) if rating == 0 => "Added to deck".into(),
                                            Ok(_) => format!("Reviewed · {label}"),
                                            Err(e) => format!("Retry · {e}"),
                                        };
                                        ws.hub.quiz_receipts.insert(key, note);
                                        cx.notify()
                                    },
                                )
                            });
                        }),
                );
            }
            base = base.child(bar)
        }
    }
    base.children(v.title.clone())
        .child(muted(v.progress_label(s.index as i64)))
        .child(nested(if revealed {
            card.back.clone()
        } else {
            card.front.clone()
        }))
        .child(
            div()
                .flex()
                .gap_2()
                .when(s.index > 0, |row| {
                    row.child(chip("previous", "Previous", false, state, |s| {
                        s.index = s.index.saturating_sub(1);
                        s.expanded = None;
                    }))
                })
                .child(chip(
                    "flip",
                    if revealed {
                        "Question"
                    } else {
                        "Reveal answer"
                    },
                    true,
                    state,
                    move |s| s.expanded = Some(!revealed),
                ))
                .when(s.index + 1 < v.cards.len(), |row| {
                    row.child(chip("next", "Next", false, state, |s| {
                        s.index += 1;
                        s.expanded = None;
                    }))
                }),
        )
}

fn pick(mut values: Vec<String>, value: &str, multi: bool) -> Answer {
    if !multi {
        values = vec![value.into()];
    } else if values.iter().any(|v| v == value) {
        values.retain(|v| v != value);
    } else {
        values.push(value.into());
    }
    Answer::Choices { values }
}

pub(super) fn ask(
    mut base: Div,
    v: &RbAsk,
    state: &Entity<State>,
    s: &State,
    window: &mut Window,
    cx: &mut App,
    reply: Option<&Reply>,
) -> Div {
    let mut drafts = v.effective_answers(s.answers.clone());
    base = base.children(v.title.clone());
    for (i, f) in v.fields.iter().enumerate() {
        let id = f.id.clone();
        let current = drafts.get(&id).cloned();
        let mut row = div()
            .id(("field", i))
            .flex()
            .flex_col()
            .gap_1()
            .child(format!("{}{}", f.label, if f.required { " *" } else { "" }))
            .children(f.help.clone().map(muted));
        match f.kind {
            Kind::Single | Kind::Multi => {
                let values = match current {
                    Some(Answer::Choices { values }) => values,
                    _ => vec![],
                };
                let multi = f.kind == Kind::Multi;
                row = row.child(div().flex().flex_wrap().gap_1().children(
                    f.options.iter().enumerate().map(|(j, opt)| {
                        let id = id.clone();
                        let next = pick(values.clone(), opt, multi);
                        chip(
                            ("option", j),
                            opt.clone(),
                            values.contains(opt),
                            state,
                            move |s| {
                                s.answers.insert(id.clone(), next.clone());
                            },
                        )
                    }),
                ));
            }
            Kind::Toggle => {
                let on = matches!(current, Some(Answer::Toggle { value: true }));
                row = row.child(chip(
                    "toggle",
                    if on { "Yes" } else { "No" },
                    on,
                    state,
                    move |s| {
                        s.answers.insert(id.clone(), Answer::Toggle { value: !on });
                    },
                ));
            }
            Kind::Slider => {
                let range = f.slider_range();
                let value = match current {
                    Some(Answer::Number { value }) => value,
                    _ => range.lower,
                };
                let step = f.slider_step();
                let adjust = |delta: f64| {
                    let id = id.clone();
                    let value = (value + delta).max(range.lower).min(range.upper);
                    move |s: &mut State| {
                        s.answers.insert(id.clone(), Answer::Number { value });
                    }
                };
                row = row.child(
                    div()
                        .flex()
                        .gap_2()
                        .items_center()
                        .child(chip("decrease", "−", false, state, adjust(-step)))
                        .child(value.to_string())
                        .child(chip("increase", "+", false, state, adjust(step))),
                );
            }
            Kind::Text | Kind::Date | Kind::Number | Kind::Longtext => {
                let initial = current
                    .map(|a| interactive::cards::rb_ask_display_value(Some(a)))
                    .unwrap_or_default();
                let hint = f.placeholder.clone().unwrap_or_default();
                let value = if f.kind == Kind::Longtext {
                    let input = window.use_keyed_state(("long", i), cx, |w, cx| {
                        TextareaState::new(w, cx)
                            .rows(3)
                            .default_value(initial)
                            .placeholder(hint)
                    });
                    row = row.child(Textarea::new(&input));
                    input.read(cx).value().to_string()
                } else {
                    let input = window.use_keyed_state(("short", i), cx, |w, cx| {
                        InputState::new(w, cx)
                            .default_value(initial)
                            .placeholder(hint)
                    });
                    row = row.child(Input::new(&input).aria_label(f.label.clone()));
                    input.read(cx).value().to_string()
                };
                drafts.insert(
                    id,
                    if f.kind == Kind::Date {
                        Answer::Date { value }
                    } else {
                        Answer::Text { value }
                    },
                );
            }
        }
        base = base.child(row);
    }
    let answers = v.effective_answers(drafts);
    if v.can_send(answers.clone()) {
        base.children(reply.map(|r| {
            r.bind(
                Button::new("reply").primary().small().label("Draft reply"),
                v.reply_message(answers),
            )
        }))
    } else {
        base.children(v.fields.iter().filter_map(|f| {
            f.problem(answers.get(&f.id).cloned())
                .map(|p| muted(format!("{} · {p}", f.label)))
        }))
    }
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
