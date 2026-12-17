use super::*;
use crate::shell::rich::frame::ink as rgb;
use gpui_component::button::ButtonCustomVariant;
use serde_json::json;
use std::hash::{Hash, Hasher};
use vesper_client_rich_blocks::interactive::quiz::{RbQuiz, RbQuizCard};
use vesper_transport::Method;

const RATINGS: [(&str, u32); 4] = [
    ("Again", hig::RED),
    ("Hard", hig::ORANGE),
    ("Good", hig::GREEN),
    ("Easy", hig::BLUE),
];

pub(in crate::shell::rich) fn quiz(
    base: Div,
    v: &RbQuiz,
    state: &Entity<State>,
    s: &State,
    reply: Option<&Reply>,
    cx: &App,
) -> Div {
    if v.cards.is_empty() {
        return base.child(nested(v.markdown_fallback()));
    }
    let reviewed = s.quiz_ratings.len();
    let total = v.cards.len();
    let complete = reviewed == total;
    let subtitle = if complete {
        "Practice complete".into()
    } else {
        let progress = format!("Card {} of {total}", s.index + 1);
        v.deck
            .as_ref()
            .map_or(progress.clone(), |deck| format!("{progress} · {deck}"))
    };
    let base = base
        .child(
            card_row()
                .child(card_heading(
                    v.title.clone().unwrap_or_else(|| "Quiz".into()),
                    subtitle,
                ))
                .child(card_pill("Practice", hig::VIOLET)),
        )
        .child(style::meter(reviewed as f32 / total as f32, hig::VIOLET));
    if complete {
        return base
            .children(v.cards.iter().enumerate().filter_map(|(i, card)| {
                let (label, color) = RATINGS[*s.quiz_ratings.get(&i)?];
                Some(
                    card_line()
                        .child(div().min_w(px(110.)).flex_1().child(markdown_view(
                            ("quiz-recap", i),
                            card.front.clone(),
                            BASIC.clone(),
                        )))
                        .child(card_pill(label, color)),
                )
            }))
            .child(card_footer().child(chip(
                "quiz-restart",
                "Practice again",
                false,
                state,
                |s| {
                    s.quiz_ratings.clear();
                    s.index = 0;
                    s.expanded = None;
                },
            )));
    }
    let index = s.index.min(total - 1);
    let card = &v.cards[index];
    let revealed = s.expanded.unwrap_or(false);
    let face_bg = gpui::linear_gradient(
        180.,
        gpui::linear_color_stop(rgb(hig::VIOLET).opacity(0.20), 0.),
        gpui::linear_color_stop(rgb(hig::RAISED), 1.),
    );
    let face = card_box()
        .min_h(px(210.))
        .px(relative(0.09))
        .py(px(21.))
        .items_center()
        .justify_center()
        .text_center()
        .bg(face_bg)
        .child(caption(
            if revealed { "ANSWER" } else { "RECALL" },
            hig::VIOLET,
        ))
        .when(revealed, |face| {
            face.child(
                div()
                    .text_size(px(12.))
                    .text_color(rgb(MUTED))
                    .child(markdown_view(
                        "quiz-question",
                        card.front.clone(),
                        BASIC.clone(),
                    )),
            )
        })
        .child(
            div()
                .text_size(px(21.))
                .font_family("Georgia")
                .child(nested(if revealed {
                    card.back.clone()
                } else {
                    card.front.clone()
                })),
        );
    let key = reply.and_then(|target| {
        let mut hash = DefaultHasher::new();
        (&card.front, &card.back, &card.card_id, &v.deck).hash(&mut hash);
        Some((target.message.clone()?, hash.finish()))
    });
    let receipt = reply
        .and_then(|target| target.owner.upgrade())
        .and_then(|owner| {
            key.as_ref()
                .and_then(|key| owner.read(cx).hub.quiz_receipts.get(key).cloned())
        });
    let saving = receipt.as_deref() == Some("Saving…");
    let actions = card_footer()
        .when(!revealed, |actions| {
            actions.child(
                chip("quiz-reveal", "Reveal answer", true, state, |s| {
                    s.expanded = Some(true)
                })
                .flex_1(),
            )
        })
        .when(revealed, |actions| {
            actions.children(RATINGS.iter().enumerate().map(|(grade, &(label, color))| {
                let tone = rgb(color);
                let button = Button::new(("quiz-grade", grade))
                    .small()
                    .label(label)
                    .flex_1()
                    .min_w(px(64.))
                    .custom(
                        ButtonCustomVariant::new(cx)
                            .foreground(tone.into())
                            .hover(tone.opacity(0.16).into())
                            .active(tone.opacity(0.22).into()),
                    )
                    .disabled(saving);
                if let (Some(reply), Some(key)) = (reply, key.as_ref())
                    && let Some((path, body)) = retention_write(v, card, Some(grade))
                    && receipt
                        .as_ref()
                        .is_none_or(|note| note.starts_with("Retry"))
                {
                    return save(
                        button,
                        reply,
                        key,
                        path,
                        body,
                        Some((state.clone(), index, total, grade)),
                    );
                }
                let state = state.clone();
                button.on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    state.update(cx, |s, cx| {
                        grade_card(s, index, total, grade);
                        cx.notify();
                    });
                })
            }))
        });
    let add = match (
        revealed,
        reply,
        key.as_ref(),
        retention_write(v, card, None),
    ) {
        (true, Some(reply), Some(key), Some((path, body)))
            if receipt
                .as_ref()
                .is_none_or(|note| note.starts_with("Retry")) =>
        {
            Some(save(
                Button::new("quiz-add").small().label("Add to deck"),
                reply,
                key,
                path,
                body,
                None,
            ))
        }
        _ => None,
    };
    base.child(face).child(actions).child(
        card_row()
            .children(add)
            .children(receipt.map(muted))
            .when(revealed, |row| {
                row.child(chip("quiz-front", "Question", false, state, |s| {
                    s.expanded = None
                }))
            })
            .when(index > 0, |row| {
                row.child(
                    chip("quiz-prev", "Previous", false, state, move |s| {
                        s.index = index - 1;
                        s.expanded = None;
                    })
                    .disabled(saving),
                )
            })
            .when(index + 1 < total, |row| {
                row.child(
                    chip("quiz-next", "Next", false, state, move |s| {
                        s.index = index + 1;
                        s.expanded = None;
                    })
                    .disabled(saving),
                )
            }),
    )
}

fn retention_write(v: &RbQuiz, card: &RbQuizCard, grade: Option<usize>) -> Option<(String, Value)> {
    match (card.card_id.as_deref(), grade) {
        (Some(id), Some(grade))
            if grade < RATINGS.len()
                && !id.is_empty()
                && id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-') =>
        {
            Some((
                format!("/api/v1/retention/cards/{id}/review"),
                json!({"rating":grade + 1,"duration_ms":0}),
            ))
        }
        (None, None) => Some((
            "/api/v1/retention/cards".into(),
            json!({"front":card.front,"back":card.back,"deck":v.deck.as_deref().unwrap_or("Chat")}),
        )),
        _ => None,
    }
}

fn grade_card(s: &mut State, index: usize, total: usize, grade: usize) {
    s.quiz_ratings.insert(index, grade);
    if let Some(next) = (index + 1..total)
        .chain(0..index)
        .find(|i| !s.quiz_ratings.contains_key(i))
    {
        s.index = next;
    }
    s.expanded = None;
}

fn save(
    button: Button,
    reply: &Reply,
    key: &(String, u64),
    path: String,
    body: Value,
    review: Option<(Entity<State>, usize, usize, usize)>,
) -> Button {
    let target = reply.clone();
    let key = key.clone();
    button.on_click(move |_, w, cx| {
        cx.stop_propagation();
        let key = key.clone();
        let review = review.clone();
        let _ = target.owner.update(cx, |ws, cx| {
            if target.current(ws).is_none_or(|d| d.archived)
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
                Method::POST,
                path.clone(),
                Some(body.clone()),
                w,
                cx,
                move |ws, result, _, cx| {
                    let note = match (result, review) {
                        (Ok(_), Some((state, index, count, grade))) => {
                            state.update(cx, |s, cx| {
                                grade_card(s, index, count, grade);
                                cx.notify();
                            });
                            format!("Reviewed · {}", RATINGS[grade].0)
                        }
                        (Ok(_), None) => "Added to deck".into(),
                        (Err(err), _) => format!("Retry · {err}"),
                    };
                    ws.hub.quiz_receipts.insert(key, note);
                    cx.notify();
                },
            );
        });
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grading_wraps_to_skipped_cards_and_counts_distinct_cards() {
        let mut s = State {
            index: 2,
            expanded: Some(true),
            ..State::default()
        };
        grade_card(&mut s, 2, 3, 0);
        assert_eq!(s.index, 0);
        assert_eq!(s.expanded, None);
        grade_card(&mut s, 2, 3, 3);
        assert_eq!(s.quiz_ratings.len(), 1);
        grade_card(&mut s, 0, 3, 1);
        assert_eq!(s.index, 1);
        grade_card(&mut s, 1, 3, 2);
        assert_eq!(s.quiz_ratings.len(), 3);
    }

    #[test]
    fn retention_uses_one_based_grades_only_for_saved_cards() {
        let mut card = RbQuizCard {
            front: "Q".into(),
            back: "A".into(),
            card_id: None,
        };
        let quiz = RbQuiz {
            title: None,
            deck: Some("Tides".into()),
            cards: vec![],
        };
        assert!(retention_write(&quiz, &card, Some(0)).is_none());
        assert_eq!(
            retention_write(&quiz, &card, None).unwrap().1["deck"],
            "Tides"
        );
        card.card_id = Some("abc-def".into());
        assert_eq!(
            retention_write(&quiz, &card, Some(3)).unwrap().1["rating"],
            4
        );
        card.card_id = Some("../bad".into());
        assert!(retention_write(&quiz, &card, Some(0)).is_none());
    }
}
