use super::*;
use RbStatblockAbility::*;

// The persona playbook's examples (`rich_blocks_skill.md`), as the Swift tests use them.
const CREATURE: &str = r#"{"type":"creature","name":"Umbral Lantern-Wight","size":"Medium","creatureType":"Undead","alignment":"Neutral Evil","ac":14,"hp":45,"hitDice":"6d8 + 18","speed":"30 ft.","abilities":{"str":14,"dex":14,"con":16,"int":10,"wis":10,"cha":8},"saves":{"con":5},"immunities":"Poison; Exhaustion, Poisoned","senses":"Darkvision 60 ft.; Passive Perception 10","languages":"Common","cr":"3","xp":700,"pb":2,"traits":[{"name":"Lightless Hunger","text":"While in darkness, the wight has Advantage on attack rolls against any creature that can't see it."}],"actions":[{"name":"Multiattack","text":"The wight makes two Grave Lantern attacks."},{"name":"Grave Lantern","text":"*Melee Attack Roll:* +5, reach 5 ft. *Hit:* 8 (1d10 + 3) Necrotic damage."}]}"#;

const SPELL: &str = r#"{"type":"spell","name":"Lantern of Hollow Light","level":2,"school":"Evocation","castingTime":"Bonus Action","range":"Self","components":"V, S, M (a candle stub)","duration":"Concentration, up to 1 minute","concentration":true,"classes":["Cleric","Wizard"],"text":"A ghostly lantern hovers beside you, shedding Bright Light in a 20-foot radius. Once per turn when a creature in the light hits you, it takes 1d8 Radiant damage.","higherLevels":"The damage increases by 1d8 for each spell slot level above 2."}"#;

const ITEM: &str = r#"{"type":"item","name":"Moonlit Glaive","category":"Weapon (Glaive)","rarity":"Rare","attunement":"Requires attunement","weapon":{"damage":"1d10 Slashing","properties":["Heavy","Reach","Two-Handed"],"mastery":"Graze"},"text":"You gain a +1 bonus to attack and damage rolls made with this weapon. In dim light, its blade sheds Bright Light in a 10-foot radius."}"#;

fn parse(src: &str) -> RbStatblock {
    parse_rb_statblock(src.to_string()).expect("parses")
}

fn creature(src: &str) -> RbStatblockCreature {
    parse(src).creature.expect("a creature")
}

fn value(list: &[RbStatblockAbilityValue], ability: RbStatblockAbility) -> Option<i64> {
    list.iter().find(|v| v.ability == ability).map(|v| v.value)
}

fn names(entries: &[RbStatblockEntry]) -> Vec<Option<&str>> {
    entries.iter().map(|e| e.name.as_deref()).collect()
}

#[test]
fn creature_example_parses() {
    let spec = parse(CREATURE);
    assert_eq!(spec.kind, RbStatblockKind::Creature);
    assert_eq!(spec.name, "Umbral Lantern-Wight");
    assert_eq!(spec.title, "Umbral Lantern-Wight");
    assert_eq!(spec.raw_source, CREATURE);
    assert!(spec.spell.is_none() && spec.item.is_none());
    let c = spec.creature.expect("a creature");
    assert_eq!(c.size.as_deref(), Some("Medium"));
    assert_eq!(c.creature_type.as_deref(), Some("Undead"));
    assert_eq!(c.alignment.as_deref(), Some("Neutral Evil"));
    assert_eq!(c.ac.as_deref(), Some("14"));
    assert_eq!(c.hp, Some(45));
    assert_eq!(c.hit_dice.as_deref(), Some("6d8 + 18"));
    assert_eq!(c.speed.as_deref(), Some("30 ft."));
    let scores: Vec<_> = c.abilities.iter().map(|v| (v.ability, v.value)).collect();
    assert_eq!(
        scores,
        [
            (Str, 14),
            (Dex, 14),
            (Con, 16),
            (Int, 10),
            (Wis, 10),
            (Cha, 8)
        ],
        "in ability order, not key order"
    );
    assert_eq!(
        c.saves,
        [RbStatblockAbilityValue {
            ability: Con,
            value: 5
        }]
    );
    assert_eq!(c.initiative, None, "the card falls back to DEX's modifier");
    assert_eq!(
        c.immunities.as_deref(),
        Some("Poison; Exhaustion, Poisoned")
    );
    assert_eq!(c.cr.as_deref(), Some("3"));
    assert_eq!((c.xp, c.pb), (Some(700), Some(2)));
    assert_eq!(names(&c.traits), [Some("Lightless Hunger")]);
    assert_eq!(
        names(&c.actions),
        [Some("Multiattack"), Some("Grave Lantern")]
    );
    assert_eq!(
        c.actions[1].text,
        "*Melee Attack Roll:* +5, reach 5 ft. *Hit:* 8 (1d10 + 3) Necrotic damage."
    );
    assert!(c.bonus_actions.is_empty() && c.reactions.is_empty() && c.legendary_actions.is_empty());
}

#[test]
fn creature_without_xp_or_pb_keeps_them_unset() {
    let spec =
        parse(r#"{"name":"Goblin Sneak","cr":0.5,"abilities":{"dex":14},"initiative":"+4"}"#);
    assert_eq!(
        spec.kind,
        RbStatblockKind::Creature,
        "creature is the default type"
    );
    let c = spec.creature.expect("a creature");
    assert_eq!(c.cr.as_deref(), Some("1/2"));
    assert_eq!(
        (c.xp, c.pb),
        (None, None),
        "the card works them out from the CR"
    );
    assert_eq!(c.initiative, Some(4));
    assert_eq!(value(&c.abilities, Dex), Some(14));
}

#[test]
fn creature_reads_loose_shapes() {
    let c = creature(
        r#"{"name":"Ogre","ac":"11 (hide armor)","hp":"59 (7d10 + 21)","speed":{"walk":40},"abilities":[19,8,16,5,7,7],"saves":"Str +6, Con +5","skills":{"Perception":1},"cr":"2","actions":["Club smash.",{"name":"Greatclub","text":"*Melee Attack Roll:* +6. *Hit:* 13 (2d8 + 4) Bludgeoning damage."},{"bogus":true}]}"#,
    );
    assert_eq!(c.ac.as_deref(), Some("11 (hide armor)"));
    assert_eq!(c.hp, Some(59));
    assert_eq!(c.hit_dice.as_deref(), Some("7d10 + 21"));
    assert_eq!(c.speed.as_deref(), Some("40 ft."));
    assert_eq!(value(&c.abilities, Str), Some(19));
    assert_eq!(value(&c.abilities, Cha), Some(7));
    assert_eq!(value(&c.saves, Str), Some(6));
    assert_eq!(value(&c.saves, Con), Some(5));
    assert_eq!(value(&c.saves, Dex), None);
    assert_eq!(c.skills.as_deref(), Some("Perception +1"));
    assert_eq!(c.cr.as_deref(), Some("2"));
    assert_eq!(c.actions.len(), 2, "malformed entries are skipped");
    assert_eq!(
        c.actions[0],
        RbStatblockEntry {
            name: None,
            text: "Club smash.".into()
        }
    );
}

#[test]
fn creature_fallbacks() {
    let c = creature(
        r#"{"name":"X","hitPoints":"about (3d6)","armorClass":15,"challenge":"¼","savingThrows":{"Dexterity":"+3","wisdom":"−1","luck":4},"speed":{"walk":"30","fly":60,"hover":"yes","burrowSpeed":10},"abilities":{" Strength ":"18 (+4)","st":3},"traits":[{"name":"Named only"},{"desc":"Desc only"}],"legendaryActions":"not a list"}"#,
    );
    assert_eq!(c.hit_dice.as_deref(), Some("3d6"));
    assert_eq!(c.hp, Some(10), "no leading number: the dice's average");
    assert_eq!(c.ac.as_deref(), Some("15"));
    assert_eq!(c.cr.as_deref(), Some("1/4"));
    assert_eq!(
        c.saves,
        [
            RbStatblockAbilityValue {
                ability: Dex,
                value: 3
            },
            RbStatblockAbilityValue {
                ability: Wis,
                value: -1
            },
        ]
    );
    assert_eq!(
        c.speed.as_deref(),
        Some("30 ft., Burrowspeed 10 ft., Fly 60 ft., Hover yes")
    );
    assert_eq!(
        c.abilities,
        [RbStatblockAbilityValue {
            ability: Str,
            value: 18
        }]
    );
    assert_eq!(
        c.traits,
        [
            RbStatblockEntry {
                name: Some("Named only".into()),
                text: String::new()
            },
            RbStatblockEntry {
                name: None,
                text: "Desc only".into()
            },
        ]
    );
    assert!(c.legendary_actions.is_empty());

    let only_dice = creature(r#"{"name":"Y","hitDice":"2d8+2","hp":null,"hitPoints":7}"#);
    assert_eq!(
        only_dice.hp,
        Some(11),
        "a null hp still hides hitPoints, as in Swift"
    );
    let empty_parens = creature(r#"{"name":"Z","hp":"12 ( )"}"#);
    assert_eq!(empty_parens.hit_dice.as_deref(), Some(""));
    assert_eq!(empty_parens.hp, Some(12));
    assert_eq!(
        creature(r#"{"name":"W","speed":25}"#).speed.as_deref(),
        Some("25 ft.")
    );
    assert_eq!(
        creature(r#"{"name":"W","speed":["30 ft.","climb 30 ft."]}"#)
            .speed
            .as_deref(),
        Some("30 ft., climb 30 ft.")
    );
}

#[test]
fn huge_numbers_are_clamped_when_parsed() {
    let c = creature(
        r#"{"name":"Typo","initiative":9223372036854775807,"hp":9223372036854775807,"pb":-9223372036854775808,"abilities":{"str":-9223372036854775808,"dex":9223372036854775807},"saves":{"con":9223372036854775807},"skills":{"perception":-9223372036854775808}}"#,
    );
    assert_eq!(c.initiative, Some(99));
    assert_eq!(c.hp, Some(1_000_000));
    assert_eq!(c.pb, Some(-99));
    assert_eq!(value(&c.abilities, Str), Some(0));
    assert_eq!(value(&c.abilities, Dex), Some(99));
    assert_eq!(value(&c.saves, Con), Some(99));
    assert_eq!(c.skills.as_deref(), Some("Perception -99"));

    let floaty = creature(r#"{"name":"Typo","hp":1e300,"cr":1e300,"abilities":{"str":1e300}}"#);
    assert_eq!(
        floaty.cr.as_deref(),
        Some("1e+300"),
        "a double past Int's range is kept as text, not converted"
    );
    assert_eq!(floaty.hp, Some(1));
    assert!(SCORE_RANGE.contains(&value(&floaty.abilities, Str).expect("a score")));
}

#[test]
fn spell_example_parses() {
    let spec = parse(SPELL);
    assert_eq!(spec.kind, RbStatblockKind::Spell);
    let s = spec.spell.expect("a spell");
    assert_eq!(s.level, Some(2));
    assert_eq!(s.school.as_deref(), Some("Evocation"));
    assert_eq!(s.casting_time.as_deref(), Some("Bonus Action"));
    assert_eq!(s.range.as_deref(), Some("Self"));
    assert_eq!(s.components.as_deref(), Some("V, S, M (a candle stub)"));
    assert_eq!(s.duration.as_deref(), Some("Concentration, up to 1 minute"));
    assert!(s.concentration);
    assert!(!s.ritual);
    assert_eq!(s.classes, ["Cleric", "Wizard"]);
    assert_eq!(
        s.higher_levels.as_deref(),
        Some("The damage increases by 1d8 for each spell slot level above 2.")
    );

    let cantrip = parse(
        r#"{"type":"spell","name":"Spark","level":0,"school":"Evocation","classes":["Wizard"]}"#,
    );
    assert_eq!(cantrip.spell.expect("a spell").level, Some(0));
}

#[test]
fn spell_loose_shapes() {
    let s = parse(
        r#"{"name":"Guess","school":"Abjuration","level":"Cantrip (wizard)","classes":"Bard, , Druid ","duration":"concentration, 1 hour","ritual":true,"description":"Words."}"#,
    )
    .spell
    .expect("guessed a spell from its school");
    assert_eq!(s.level, Some(0));
    assert_eq!(s.classes, ["Bard", "Druid"]);
    assert!(s.concentration, "a Concentration duration implies it");
    assert!(s.ritual);
    assert_eq!(s.text.as_deref(), Some("Words."));

    let s = parse(r#"{"type":"SPELL","name":"N","level":"3rd","duration":"Concentration","concentration":false}"#)
        .spell
        .expect("a spell");
    assert_eq!(s.level, Some(3));
    assert!(!s.concentration, "a given flag beats the duration");
}

#[test]
fn item_example_parses() {
    let spec = parse(ITEM);
    assert_eq!(spec.kind, RbStatblockKind::Item);
    let i = spec.item.expect("an item");
    assert_eq!(i.category.as_deref(), Some("Weapon (Glaive)"));
    assert_eq!(i.rarity.as_deref(), Some("Rare"));
    assert_eq!(i.attunement.as_deref(), Some("Requires attunement"));
    let w = i.weapon.expect("a weapon");
    assert_eq!(w.damage.as_deref(), Some("1d10 Slashing"));
    assert_eq!(w.properties, ["Heavy", "Reach", "Two-Handed"]);
    assert_eq!(w.mastery.as_deref(), Some("Graze"));
    assert!(i.armor.is_none());

    let armor = parse(
        r#"{"type":"item","name":"Plate of the Ford","armor":{"ac":18,"strength":15,"stealth":true}}"#,
    );
    assert_eq!(
        armor.item.expect("an item").armor,
        Some(RbStatblockArmor {
            ac: Some("18".into()),
            strength: Some("Str 15".into()),
            stealth: Some("Disadvantage".into()),
        })
    );
}

#[test]
fn item_loose_shapes() {
    let i = parse(r#"{"name":"Ring","attunement":true,"weapon":"nope","armor":{"strength":"Str 13","stealth":false}}"#)
        .item
        .expect("guessed an item");
    assert_eq!(i.attunement.as_deref(), Some("Requires attunement"));
    assert!(i.weapon.is_none());
    assert_eq!(
        i.armor,
        Some(RbStatblockArmor {
            ac: None,
            strength: Some("Str 13".into()),
            stealth: None
        })
    );
    let dagger = parse(
        r#"{"type":"item","name":"Dagger","weapon":{"properties":"Finesse, Light, light, Thrown (Range 20/60)"}}"#,
    );
    assert_eq!(
        dagger
            .item
            .expect("an item")
            .weapon
            .expect("a weapon")
            .properties,
        ["Finesse", "Light", "Thrown (Range 20/60)"]
    );
}

#[test]
fn duplicate_properties_are_dropped() {
    let item = parse(
        r#"{"type":"item","name":"Dagger","weapon":{"properties":["Light","light","Finesse"]}}"#,
    );
    assert_eq!(
        item.item
            .expect("an item")
            .weapon
            .expect("a weapon")
            .properties,
        ["Light", "Finesse"]
    );
}

#[test]
fn kind_comes_from_type_else_from_the_fields() {
    let kind = |src: &str| parse(src).kind;
    assert_eq!(kind(r#"{"name":"A","kind":"Item"}"#), RbStatblockKind::Item);
    assert_eq!(
        kind(r#"{"name":"A","type":"monster","school":null}"#),
        RbStatblockKind::Spell
    );
    assert_eq!(
        kind(r#"{"name":"A","type":" ","kind":"spell"}"#),
        RbStatblockKind::Spell
    );
    assert_eq!(
        kind(r#"{"name":"A","rarity":"Rare","castingTime":"1 action"}"#),
        RbStatblockKind::Spell
    );
    assert_eq!(kind(r#"{"name":"A","armor":{}}"#), RbStatblockKind::Item);
}

#[test]
fn title_path_and_source() {
    let spec = parse("\n  {\"name\":\" Mara \",\"title\":\"NPC\",\"path\":\"Campaign/NPCs/\"}\n");
    assert_eq!(spec.name, "Mara");
    assert_eq!(spec.title, "NPC");
    assert_eq!(spec.path.as_deref(), Some("Campaign/NPCs/"));
    assert_eq!(
        spec.raw_source,
        r#"{"name":" Mara ","title":"NPC","path":"Campaign/NPCs/"}"#
    );
}

#[test]
fn statblock_needs_a_name() {
    let error = |src: &str| parse_rb_statblock(src.to_string()).unwrap_err().to_string();
    assert_eq!(
        error(r#"{"type":"creature","ac":12}"#),
        "A statblock needs a name."
    );
    assert_eq!(error("not json"), "This statblock block isn't valid JSON.");
    assert_eq!(error("[]"), "A statblock block must be a JSON object.");
    assert_eq!(error(""), "This statblock block is empty.");
}
