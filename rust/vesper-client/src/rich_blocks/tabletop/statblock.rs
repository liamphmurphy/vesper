//! `statblock`: a D&D 2024 creature, spell or magic item (`ChatStatblockSpec`).

use std::sync::LazyLock;

use regex::Regex;

use super::json::{self, Json, Obj, either, text, trim_spaces, unique};
use super::rules::{
    BONUS_RANGE, HIT_POINT_RANGE, SCORE_RANGE, capitalized, clamp, cr_text, dice_average,
    leading_int,
};
use crate::rich_blocks::RbError;

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbStatblock {
    /// The block's title, else its name.
    pub title: String,
    pub kind: RbStatblockKind,
    pub name: String,
    pub path: Option<String>,
    /// Set for a creature only, as `spell` for a spell and `item` for an item.
    pub creature: Option<RbStatblockCreature>,
    pub spell: Option<RbStatblockSpell>,
    pub item: Option<RbStatblockItem>,
    /// The fence body, trimmed, so "Save to Knowledge" can keep the block itself.
    pub raw_source: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum RbStatblockKind {
    Creature,
    Spell,
    Item,
}

/// The six abilities, in stat block order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum RbStatblockAbility {
    Str,
    Dex,
    Con,
    Int,
    Wis,
    Cha,
}

const ABILITIES: [(RbStatblockAbility, &str); 6] = [
    (RbStatblockAbility::Str, "str"),
    (RbStatblockAbility::Dex, "dex"),
    (RbStatblockAbility::Con, "con"),
    (RbStatblockAbility::Int, "int"),
    (RbStatblockAbility::Wis, "wis"),
    (RbStatblockAbility::Cha, "cha"),
];

impl RbStatblockAbility {
    /// The ability a JSON key or a word names: "dex", "DEX", "Dexterity".
    fn named(key: &str) -> Option<Self> {
        let prefix: String = trim_spaces(key).to_lowercase().chars().take(3).collect();
        if prefix.chars().count() < 3 {
            return None;
        }
        ABILITIES
            .iter()
            .find(|(_, raw)| *raw == prefix)
            .map(|(a, _)| *a)
    }
}

/// One ability's number: a score, or a saving throw bonus.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbStatblockAbilityValue {
    pub ability: RbStatblockAbility,
    pub value: i64,
}

/// A named block of text: a trait, an action, a legendary action.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbStatblockEntry {
    pub name: Option<String>,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbStatblockCreature {
    pub size: Option<String>,
    pub creature_type: Option<String>,
    pub alignment: Option<String>,
    pub ac: Option<String>,
    pub initiative: Option<i64>,
    pub hp: Option<i64>,
    pub hit_dice: Option<String>,
    pub speed: Option<String>,
    /// The scores given, in ability order.
    pub abilities: Vec<RbStatblockAbilityValue>,
    /// The saving throw bonuses given, in ability order.
    pub saves: Vec<RbStatblockAbilityValue>,
    pub skills: Option<String>,
    pub resistances: Option<String>,
    pub vulnerabilities: Option<String>,
    pub immunities: Option<String>,
    pub senses: Option<String>,
    pub languages: Option<String>,
    pub cr: Option<String>,
    pub xp: Option<i64>,
    pub pb: Option<i64>,
    pub traits: Vec<RbStatblockEntry>,
    pub actions: Vec<RbStatblockEntry>,
    pub bonus_actions: Vec<RbStatblockEntry>,
    pub reactions: Vec<RbStatblockEntry>,
    pub legendary_actions: Vec<RbStatblockEntry>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbStatblockSpell {
    /// 0 for a cantrip.
    pub level: Option<i64>,
    pub school: Option<String>,
    pub casting_time: Option<String>,
    pub range: Option<String>,
    pub components: Option<String>,
    pub duration: Option<String>,
    pub concentration: bool,
    pub ritual: bool,
    pub classes: Vec<String>,
    pub text: Option<String>,
    pub higher_levels: Option<String>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbStatblockWeapon {
    pub damage: Option<String>,
    pub properties: Vec<String>,
    pub mastery: Option<String>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbStatblockArmor {
    pub ac: Option<String>,
    pub strength: Option<String>,
    pub stealth: Option<String>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbStatblockItem {
    pub category: Option<String>,
    pub rarity: Option<String>,
    pub attunement: Option<String>,
    pub weapon: Option<RbStatblockWeapon>,
    pub armor: Option<RbStatblockArmor>,
    pub text: Option<String>,
}

/// Parses a `statblock` fence body (JSON).
#[uniffi::export]
pub fn parse_rb_statblock(source: String) -> Result<RbStatblock, RbError> {
    let obj = json::object(&source, "statblock")?;
    let Some(name) = json::string(&obj, &["name"]) else {
        return Err(RbError::invalid("A statblock needs a name."));
    };
    let kind = kind_of(&obj);
    Ok(RbStatblock {
        title: json::string(&obj, &["title"]).unwrap_or_else(|| name.clone()),
        kind,
        name,
        path: json::string(&obj, &["path"]),
        creature: (kind == RbStatblockKind::Creature).then(|| creature(&obj)),
        spell: (kind == RbStatblockKind::Spell).then(|| spell(&obj)),
        item: (kind == RbStatblockKind::Item).then(|| item(&obj)),
        raw_source: source.trim().to_string(),
    })
}

/// The `type`, or a guess from the fields when it's missing or unknown.
fn kind_of(obj: &Obj) -> RbStatblockKind {
    match json::string(obj, &["type", "kind"])
        .map(|s| s.to_lowercase())
        .as_deref()
    {
        Some("creature") => return RbStatblockKind::Creature,
        Some("spell") => return RbStatblockKind::Spell,
        Some("item") => return RbStatblockKind::Item,
        _ => {}
    }
    let has = |keys: &[&str]| keys.iter().any(|k| obj.contains_key(*k));
    if has(&["school", "castingTime", "higherLevels"]) {
        RbStatblockKind::Spell
    } else if has(&["rarity", "weapon", "armor", "attunement"]) {
        RbStatblockKind::Item
    } else {
        RbStatblockKind::Creature
    }
}

fn creature(obj: &Obj) -> RbStatblockCreature {
    let hp_text = text(either(obj, "hp", "hitPoints"), false);
    let mut hit_dice = json::string(obj, &["hitDice"]);
    if hit_dice.is_none() {
        // "45 (6d8 + 18)": the dice are what the outermost parentheses hold.
        if let Some(t) = &hp_text
            && let (Some(open), Some(close)) = (t.find('('), t.rfind(')'))
            && open < close
        {
            hit_dice = Some(trim_spaces(&t[open + 1..close]).to_string());
        }
    }
    let hp = hp_text
        .as_deref()
        .and_then(leading_int)
        .or_else(|| hit_dice.as_deref().and_then(dice_average));
    let bonus = |n: i64| clamp(n, BONUS_RANGE);
    let entries_of = |key: &str| entries(obj.get(key));
    RbStatblockCreature {
        size: json::string(obj, &["size"]),
        creature_type: json::string(obj, &["creatureType"]),
        alignment: json::string(obj, &["alignment"]),
        ac: text(either(obj, "ac", "armorClass"), false),
        initiative: text(obj.get("initiative"), false)
            .as_deref()
            .and_then(leading_int)
            .map(bonus),
        hp: hp.map(|n| clamp(n, HIT_POINT_RANGE)),
        hit_dice,
        speed: speed(obj.get("speed")),
        abilities: abilities(obj.get("abilities")),
        saves: saves(either(obj, "saves", "savingThrows")),
        skills: text(obj.get("skills"), true),
        resistances: text(obj.get("resistances"), false),
        vulnerabilities: text(obj.get("vulnerabilities"), false),
        immunities: text(obj.get("immunities"), false),
        senses: text(obj.get("senses"), false),
        languages: text(obj.get("languages"), false),
        cr: cr_text(either(obj, "cr", "challenge")),
        xp: json::int(obj, &["xp"]),
        pb: text(obj.get("pb"), false)
            .as_deref()
            .and_then(leading_int)
            .map(bonus),
        traits: entries_of("traits"),
        actions: entries_of("actions"),
        bonus_actions: entries_of("bonusActions"),
        reactions: entries_of("reactions"),
        legendary_actions: entries_of("legendaryActions"),
    }
}

/// A comma-separated line as a list: "Cleric, Wizard".
fn split_list(line: &str) -> Vec<String> {
    line.split(',')
        .map(trim_spaces)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

fn spell(obj: &Obj) -> RbStatblockSpell {
    let mut level = json::int(obj, &["level"]);
    if level.is_none()
        && let Some(raw) = json::string(obj, &["level"]).map(|s| s.to_lowercase())
    {
        level = if raw.starts_with("cantrip") {
            Some(0)
        } else {
            leading_int(&raw)
        };
    }
    let duration = json::string(obj, &["duration"]);
    let mut classes = json::strings(obj, &["classes"]);
    if classes.is_empty()
        && let Some(line) = json::string(obj, &["classes"])
    {
        classes = split_list(&line);
    }
    let concentration = json::bool(obj, &["concentration"]).unwrap_or_else(|| {
        duration
            .as_deref()
            .is_some_and(|d| d.to_lowercase().starts_with("concentration"))
    });
    RbStatblockSpell {
        level,
        school: json::string(obj, &["school"]),
        casting_time: json::string(obj, &["castingTime"]),
        range: json::string(obj, &["range"]),
        components: json::string(obj, &["components"]),
        duration,
        concentration,
        ritual: json::bool(obj, &["ritual"]).unwrap_or(false),
        classes,
        text: json::string(obj, &["text", "description"]),
        higher_levels: json::string(obj, &["higherLevels"]),
    }
}

fn item(obj: &Obj) -> RbStatblockItem {
    let mut attunement = json::string(obj, &["attunement"]);
    if attunement.is_none() && json::bool(obj, &["attunement"]) == Some(true) {
        attunement = Some("Requires attunement".into());
    }
    let weapon = obj.get("weapon").and_then(Json::as_object).map(|w| {
        let mut properties = json::strings(w, &["properties"]);
        if properties.is_empty()
            && let Some(line) = json::string(w, &["properties"])
        {
            properties = split_list(&line);
        }
        RbStatblockWeapon {
            damage: json::string(w, &["damage"]),
            properties: unique(properties),
            mastery: json::string(w, &["mastery"]),
        }
    });
    let armor = obj.get("armor").and_then(Json::as_object).map(|a| {
        let mut stealth = json::string(a, &["stealth"]);
        if stealth.is_none() && json::bool(a, &["stealth"]) == Some(true) {
            stealth = Some("Disadvantage".into());
        }
        // A bare number is the Strength score the armor needs.
        let strength = text(a.get("strength"), false).map(|s| {
            if s.parse::<i64>().is_ok() {
                format!("Str {s}")
            } else {
                s
            }
        });
        RbStatblockArmor {
            ac: text(a.get("ac"), false),
            strength,
            stealth,
        }
    });
    RbStatblockItem {
        category: json::string(obj, &["category"]),
        rarity: json::string(obj, &["rarity"]),
        attunement,
        weapon,
        armor,
        text: json::string(obj, &["text", "description"]),
    }
}

/// Speed from "30 ft.", a bare 30, or {"walk": 30, "fly": 60}.
fn speed(value: Option<&Json>) -> Option<String> {
    let feet = |v: String| {
        if v.parse::<i64>().is_ok() {
            format!("{v} ft.")
        } else {
            v
        }
    };
    match value {
        Some(Json::Int(n)) => Some(format!("{n} ft.")),
        Some(Json::Object(obj)) => {
            let mut parts: Vec<String> =
                text(obj.get("walk"), false).map(feet).into_iter().collect();
            for (key, v) in obj.iter().filter(|(k, _)| *k != "walk") {
                if let Some(v) = text(Some(v), false) {
                    parts.push(format!("{} {}", capitalized(key), feet(v)));
                }
            }
            (!parts.is_empty()).then(|| parts.join(", "))
        }
        _ => text(value, false),
    }
}

/// Sets `ability`'s value, keeping the list in ability order.
fn put(out: &mut Vec<RbStatblockAbilityValue>, ability: RbStatblockAbility, value: i64) {
    match out.iter_mut().find(|v| v.ability == ability) {
        Some(existing) => existing.value = value,
        None => out.push(RbStatblockAbilityValue { ability, value }),
    }
}

fn in_ability_order(mut out: Vec<RbStatblockAbilityValue>) -> Vec<RbStatblockAbilityValue> {
    out.sort_by_key(|v| ABILITIES.iter().position(|(a, _)| *a == v.ability));
    out
}

/// Ability scores from {"str": 14, …} (any key spelling) or six numbers in order.
fn abilities(value: Option<&Json>) -> Vec<RbStatblockAbilityValue> {
    let score = |v: &Json| text(Some(v), false).as_deref().and_then(leading_int);
    let mut out = Vec::new();
    match value {
        Some(Json::Object(obj)) => {
            for (key, v) in obj {
                if let (Some(ability), Some(n)) = (RbStatblockAbility::named(key), score(v)) {
                    put(&mut out, ability, clamp(n, SCORE_RANGE));
                }
            }
        }
        Some(Json::Array(items)) if items.len() == 6 => {
            for ((ability, _), item) in ABILITIES.iter().zip(items) {
                if let Some(n) = score(item) {
                    put(&mut out, *ability, clamp(n, SCORE_RANGE));
                }
            }
        }
        _ => {}
    }
    in_ability_order(out)
}

static SAVE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"([A-Za-z]{3,})\s*([+\-−–]\s?\d+)").expect("save pattern"));

/// Save bonuses from {"con": 5} or {"con": "+5"}, or a line like "Con +5, Wis +2".
fn saves(value: Option<&Json>) -> Vec<RbStatblockAbilityValue> {
    let mut out = Vec::new();
    match value {
        Some(Json::Object(obj)) => {
            for (key, v) in obj {
                let bonus = text(Some(v), false).as_deref().and_then(leading_int);
                if let (Some(ability), Some(n)) = (RbStatblockAbility::named(key), bonus) {
                    put(&mut out, ability, clamp(n, BONUS_RANGE));
                }
            }
        }
        Some(Json::Str(line)) => {
            for m in SAVE.captures_iter(line) {
                let bonus = leading_int(&m[2].replace(' ', ""));
                if let (Some(ability), Some(n)) = (RbStatblockAbility::named(&m[1]), bonus) {
                    put(&mut out, ability, clamp(n, BONUS_RANGE));
                }
            }
        }
        _ => {}
    }
    in_ability_order(out)
}

/// {name, text} entries (or bare strings), skipping any with no text.
fn entries(value: Option<&Json>) -> Vec<RbStatblockEntry> {
    let Some(items) = value.and_then(Json::as_array) else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| {
            if let Some(s) = item.trimmed_string() {
                return Some(RbStatblockEntry {
                    name: None,
                    text: s,
                });
            }
            let obj = item.as_object()?;
            let name = json::string(obj, &["name"]);
            let text = json::string(obj, &["text", "desc", "description"])
                .or_else(|| name.as_ref().map(|_| String::new()))?;
            Some(RbStatblockEntry { name, text })
        })
        .collect()
}

#[cfg(test)]
mod tests;
