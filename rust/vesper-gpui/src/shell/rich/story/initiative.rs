use super::*;
use controls::State;
use gpui_component::Selectable;
use special::{BLUE, GOLD, GREEN, RED, meter, mono, pill};
use tabletop::{RbInitiative, RbInitiativeCombatant, RbInitiativeRollMode, RbInitiativeSide};

struct Combatant {
    source: RbInitiativeCombatant,
    initiative: Option<i64>,
    hp: Option<i64>,
    prone: bool,
}

impl Combatant {
    fn new(source: &RbInitiativeCombatant) -> Self {
        let initiative = source.initiative.or_else(|| {
            let first = dice::die(20)?;
            let face = match source.initiative_mode {
                RbInitiativeRollMode::Normal => first,
                RbInitiativeRollMode::Advantage => first.max(dice::die(20)?),
                RbInitiativeRollMode::Disadvantage => first.min(dice::die(20)?),
            };
            Some(face + source.initiative_bonus.unwrap_or(0))
        });
        Self {
            source: source.clone(),
            initiative,
            hp: source.hp,
            prone: source
                .conditions
                .iter()
                .any(|c| c.eq_ignore_ascii_case("prone")),
        }
    }

    fn change_hp(&mut self, by: i64) {
        if let (Some(hp), Some(max)) = (self.hp, self.source.max_hp) {
            self.hp = Some(hp.saturating_add(by).clamp(0, max.max(0)));
        }
    }
}

struct Tracker {
    turn: usize,
    target: usize,
    combatants: Vec<Combatant>,
}

impl Tracker {
    fn new(source: &RbInitiative) -> Self {
        let mut combatants: Vec<_> = source.combatants.iter().map(Combatant::new).collect();
        combatants.sort_by_key(|c| (std::cmp::Reverse(c.initiative), c.source.index));
        Self {
            turn: 0,
            target: 0,
            combatants,
        }
    }

    fn advance(&mut self, next: bool) {
        self.turn = if next {
            self.turn.saturating_add(1)
        } else {
            self.turn.saturating_sub(1)
        };
        self.target = self.turn % self.combatants.len();
    }
}

pub(in crate::shell::rich) fn initiative(
    base: Div,
    v: &RbInitiative,
    _state: &Entity<State>,
    _s: &State,
    window: &mut Window,
    cx: &mut App,
) -> Div {
    let model = window.use_keyed_state("initiative-tracker", cx, |_, _| Tracker::new(v));
    let tracker = model.read(cx);
    let n = tracker.combatants.len();
    if n == 0 {
        return base;
    }
    let active = tracker.turn % n;
    let round = v.round.saturating_add((tracker.turn / n) as i64);
    let acting = &tracker.combatants[active].source.name;
    let target = &tracker.combatants[tracker.target];
    let control = |next| {
        button_action(
            Button::new(if next { "next" } else { "previous" })
                .small()
                .label(if next { "Next turn ›" } else { "Previous" })
                .when(next, |button| button.primary())
                .disabled(!next && tracker.turn == 0),
            &model,
            move |tracker, cx| {
                tracker.advance(next);
                cx.notify();
            },
        )
    };

    base.child(
        row()
            .child(card_heading(
                v.title.as_deref().unwrap_or("Initiative"),
                Some(format!("Round {round} · {acting} to act")),
            ))
            .child(control(false))
            .child(control(true)),
    )
    .child(
        stack()
            .gap(px(8.))
            .children(tracker.combatants.iter().enumerate().map(|(i, c)| {
                let enemy = c.source.side == RbInitiativeSide::Enemy;
                let mut info = stack().flex_1().gap(px(4.)).child(
                    row()
                        .justify_between()
                        .child(strong(c.source.name.clone()).flex_1().whitespace_normal())
                        .children(c.source.ac.map(|ac| muted(format!("AC {ac}")))),
                );
                if let (Some(hp), Some(max)) = (c.hp, c.source.max_hp) {
                    info = info.child(meter(&[
                        (hp as f64, if enemy { RED } else { GREEN }),
                        ((max - hp) as f64, BORDER),
                    ]));
                }
                let conditions: Vec<_> = c
                    .source
                    .conditions
                    .iter()
                    .filter(|t| !t.eq_ignore_ascii_case("prone"))
                    .collect();
                if !conditions.is_empty() {
                    info = info.child(
                        row()
                            .gap(px(4.))
                            .children(conditions.into_iter().map(|t| pill(t.clone(), GOLD))),
                    );
                }
                let number = c.initiative.map_or_else(|| "—".into(), |n| n.to_string());
                let readout = row()
                    .flex_nowrap()
                    .w_full()
                    .child(
                        mono(format!("{}{number}", if i == active { "▸ " } else { "  " }))
                            .min_w(px(37.))
                            .text_color(rgb(if i == active { GOLD } else { MUTED })),
                    )
                    .child(info)
                    .when(c.prone, |r| r.child(pill("Prone", GOLD)))
                    .children(c.hp.map(|hp| {
                        strong(
                            c.source
                                .max_hp
                                .map_or_else(|| hp.to_string(), |max| format!("{hp}/{max}")),
                        )
                    }));
                button_action(
                    Button::new(("combatant", i))
                        .w_full()
                        .h_auto()
                        .px(px(11.))
                        .py(px(10.))
                        .rounded(px(11.))
                        .accessibility_label(format!(
                            "Select {} · {}",
                            c.source.name,
                            c.source.side.label()
                        ))
                        .aria_selected(tracker.target == i)
                        .selected(tracker.target == i)
                        .when(tracker.target == i, |b| {
                            b.border_color(rgb(BLUE).opacity(0.55))
                        })
                        .child(readout),
                    &model,
                    move |tracker, cx| {
                        tracker.target = i;
                        cx.notify();
                    },
                )
            })),
    )
    .child(
        card_footer()
            .child(strong(target.source.name.clone()).flex_1().min_w(px(90.)))
            .children(
                (target.hp.is_some() && target.source.max_hp.is_some()).then(|| {
                    row().children([(-5, "−5 HP", RED), (5, "+5 HP", GREEN)].map(
                        |(amount, label, color)| {
                            button_action(
                                Button::new(label)
                                    .small()
                                    .label(label)
                                    .text_color(rgb(color))
                                    .disabled(if amount < 0 {
                                        target.hp == Some(0)
                                    } else {
                                        target.hp == target.source.max_hp
                                    }),
                                &model,
                                move |tracker, cx| {
                                    tracker.combatants[tracker.target].change_hp(amount);
                                    cx.notify();
                                },
                            )
                        },
                    ))
                }),
            )
            .child(button_action(
                Button::new("prone")
                    .small()
                    .label("Prone")
                    .toggled(target.prone)
                    .selected(target.prone),
                &model,
                |tracker, cx| {
                    let c = &mut tracker.combatants[tracker.target];
                    c.prone = !c.prone;
                    cx.notify();
                },
            )),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use tabletop::parse_rb_initiative;

    #[test]
    fn tracks_turns_by_roll_and_hp_on_the_selected_row() {
        let source = parse_rb_initiative(
            r#"{"round":4,"combatants":[
            {"name":"Bandit","initiative":11,"hp":6,"maxHp":12,"conditions":["Prone"]},
            {"name":"Bandit","initiative":18,"hp":12},
            {"name":"Scout","initiative":11}
        ]}"#
            .into(),
        )
        .unwrap();
        let mut tracker = Tracker::new(&source);
        assert_eq!(
            tracker
                .combatants
                .iter()
                .map(|c| c.source.index)
                .collect::<Vec<_>>(),
            [1, 0, 2]
        );
        tracker.advance(true);
        assert_eq!(tracker.target, 1);
        assert!(tracker.combatants[1].prone);
        for _ in 0..2 {
            tracker.combatants[1].change_hp(-5)
        }
        assert_eq!(tracker.combatants[1].hp, Some(0));
        tracker.combatants[1].change_hp(50);
        assert_eq!(tracker.combatants[1].hp, Some(12));
        assert_eq!(tracker.combatants[0].hp, Some(12));
        tracker.advance(true);
        tracker.advance(true);
        assert_eq!((tracker.turn, tracker.target), (3, 0));
        tracker.advance(false);
        assert_eq!(tracker.target, 2);
    }
}
