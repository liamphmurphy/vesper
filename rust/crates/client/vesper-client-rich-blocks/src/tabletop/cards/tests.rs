use super::*;
use crate::tabletop::{parse_rb_handout, parse_rb_initiative, parse_rb_scene, parse_rb_statblock};

const CREATURE: &str = r#"{"type":"creature","name":"Umbral Lantern-Wight","size":"Medium","creatureType":"Undead","alignment":"Neutral Evil","ac":14,"hp":45,"hitDice":"6d8 + 18","speed":"30 ft.","abilities":{"str":14,"dex":14,"con":16,"int":10,"wis":10,"cha":8},"saves":{"con":5},"senses":"Darkvision 60 ft.","languages":"Common","cr":"3","actions":[{"name":"Multiattack","text":"Two attacks."},{"text":"Unnamed."}]}"#;

#[test]
fn creature_numbers_fall_back_to_the_rules() {
    let block = parse_rb_statblock(CREATURE.into()).unwrap();
    let c = block.creature.clone().unwrap();
    assert_eq!(c.modifier(RbStatblockAbility::Cha), Some(-1));
    assert_eq!(c.save(RbStatblockAbility::Con), Some(5));
    assert_eq!(c.save(RbStatblockAbility::Str), Some(2));
    assert_eq!(c.initiative_modifier(), Some(2));
    assert_eq!(c.proficiency_bonus(), Some(2));
    assert_eq!(c.experience(), Some(700));
    assert_eq!(
        c.descriptor().as_deref(),
        Some("Medium Undead, Neutral Evil")
    );
    assert_eq!(c.challenge_line().as_deref(), Some("3 (XP 700; PB +2)"));
    assert_eq!(block.subtitle(), "Creature · CR 3");
    assert_eq!(
        c.sections()
            .iter()
            .map(|s| s.title.as_str())
            .collect::<Vec<_>>(),
        ["Actions"]
    );
    assert_eq!(
        c.detail_lines()
            .iter()
            .map(|d| d.label.as_str())
            .collect::<Vec<_>>(),
        ["Senses", "Languages"]
    );
    assert_eq!(RbStatblockAbility::Wis.label(), "WIS");
    assert_eq!(RbStatblockAbility::Wis.name(), "Wisdom");
}

#[test]
fn creature_markdown_prints_the_stat_block() {
    let block = parse_rb_statblock(CREATURE.into()).unwrap();
    assert_eq!(
        block.markdown_fallback(),
        "### Umbral Lantern-Wight\n\n\
         *Medium Undead, Neutral Evil*\n\n\
         **AC** 14  \n**Initiative** +2 (12)  \n**HP** 45 (6d8 + 18)  \n**Speed** 30 ft.\n\n\
         |  | STR | DEX | CON | INT | WIS | CHA |\n\
         |---|---:|---:|---:|---:|---:|---:|\n\
         | Score | 14 | 14 | 16 | 10 | 10 | 8 |\n\
         | Mod | +2 | +2 | +3 | +0 | +0 | -1 |\n\
         | Save | +2 | +2 | +5 | +0 | +0 | -1 |\n\n\
         **Senses** Darkvision 60 ft.  \n**Languages** Common  \n**CR** 3 (XP 700; PB +2)\n\n\
         #### Actions\n\n***Multiattack.*** Two attacks.\n\nUnnamed."
    );
}

#[test]
fn big_experience_is_grouped() {
    let block = parse_rb_statblock(r#"{"name":"Lich","cr":"21"}"#.into()).unwrap();
    assert_eq!(
        block.creature.unwrap().challenge_line().as_deref(),
        Some("21 (XP 33,000; PB +7)")
    );
}

#[test]
fn spell_and_item_descriptors() {
    let spell = parse_rb_statblock(
        r#"{"type":"spell","name":"Glow","level":0,"school":"Evocation","classes":["Wizard"],"range":"Touch","concentration":true,"ritual":true,"text":"Light.","higherLevels":"More."}"#.into(),
    )
    .unwrap();
    assert_eq!(spell.subtitle(), "Cantrip");
    assert_eq!(
        spell.markdown_body(),
        "*Evocation Cantrip (Wizard)* · Concentration, Ritual\n\n**Range:** Touch\n\nLight.\n\n***Using a Higher-Level Spell Slot.*** More."
    );
    let levelled =
        parse_rb_statblock(r#"{"type":"spell","name":"X","level":2,"classes":["Cleric"]}"#.into())
            .unwrap();
    assert_eq!(
        levelled.spell.unwrap().descriptor().as_deref(),
        Some("Level 2 (Cleric)")
    );

    let item = parse_rb_statblock(
        r#"{"type":"item","name":"Glaive","category":"Weapon (Glaive)","rarity":"Rare","attunement":"Requires attunement","weapon":{"damage":"1d10 Slashing","properties":["Heavy","Reach"],"mastery":"Graze"}}"#.into(),
    )
    .unwrap();
    assert_eq!(item.subtitle(), "Rare item");
    assert_eq!(
        item.markdown_body(),
        "*Weapon (Glaive), Rare (Requires attunement)*\n\n**Damage:** 1d10 Slashing  \n**Properties:** Heavy, Reach  \n**Mastery:** Graze"
    );
    let bare = parse_rb_statblock(
        r#"{"type":"item","name":"Rock","attunement":"Requires attunement"}"#.into(),
    )
    .unwrap();
    assert_eq!(
        bare.item.unwrap().descriptor().as_deref(),
        Some("Requires attunement")
    );
}

#[test]
fn initiative_fallback_orders_by_total_then_position() {
    let block = parse_rb_initiative(
        r#"{"round":2,"combatants":[{"name":"Wight","initiativeBonus":1,"advantage":true,"side":"enemy"},{"name":"Mid|night","initiative":12,"hp":30,"maxHp":38,"ac":15,"side":"party","conditions":["Prone"]}]}"#.into(),
    )
    .unwrap();
    assert_eq!(
        block.markdown_fallback(),
        "**Round 2**\n\n| Init | Name | Side | AC | HP | Conditions |\n|---:|---|---|---:|---|---|\n\
         | 12 | Mid\\|night | Party | 15 | 30/38 | Prone |\n\
         | +1 (roll with Advantage) | Wight | Enemy |  |  |  |"
    );
    assert_eq!(
        rb_initiative_side_from_wire("ally".into()),
        Some(RbInitiativeSide::Ally)
    );
    assert_eq!(rb_initiative_side_from_wire("Ally".into()), None);
    assert_eq!(
        rb_initiative_roll_mode_from_wire(RbInitiativeRollMode::Disadvantage.wire_name()),
        Some(RbInitiativeRollMode::Disadvantage)
    );
}

#[test]
fn handout_quotes_every_line() {
    let handout = parse_rb_handout(
        r#"{"style":"wanted","heading":"WANTED","body":"The wight.\n\nAlive.","reward":"50 gp","footer":"By order"}"#.into(),
    )
    .unwrap();
    assert_eq!(handout.style.wire_name(), "wanted");
    assert_eq!(
        handout.plain_text(),
        "WANTED\n\nThe wight.\n\nAlive.\n\nReward: 50 gp\n\nBy order"
    );
    assert_eq!(
        handout.markdown_fallback(),
        "> **WANTED**\n>\n> The wight.\n>\n> Alive.\n>\n> **Reward:** 50 gp\n>\n> *By order*"
    );
}

#[test]
fn scene_text_and_fallback() {
    let scene = parse_rb_scene(
        r#"{"setting":"The ford","beats":[{"type":"narration","text":"Fog."},{"type":"dialogue","speaker":"Wight","direction":"hissing","text":"Leave."},{"type":"action","text":"It lunges."},{"type":"aside","text":"Roll."}]}"#.into(),
    )
    .unwrap();
    assert_eq!(
        scene.plain_text(),
        "[The ford]\n\nFog.\n\nWight (hissing): “Leave.”\n\n*It lunges.*\n\n((Roll.))"
    );
    assert_eq!(
        scene.markdown_fallback(),
        "*The ford*\n\nFog.\n\n**Wight** *(hissing)*: “Leave.”\n\n*It lunges.*\n\n> **Table talk:** Roll."
    );
}
