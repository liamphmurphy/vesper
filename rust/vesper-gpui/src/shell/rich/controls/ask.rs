use super::*;
use crate::shell::rich::frame::ink as rgb;
use gpui_component::{
    calendar::Date,
    date_picker::{DatePicker, DatePickerState},
    slider::{Slider, SliderState},
};
use interactive::ask::RbAskField;

pub(in crate::shell::rich) fn submitted_ask(
    base: Div,
    v: &RbAsk,
    submitted: &HashMap<String, String>,
) -> Div {
    base.child(heading(v))
        .children(v.fields.iter().filter_map(|field| {
            let value = submitted.get(&field.id)?;
            Some(
                card_line()
                    .justify_between()
                    .child(field_label(field))
                    .child(muted(value.clone())),
            )
        }))
}

fn heading(v: &RbAsk) -> Div {
    let n = v.fields.len();
    card_heading(
        v.title.as_deref().unwrap_or("Questions").to_owned(),
        format!("{n} {}", if n == 1 { "detail" } else { "details" }),
    )
}

fn field_label(field: &RbAskField) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(4.))
        .flex_1()
        .min_w(px(105.))
        .child(format!(
            "{}{}",
            field.label,
            if field.required { " *" } else { "" }
        ))
        .children(field.help.clone().map(muted))
}

pub(super) fn pick(mut values: Vec<String>, value: &str, multi: bool) -> Answer {
    if !multi {
        values = vec![value.into()];
    } else if values.iter().any(|v| v == value) {
        values.retain(|v| v != value);
    } else {
        values.push(value.into());
    }
    Answer::Choices { values }
}

pub(in crate::shell::rich) fn ask(
    mut base: Div,
    v: &RbAsk,
    state: &Entity<State>,
    s: &State,
    window: &mut Window,
    cx: &mut App,
    reply: Option<&Reply>,
) -> Div {
    let mut drafts = v.effective_answers(s.answers.clone());
    base = base.child(heading(v));
    for (i, f) in v.fields.iter().enumerate() {
        let id = f.id.clone();
        let current = drafts.get(&id).cloned();
        let label = field_label(f);
        let mut row = card_line().justify_between();
        row = match f.kind {
            Kind::Single | Kind::Multi => {
                let values = match current {
                    Some(Answer::Choices { values }) => values,
                    _ => vec![],
                };
                row.child(label)
                    .child(
                        card_row().children(f.options.iter().enumerate().map(|(j, opt)| {
                            let id = id.clone();
                            let next = pick(values.clone(), opt, f.kind == Kind::Multi);
                            chip(
                                SharedString::from(format!("option-{i}-{j}")),
                                opt.clone(),
                                values.contains(opt),
                                state,
                                move |s| {
                                    s.answers.insert(id.clone(), next.clone());
                                },
                            )
                        })),
                    )
            }
            Kind::Toggle => {
                let on = matches!(current, Some(Answer::Toggle { value: true }));
                row.child(label).child(
                    chip(
                        ("toggle", i),
                        if on { "Yes" } else { "No" },
                        on,
                        state,
                        move |s| {
                            s.answers.insert(id.clone(), Answer::Toggle { value: !on });
                        },
                    )
                    .accessibility_label(f.label.clone()),
                )
            }
            Kind::Slider => {
                let range = f.slider_range();
                let initial = match current {
                    Some(Answer::Number { value }) => value,
                    _ => range.lower,
                };
                // Normalize only the thumb's coordinates to f32. The form still
                // submits the authored f64 value and step.
                let fraction = slider_fraction(initial, range.lower, range.upper);
                let span = range.upper - range.lower;
                let step = f.slider_step();
                let slider = window.use_keyed_state(("ask-slider", i), cx, |_, _| {
                    let normalized_step = (step / span) as f32;
                    let mut slider = SliderState::new().min(0.).max(1.).default_value(fraction);
                    if normalized_step > 0. && normalized_step.is_finite() {
                        slider = slider.step(normalized_step.min(1.));
                    }
                    slider
                });
                let position = slider.read(cx).value().start();
                let value = if position == fraction || !span.is_finite() {
                    initial
                } else if position >= 1. {
                    range.upper
                } else {
                    (range.lower + (f64::from(position) * span / step).round() * step)
                        .clamp(range.lower, range.upper)
                };
                drafts.insert(id, Answer::Number { value });
                row.child(
                    div()
                        .w_full()
                        .flex()
                        .flex_col()
                        .gap(px(9.))
                        .child(
                            card_row().child(label).child(
                                div()
                                    .text_color(rgb(hig::BLUE))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(interactive::cards::rb_ask_display_value(Some(
                                        Answer::Number { value },
                                    ))),
                            ),
                        )
                        .child(
                            Slider::new(&slider)
                                .bg(rgb(hig::BLUE))
                                .disabled(span <= 0. || !span.is_finite())
                                .accessibility_label(f.label.clone()),
                        ),
                )
            }
            Kind::Date => {
                let initial = match current {
                    Some(Answer::Date { value }) => value.parse().ok(),
                    _ => None,
                };
                let picker = window.use_keyed_state(("ask-date", i), cx, |w, cx| {
                    let mut picker = DatePickerState::new(w, cx).date_format("%Y-%m-%d");
                    if let Some(date) = initial {
                        picker.set_date(Date::Single(Some(date)), w, cx);
                    }
                    picker
                });
                let value = picker
                    .read(cx)
                    .date()
                    .start()
                    .map(|date| date.to_string())
                    .unwrap_or_default();
                drafts.insert(id, Answer::Date { value });
                row.child(label).child(
                    DatePicker::new(&picker).cleanable(!f.required).placeholder(
                        f.placeholder
                            .clone()
                            .unwrap_or_else(|| "Select a date".into()),
                    ),
                )
            }
            Kind::Text | Kind::Number | Kind::Longtext => {
                let initial = interactive::cards::rb_ask_display_value(current);
                let hint = f.placeholder.clone().unwrap_or_default();
                let value;
                if f.kind == Kind::Longtext {
                    let input = window.use_keyed_state(("ask-long", i), cx, |w, cx| {
                        TextareaState::new(w, cx)
                            .rows(3)
                            .default_value(initial)
                            .placeholder(hint)
                    });
                    value = input.read(cx).value().to_string();
                    row = row
                        .child(label)
                        .child(div().w_full().child(Textarea::new(&input)));
                } else {
                    let input = window.use_keyed_state(("ask-short", i), cx, |w, cx| {
                        InputState::new(w, cx)
                            .default_value(initial)
                            .placeholder(hint)
                    });
                    value = input.read(cx).value().to_string();
                    row = row.child(label).child(
                        div()
                            .flex_1()
                            .min_w(px(140.))
                            .child(Input::new(&input).aria_label(f.label.clone())),
                    );
                }
                drafts.insert(id, Answer::Text { value });
                row
            }
        };
        if i + 1 == v.fields.len() {
            row = row.border_b_0();
        }
        base = base.child(row);
    }
    let answers = v.effective_answers(drafts);
    let valid = v.can_send(answers.clone());
    let button = frame::primary(Button::new("ask-draft").small().label("Draft reply"));
    base.child(
        card_footer()
            .child(match (reply, valid) {
                (Some(r), true) => r.bind(button, v.reply_message(answers.clone())),
                _ => button.disabled(true),
            })
            .children(v.fields.iter().filter_map(|field| {
                field
                    .problem(answers.get(&field.id).cloned())
                    .map(|problem| muted(format!("{} · {problem}", field.label)))
            })),
    )
}

fn slider_fraction(value: f64, lower: f64, upper: f64) -> f32 {
    let fraction = (value - lower) / (upper - lower);
    if fraction.is_finite() {
        fraction.clamp(0., 1.) as f32
    } else {
        0.
    }
}
