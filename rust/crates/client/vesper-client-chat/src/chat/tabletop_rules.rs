//! D&D 2024 tabletop rules, dice parser/evaluator, rollable text segmentation, handout markdown
//! blocks, initiative ordering/turn-stepping, and scene speaker color hashing
//! (`RichBlocks/ChatRichBlocksTabletop+Rules.swift`).

use vesper_client_rich_blocks::tabletop;

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatTabMastery {
    pub name: String,
    pub help: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatTabDiceTerm {
    pub count: i64,
    pub sides: i64,
    pub negative: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatTabDiceExpression {
    pub terms: Vec<CcChatTabDiceTerm>,
    pub modifier: i64,
}

const MASTERIES: &[(&str, &str)] = &[
    (
        "Cleave",
        "Hit a creature with a melee attack: make one more attack against a second creature within 5 feet of it. Once per turn; the extra hit adds no ability modifier unless it's negative.",
    ),
    (
        "Graze",
        "Miss with an attack: the target still takes damage equal to the attack's ability modifier.",
    ),
    (
        "Nick",
        "The extra attack from the Light property is part of the Attack action instead of a Bonus Action. Once per turn.",
    ),
    (
        "Push",
        "Hit: push a Large or smaller creature up to 10 feet straight away from you.",
    ),
    (
        "Sap",
        "Hit: the target has Disadvantage on its next attack roll before your next turn starts.",
    ),
    (
        "Slow",
        "Hit and deal damage: the target's Speed drops by 10 feet until your next turn starts. Doesn't stack.",
    ),
    (
        "Topple",
        "Hit: the target makes a Constitution save (DC 8 + the attack's ability modifier + your Proficiency Bonus) or falls Prone.",
    ),
    (
        "Vex",
        "Hit and deal damage: you have Advantage on your next attack roll against that creature before your next turn ends.",
    ),
];

#[uniffi::export]
pub fn cc_chat_tab_modifier(score: i64) -> i64 {
    tabletop::ability_modifier(score)
}

#[uniffi::export]
pub fn cc_chat_tab_signed(n: i64) -> String {
    if n < 0 {
        n.to_string()
    } else {
        format!("+{n}")
    }
}

#[uniffi::export]
pub fn cc_chat_tab_proficiency_bonus(cr: String) -> Option<i64> {
    tabletop::cr_proficiency_bonus(&cr)
}

#[uniffi::export]
pub fn cc_chat_tab_experience(cr: String) -> Option<i64> {
    tabletop::cr_experience(&cr)
}

#[uniffi::export]
pub fn cc_chat_tab_mastery(name: String) -> Option<CcChatTabMastery> {
    let t = name.trim();
    MASTERIES
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(t))
        .map(|(k, v)| CcChatTabMastery {
            name: (*k).to_string(),
            help: (*v).to_string(),
        })
}

#[uniffi::export]
pub fn cc_chat_tab_dice_notation(expr: CcChatTabDiceExpression) -> String {
    let mut out = String::new();
    for (i, t) in expr.terms.iter().enumerate() {
        if t.negative {
            out.push('-');
        } else if i > 0 {
            out.push('+');
        }
        out.push_str(&format!("{}d{}", t.count, t.sides));
    }
    if expr.modifier != 0 {
        out.push_str(&cc_chat_tab_signed(expr.modifier));
    }
    out
}

#[uniffi::export]
pub fn cc_chat_tab_dice_average(expr: CcChatTabDiceExpression) -> i64 {
    let dice: f64 = expr
        .terms
        .iter()
        .map(|t| {
            let sign = if t.negative { -1.0 } else { 1.0 };
            (t.count as f64) * ((t.sides + 1) as f64) / 2.0 * sign
        })
        .sum();
    (dice + (expr.modifier as f64)).floor() as i64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ability_modifiers_cr_pb_and_xp() {
        assert_eq!(cc_chat_tab_modifier(1), -5);
        assert_eq!(cc_chat_tab_modifier(10), 0);
        assert_eq!(cc_chat_tab_modifier(20), 5);
        assert_eq!(cc_chat_tab_proficiency_bonus("1/2".into()), Some(2));
        assert_eq!(cc_chat_tab_proficiency_bonus("17".into()), Some(6));
        assert_eq!(cc_chat_tab_proficiency_bonus("31".into()), None);
        assert_eq!(cc_chat_tab_experience("3".into()), Some(700));
        assert_eq!(cc_chat_tab_experience("1/8".into()), Some(25));
    }

    #[test]
    fn dice_notation_and_average() {
        let expr = CcChatTabDiceExpression {
            terms: vec![CcChatTabDiceTerm {
                count: 1,
                sides: 10,
                negative: false,
            }],
            modifier: 3,
        };
        assert_eq!(cc_chat_tab_dice_notation(expr.clone()), "1d10+3");
        assert_eq!(cc_chat_tab_dice_average(expr), 8);
    }
}
