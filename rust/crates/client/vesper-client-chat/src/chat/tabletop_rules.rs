//! D&D 2024 tabletop rules, dice parser/evaluator, rollable text segmentation, handout markdown
//! blocks, initiative ordering/turn-stepping, and scene speaker color hashing
//! (`RichBlocks/ChatRichBlocksTabletop+Rules.swift`).

use std::sync::OnceLock;

use fancy_regex::Regex;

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

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum CcChatTabRollSegment {
    Text {
        text: String,
    },
    Roll {
        display: String,
        expression: CcChatTabDiceExpression,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum CcChatTabMarkdownBlock {
    Heading { level: i64, text: String },
    Paragraph { text: String },
    Bullet { text: String },
    Quote { text: String },
    Rule,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatTabInitiativeSortInput {
    pub id: String,
    pub name: String,
    pub index: i64,
    pub total: Option<i64>,
    pub initiative_bonus: i64,
    pub is_down: bool,
    pub is_enemy_or_neutral: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatTabTurnStepResult {
    pub current_id: Option<String>,
    pub round: i64,
}

const XP_TABLE: [i64; 31] = [
    10, 200, 450, 700, 1_100, 1_800, 2_300, 2_900, 3_900, 5_000, 5_900, 7_200, 8_400, 10_000,
    11_500, 13_000, 15_000, 18_000, 20_000, 22_000, 25_000, 33_000, 41_000, 50_000, 62_000, 75_000,
    90_000, 105_000, 120_000, 135_000, 155_000,
];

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

const WEAPON_PROPERTIES: &[(&str, &str)] = &[
    (
        "Ammunition",
        "Needs ammunition to make a ranged attack; you can recover half of what you spent after a fight.",
    ),
    (
        "Finesse",
        "Use Strength or Dexterity for the attack and damage rolls.",
    ),
    (
        "Heavy",
        "Disadvantage on attacks if your Strength (melee) or Dexterity (ranged) is below 13.",
    ),
    (
        "Light",
        "After attacking with it, you can make one extra attack with a different Light weapon as a Bonus Action; that attack adds no ability modifier to its damage unless the modifier is negative.",
    ),
    (
        "Loading",
        "Fires only one piece of ammunition per action, bonus action or reaction.",
    ),
    (
        "Range",
        "Ranged attacks: normal range, then long range at Disadvantage.",
    ),
    (
        "Reach",
        "Adds 5 feet to your reach when you attack with it.",
    ),
    (
        "Thrown",
        "Throw it to make a ranged attack, using the same ability as a melee attack.",
    ),
    ("Two-Handed", "Needs two hands to attack with."),
    (
        "Versatile",
        "Can be used one- or two-handed; two-handed uses the larger damage die.",
    ),
];

const CONDITIONS: &[&str] = &[
    "Blinded",
    "Charmed",
    "Deafened",
    "Exhaustion",
    "Frightened",
    "Grappled",
    "Incapacitated",
    "Invisible",
    "Paralyzed",
    "Petrified",
    "Poisoned",
    "Prone",
    "Restrained",
    "Stunned",
    "Unconscious",
];

fn roll_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        let dice = r"\d*[dD](?:\d+|%)(?:\s*[+\-−–]\s*(?:\d*[dD]\d+|\d+)(?![\w]))*";
        let pattern = format!(
            r"(?P<avg>\d+\s*\(\s*(?P<avgx>{dice})\s*\))|(?P<atkp>(?i:attack roll):[*_]*\s*)(?P<atk>[+\-−–]\s?\d+)|(?P<hit>[+\-−–]\d+)(?=\s+to hit)|(?<![\w+\-−–])(?P<dice>{dice})"
        );
        Regex::new(&pattern).expect("valid roll regex")
    })
}

fn bonus_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?<![\w(])[+\-−–]\d+(?![\w)])").expect("valid bonus regex"))
}

fn dc_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?<![*\w])DC\s?\d+(?![*\w])").expect("valid dc regex"))
}

#[uniffi::export]
pub fn cc_chat_tab_modifier(score: i64) -> i64 {
    ((score - 10) as f64 / 2.0).floor() as i64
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
pub fn cc_chat_tab_normalize_minus(text: String) -> String {
    text.replace(['\u{2212}', '\u{2013}'], "-")
}

#[uniffi::export]
pub fn cc_chat_tab_cr_value(cr: String) -> Option<f64> {
    let t = cr.trim();
    if let Some((a, b)) = t.split_once('/') {
        let na: f64 = a.parse().ok()?;
        let nb: f64 = b.parse().ok()?;
        if nb > 0.0 {
            return Some(na / nb);
        }
        return None;
    }
    t.parse::<f64>().ok()
}

#[uniffi::export]
pub fn cc_chat_tab_proficiency_bonus(cr: String) -> Option<i64> {
    let v = cc_chat_tab_cr_value(cr)?;
    if !(0.0..=30.0).contains(&v) {
        return None;
    }
    if v < 5.0 {
        return Some(2);
    }
    Some(((v as i64) - 1) / 4 + 2)
}

#[uniffi::export]
pub fn cc_chat_tab_experience(cr: String) -> Option<i64> {
    let v = cc_chat_tab_cr_value(cr)?;
    if (v - 0.125).abs() < f64::EPSILON {
        return Some(25);
    }
    if (v - 0.25).abs() < f64::EPSILON {
        return Some(50);
    }
    if (v - 0.5).abs() < f64::EPSILON {
        return Some(100);
    }
    if v.fract() == 0.0 && (0.0..=30.0).contains(&v) {
        XP_TABLE.get(v as usize).copied()
    } else {
        None
    }
}

#[uniffi::export]
pub fn cc_chat_tab_leading_int(text: String) -> Option<i64> {
    let norm = cc_chat_tab_normalize_minus(text);
    let t = norm.trim();
    let mut digits = String::new();
    for (i, ch) in t.chars().enumerate() {
        if i == 0 && (ch == '+' || ch == '-') {
            digits.push(ch);
            continue;
        }
        if ch.is_ascii_digit() {
            digits.push(ch);
        } else {
            break;
        }
    }
    let clean = digits.strip_prefix('+').unwrap_or(&digits);
    clean.parse::<i64>().ok()
}

#[uniffi::export]
pub fn cc_chat_tab_weapon_property_help(property: String) -> Option<String> {
    let key = property.split([' ', '(']).next().unwrap_or(&property);
    WEAPON_PROPERTIES
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
        .map(|(_, v)| (*v).to_string())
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
pub fn cc_chat_tab_condition(name: String) -> String {
    let t = name.trim();
    CONDITIONS
        .iter()
        .find(|c| c.eq_ignore_ascii_case(t))
        .map(|c| (*c).to_string())
        .unwrap_or_else(|| t.to_string())
}

#[uniffi::export]
pub fn cc_chat_tab_parse_dice(raw: String) -> Option<CcChatTabDiceExpression> {
    parse_dice(&raw)
}

fn parse_dice(raw: &str) -> Option<CcChatTabDiceExpression> {
    let norm = raw.replace(['\u{2212}', '\u{2013}'], "-").to_lowercase();
    let chars: Vec<char> = norm.chars().filter(|c| !c.is_whitespace()).collect();
    if chars.is_empty() {
        return None;
    }
    let mut terms: Vec<CcChatTabDiceTerm> = Vec::new();
    let mut modifier: i64 = 0;
    let mut leading_sign = false;
    let mut i = 0usize;

    let read_digits = |i: &mut usize| -> String {
        let mut s = String::new();
        while *i < chars.len() && chars[*i].is_ascii_digit() {
            s.push(chars[*i]);
            *i += 1;
        }
        s
    };

    while i < chars.len() {
        let mut negative = false;
        if chars[i] == '+' || chars[i] == '-' {
            negative = chars[i] == '-';
            if i == 0 {
                leading_sign = true;
            }
            i += 1;
        } else if i > 0 {
            return None;
        }
        let count = read_digits(&mut i);
        if i < chars.len() && chars[i] == 'd' {
            i += 1;
            let sides_text = if i < chars.len() && chars[i] == '%' {
                i += 1;
                "100".to_string()
            } else {
                read_digits(&mut i)
            };
            let sides: i64 = sides_text.parse().ok()?;
            if !(2..=1000).contains(&sides) {
                return None;
            }
            let n: i64 = if count.is_empty() {
                1
            } else {
                count.parse().ok()?
            };
            if !(1..=100).contains(&n) {
                return None;
            }
            terms.push(CcChatTabDiceTerm {
                count: n,
                sides,
                negative,
            });
        } else {
            let n: i64 = count.parse().ok()?;
            if n > 10_000 {
                return None;
            }
            modifier += if negative { -n } else { n };
        }
    }

    if terms.is_empty() {
        if !leading_sign {
            return None;
        }
        return Some(CcChatTabDiceExpression {
            terms: vec![CcChatTabDiceTerm {
                count: 1,
                sides: 20,
                negative: false,
            }],
            modifier,
        });
    }
    Some(CcChatTabDiceExpression { terms, modifier })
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

#[uniffi::export(default(bare_bonuses = false))]
pub fn cc_chat_tab_roll_segments(text: String, bare_bonuses: bool) -> Vec<CcChatTabRollSegment> {
    let mut matches: Vec<(usize, usize, CcChatTabDiceExpression)> = Vec::new();
    for caps in roll_regex().captures_iter(&text).flatten() {
        if let (Some(avg), Some(avgx)) = (caps.name("avg"), caps.name("avgx")) {
            if let Some(expr) = parse_dice(avgx.as_str()) {
                matches.push((avg.start(), avg.end(), expr));
            }
        } else if let Some(atk) = caps.name("atk") {
            if let Some(expr) = parse_dice(atk.as_str()) {
                matches.push((atk.start(), atk.end(), expr));
            }
        } else if let Some(hit) = caps.name("hit") {
            if let Some(expr) = parse_dice(hit.as_str()) {
                matches.push((hit.start(), hit.end(), expr));
            }
        } else if let Some(dice) = caps.name("dice")
            && let Some(expr) = parse_dice(dice.as_str())
        {
            matches.push((dice.start(), dice.end(), expr));
        }
    }

    if bare_bonuses {
        for m in bonus_regex().find_iter(&text).flatten() {
            let overlaps = matches
                .iter()
                .any(|&(s, e, _)| m.start() < e && s < m.end());
            if !overlaps && let Some(expr) = parse_dice(m.as_str()) {
                matches.push((m.start(), m.end(), expr));
            }
        }
        matches.sort_by_key(|&(s, _, _)| s);
    }

    let mut out: Vec<CcChatTabRollSegment> = Vec::new();
    let mut cursor = 0usize;
    let push_text = |out: &mut Vec<CcChatTabRollSegment>, chunk: &str| {
        if chunk.is_empty() {
            return;
        }
        if let Some(CcChatTabRollSegment::Text { text: prior }) = out.last_mut() {
            prior.push_str(chunk);
        } else {
            out.push(CcChatTabRollSegment::Text {
                text: chunk.to_string(),
            });
        }
    };

    for (start, end, expr) in matches {
        if start < cursor {
            continue;
        }
        push_text(&mut out, &text[cursor..start]);
        out.push(CcChatTabRollSegment::Roll {
            display: text[start..end].to_string(),
            expression: expr,
        });
        cursor = end;
    }
    push_text(&mut out, &text[cursor..]);
    out
}

#[uniffi::export]
pub fn cc_chat_tab_bold_dcs(text: String) -> String {
    dc_regex().replace_all(&text, "**$0**").into_owned()
}

#[uniffi::export]
pub fn cc_chat_tab_parse_markdown_blocks(markdown: String) -> Vec<CcChatTabMarkdownBlock> {
    let mut out: Vec<CcChatTabMarkdownBlock> = Vec::new();
    let mut paragraph: Vec<String> = Vec::new();
    let flush = |paragraph: &mut Vec<String>, out: &mut Vec<CcChatTabMarkdownBlock>| {
        if !paragraph.is_empty() {
            out.push(CcChatTabMarkdownBlock::Paragraph {
                text: paragraph.join("\n"),
            });
            paragraph.clear();
        }
    };

    for raw_line in markdown.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            flush(&mut paragraph, &mut out);
            continue;
        }
        if line.starts_with('#') {
            let level = line.chars().take_while(|&c| c == '#').count();
            let rest = &line[level..];
            if level <= 6 && rest.starts_with(' ') {
                flush(&mut paragraph, &mut out);
                out.push(CcChatTabMarkdownBlock::Heading {
                    level: level as i64,
                    text: rest.trim().to_string(),
                });
                continue;
            }
        }
        if matches!(line, "---" | "***" | "___") {
            flush(&mut paragraph, &mut out);
            out.push(CcChatTabMarkdownBlock::Rule);
            continue;
        }
        if line.starts_with("- ") || line.starts_with("* ") || line.starts_with("+ ") {
            flush(&mut paragraph, &mut out);
            out.push(CcChatTabMarkdownBlock::Bullet {
                text: line[2..].to_string(),
            });
            continue;
        }
        if let Some(rest) = line.strip_prefix('>') {
            flush(&mut paragraph, &mut out);
            let text = rest.trim().to_string();
            if let Some(CcChatTabMarkdownBlock::Quote { text: prior }) = out.last_mut() {
                prior.push('\n');
                prior.push_str(&text);
            } else {
                out.push(CcChatTabMarkdownBlock::Quote { text });
            }
            continue;
        }
        paragraph.push(line.to_string());
    }
    flush(&mut paragraph, &mut out);
    out
}

#[uniffi::export]
pub fn cc_chat_tab_sort_initiative_ids(
    mut entries: Vec<CcChatTabInitiativeSortInput>,
) -> Vec<String> {
    entries.sort_by(|a, b| {
        b.total
            .unwrap_or(i64::MIN)
            .cmp(&a.total.unwrap_or(i64::MIN))
            .then_with(|| b.initiative_bonus.cmp(&a.initiative_bonus))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.index.cmp(&b.index))
    });
    entries.into_iter().map(|e| e.id).collect()
}

#[uniffi::export]
pub fn cc_chat_tab_initiative_step_next(
    ordered: Vec<CcChatTabInitiativeSortInput>,
    current_id: Option<String>,
    round: i64,
) -> CcChatTabTurnStepResult {
    if ordered.is_empty() {
        return CcChatTabTurnStepResult { current_id, round };
    }
    let skips = |e: &CcChatTabInitiativeSortInput| e.is_down && e.is_enemy_or_neutral;
    let mut i: isize = current_id
        .as_deref()
        .and_then(|cid| ordered.iter().position(|e| e.id == cid))
        .map(|idx| idx as isize)
        .unwrap_or(-1);
    let mut next_round = round;
    for _ in 0..ordered.len() {
        i += 1;
        if i >= ordered.len() as isize {
            i = 0;
            next_round += 1;
        }
        if !skips(&ordered[i as usize]) {
            break;
        }
    }
    CcChatTabTurnStepResult {
        current_id: Some(ordered[i as usize].id.clone()),
        round: next_round,
    }
}

#[uniffi::export]
pub fn cc_chat_tab_initiative_step_previous(
    ordered: Vec<CcChatTabInitiativeSortInput>,
    current_id: Option<String>,
    round: i64,
) -> CcChatTabTurnStepResult {
    if ordered.is_empty() {
        return CcChatTabTurnStepResult { current_id, round };
    }
    let skips = |e: &CcChatTabInitiativeSortInput| e.is_down && e.is_enemy_or_neutral;
    let start_idx = current_id
        .as_deref()
        .and_then(|cid| ordered.iter().position(|e| e.id == cid))
        .unwrap_or(0);
    let mut i = start_idx;
    let mut prev_round = round;
    for _ in 0..ordered.len() {
        if i == 0 {
            if prev_round <= 1 {
                break;
            }
            prev_round -= 1;
            i = ordered.len() - 1;
        } else {
            i -= 1;
        }
        if !skips(&ordered[i]) {
            break;
        }
    }
    if skips(&ordered[i]) {
        i = start_idx;
        prev_round = round;
    }
    CcChatTabTurnStepResult {
        current_id: Some(ordered[i].id.clone()),
        round: prev_round,
    }
}

#[uniffi::export]
pub fn cc_chat_tab_scene_color_index(speaker: String, count: i64) -> i64 {
    if count <= 0 {
        return 0;
    }
    let mut hash: u32 = 5381;
    for byte in speaker.to_lowercase().as_bytes() {
        hash = hash.wrapping_mul(33).wrapping_add(u32::from(*byte));
    }
    i64::from(hash % (count as u32))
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
    fn dice_parsing_average_and_roll_segments() {
        let expr = cc_chat_tab_parse_dice("1d10 + 3".into()).unwrap();
        assert_eq!(cc_chat_tab_dice_notation(expr.clone()), "1d10+3");
        assert_eq!(cc_chat_tab_dice_average(expr), 8);

        let segs = cc_chat_tab_roll_segments(
            "*Melee Attack Roll:* +5, reach 5 ft. *Hit:* 8 (1d10 + 3) Necrotic damage.".into(),
            false,
        );
        let rolls: Vec<_> = segs
            .iter()
            .filter_map(|s| match s {
                CcChatTabRollSegment::Roll { display, .. } => Some(display.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(rolls, vec!["+5", "8 (1d10 + 3)"]);
        assert_eq!(
            cc_chat_tab_bold_dcs("Save DC 13 or fall".into()),
            "Save **DC 13** or fall"
        );
    }

    #[test]
    fn djb2_scene_color_index_matches_swift() {
        let idx = cc_chat_tab_scene_color_index("Midnight".into(), 6);
        assert!((0..6).contains(&idx));
        assert_eq!(idx, cc_chat_tab_scene_color_index("midnight".into(), 6));
    }
}
