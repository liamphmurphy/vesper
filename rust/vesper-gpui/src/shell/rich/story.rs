use super::*;
use crate::shell::style as hig;
use controls::{State, chip};
use special::*;
use tabletop::*;

pub(super) fn statblock(base: Div, v: &RbStatblock) -> Div {
    let mut base = base.child(
        row()
            .child(strong(v.name.clone()).text_size(px(19.)).flex_1())
            .child(pill(v.subtitle(), GOLD)),
    );
    if let Some(c) = &v.creature {
        base = base
            .children(c.descriptor().map(muted))
            .child(
                row()
                    .children(c.ac.as_ref().map(|a| pill(format!("AC {a}"), BLUE)))
                    .children(c.hp.map(|hp| pill(format!("HP {hp}"), GREEN)))
                    .children(c.hit_dice.clone().map(muted))
                    .children(
                        c.initiative_modifier()
                            .map(|n| pill(format!("Initiative {n:+}"), VIOLET)),
                    )
                    .children(c.speed.clone().map(muted)),
            )
            .child(row().children(c.abilities.iter().map(|a| {
                section()
                    .p_2()
                    .flex_1()
                    .items_center()
                    .gap_1()
                    .child(muted(a.ability.label()))
                    .child(strong(a.value.to_string()))
                    .children(c.modifier(a.ability).map(|n| pill(format!("{n:+}"), GOLD)))
            })))
            .children(
                c.detail_lines()
                    .into_iter()
                    .map(|d| row().child(strong(d.label)).child(d.text)),
            )
            .children(c.challenge_line().map(muted));
        for group in c.sections() {
            base = base
                .child(
                    strong(group.title)
                        .text_color(rgb(GOLD))
                        .border_b_1()
                        .border_color(rgb(BORDER)),
                )
                .children(
                    group
                        .entries
                        .into_iter()
                        .map(|e| stack().gap_1().children(e.name.map(strong)).child(e.text)),
                );
        }
    }
    if let Some(spell) = &v.spell {
        base = base
            .children(spell.descriptor().map(muted))
            .children(
                spell
                    .detail_lines()
                    .into_iter()
                    .map(|d| row().child(strong(d.label)).child(d.text)),
            )
            .children(spell.text.clone())
            .children(
                spell
                    .higher_levels
                    .clone()
                    .map(|t| section().child(strong("At higher levels")).child(t)),
            );
    }
    if let Some(item) = &v.item {
        base = base.children(item.descriptor().map(muted));
        if let Some(armor) = &item.armor {
            base = base
                .children(armor.ac.as_ref().map(|t| pill(format!("AC {t}"), BLUE)))
                .children(armor.stealth.clone())
                .children(armor.strength.clone())
        }
        if let Some(detail) = &item.weapon {
            base = base.child(
                row()
                    .children(detail.damage.clone().map(|t| pill(t, GOLD)))
                    .children(detail.properties.iter().cloned().map(muted))
                    .children(detail.mastery.clone()),
            )
        }
        base = base.children(item.text.clone())
    }
    base
}
pub(super) fn initiative(base: Div, v: &RbInitiative, state: &Entity<State>, s: &State) -> Div {
    let n = v.combatants.len().max(1);
    let turn = s.index % n;
    let round = v.round.saturating_add((s.index / n) as i64);
    title(base, &v.title)
        .child(
            row()
                .child(strong(format!("Round {round}")).flex_1())
                .child(
                    chip("previous", "Previous", false, state, |s| {
                        s.index = s.index.saturating_sub(1)
                    })
                    .disabled(s.index == 0),
                )
                .child(chip("next", "Next turn", true, state, |s| s.index += 1)),
        )
        .children(v.combatants.iter().enumerate().map(|(i, c)| {
            let mut item = section()
                .p_2()
                .when(turn == i, |b| {
                    b.border_color(rgb(BLUE)).bg(rgb(hig::SELECTED))
                })
                .child(
                    row()
                        .child(pill(
                            c.initiative.map_or_else(|| "—".into(), |n| n.to_string()),
                            GOLD,
                        ))
                        .child(strong(c.name.clone()).flex_1())
                        .child(muted(c.side.label()))
                        .children(c.ac.map(|n| pill(format!("AC {n}"), BLUE)))
                        .children(c.hp.map(|n| {
                            pill(
                                format!(
                                    "HP {n}{}",
                                    c.max_hp.map(|max| format!(" / {max}")).unwrap_or_default()
                                ),
                                GREEN,
                            )
                        })),
                );
            if let (Some(hp), Some(max)) = (c.hp, c.max_hp) {
                item = item.child(meter(&[
                    (hp as f64, GREEN),
                    (max as f64 - hp as f64, BORDER),
                ]))
            }
            item.when(!c.conditions.is_empty(), |b| {
                b.child(row().children(c.conditions.iter().map(|t| pill(t.clone(), VIOLET))))
            })
        }))
}
pub(super) fn handout(base: Div, v: &RbHandout) -> Div {
    title(base, &v.title).child(
        section()
            .bg(rgb(hig::CAUTION))
            .p_4()
            .border_color(rgb(hig::ORANGE))
            .child(muted(v.style.wire_name().to_uppercase()).text_color(rgb(GOLD)))
            .children(v.heading.clone().map(|t| strong(t).text_size(px(21.))))
            .children(v.subheading.clone().map(muted))
            .child(nested(v.body.clone()))
            .children(v.signature.clone().map(|t| strong(t).text_right().italic()))
            .children(v.reward.clone().map(|t| pill(t, GOLD)))
            .children(v.footer.clone().map(muted))
            .children(
                v.image
                    .as_ref()
                    .filter(|url| safe_link(url))
                    .map(|url| plans::external("handout-image", "View image", url)),
            ),
    )
}
pub(super) fn scene(base: Div, v: &RbScene) -> Div {
    title(base, &v.title)
        .children(v.setting.clone().map(|t| pill(t, VIOLET)))
        .children(v.beats.iter().map(|b| {
            use RbSceneBeatKind::*;
            match b.kind {
                Dialogue => section()
                    .gap_1()
                    .border_l_2()
                    .border_color(rgb(VIOLET))
                    .child(
                        row()
                            .children(b.speaker.clone().map(|t| strong(t).text_color(rgb(VIOLET))))
                            .children(b.direction.clone().map(muted)),
                    )
                    .child(b.text.clone()),
                Action => div()
                    .italic()
                    .text_color(rgb(hig::ORANGE))
                    .child(b.text.clone()),
                Aside => muted(b.text.clone())
                    .pl_3()
                    .border_l_2()
                    .border_color(rgb(BORDER)),
                Narration => div().child(b.text.clone()),
            }
        }))
}
