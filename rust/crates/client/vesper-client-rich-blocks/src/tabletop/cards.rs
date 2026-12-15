//! What the statblock, initiative, handout and scene cards derive from a parsed block: the
//! numbers a stat block implies, the lines it prints, Copy text, and the plain-markdown fallbacks.

use super::handout::{RbHandout, RbHandoutStyle};
use super::initiative::{
    RbInitiative, RbInitiativeCombatant, RbInitiativeRollMode, RbInitiativeSide,
};
use super::rules::{ability_modifier, cr_experience, cr_proficiency_bonus, signed};
use super::scene::{RbScene, RbSceneBeatKind};
use super::statblock::{
    RbStatblock, RbStatblockAbility, RbStatblockAbilityValue, RbStatblockCreature,
    RbStatblockEntry, RbStatblockItem, RbStatblockKind, RbStatblockSpell,
};
use crate::numbers::grouped;

/// A named section of a creature's entries: "Actions" and what it lists.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbStatblockSection {
    pub title: String,
    pub entries: Vec<RbStatblockEntry>,
}

/// One labelled line of a stat block: "Senses" and its text.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RbStatblockDetail {
    pub label: String,
    pub text: String,
}

const ABILITY_ORDER: [RbStatblockAbility; 6] = [
    RbStatblockAbility::Str,
    RbStatblockAbility::Dex,
    RbStatblockAbility::Con,
    RbStatblockAbility::Int,
    RbStatblockAbility::Wis,
    RbStatblockAbility::Cha,
];

fn details(all: &[(&str, &Option<String>)]) -> Vec<RbStatblockDetail> {
    all.iter()
        .filter_map(|(label, text)| {
            text.as_ref().map(|text| RbStatblockDetail {
                label: (*label).into(),
                text: text.clone(),
            })
        })
        .collect()
}

fn value_of(values: &[RbStatblockAbilityValue], ability: RbStatblockAbility) -> Option<i64> {
    values
        .iter()
        .find(|v| v.ability == ability)
        .map(|v| v.value)
}

// MARK: - statblock

#[uniffi::export]
impl RbStatblockAbility {
    /// The column header: "STR".
    pub fn label(&self) -> String {
        match self {
            Self::Str => "STR",
            Self::Dex => "DEX",
            Self::Con => "CON",
            Self::Int => "INT",
            Self::Wis => "WIS",
            Self::Cha => "CHA",
        }
        .into()
    }

    pub fn name(&self) -> String {
        match self {
            Self::Str => "Strength",
            Self::Dex => "Dexterity",
            Self::Con => "Constitution",
            Self::Int => "Intelligence",
            Self::Wis => "Wisdom",
            Self::Cha => "Charisma",
        }
        .into()
    }
}

#[uniffi::export]
impl RbStatblockCreature {
    /// The ability's score, None when the block gave none.
    pub fn score(&self, ability: RbStatblockAbility) -> Option<i64> {
        value_of(&self.abilities, ability)
    }

    /// The ability's modifier, None when the block gave no score.
    pub fn modifier(&self, ability: RbStatblockAbility) -> Option<i64> {
        self.score(ability).map(ability_modifier)
    }

    /// The saving throw bonus: the block's own, else the ability modifier.
    pub fn save(&self, ability: RbStatblockAbility) -> Option<i64> {
        value_of(&self.saves, ability).or_else(|| self.modifier(ability))
    }

    /// The initiative modifier: as given, else DEX's.
    pub fn initiative_modifier(&self) -> Option<i64> {
        self.initiative
            .or_else(|| self.modifier(RbStatblockAbility::Dex))
    }

    /// The Proficiency Bonus: as given, else from the CR.
    pub fn proficiency_bonus(&self) -> Option<i64> {
        self.pb
            .or_else(|| self.cr.as_deref().and_then(cr_proficiency_bonus))
    }

    /// The XP: as given, else from the CR.
    pub fn experience(&self) -> Option<i64> {
        self.xp
            .or_else(|| self.cr.as_deref().and_then(cr_experience))
    }

    /// "Medium Undead, Neutral Evil".
    pub fn descriptor(&self) -> Option<String> {
        let kind = [&self.size, &self.creature_type]
            .into_iter()
            .flatten()
            .cloned()
            .collect::<Vec<_>>()
            .join(" ");
        let parts: Vec<String> = [(!kind.is_empty()).then_some(kind), self.alignment.clone()]
            .into_iter()
            .flatten()
            .collect();
        (!parts.is_empty()).then(|| parts.join(", "))
    }

    /// "3 (XP 700; PB +2)".
    pub fn challenge_line(&self) -> Option<String> {
        let cr = self.cr.as_ref()?;
        let mut extras = Vec::new();
        if let Some(xp) = self.experience() {
            extras.push(format!("XP {}", grouped(xp as f64, 0)));
        }
        if let Some(pb) = self.proficiency_bonus() {
            extras.push(format!("PB {}", signed(pb)));
        }
        Some(if extras.is_empty() {
            cr.clone()
        } else {
            format!("{cr} ({})", extras.join("; "))
        })
    }

    /// The named sections in stat block order, skipping empty ones.
    pub fn sections(&self) -> Vec<RbStatblockSection> {
        [
            ("Traits", &self.traits),
            ("Actions", &self.actions),
            ("Bonus Actions", &self.bonus_actions),
            ("Reactions", &self.reactions),
            ("Legendary Actions", &self.legendary_actions),
        ]
        .into_iter()
        .filter(|(_, entries)| !entries.is_empty())
        .map(|(title, entries)| RbStatblockSection {
            title: title.into(),
            entries: entries.clone(),
        })
        .collect()
    }

    /// The detail lines after the abilities, in stat block order, skipping missing ones.
    pub fn detail_lines(&self) -> Vec<RbStatblockDetail> {
        details(&[
            ("Skills", &self.skills),
            ("Resistances", &self.resistances),
            ("Vulnerabilities", &self.vulnerabilities),
            ("Immunities", &self.immunities),
            ("Senses", &self.senses),
            ("Languages", &self.languages),
        ])
    }
}

#[uniffi::export]
impl RbStatblockSpell {
    /// "Level 2 Evocation (Cleric, Wizard)" or "Evocation Cantrip (Wizard)".
    pub fn descriptor(&self) -> Option<String> {
        let school = self.school.clone().unwrap_or_default();
        let mut line = match self.level {
            Some(0) if school.is_empty() => "Cantrip".to_string(),
            Some(0) => format!("{school} Cantrip"),
            Some(n) if school.is_empty() => format!("Level {n}"),
            Some(n) => format!("Level {n} {school}"),
            None => school,
        };
        if !self.classes.is_empty() {
            let classes = self.classes.join(", ");
            if line.is_empty() {
                line = classes;
            } else {
                line = format!("{line} ({classes})");
            }
        }
        (!line.is_empty()).then_some(line)
    }

    pub fn detail_lines(&self) -> Vec<RbStatblockDetail> {
        details(&[
            ("Casting Time", &self.casting_time),
            ("Range", &self.range),
            ("Components", &self.components),
            ("Duration", &self.duration),
        ])
    }
}

#[uniffi::export]
impl RbStatblockItem {
    /// "Weapon (Glaive), Rare (Requires attunement)".
    pub fn descriptor(&self) -> Option<String> {
        let mut parts = [&self.category, &self.rarity]
            .into_iter()
            .flatten()
            .cloned()
            .collect::<Vec<_>>()
            .join(", ");
        if let Some(attunement) = &self.attunement {
            if parts.is_empty() {
                parts = attunement.clone();
            } else {
                parts = format!("{parts} ({attunement})");
            }
        }
        (!parts.is_empty()).then_some(parts)
    }
}

fn entry_markdown(e: &RbStatblockEntry) -> String {
    match &e.name {
        None => e.text.clone(),
        Some(name) => {
            let stop = if name.ends_with('.') { "" } else { "." };
            format!("***{name}{stop}*** {}", e.text)
        }
    }
}

#[uniffi::export]
impl RbStatblock {
    /// The header subtitle: "Creature · CR 3", "Level 2 spell", "Rare item".
    pub fn subtitle(&self) -> String {
        match self.kind {
            RbStatblockKind::Creature => match self.creature.as_ref().and_then(|c| c.cr.as_ref()) {
                Some(cr) => format!("Creature · CR {cr}"),
                None => "Creature".into(),
            },
            RbStatblockKind::Spell => match self.spell.as_ref().and_then(|s| s.level) {
                Some(0) => "Cantrip".into(),
                Some(n) => format!("Level {n} spell"),
                None => "Spell".into(),
            },
            RbStatblockKind::Item => match self.item.as_ref().and_then(|i| i.rarity.as_ref()) {
                Some(rarity) => format!("{rarity} item"),
                None => "item".into(),
            },
        }
    }

    /// Everything but the name, for the fallback and the Knowledge page.
    pub fn markdown_body(&self) -> String {
        let mut blocks: Vec<String> = Vec::new();
        match self.kind {
            RbStatblockKind::Creature => {
                if let Some(c) = &self.creature {
                    creature_markdown(c, &mut blocks);
                }
            }
            RbStatblockKind::Spell => {
                if let Some(s) = &self.spell {
                    spell_markdown(s, &mut blocks);
                }
            }
            RbStatblockKind::Item => {
                if let Some(i) = &self.item {
                    item_markdown(i, &mut blocks);
                }
            }
        }
        blocks.join("\n\n")
    }
}

impl RbStatblock {
    pub fn markdown_fallback(&self) -> String {
        format!("### {}\n\n{}", self.name, self.markdown_body())
    }
}

fn creature_markdown(c: &RbStatblockCreature, blocks: &mut Vec<String>) {
    if let Some(d) = c.descriptor() {
        blocks.push(format!("*{d}*"));
    }
    let mut vitals = Vec::new();
    if let Some(ac) = &c.ac {
        vitals.push(format!("**AC** {ac}"));
    }
    if let Some(ini) = c.initiative_modifier() {
        vitals.push(format!("**Initiative** {} ({})", signed(ini), 10 + ini));
    }
    if let Some(hp) = c.hp {
        let dice = c
            .hit_dice
            .as_ref()
            .map(|d| format!(" ({d})"))
            .unwrap_or_default();
        vitals.push(format!("**HP** {hp}{dice}"));
    }
    if let Some(speed) = &c.speed {
        vitals.push(format!("**Speed** {speed}"));
    }
    if !vitals.is_empty() {
        blocks.push(vitals.join("  \n"));
    }
    if !c.abilities.is_empty() {
        let row = |label: &str, cell: &dyn Fn(RbStatblockAbility) -> String| {
            let cells: Vec<String> = ABILITY_ORDER.into_iter().map(cell).collect();
            format!("| {label} | {} |", cells.join(" | "))
        };
        let signed_or_dash = |n: Option<i64>| n.map_or_else(|| "—".to_string(), signed);
        let rows = [
            row("", &|a| a.label()),
            format!("|---|{}", "---:|".repeat(ABILITY_ORDER.len())),
            row("Score", &|a| {
                c.score(a)
                    .map_or_else(|| "—".to_string(), |s| s.to_string())
            }),
            row("Mod", &|a| signed_or_dash(c.modifier(a))),
            row("Save", &|a| signed_or_dash(c.save(a))),
        ];
        blocks.push(rows.join("\n"));
    }
    let mut lines: Vec<String> = c
        .detail_lines()
        .into_iter()
        .map(|d| format!("**{}** {}", d.label, d.text))
        .collect();
    if let Some(cr) = c.challenge_line() {
        lines.push(format!("**CR** {cr}"));
    }
    if !lines.is_empty() {
        blocks.push(lines.join("  \n"));
    }
    for section in c.sections() {
        blocks.push(format!("#### {}", section.title));
        blocks.extend(section.entries.iter().map(entry_markdown));
    }
}

fn spell_markdown(s: &RbStatblockSpell, blocks: &mut Vec<String>) {
    let mut head = s.descriptor().map(|d| format!("*{d}*")).unwrap_or_default();
    let tags: Vec<&str> = [
        s.concentration.then_some("Concentration"),
        s.ritual.then_some("Ritual"),
    ]
    .into_iter()
    .flatten()
    .collect();
    if !tags.is_empty() {
        if !head.is_empty() {
            head.push_str(" · ");
        }
        head.push_str(&tags.join(", "));
    }
    if !head.is_empty() {
        blocks.push(head);
    }
    let lines: Vec<String> = s
        .detail_lines()
        .into_iter()
        .map(|d| format!("**{}:** {}", d.label, d.text))
        .collect();
    if !lines.is_empty() {
        blocks.push(lines.join("  \n"));
    }
    if let Some(text) = &s.text {
        blocks.push(text.clone());
    }
    if let Some(higher) = &s.higher_levels {
        blocks.push(format!("***Using a Higher-Level Spell Slot.*** {higher}"));
    }
}

fn item_markdown(i: &RbStatblockItem, blocks: &mut Vec<String>) {
    if let Some(d) = i.descriptor() {
        blocks.push(format!("*{d}*"));
    }
    let mut lines = Vec::new();
    if let Some(w) = &i.weapon {
        if let Some(damage) = &w.damage {
            lines.push(format!("**Damage:** {damage}"));
        }
        if !w.properties.is_empty() {
            lines.push(format!("**Properties:** {}", w.properties.join(", ")));
        }
        if let Some(m) = &w.mastery {
            lines.push(format!("**Mastery:** {m}"));
        }
    }
    if let Some(a) = &i.armor {
        if let Some(ac) = &a.ac {
            lines.push(format!("**AC:** {ac}"));
        }
        if let Some(s) = &a.strength {
            lines.push(format!("**Strength:** {s}"));
        }
        if let Some(s) = &a.stealth {
            lines.push(format!("**Stealth:** {s}"));
        }
    }
    if !lines.is_empty() {
        blocks.push(lines.join("  \n"));
    }
    if let Some(text) = &i.text {
        blocks.push(text.clone());
    }
}

// MARK: - initiative

#[uniffi::export]
impl RbInitiativeSide {
    /// The tracker's saved-state spelling: "party".
    pub fn wire_name(&self) -> String {
        match self {
            Self::Party => "party",
            Self::Ally => "ally",
            Self::Enemy => "enemy",
            Self::Neutral => "neutral",
        }
        .into()
    }

    /// "Party".
    pub fn label(&self) -> String {
        match self {
            Self::Party => "Party",
            Self::Ally => "Ally",
            Self::Enemy => "Enemy",
            Self::Neutral => "Neutral",
        }
        .into()
    }
}

/// The side a saved tracker state spells `raw`, None for anything else.
#[uniffi::export]
pub fn rb_initiative_side_from_wire(raw: String) -> Option<RbInitiativeSide> {
    [
        RbInitiativeSide::Party,
        RbInitiativeSide::Ally,
        RbInitiativeSide::Enemy,
        RbInitiativeSide::Neutral,
    ]
    .into_iter()
    .find(|side| side.wire_name() == raw)
}

#[uniffi::export]
impl RbInitiativeRollMode {
    /// The tracker's saved-state spelling: "advantage".
    pub fn wire_name(&self) -> String {
        match self {
            Self::Normal => "normal",
            Self::Advantage => "advantage",
            Self::Disadvantage => "disadvantage",
        }
        .into()
    }
}

/// The roll mode a saved tracker state spells `raw`, None for anything else.
#[uniffi::export]
pub fn rb_initiative_roll_mode_from_wire(raw: String) -> Option<RbInitiativeRollMode> {
    [
        RbInitiativeRollMode::Normal,
        RbInitiativeRollMode::Advantage,
        RbInitiativeRollMode::Disadvantage,
    ]
    .into_iter()
    .find(|mode| mode.wire_name() == raw)
}

impl RbInitiative {
    pub fn markdown_fallback(&self) -> String {
        let mut lines: Vec<String> = [
            format!("**Round {}**", self.round),
            String::new(),
            "| Init | Name | Side | AC | HP | Conditions |".into(),
            "|---:|---|---|---:|---|---|".into(),
        ]
        .into();
        let mut order: Vec<_> = self.combatants.iter().collect();
        let sort_total = |c: &&RbInitiativeCombatant| {
            c.initiative
                .unwrap_or_else(|| c.initiative_bonus.unwrap_or(0) + 10)
        };
        order.sort_by(|a, b| {
            sort_total(b)
                .cmp(&sort_total(a))
                .then(a.index.cmp(&b.index))
        });
        for c in order {
            let roll = match c.initiative_mode {
                RbInitiativeRollMode::Normal => "roll",
                RbInitiativeRollMode::Advantage => "roll with Advantage",
                RbInitiativeRollMode::Disadvantage => "roll with Disadvantage",
            };
            let initiative = c.initiative.map_or_else(
                || format!("{} ({roll})", signed(c.initiative_bonus.unwrap_or(0))),
                |n| n.to_string(),
            );
            let hp = match (c.hp, c.max_hp) {
                (Some(h), Some(max)) => format!("{h}/{max}"),
                (Some(h), None) => h.to_string(),
                (None, _) => String::new(),
            };
            let cells = [
                initiative,
                c.name.clone(),
                c.side.label(),
                c.ac.map(|ac| ac.to_string()).unwrap_or_default(),
                hp,
                c.conditions.join(", "),
            ];
            let cells: Vec<String> = cells.iter().map(|s| s.replace('|', "\\|")).collect();
            lines.push(format!("| {} |", cells.join(" | ")));
        }
        lines.join("\n")
    }
}

// MARK: - handout

#[uniffi::export]
impl RbHandoutStyle {
    /// The block's spelling: "parchment".
    pub fn wire_name(&self) -> String {
        match self {
            Self::Parchment => "parchment",
            Self::Letter => "letter",
            Self::Wanted => "wanted",
            Self::Newspaper => "newspaper",
            Self::Shard => "shard",
            Self::Note => "note",
            Self::Telegram => "telegram",
        }
        .into()
    }
}

#[uniffi::export]
impl RbHandout {
    /// The handout's words, for Copy text.
    pub fn plain_text(&self) -> String {
        [
            self.heading.clone(),
            self.subheading.clone(),
            Some(self.body.clone()),
            self.reward.as_ref().map(|r| format!("Reward: {r}")),
            self.signature.clone(),
            self.footer.clone(),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join("\n\n")
    }
}

impl RbHandout {
    pub fn markdown_fallback(&self) -> String {
        let blocks: Vec<String> = [
            self.heading.as_ref().map(|h| format!("**{h}**")),
            self.subheading.as_ref().map(|s| format!("*{s}*")),
            Some(self.body.clone()),
            self.reward.as_ref().map(|r| format!("**Reward:** {r}")),
            self.signature.as_ref().map(|s| format!("*{s}*")),
            self.footer.as_ref().map(|f| format!("*{f}*")),
        ]
        .into_iter()
        .flatten()
        .collect();
        blocks
            .join("\n\n")
            .split('\n')
            .map(|line| {
                if line.is_empty() {
                    ">".to_string()
                } else {
                    format!("> {line}")
                }
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}

// MARK: - scene

#[uniffi::export]
impl RbScene {
    /// The scene as plain text, for Copy text.
    pub fn plain_text(&self) -> String {
        let mut lines = Vec::new();
        if let Some(setting) = &self.setting {
            lines.push(format!("[{setting}]"));
        }
        for beat in &self.beats {
            lines.push(match beat.kind {
                RbSceneBeatKind::Narration => beat.text.clone(),
                RbSceneBeatKind::Dialogue => {
                    let who = beat.speaker.clone().unwrap_or_default();
                    let how = beat
                        .direction
                        .as_ref()
                        .map(|d| format!(" ({d})"))
                        .unwrap_or_default();
                    format!("{who}{how}: “{}”", beat.text)
                }
                RbSceneBeatKind::Action => format!("*{}*", beat.text),
                RbSceneBeatKind::Aside => format!("(({}))", beat.text),
            });
        }
        lines.join("\n\n")
    }
}

impl RbScene {
    pub fn markdown_fallback(&self) -> String {
        let mut blocks = Vec::new();
        if let Some(setting) = &self.setting {
            blocks.push(format!("*{setting}*"));
        }
        for beat in &self.beats {
            blocks.push(match beat.kind {
                RbSceneBeatKind::Narration => beat.text.clone(),
                RbSceneBeatKind::Dialogue => {
                    let how = beat
                        .direction
                        .as_ref()
                        .map(|d| format!(" *({d})*"))
                        .unwrap_or_default();
                    let who = beat.speaker.clone().unwrap_or_default();
                    format!("**{who}**{how}: “{}”", beat.text)
                }
                RbSceneBeatKind::Action => format!("*{}*", beat.text),
                RbSceneBeatKind::Aside => format!("> **Table talk:** {}", beat.text),
            });
        }
        blocks.join("\n\n")
    }
}

#[cfg(test)]
mod tests;
