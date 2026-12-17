use super::*;
use controls::State;
use dice::Dice;
use gpui_component::{button::ButtonCustomVariant, live_region::LiveRegion};
use special::mono;
use tabletop::{RbStatblock, RbStatblockCreature, RbStatblockDetail};

struct Bestiary {
    ink: Rgba,
    gold: Rgba,
    muted: Rgba,
    panel: Rgba,
    highlight: Rgba,
}

impl Bestiary {
    fn new() -> Self {
        let (ink, gold, muted, panel, highlight) = if crate::shell::palette::dark() {
            (0xf6e6d7, 0xffda9d, 0xdec5b3, 0x2a2223, 0x493032)
        } else {
            (0x432a20, 0x794420, 0x715143, 0xfff3e7, 0xf0d9ca)
        };
        Self {
            ink: gpui::rgb(ink),
            gold: gpui::rgb(gold),
            muted: gpui::rgb(muted),
            panel: gpui::rgb(panel),
            highlight: gpui::rgb(highlight),
        }
    }

    fn dice_button(&self, id: impl Into<ElementId>, action: ButtonCustomVariant) -> Button {
        Button::new(id)
            .small()
            .custom(action)
            .rounded(px(8.))
            .border_1()
            .border_color(self.gold.opacity(0.25))
    }

    fn detail(&self, d: RbStatblockDetail) -> Div {
        row()
            .gap(px(6.))
            .child(strong(d.label))
            .child(div().text_color(self.muted).child(d.text))
    }
}

pub(in crate::shell::rich) fn statblock(
    base: Div,
    v: &RbStatblock,
    _state: &Entity<State>,
    _s: &State,
    window: &mut Window,
    cx: &mut App,
) -> Div {
    let result = window.use_keyed_state("last-roll", cx, |_, _| None::<String>);
    let colors = Bestiary::new();
    let dark = crate::shell::palette::dark();
    static LIGHT_SEAL: LazyLock<Arc<Image>> =
        LazyLock::new(|| svg_art(&SEAL.replace("currentColor", "#ffcd8c")));

    let creature = v.creature.as_ref();
    let descriptor = creature
        .and_then(RbStatblockCreature::descriptor)
        .or_else(|| v.spell.as_ref().and_then(|s| s.descriptor()))
        .or_else(|| v.item.as_ref().and_then(|i| i.descriptor()));
    let eyebrow = creature
        .and_then(|c| {
            let mut name = c.creature_type.clone()?;
            if let Some(cr) = &c.cr {
                name.push_str(&format!(" · CR {cr}"));
            }
            Some(name)
        })
        .unwrap_or_else(|| v.subtitle());
    let mut panel = stack()
        .gap(px(10.))
        .p(px(11.))
        .rounded(px(11.))
        .bg(linear_gradient(
            35.,
            linear_color_stop(colors.panel, 0.),
            linear_color_stop(colors.highlight, 1.),
        ))
        .text_color(colors.ink)
        .child(
            row()
                .child(
                    stack()
                        .flex_1()
                        .min_w(px(100.))
                        .gap(px(4.))
                        .child(
                            strong(eyebrow.to_uppercase())
                                .text_size(px(11.))
                                .text_color(colors.gold),
                        )
                        .child(
                            div()
                                .font_family("Georgia")
                                .text_size(px(27.))
                                .line_height(px(31.))
                                .text_color(colors.gold)
                                .child(v.name.clone()),
                        )
                        .children(descriptor.map(|s| muted(s).text_color(colors.muted))),
                )
                .child(
                    img(if dark {
                        LIGHT_SEAL.clone()
                    } else {
                        seal().clone()
                    })
                    .size(px(68.)),
                ),
        )
        .child(
            row()
                .flex_nowrap()
                .gap(px(10.))
                .child(div().flex_1().h(px(1.)).bg(colors.gold.opacity(0.38)))
                .child(div().text_color(colors.gold).child("✦"))
                .child(div().flex_1().h(px(1.)).bg(colors.gold.opacity(0.38))),
        );
    let variant = ButtonCustomVariant::new(cx)
        .foreground(colors.gold.into())
        .color(colors.gold.opacity(0.55).into())
        .hover(colors.gold.opacity(0.23).into())
        .active(colors.gold.opacity(0.32).into());

    if let Some(c) = creature {
        panel = panel
            .child(
                row()
                    .gap(px(12.))
                    .children(c.ac.as_ref().map(|ac| strong(format!("AC {ac}"))))
                    .children(c.hp.map(|hp| {
                        row()
                            .gap(px(4.))
                            .child(strong(format!("HP {hp}")))
                            .children(c.hit_dice.as_ref().map(|t| div().child(format!("({t})"))))
                    }))
                    .children(c.speed.as_ref().map(|v| div().child(format!("Speed {v}"))))
                    .children(
                        c.initiative_modifier()
                            .map(|n| div().child(format!("Initiative {n:+}"))),
                    ),
            )
            .child(
                row()
                    .gap(px(5.))
                    .children(c.abilities.iter().enumerate().map(|(i, ability)| {
                        let label = ability.ability.label();
                        let bonus = c.modifier(ability.ability).unwrap_or_default();
                        let button = colors
                            .dice_button(("ability", i), variant)
                            .flex_1()
                            .min_w(px(46.))
                            .h_auto()
                            .px(px(2.))
                            .py(px(7.))
                            .accessibility_label(format!(
                                "Roll {} check ({bonus:+})",
                                ability.ability.name()
                            ))
                            .child(
                                stack()
                                    .gap(px(4.))
                                    .items_center()
                                    .child(strong(label.clone()).text_size(px(10.)))
                                    .child(strong(ability.value.to_string()).text_size(px(16.)))
                                    .child(div().child(format!("{bonus:+}"))),
                            );
                        roll_button(button, &result, label, Dice::check(bonus))
                    })),
            )
            .when(!c.saves.is_empty(), |panel| {
                panel.child(row().child(strong("Saving throws")).children(
                    c.saves.iter().enumerate().map(|(i, save)| {
                        let name = save.ability.label();
                        let button = colors
                            .dice_button(("save", i), variant)
                            .label(format!("{name} {:+}", save.value));
                        roll_button(
                            button,
                            &result,
                            format!("{name} save"),
                            Dice::check(save.value),
                        )
                    }),
                ))
            })
            .children(
                c.detail_lines()
                    .into_iter()
                    .map(|detail| colors.detail(detail)),
            )
            .children(
                c.challenge_line()
                    .map(|line| muted(line).text_color(colors.muted)),
            );
        let mut roll_index = 0usize;
        for group in c.sections() {
            panel = panel.child(
                div()
                    .border_t_1()
                    .border_color(colors.gold.opacity(0.25))
                    .pt(px(10.))
                    .font_family("Georgia")
                    .text_size(px(18.))
                    .text_color(colors.gold)
                    .child(group.title),
            );
            for entry in group.entries {
                let label = entry.name.clone().unwrap_or_else(|| "Roll".into());
                let mut flow = row()
                    .gap(px(4.))
                    .children(entry.name.map(|name| strong(format!("{name}."))));
                let mut start = 0;
                for (range, dice) in dice::rolls(&entry.text) {
                    flow = flow
                        .children(text_part(&entry.text[start..range.start]))
                        .child(roll_button(
                            colors
                                .dice_button(("action-roll", roll_index), variant)
                                .child(mono(dice.label()).text_color(colors.gold))
                                .accessibility_label(format!("{label}, roll {}", dice.label())),
                            &result,
                            label.clone(),
                            dice,
                        ));
                    roll_index += 1;
                    start = range.end;
                }
                panel = panel.child(flow.children(text_part(&entry.text[start..])));
            }
        }
        if roll_index > 0 || !c.abilities.is_empty() || !c.saves.is_empty() {
            let footer = card_footer().border_color(colors.gold.opacity(0.25));
            panel = panel.child(match result.read(cx) {
                Some(roll) => footer.child(
                    LiveRegion::new("roll-status", roll.clone())
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(colors.gold),
                ),
                None => {
                    footer.child(strong("Tap a modifier or die to roll").text_color(colors.gold))
                }
            });
        }
    }
    if let Some(spell) = &v.spell {
        panel = panel
            .children(spell.detail_lines().into_iter().map(|d| colors.detail(d)))
            .children(spell.text.clone())
            .children(spell.higher_levels.as_ref().map(|t| {
                stack()
                    .gap_1()
                    .child(strong("At higher levels").text_color(colors.gold))
                    .child(t.clone())
            }));
    }
    if let Some(item) = &v.item {
        if let Some(armor) = &item.armor {
            panel = panel.child(
                row()
                    .children(armor.ac.as_ref().map(|t| strong(format!("AC {t}"))))
                    .children(armor.stealth.clone())
                    .children(armor.strength.clone()),
            );
        }
        if let Some(weapon) = &item.weapon {
            panel = panel.child(
                row()
                    .children(weapon.damage.clone().map(strong))
                    .children(
                        weapon
                            .properties
                            .iter()
                            .cloned()
                            .map(|s| muted(s).text_color(colors.muted)),
                    )
                    .children(weapon.mastery.clone()),
            );
        }
        panel = panel.children(item.text.clone());
    }
    base.child(panel)
}

fn text_part(text: &str) -> Option<Div> {
    let text = text.trim();
    (!text.is_empty()).then(|| {
        let mut label = text.to_owned();
        for word in [
            "Melee Attack Roll:",
            "Ranged Attack Roll:",
            "Melee or Ranged Attack Roll:",
            "Hit:",
        ] {
            for emphasis in ["**", "*", "_"] {
                label = label.replace(&format!("{emphasis}{word}{emphasis}"), word);
            }
        }
        div().max_w_full().child(label)
    })
}

fn roll_button(
    button: Button,
    result: &Entity<Option<String>>,
    label: String,
    dice: Dice,
) -> Button {
    button_action(button, result, move |state, cx| {
        *state = Some(dice.result().map_or_else(
            || "Roll unavailable".into(),
            |roll| format!("{label} · {roll}"),
        ));
        cx.notify();
    })
}
