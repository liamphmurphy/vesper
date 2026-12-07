//! `initiative`: a combat tracker's starting state (`ChatInitiativeSpec`). The tracker itself
//! (rolls, turns, hit points) stays in Swift with the card.

use super::json::{self, either, text, unique};
use super::rules::{
    ARMOR_CLASS_RANGE, BONUS_RANGE, HIT_POINT_RANGE, clamp, condition, leading_int,
};
use crate::rich_blocks::RbError;

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbInitiative {
    pub title: Option<String>,
    pub round: i64,
    pub combatants: Vec<RbInitiativeCombatant>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbInitiativeCombatant {
    /// The combatant's position among those kept, which keeps two "Bandit"s apart.
    pub index: i64,
    pub name: String,
    /// The rolled total, when the block gave one.
    pub initiative: Option<i64>,
    /// 0 for a combatant that gave neither, so it gets rolled rather than dropped.
    pub initiative_bonus: Option<i64>,
    pub initiative_mode: RbInitiativeRollMode,
    pub hp: Option<i64>,
    pub max_hp: Option<i64>,
    pub ac: Option<i64>,
    pub side: RbInitiativeSide,
    pub conditions: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum RbInitiativeRollMode {
    Normal,
    Advantage,
    Disadvantage,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum RbInitiativeSide {
    Party,
    Ally,
    Enemy,
    Neutral,
}

/// Parses an `initiative` fence body (JSON).
#[uniffi::export]
pub fn parse_rb_initiative(source: String) -> Result<RbInitiative, RbError> {
    let obj = json::object(&source, "initiative")?;
    let rows = json::objects(&obj, &["combatants"]);
    if rows.is_empty() {
        return Err(RbError::invalid(
            "An initiative block needs at least one combatant.",
        ));
    }
    let bonus = |v| {
        text(v, false)
            .as_deref()
            .and_then(leading_int)
            .map(|n| clamp(n, BONUS_RANGE))
    };
    let hit_points = |row, key| json::int(row, &[key]).map(|n| clamp(n, HIT_POINT_RANGE));
    let mut combatants: Vec<RbInitiativeCombatant> = Vec::new();
    for row in rows {
        let Some(name) = json::string(row, &["name"]) else {
            continue;
        };
        let initiative = bonus(row.get("initiative"));
        let mut initiative_bonus = bonus(either(row, "initiativeBonus", "bonus"));
        // A combatant with neither gets rolled with no bonus rather than dropped.
        if initiative.is_none() && initiative_bonus.is_none() {
            initiative_bonus = Some(0);
        }
        let mut hp = hit_points(row, "hp");
        let mut max_hp = hit_points(row, "maxHp");
        if hp.is_none() {
            hp = max_hp;
        }
        if let Some(h) = hp {
            max_hp = Some(max_hp.unwrap_or(h).max(h));
        }
        let side = match json::string(row, &["side"])
            .map(|s| s.to_lowercase())
            .as_deref()
        {
            Some("party") => RbInitiativeSide::Party,
            Some("ally") => RbInitiativeSide::Ally,
            Some("enemy") => RbInitiativeSide::Enemy,
            _ => RbInitiativeSide::Neutral,
        };
        let conditions = json::strings(row, &["conditions"])
            .iter()
            .map(|c| condition(c))
            .collect();
        combatants.push(RbInitiativeCombatant {
            index: combatants.len() as i64,
            name,
            initiative,
            initiative_bonus,
            initiative_mode: roll_mode(
                json::bool(row, &["advantage"]) == Some(true),
                json::bool(row, &["disadvantage"]) == Some(true),
            ),
            hp,
            max_hp,
            ac: json::int(row, &["ac"]).map(|n| clamp(n, ARMOR_CLASS_RANGE)),
            side,
            conditions: unique(conditions),
        });
    }
    if combatants.is_empty() {
        return Err(RbError::invalid("Every initiative combatant needs a name."));
    }
    Ok(RbInitiative {
        title: json::string(&obj, &["title"]),
        round: clamp(
            json::int(&obj, &["round"]).unwrap_or(1),
            1..=*HIT_POINT_RANGE.end(),
        ),
        combatants,
    })
}

/// Advantage and Disadvantage cancel out, as the 2024 rules have it.
fn roll_mode(advantage: bool, disadvantage: bool) -> RbInitiativeRollMode {
    match (advantage, disadvantage) {
        (true, false) => RbInitiativeRollMode::Advantage,
        (false, true) => RbInitiativeRollMode::Disadvantage,
        _ => RbInitiativeRollMode::Normal,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXAMPLE: &str = r#"{"title":"Ambush at the ford","round":1,"combatants":[{"name":"Midnight","initiative":18,"hp":38,"maxHp":38,"ac":15,"side":"party"},{"name":"Lantern-Wight","initiativeBonus":2,"hp":45,"maxHp":45,"ac":14,"side":"enemy"},{"name":"Bandit Captain","initiative":12,"hp":52,"maxHp":65,"ac":15,"side":"enemy","conditions":["Frightened"]}]}"#;

    fn parse(src: &str) -> RbInitiative {
        parse_rb_initiative(src.to_string()).expect("parses")
    }

    fn error(src: &str) -> String {
        parse_rb_initiative(src.to_string())
            .unwrap_err()
            .to_string()
    }

    #[test]
    fn example_parses() {
        let spec = parse(EXAMPLE);
        assert_eq!(spec.title.as_deref(), Some("Ambush at the ford"));
        assert_eq!(spec.round, 1);
        let names: Vec<_> = spec.combatants.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["Midnight", "Lantern-Wight", "Bandit Captain"]);
        let wight = &spec.combatants[1];
        assert_eq!(wight.initiative, None);
        assert_eq!(wight.initiative_bonus, Some(2));
        let captain = &spec.combatants[2];
        assert_eq!(captain.conditions, ["Frightened"]);
        assert_eq!(captain.side, RbInitiativeSide::Enemy);
        assert_eq!(captain.max_hp, Some(65));
        assert_eq!(spec.combatants[0].side, RbInitiativeSide::Party);
        assert_eq!(spec.combatants[0].initiative_bonus, None);
        assert_eq!(
            spec.combatants.iter().map(|c| c.index).collect::<Vec<_>>(),
            [0, 1, 2]
        );
    }

    #[test]
    fn huge_numbers_are_clamped() {
        let spec = parse(
            r#"{"round":9223372036854775807,"combatants":[{"name":"Huge","initiative":9223372036854775807,"initiativeBonus":-9223372036854775808,"hp":9223372036854775807,"maxHp":-5,"ac":-9223372036854775808}]}"#,
        );
        let c = &spec.combatants[0];
        assert_eq!(
            [c.initiative, c.initiative_bonus, c.hp, c.max_hp, c.ac],
            [
                Some(99),
                Some(-99),
                Some(1_000_000),
                Some(1_000_000),
                Some(0)
            ]
        );
        assert_eq!(spec.round, 1_000_000);
        assert_eq!(
            parse(r#"{"round":-4,"combatants":[{"name":"A"}]}"#).round,
            1
        );
    }

    #[test]
    fn hit_points_fill_each_other_in() {
        let spec = parse(
            r#"{"combatants":[{"name":"A","maxHp":7},{"name":"B","hp":9,"maxHp":4},{"name":"C","hp":"12"},{"name":"D"}]}"#,
        );
        let hp: Vec<_> = spec.combatants.iter().map(|c| (c.hp, c.max_hp)).collect();
        assert_eq!(
            hp,
            [
                (Some(7), Some(7)),
                (Some(9), Some(9)),
                (Some(12), Some(12)),
                (None, None)
            ]
        );
        assert_eq!(spec.combatants[3].initiative_bonus, Some(0));
        assert_eq!(spec.combatants[3].side, RbInitiativeSide::Neutral);
    }

    #[test]
    fn duplicate_conditions_are_dropped() {
        let spec = parse(
            r#"{"combatants":[{"name":"Bandit","initiative":5,"conditions":["Prone","prone","Exhaustion 2","exhaustion 2"," poisoned ",3]}]}"#,
        );
        assert_eq!(
            spec.combatants[0].conditions,
            ["Prone", "Exhaustion 2", "Poisoned"]
        );
    }

    #[test]
    fn errors() {
        assert_eq!(
            error(r#"{"round":2}"#),
            "An initiative block needs at least one combatant."
        );
        assert_eq!(
            error(r#"{"combatants":[{"initiative":3}]}"#),
            "Every initiative combatant needs a name."
        );
        assert_eq!(error(""), "This initiative block is empty.");
    }

    #[test]
    fn advantage_and_disadvantage_cancel() {
        let spec = parse(
            r#"{"combatants":[{"name":"Kelemvor","initiativeBonus":3,"advantage":true},{"name":"Sneak","bonus":"+1","disadvantage":true},{"name":"Both","advantage":true,"disadvantage":true},{"name":"Fixed","initiative":15,"advantage":true},{"initiative":1},{"name":"After"}]}"#,
        );
        let modes: Vec<_> = spec.combatants.iter().map(|c| c.initiative_mode).collect();
        use RbInitiativeRollMode::*;
        assert_eq!(modes, [Advantage, Disadvantage, Normal, Advantage, Normal]);
        assert_eq!(spec.combatants[1].initiative_bonus, Some(1));
        assert_eq!(spec.combatants[4].index, 4, "a nameless row takes no index");
    }
}
