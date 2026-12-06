import XCTest
@testable import VesperCore

/// The tabletop and story blocks: statblock, initiative, handout and scene, parsed from the exact
/// examples the persona playbook (`rich_blocks_skill.md`) teaches, plus the rules behind the cards.
final class ChatRichBlocksTabletopTests: XCTestCase {
    // MARK: Playbook examples

    private let creatureJSON = #"""
    {"type":"creature","name":"Umbral Lantern-Wight","size":"Medium","creatureType":"Undead","alignment":"Neutral Evil","ac":14,"hp":45,"hitDice":"6d8 + 18","speed":"30 ft.","abilities":{"str":14,"dex":14,"con":16,"int":10,"wis":10,"cha":8},"saves":{"con":5},"immunities":"Poison; Exhaustion, Poisoned","senses":"Darkvision 60 ft.; Passive Perception 10","languages":"Common","cr":"3","xp":700,"pb":2,"traits":[{"name":"Lightless Hunger","text":"While in darkness, the wight has Advantage on attack rolls against any creature that can't see it."}],"actions":[{"name":"Multiattack","text":"The wight makes two Grave Lantern attacks."},{"name":"Grave Lantern","text":"*Melee Attack Roll:* +5, reach 5 ft. *Hit:* 8 (1d10 + 3) Necrotic damage."}]}
    """#

    private let spellJSON = #"""
    {"type":"spell","name":"Lantern of Hollow Light","level":2,"school":"Evocation","castingTime":"Bonus Action","range":"Self","components":"V, S, M (a candle stub)","duration":"Concentration, up to 1 minute","concentration":true,"classes":["Cleric","Wizard"],"text":"A ghostly lantern hovers beside you, shedding Bright Light in a 20-foot radius. Once per turn when a creature in the light hits you, it takes 1d8 Radiant damage.","higherLevels":"The damage increases by 1d8 for each spell slot level above 2."}
    """#

    private let itemJSON = #"""
    {"type":"item","name":"Moonlit Glaive","category":"Weapon (Glaive)","rarity":"Rare","attunement":"Requires attunement","weapon":{"damage":"1d10 Slashing","properties":["Heavy","Reach","Two-Handed"],"mastery":"Graze"},"text":"You gain a +1 bonus to attack and damage rolls made with this weapon. In dim light, its blade sheds Bright Light in a 10-foot radius."}
    """#

    private let initiativeJSON = #"""
    {"title":"Ambush at the ford","round":1,"combatants":[{"name":"Midnight","initiative":18,"hp":38,"maxHp":38,"ac":15,"side":"party"},{"name":"Lantern-Wight","initiativeBonus":2,"hp":45,"maxHp":45,"ac":14,"side":"enemy"},{"name":"Bandit Captain","initiative":12,"hp":52,"maxHp":65,"ac":15,"side":"enemy","conditions":["Frightened"]}]}
    """#

    private let handoutJSON = #"""
    {"title":"Courier's letter","style":"letter","heading":"To the Warden of the Ford","body":"The lanterns went out at the second bell, and none of the watch remembers lighting them again.\n\nSend no one after dark.","signature":"— V."}
    """#

    private let sceneJSON = #"""
    {"title":"The ford at dusk","setting":"Rain on the river stones; one lantern still burning.","beats":[{"type":"narration","text":"The water is louder than it should be."},{"type":"dialogue","speaker":"Midnight","direction":"quietly","text":"That lantern wasn't lit when we crossed."},{"type":"action","text":"She draws her blade and steps into the shallows."},{"type":"aside","text":"Roll Perception when you're ready."}]}
    """#

    private func parsed<T: ChatRichBlockSpec>(_ type: T.Type, _ code: String, file: StaticString = #filePath, line: UInt = #line) throws -> T {
        switch T.parse(code) {
        case .success(let spec): return spec
        case .failure(let error):
            XCTFail("parse failed: \(error.message)", file: file, line: line)
            throw error
        }
    }

    private func error<T: ChatRichBlockSpec>(_ type: T.Type, _ code: String) -> String? {
        if case .failure(let e) = T.parse(code) { return e.message }
        return nil
    }

    // MARK: statblock

    func testCreatureExampleParsesWithDerivedNumbers() throws {
        let spec = try parsed(ChatStatblockSpec.self, creatureJSON)
        XCTAssertEqual(spec.kind, .creature)
        XCTAssertEqual(spec.name, "Umbral Lantern-Wight")
        XCTAssertEqual(spec.title, "Umbral Lantern-Wight")
        let c = try XCTUnwrap(spec.creature)
        XCTAssertEqual(c.descriptor, "Medium Undead, Neutral Evil")
        XCTAssertEqual(c.ac, "14")
        XCTAssertEqual(c.hp, 45)
        XCTAssertEqual(c.hitDiceExpression?.average, 45)
        XCTAssertEqual(c.speed, "30 ft.")
        XCTAssertEqual(c.modifier(.str), 2)
        XCTAssertEqual(c.modifier(.cha), -1)
        XCTAssertEqual(c.save(.con), 5, "a given save overrides the modifier")
        XCTAssertEqual(c.save(.dex), 2)
        XCTAssertEqual(c.initiativeModifier, 2, "initiative defaults to the DEX modifier")
        XCTAssertEqual(c.immunities, "Poison; Exhaustion, Poisoned")
        XCTAssertEqual(c.challengeLine, "3 (XP 700; PB +2)")
        XCTAssertEqual(c.traits.map(\.name), ["Lightless Hunger"])
        XCTAssertEqual(c.actions.map(\.name), ["Multiattack", "Grave Lantern"])
        XCTAssertEqual(c.sections.map(\.title), ["Traits", "Actions"])
    }

    func testCreatureWithoutXPOrPBWorksThemOutFromCR() throws {
        let spec = try parsed(ChatStatblockSpec.self, #"{"name":"Goblin Sneak","cr":0.5,"abilities":{"dex":14},"initiative":"+4"}"#)
        let c = try XCTUnwrap(spec.creature)
        XCTAssertEqual(spec.kind, .creature, "creature is the default type")
        XCTAssertEqual(c.cr, "1/2")
        XCTAssertEqual(c.proficiencyBonus, 2)
        XCTAssertEqual(c.experience, 100)
        XCTAssertEqual(c.initiativeModifier, 4, "a given initiative beats DEX's modifier")
    }

    func testCreatureReadsLooseShapes() throws {
        let spec = try parsed(ChatStatblockSpec.self, #"""
        {"name":"Ogre","ac":"11 (hide armor)","hp":"59 (7d10 + 21)","speed":{"walk":40},"abilities":[19,8,16,5,7,7],"saves":"Str +6, Con +5","skills":{"Perception":1},"cr":"2","actions":["Club smash.",{"name":"Greatclub","text":"*Melee Attack Roll:* +6. *Hit:* 13 (2d8 + 4) Bludgeoning damage."},{"bogus":true}]}
        """#)
        let c = try XCTUnwrap(spec.creature)
        XCTAssertEqual(c.ac, "11 (hide armor)")
        XCTAssertEqual(c.hp, 59)
        XCTAssertEqual(c.hitDice, "7d10 + 21")
        XCTAssertEqual(c.speed, "40 ft.")
        XCTAssertEqual(c.abilities[.str], 19)
        XCTAssertEqual(c.save(.str), 6)
        XCTAssertEqual(c.save(.con), 5)
        XCTAssertEqual(c.skills, "Perception +1")
        XCTAssertEqual(c.experience, 450)
        XCTAssertEqual(c.actions.count, 2, "malformed entries are skipped")
        XCTAssertNil(c.actions[0].name)
    }

    func testSpellExampleParses() throws {
        let spec = try parsed(ChatStatblockSpec.self, spellJSON)
        XCTAssertEqual(spec.kind, .spell)
        let s = try XCTUnwrap(spec.spell)
        XCTAssertEqual(s.level, 2)
        XCTAssertEqual(s.descriptor, "Level 2 Evocation (Cleric, Wizard)")
        XCTAssertTrue(s.concentration)
        XCTAssertFalse(s.ritual)
        XCTAssertEqual(s.detailLines.map(\.label), ["Casting Time", "Range", "Components", "Duration"])
        XCTAssertEqual(s.higherLevels, "The damage increases by 1d8 for each spell slot level above 2.")
        XCTAssertEqual(spec.subtitle, "Level 2 spell")

        let cantrip = try parsed(ChatStatblockSpec.self, #"{"type":"spell","name":"Spark","level":0,"school":"Evocation","classes":["Wizard"]}"#)
        XCTAssertEqual(cantrip.spell?.descriptor, "Evocation Cantrip (Wizard)")
    }

    func testItemExampleParses() throws {
        let spec = try parsed(ChatStatblockSpec.self, itemJSON)
        XCTAssertEqual(spec.kind, .item)
        let i = try XCTUnwrap(spec.item)
        XCTAssertEqual(i.descriptor, "Weapon (Glaive), Rare (Requires attunement)")
        XCTAssertEqual(i.weapon?.damage, "1d10 Slashing")
        XCTAssertEqual(i.weapon?.properties, ["Heavy", "Reach", "Two-Handed"])
        XCTAssertEqual(i.weapon?.mastery, "Graze")
        XCTAssertNotNil(TabRules.mastery("graze"))
        XCTAssertNotNil(TabRules.weaponPropertyHelp("Two-Handed"))
        XCTAssertNotNil(TabRules.weaponPropertyHelp("Versatile (1d10)"))
        XCTAssertEqual(TabRollText.segments("1d10 Slashing"), [
            .roll(display: "1d10", expression: TabDiceExpression(terms: [TabDiceTerm(count: 1, sides: 10)])),
            .text(" Slashing"),
        ])

        let armor = try parsed(ChatStatblockSpec.self, #"{"type":"item","name":"Plate of the Ford","armor":{"ac":18,"strength":15,"stealth":true}}"#)
        XCTAssertEqual(armor.item?.armor, ChatStatblockSpec.Armor(ac: "18", strength: "Str 15", stealth: "Disadvantage"))
    }

    func testStatblockNeedsAName() {
        XCTAssertEqual(error(ChatStatblockSpec.self, #"{"type":"creature","ac":12}"#), "A statblock needs a name.")
        XCTAssertEqual(error(ChatStatblockSpec.self, "not json"), "This statblock block isn't valid JSON.")
    }

    func testStatblockMarkdownFallbackCarriesTheBlock() throws {
        let creature = try parsed(ChatStatblockSpec.self, creatureJSON).markdownFallback
        for needle in ["### Umbral Lantern-Wight", "*Medium Undead, Neutral Evil*", "**AC** 14", "**Initiative** +2 (12)",
                       "**HP** 45 (6d8 + 18)", "| Save | +2 | +2 | +5 |", "**CR** 3 (XP 700; PB +2)", "#### Actions",
                       "***Grave Lantern.*** *Melee Attack Roll:* +5"] {
            XCTAssertTrue(creature.contains(needle), "missing \(needle) in\n\(creature)")
        }
        let spell = try parsed(ChatStatblockSpec.self, spellJSON).markdownFallback
        XCTAssertTrue(spell.contains("*Level 2 Evocation (Cleric, Wizard)* · Concentration"))
        XCTAssertTrue(spell.contains("**Casting Time:** Bonus Action"))
        XCTAssertTrue(spell.contains("***Using a Higher-Level Spell Slot.*** The damage increases"))
        let item = try parsed(ChatStatblockSpec.self, itemJSON).markdownFallback
        XCTAssertTrue(item.contains("**Properties:** Heavy, Reach, Two-Handed"))
        XCTAssertTrue(item.contains("**Mastery:** Graze"))
    }

    func testStatblockKnowledgePages() throws {
        let creature = try parsed(ChatStatblockSpec.self, creatureJSON).knowledgePage
        XCTAssertEqual(creature.title, "Umbral Lantern-Wight")
        XCTAssertEqual(creature.path, "NPCs/Umbral Lantern-Wight")
        XCTAssertNil(creature.template, "the create API would replace the body with the bare template")
        let body = try XCTUnwrap(creature.bodyMd)
        XCTAssertTrue(body.hasPrefix("# Umbral Lantern-Wight\n\n## Role\n\n## Motivation\n\n## Connections\n\n## Stat block\n\n```statblock\n"))
        XCTAssertTrue(body.contains("\"Grave Lantern\""))
        let doc = KnowledgeEditorDocument(markdown: body)
        XCTAssertEqual(doc.richBlockSegmentIndices.count, 1)
        if case .richBlock(.statblock(let roundTripped))? = doc.richBlockSegmentIndices.first.flatMap({ doc.richBlock(at: $0)?.payload }) {
            XCTAssertEqual(roundTripped.name, "Umbral Lantern-Wight")
            XCTAssertEqual(roundTripped.creature?.cr, "3")
        } else {
            XCTFail("saved statblock page must parse back into a richBlock segment in KnowledgeEditorDocument")
        }
        XCTAssertEqual(creature.properties?["type"], .string("NPC"))
        XCTAssertEqual(creature.properties?["cr"], .string("3"))

        XCTAssertEqual(try parsed(ChatStatblockSpec.self, spellJSON).knowledgePage.path, "Spells/Lantern of Hollow Light")
        XCTAssertEqual(try parsed(ChatStatblockSpec.self, itemJSON).knowledgePage.path, "Items/Moonlit Glaive")
        let custom = try parsed(ChatStatblockSpec.self, #"{"name":"Mara/Guild","path":"Campaign/NPCs/Mara"}"#)
        XCTAssertEqual(custom.knowledgePage.path, "Campaign/NPCs/Mara")
        XCTAssertEqual(try parsed(ChatStatblockSpec.self, #"{"name":"Mara/Guild"}"#).knowledgePath, "NPCs/Mara Guild")

        let folder = try parsed(ChatStatblockSpec.self, #"{"name":"Mara","path":"Campaign/NPCs/"}"#)
        XCTAssertEqual(folder.knowledgePath, "Campaign/NPCs/Mara", "a trailing slash names the folder")
        XCTAssertEqual(folder.knowledgePage.path, "Campaign/NPCs/Mara")
        XCTAssertEqual(folder.knowledgePage(at: "Campaign/NPCs/Mara 2").path, "Campaign/NPCs/Mara 2")
        XCTAssertEqual(try parsed(ChatStatblockSpec.self, #"{"name":"Mara","path":"Campaign/#1 [NPCs]/Mara"}"#).knowledgePath, "Campaign/1 NPCs/Mara")
    }

    // MARK: Rules

    func testAbilityModifiers() {
        let expected = [1: -5, 7: -2, 8: -1, 9: -1, 10: 0, 11: 0, 20: 5, 30: 10]
        for (score, mod) in expected {
            XCTAssertEqual(TabRules.modifier(score: score), mod, "score \(score)")
        }
        XCTAssertEqual(TabRules.signed(2), "+2")
        XCTAssertEqual(TabRules.signed(0), "+0")
        XCTAssertEqual(TabRules.signed(-1), "-1")
        XCTAssertEqual(TabRules.signed(Int.min), "\(Int.min)")
    }

    func testHugeNumbersAreClampedWhenParsed() throws {
        let creature = try XCTUnwrap(parsed(ChatStatblockSpec.self, #"""
        {"name":"Typo","initiative":9223372036854775807,"hp":9223372036854775807,"pb":-9223372036854775808,"abilities":{"str":-9223372036854775808,"dex":9223372036854775807},"saves":{"con":9223372036854775807},"skills":{"perception":-9223372036854775808}}
        """#).creature)
        XCTAssertEqual(creature.initiative, 99)
        XCTAssertEqual(creature.hp, 1_000_000)
        XCTAssertEqual(creature.pb, -99)
        XCTAssertEqual(creature.abilities[.str], 0)
        XCTAssertEqual(creature.abilities[.dex], 99)
        XCTAssertEqual(creature.saves[.con], 99)
        XCTAssertEqual(creature.skills, "Perception -99")
        XCTAssertTrue(try parsed(ChatStatblockSpec.self, #"{"name":"Typo","initiative":9223372036854775807}"#).markdownFallback.contains("+99 (109)"))
        let floaty = try XCTUnwrap(parsed(ChatStatblockSpec.self, #"{"name":"Typo","hp":1e300,"cr":1e300,"abilities":{"str":1e300}}"#).creature)
        XCTAssertEqual(floaty.cr, "1e+300", "a double past Int's range is kept as text, not converted")
        XCTAssertNil(floaty.experience)
        XCTAssertTrue(TabRules.scoreRange.contains(try XCTUnwrap(floaty.abilities[.str])))

        let fight = try parsed(ChatInitiativeSpec.self, #"""
        {"round":9223372036854775807,"combatants":[{"name":"Huge","initiative":9223372036854775807,"initiativeBonus":-9223372036854775808,"hp":9223372036854775807,"maxHp":-5,"ac":-9223372036854775808}]}
        """#)
        let c = fight.combatants[0]
        XCTAssertEqual([c.initiative, c.initiativeBonus, c.hp, c.maxHp, c.ac], [99, -99, 1_000_000, 1_000_000, 0])
        XCTAssertEqual(fight.round, 1_000_000)
        var state = TabInitiativeState(spec: fight)
        state.next(fight)
        XCTAssertEqual(state.round, 1_000_001)
    }

    func testProficiencyBonusAndXPFromCR() {
        let pb = ["0": 2, "1/8": 2, "1/4": 2, "1/2": 2, "4": 2, "5": 3, "8": 3, "9": 4, "12": 4, "13": 5, "16": 5,
                  "17": 6, "20": 6, "21": 7, "24": 7, "25": 8, "28": 8, "29": 9, "30": 9]
        for (cr, bonus) in pb {
            XCTAssertEqual(TabRules.proficiencyBonus(cr: cr), bonus, "CR \(cr)")
        }
        XCTAssertNil(TabRules.proficiencyBonus(cr: "31"))
        let xp = ["0": 10, "1/8": 25, "1/4": 50, "1/2": 100, "1": 200, "3": 700, "10": 5_900, "20": 25_000, "30": 155_000]
        for (cr, value) in xp {
            XCTAssertEqual(TabRules.experience(cr: cr), value, "CR \(cr)")
        }
        XCTAssertEqual(TabRules.crText(.double(0.25)), "1/4")
        XCTAssertEqual(TabRules.crText(.double(0.125)), "1/8")
        XCTAssertEqual(TabRules.crText(.int(5)), "5")
        XCTAssertEqual(TabRules.crText(.string("½")), "1/2")
        XCTAssertEqual(TabRules.crText(.string("3 (XP 700)")), "3")
    }

    // MARK: Dice

    func testDiceExpressionsParse() throws {
        let a = try XCTUnwrap(TabDiceExpression.parse("1d10 + 3"))
        XCTAssertEqual(a.terms, [TabDiceTerm(count: 1, sides: 10)])
        XCTAssertEqual(a.modifier, 3)
        XCTAssertEqual(a.notation, "1d10+3")
        XCTAssertEqual(TabDiceExpression.parse("2d6-1")?.notation, "2d6-1")
        XCTAssertEqual(TabDiceExpression.parse("2d6 − 1")?.notation, "2d6-1", "a typographic minus reads as minus")
        XCTAssertTrue(try XCTUnwrap(TabDiceExpression.parse("d20")).isD20Test)
        XCTAssertEqual(TabDiceExpression.parse("+5"), .d20(5), "a bare bonus is a d20 test")
        XCTAssertEqual(TabDiceExpression.parse("-1"), .d20(-1))
        XCTAssertEqual(TabDiceExpression.parse("2d6 + 1d4 - 1")?.notation, "2d6+1d4-1")
        XCTAssertNil(TabDiceExpression.parse("5"), "a bare number isn't a roll")
        XCTAssertNil(TabDiceExpression.parse("fireball"))
        XCTAssertNil(TabDiceExpression.parse("2d"))
        XCTAssertNil(TabDiceExpression.parse("1d20 1d6"))
        XCTAssertEqual(TabDiceExpression.parse("6d8 + 18")?.average, 45)
    }

    func testDiceRollWithAScriptedSource() throws {
        var dice = ScriptedDice([3])
        let hit = try XCTUnwrap(TabDiceExpression.parse("1d10 + 3")).roll(label: "Grave Lantern", using: &dice)
        XCTAssertEqual(hit.dice.map(\.value), [3])
        XCTAssertEqual(hit.total, 6)
        XCTAssertNil(hit.natural, "only d20 tests have a natural")

        var two = ScriptedDice([4, 6, 2])
        let sub = try XCTUnwrap(TabDiceExpression.parse("2d6 - 1d4 + 1")).roll(using: &two)
        XCTAssertEqual(sub.total, 4 + 6 - 2 + 1)

        var crit = ScriptedDice([20])
        let attack = TabDiceExpression.d20(5).roll(using: &crit)
        XCTAssertEqual(attack.total, 25)
        XCTAssertTrue(attack.isNatural20)
    }

    func testAdvantageAndDisadvantageKeepOneD20() {
        var dice = ScriptedDice([4, 17])
        let adv = TabDiceExpression.d20(5).roll(mode: .advantage, using: &dice)
        XCTAssertEqual(adv.mode, .advantage)
        XCTAssertEqual(adv.natural, 17)
        XCTAssertEqual(adv.total, 22)
        XCTAssertEqual(adv.dice.map(\.dropped), [true, false])

        dice = ScriptedDice([4, 17])
        let dis = TabDiceExpression.d20(5).roll(mode: .disadvantage, using: &dice)
        XCTAssertEqual(dis.natural, 4)
        XCTAssertEqual(dis.total, 9)

        dice = ScriptedDice([1, 1])
        let fumble = TabDiceExpression.d20(0).roll(mode: .advantage, using: &dice)
        XCTAssertTrue(fumble.isNatural1)

        dice = ScriptedDice([2, 5])
        let damage = TabDiceExpression.parse("2d6")!.roll(mode: .advantage, using: &dice)
        XCTAssertEqual(damage.mode, .normal, "advantage only applies to d20 tests")
        XCTAssertEqual(damage.total, 7)
    }

    func testRealDiceStayInRange() {
        var dice = TabSystemDice()
        for _ in 0..<200 {
            let r = TabDiceExpression.d20(0).roll(mode: .advantage, using: &dice)
            XCTAssertTrue((1...20).contains(r.total))
            XCTAssertEqual(r.natural, r.dice.filter { !$0.dropped }.first?.value)
        }
    }

    // MARK: Rollable text

    func testGraveLanternTextBecomesRollsWithItalicsIntact() throws {
        let text = try XCTUnwrap(try parsed(ChatStatblockSpec.self, creatureJSON).creature?.actions.last?.text)
        let segments = TabRollText.segments(text)
        XCTAssertEqual(segments, [
            .text("*Melee Attack Roll:* "),
            .roll(display: "+5", expression: .d20(5)),
            .text(", reach 5 ft. *Hit:* "),
            .roll(display: "8 (1d10 + 3)", expression: TabDiceExpression(terms: [TabDiceTerm(count: 1, sides: 10)], modifier: 3)),
            .text(" Necrotic damage."),
        ])
        let markdown = TabRollText.markdown(segments)
        XCTAssertEqual(markdown, "*Melee Attack Roll:* [+5](tabroll:1), reach 5 ft. *Hit:* [8 (1d10 + 3)](tabroll:3) Necrotic damage.")

        let attributed = try AttributedString(markdown: markdown, options: .init(interpretedSyntax: .inlineOnlyPreservingWhitespace))
        let italic = attributed.runs.filter { $0.inlinePresentationIntent?.contains(.emphasized) == true }
            .map { String(attributed[$0.range].characters) }
        XCTAssertEqual(italic, ["Melee Attack Roll:", "Hit:"])
        let links = attributed.runs.compactMap { $0.link }.compactMap(TabRollText.rollIndex)
        XCTAssertEqual(links, [1, 3])
    }

    func testOtherRollForms() {
        XCTAssertEqual(TabRollText.segments("**Attack Roll:** +7 and more"), [
            .text("**Attack Roll:** "), .roll(display: "+7", expression: .d20(7)), .text(" and more"),
        ])
        XCTAssertEqual(TabRollText.segments("+4 to hit, 2d6 fire"), [
            .roll(display: "+4", expression: .d20(4)), .text(" to hit, "),
            .roll(display: "2d6", expression: TabDiceExpression(terms: [TabDiceTerm(count: 2, sides: 6)])), .text(" fire"),
        ])
        XCTAssertEqual(TabRollText.segments("Make a DC 13 Constitution save."), [.text("Make a DC 13 Constitution save.")])
        XCTAssertEqual(TabRollText.markdown([.text("Make a DC 13 Constitution save.")]), "Make a **DC 13** Constitution save.")
        XCTAssertEqual(TabRollText.boldDCs("**DC 13** already"), "**DC 13** already")
        XCTAssertEqual(TabRollText.segments("Perception +4, Stealth +6", bareBonuses: true).filter {
            if case .roll = $0 { true } else { false }
        }.count, 2)
        XCTAssertEqual(TabRollText.segments("Perception +4"), [.text("Perception +4")], "bare bonuses roll only where asked")
        XCTAssertEqual(TabRollText.segments("reach 5 ft., damage"), [.text("reach 5 ft., damage")])
    }

    func testBareBonusRollsAreNamedByTheWordsBeforeThem() {
        let skills = TabRollText.segments("**Skills** Perception +4, Sleight of Hand +6; Stealth +4", bareBonuses: true)
        let names = skills.indices.compactMap { i -> String? in
            guard case .roll = skills[i] else { return nil }
            return TabRollText.leadIn(skills, before: i)
        }
        XCTAssertEqual(names, ["Perception", "Sleight of Hand", "Stealth"])
        XCTAssertNil(TabRollText.leadIn(TabRollText.segments("+4", bareBonuses: true), before: 0))
    }

    // MARK: initiative

    func testInitiativeExampleParses() throws {
        let spec = try parsed(ChatInitiativeSpec.self, initiativeJSON)
        XCTAssertEqual(spec.title, "Ambush at the ford")
        XCTAssertEqual(spec.round, 1)
        XCTAssertEqual(spec.combatants.map(\.name), ["Midnight", "Lantern-Wight", "Bandit Captain"])
        XCTAssertNil(spec.combatants[1].initiative)
        XCTAssertEqual(spec.combatants[1].initiativeBonus, 2)
        XCTAssertEqual(spec.combatants[2].conditions, ["Frightened"])
        XCTAssertEqual(spec.combatants[2].side, .enemy)
        XCTAssertEqual(spec.combatants[2].maxHp, 65)
        let md = spec.markdownFallback
        XCTAssertTrue(md.contains("**Round 1**"))
        XCTAssertTrue(md.contains("| 18 | Midnight | Party | 15 | 38/38 |"))
        XCTAssertTrue(md.contains("| +2 (roll) | Lantern-Wight |"))
        XCTAssertTrue(md.contains("Frightened"))
    }

    func testInitiativeOrderRollsOnceAndBreaksTies() throws {
        let spec = try parsed(ChatInitiativeSpec.self, initiativeJSON)
        var dice = ScriptedDice([10])
        var state = TabInitiativeState(spec: spec, dice: &dice)
        let order = state.order(spec)
        XCTAssertEqual(order.map(\.combatant.name), ["Midnight", "Lantern-Wight", "Bandit Captain"],
                       "12 ties 12; the higher bonus goes first")
        XCTAssertEqual(order[1].total, 12)
        XCTAssertEqual(order[1].roll, 10)
        XCTAssertNil(order[0].roll, "given initiatives aren't rolled")
        XCTAssertEqual(state.current, order[0].id)

        var again = ScriptedDice([1])
        state.reroll(spec, dice: &again)
        XCTAssertEqual(state.order(spec).map(\.combatant.name), ["Midnight", "Bandit Captain", "Lantern-Wight"])

        let twins = try parsed(ChatInitiativeSpec.self, #"{"combatants":[{"name":"Zed","initiative":10},{"name":"Ash","initiative":10},{"name":"Bo","initiative":10,"initiativeBonus":3}]}"#)
        var none = ScriptedDice([1])
        XCTAssertEqual(TabInitiativeState(spec: twins, dice: &none).order(twins).map(\.combatant.name), ["Bo", "Ash", "Zed"])
    }

    func testTurnsWrapIntoTheNextRoundAndSkipFallenEnemies() throws {
        let spec = try parsed(ChatInitiativeSpec.self, initiativeJSON)
        var dice = ScriptedDice([10])
        var state = TabInitiativeState(spec: spec, dice: &dice)
        let ids = state.order(spec).map(\.id)

        state.previous(spec)
        XCTAssertEqual(state.current, ids[0], "there's no turn before the first one")
        XCTAssertEqual(state.round, 1)

        state.next(spec)
        state.next(spec)
        XCTAssertEqual(state.current, ids[2])
        state.next(spec)
        XCTAssertEqual(state.current, ids[0])
        XCTAssertEqual(state.round, 2)
        state.previous(spec)
        XCTAssertEqual(state.current, ids[2])
        XCTAssertEqual(state.round, 1)
        state.next(spec)

        state.damage(ids[1], 100, spec: spec)
        state.next(spec)
        XCTAssertEqual(state.current, ids[2], "an enemy at 0 HP loses its turn")

        state.damage(ids[0], 100, spec: spec)
        state.next(spec)
        XCTAssertEqual(state.current, ids[0], "a party member at 0 HP still takes a turn")
        XCTAssertEqual(state.round, 3)

        state.reset(spec)
        XCTAssertEqual(state.round, 1)
        XCTAssertEqual(state.current, ids[0])
        XCTAssertEqual(state.hp[ids[1]], 45)
    }

    func testRerollMidRoundRestartsTheTurnsInTheSameRound() throws {
        let spec = try parsed(ChatInitiativeSpec.self, initiativeJSON)
        var dice = ScriptedDice([10])
        var state = TabInitiativeState(spec: spec, dice: &dice)
        state.next(spec)
        XCTAssertEqual(state.order(spec).first { $0.id == state.current }?.combatant.name, "Lantern-Wight")

        var low = ScriptedDice([1])
        state.reroll(spec, dice: &low)
        XCTAssertEqual(state.order(spec).first { $0.id == state.current }?.combatant.name, "Midnight", "the new order starts from its top")
        XCTAssertEqual(state.round, 1)
        state.next(spec)
        XCTAssertEqual(state.order(spec).first { $0.id == state.current }?.combatant.name, "Bandit Captain", "nobody's turn is skipped")
        XCTAssertEqual(state.round, 1)
    }

    func testTurnsNeverStartOrStepBackOntoADownedEnemy() throws {
        let spec = try parsed(ChatInitiativeSpec.self, #"{"combatants":[{"name":"Goblin","initiative":20,"hp":0,"maxHp":7,"side":"enemy"},{"name":"Midnight","initiative":10,"hp":38,"side":"party"}]}"#)
        let ids = spec.combatants.map(\.id)
        var dice = ScriptedDice([10])
        var state = TabInitiativeState(spec: spec, dice: &dice)
        XCTAssertEqual(state.current, ids[1], "a block whose top combatant starts down begins with the next")
        XCTAssertEqual(TabInitiativeState(spec: spec).current, ids[1])
        XCTAssertEqual(state.firstTurn(spec), ids[1])

        state.previous(spec)
        XCTAssertEqual(state.current, ids[1], "there's no live turn before it in round 1")
        XCTAssertEqual(state.round, 1)

        state.next(spec)
        XCTAssertEqual(state.current, ids[1])
        XCTAssertEqual(state.round, 2)
        state.previous(spec)
        XCTAssertEqual(state.current, ids[1])
        XCTAssertEqual(state.round, 1)

        state.next(spec)
        state.reset(spec)
        XCTAssertEqual(state.current, ids[1])
        XCTAssertEqual(state.round, 1)
    }

    func testHugeDamageAndHealingAmountsClamp() throws {
        let spec = try parsed(ChatInitiativeSpec.self, initiativeJSON)
        var dice = ScriptedDice([10])
        var state = TabInitiativeState(spec: spec, dice: &dice)
        let captain = spec.combatants[2].id

        state.heal(captain, Int.max, spec: spec)
        XCTAssertEqual(state.hp[captain], 65)
        state.damage(captain, Int.min, spec: spec)
        XCTAssertEqual(state.hp[captain], 0)
        state.heal(captain, Int.min, spec: spec)
        XCTAssertEqual(state.hp[captain], 65)
        state.damage(captain, Int.max, spec: spec)
        XCTAssertEqual(state.hp[captain], 0)

        let huge = try parsed(ChatInitiativeSpec.self, #"{"combatants":[{"name":"Tarrasque","initiative":1,"hp":9223372036854775807}]}"#)
        var big = TabInitiativeState(spec: huge)
        big.heal(huge.combatants[0].id, Int.max, spec: huge)
        XCTAssertEqual(big.hp[huge.combatants[0].id], 1_000_000)
    }

    func testDuplicateConditionsAndPropertiesAreDropped() throws {
        let spec = try parsed(ChatInitiativeSpec.self, #"{"combatants":[{"name":"Bandit","initiative":5,"conditions":["Prone","prone","Exhaustion 2","exhaustion 2"]}]}"#)
        XCTAssertEqual(spec.combatants[0].conditions, ["Prone", "Exhaustion 2"])
        var state = TabInitiativeState(spec: spec)
        state.reset(spec)
        XCTAssertEqual(state.conditions[spec.combatants[0].id], ["Prone", "Exhaustion 2"])

        let item = try parsed(ChatStatblockSpec.self, #"{"type":"item","name":"Dagger","weapon":{"properties":["Light","light","Finesse"]}}"#)
        XCTAssertEqual(item.item?.weapon?.properties, ["Light", "Finesse"])
    }

    func testHitPointsClampAndConditionsToggle() throws {
        let spec = try parsed(ChatInitiativeSpec.self, initiativeJSON)
        var dice = ScriptedDice([10])
        var state = TabInitiativeState(spec: spec, dice: &dice)
        let captain = spec.combatants[2].id

        state.heal(captain, 100, spec: spec)
        XCTAssertEqual(state.hp[captain], 65, "healing stops at max HP")
        state.damage(captain, 70, spec: spec)
        XCTAssertEqual(state.hp[captain], 0, "damage stops at 0")
        XCTAssertTrue(state.order(spec).first { $0.id == captain }?.isDown == true)
        state.heal(captain, 5, spec: spec)
        XCTAssertEqual(state.hp[captain], 5)

        state.addCondition(captain, "prone")
        state.addCondition(captain, "Prone")
        XCTAssertEqual(state.conditions[captain], ["Frightened", "Prone"])
        state.removeCondition(captain, "Frightened")
        XCTAssertEqual(state.order(spec).first { $0.id == captain }?.conditions, ["Prone"])
        XCTAssertEqual(TabRules.conditions.count, 15)

        let coded = try XCTUnwrap(TabStateCoding.encode(state))
        XCTAssertEqual(TabStateCoding.decode(coded, as: TabInitiativeState.self), state)
    }

    func testInitiativeErrors() {
        XCTAssertEqual(error(ChatInitiativeSpec.self, #"{"round":2}"#), "An initiative block needs at least one combatant.")
        XCTAssertEqual(error(ChatInitiativeSpec.self, #"{"combatants":[{"initiative":3}]}"#), "Every initiative combatant needs a name.")
    }

    func testInitiativeRollsTwoD20sWithAdvantageOrDisadvantage() throws {
        let spec = try parsed(ChatInitiativeSpec.self, #"{"combatants":[{"name":"Kelemvor","initiativeBonus":3,"advantage":true},{"name":"Sneak","initiativeBonus":1,"disadvantage":true},{"name":"Both","advantage":true,"disadvantage":true},{"name":"Fixed","initiative":15,"advantage":true}]}"#)
        XCTAssertEqual(spec.combatants.map(\.initiativeMode), [.advantage, .disadvantage, .normal, .advantage])

        // Kelemvor throws 4 and 17, Sneak 4 and 17, Both a single 9; Fixed isn't rolled.
        var dice = ScriptedDice([4, 17, 4, 17, 9])
        var state = TabInitiativeState(spec: spec, dice: &dice)
        var byName = Dictionary(uniqueKeysWithValues: state.order(spec).map { ($0.combatant.name, $0) })
        XCTAssertEqual(byName["Kelemvor"]?.roll, 17)
        XCTAssertEqual(byName["Kelemvor"]?.setAside, 4)
        XCTAssertEqual(byName["Kelemvor"]?.total, 20)
        XCTAssertEqual(byName["Kelemvor"]?.rollSummary, "Rolled 17 and 4 with Advantage, kept 17; +3 bonus")
        XCTAssertEqual(byName["Sneak"]?.total, 5)
        XCTAssertEqual(byName["Sneak"]?.rollSummary, "Rolled 4 and 17 with Disadvantage, kept 4; +1 bonus")
        XCTAssertEqual(byName["Both"]?.rollSummary, "Rolled 9 on the d20; +0 bonus", "Advantage and Disadvantage cancel")
        XCTAssertNil(byName["Fixed"]?.rollSummary)
        XCTAssertEqual(state.order(spec).map(\.combatant.name), ["Kelemvor", "Fixed", "Both", "Sneak"])

        var reroll = ScriptedDice([18, 2, 2, 18, 11])
        state.reroll(spec, dice: &reroll)
        byName = Dictionary(uniqueKeysWithValues: state.order(spec).map { ($0.combatant.name, $0) })
        XCTAssertEqual([byName["Kelemvor"]?.roll, byName["Sneak"]?.roll, byName["Both"]?.roll], [18, 2, 11])

        let md = spec.markdownFallback
        XCTAssertTrue(md.contains("| +3 (roll with Advantage) | Kelemvor |"))
        XCTAssertTrue(md.contains("| +1 (roll with Disadvantage) | Sneak |"))
        XCTAssertTrue(md.contains("| +0 (roll) | Both |"))
    }

    func testCombatantsJoinAndLeaveMidFightWithoutMovingTheTurn() throws {
        let spec = try parsed(ChatInitiativeSpec.self, initiativeJSON)
        var dice = ScriptedDice([10])
        var state = TabInitiativeState(spec: spec, dice: &dice)
        state.next(spec)
        let wight = try XCTUnwrap(state.current)

        // 13 + 2 puts the first summon above the wight, whose turn it is; the second, at a fixed 5, below.
        var summon = ScriptedDice([13])
        let high = try XCTUnwrap(state.add(TabNewCombatant(name: " Bonebound ", bonus: 2, hp: 22, ac: 13), spec: spec, dice: &summon))
        let low = try XCTUnwrap(state.add(TabNewCombatant(name: "Bonebound", initiative: 5), spec: spec, dice: &summon))
        XCTAssertNil(state.add(TabNewCombatant(name: "  "), spec: spec, dice: &summon), "a blank name adds nobody")
        XCTAssertNotEqual(high, low)
        XCTAssertEqual(state.current, wight, "adding someone doesn't move the turn")
        let order = state.order(spec)
        XCTAssertEqual(order.map(\.combatant.name), ["Midnight", "Bonebound", "Lantern-Wight", "Bandit Captain", "Bonebound"])
        XCTAssertEqual(order.map(\.isAdded), [false, true, false, false, true])
        XCTAssertEqual(order[1].total, 15)
        XCTAssertEqual(order[1].hp, 22)
        XCTAssertEqual(order[1].combatant.ac, 13)
        XCTAssertEqual(order[1].combatant.side, .enemy)

        state.next(spec)
        state.next(spec)
        XCTAssertEqual(state.current, low, "a newcomer below the turn acts this round")
        XCTAssertEqual(state.round, 1)
        state.next(spec)
        state.next(spec)
        XCTAssertEqual(state.current, high, "one above it waits for the next round")
        XCTAssertEqual(state.round, 2)

        state.damage(high, 30, spec: spec)
        XCTAssertEqual(state.hp[high], 0)
        state.heal(high, 100, spec: spec)
        XCTAssertEqual(state.hp[high], 22, "healing stops at the hit points it joined with")

        state.remove(high, spec: spec)
        XCTAssertEqual(state.order(spec).first { $0.id == state.current }?.combatant.name, "Lantern-Wight", "removing whoever's turn it is passes the turn on")
        XCTAssertEqual(state.round, 2)
        XCTAssertNil(state.hp[high])
        state.remove(spec.combatants[0].id, spec: spec)
        XCTAssertEqual(state.order(spec).count, 4, "the block's own combatants can't be removed")

        let coded = try XCTUnwrap(TabStateCoding.encode(state))
        XCTAssertEqual(TabStateCoding.decode(coded, as: TabInitiativeState.self), state)

        state.reset(spec)
        XCTAssertTrue(state.added.isEmpty)
        XCTAssertEqual(state.order(spec).map(\.combatant.name), ["Midnight", "Lantern-Wight", "Bandit Captain"])
    }

    func testAddedCombatantsRollWithAdvantageAndNumberOnFromTheBlock() throws {
        let spec = try parsed(ChatInitiativeSpec.self, initiativeJSON)
        var dice = ScriptedDice([10])
        var state = TabInitiativeState(spec: spec, dice: &dice)
        var stalker = ScriptedDice([3, 16])
        let id = try XCTUnwrap(state.add(TabNewCombatant(name: "Invisible Stalker", bonus: 4, mode: .advantage, hp: 1_000_000_000, ac: 500), spec: spec, dice: &stalker))
        XCTAssertEqual(id, "c3")
        let entry = try XCTUnwrap(state.order(spec).first { $0.id == id })
        XCTAssertEqual(entry.total, 20)
        XCTAssertEqual(entry.setAside, 3)
        XCTAssertEqual(entry.hp, 1_000_000, "hit points clamp like a block's")
        XCTAssertEqual(entry.combatant.ac, 99)

        state.remove(id, spec: spec)
        var next = ScriptedDice([5])
        XCTAssertEqual(state.add(TabNewCombatant(name: "Imp"), spec: spec, dice: &next), "c3", "a removed id is free again")
    }

    // MARK: handout

    func testHandoutExampleParses() throws {
        let spec = try parsed(ChatHandoutSpec.self, handoutJSON)
        XCTAssertEqual(spec.title, "Courier's letter")
        XCTAssertEqual(spec.style, .letter)
        XCTAssertEqual(spec.heading, "To the Warden of the Ford")
        XCTAssertEqual(spec.signature, "— V.")
        XCTAssertTrue(spec.body.contains("\n\nSend no one after dark."))
        XCTAssertEqual(TabMarkdownBlock.parse(spec.body).count, 2)
        XCTAssertTrue(spec.markdownFallback.contains("> **To the Warden of the Ford**"))
        XCTAssertTrue(spec.markdownFallback.contains("> Send no one after dark."))
        XCTAssertTrue(spec.markdownFallback.contains("> *— V.*"))
        XCTAssertTrue(spec.plainText.hasPrefix("To the Warden of the Ford\n\nThe lanterns went out"))

        XCTAssertEqual(try parsed(ChatHandoutSpec.self, #"{"body":"Hi","style":"hologram"}"#).style, .parchment)
        XCTAssertEqual(try parsed(ChatHandoutSpec.self, #"{"body":"Wanted","style":"wanted","reward":500}"#).reward, "500")
        XCTAssertEqual(error(ChatHandoutSpec.self, #"{"style":"letter","heading":"Hi"}"#), "A handout needs a body.")
    }

    func testMarkdownBlocks() {
        XCTAssertEqual(TabMarkdownBlock.parse("# Notice\nLine one\nline two\n\n- a\n- b\n> said\n> twice\n---\nEnd"), [
            .heading(level: 1, text: "Notice"), .paragraph("Line one\nline two"), .bullet("a"), .bullet("b"),
            .quote("said\ntwice"), .rule, .paragraph("End"),
        ])
    }

    // MARK: scene

    func testSceneExampleParses() throws {
        let spec = try parsed(ChatSceneSpec.self, sceneJSON)
        XCTAssertEqual(spec.title, "The ford at dusk")
        XCTAssertEqual(spec.setting, "Rain on the river stones; one lantern still burning.")
        XCTAssertEqual(spec.beats.map(\.type), [.narration, .dialogue, .action, .aside])
        XCTAssertEqual(spec.beats[1].speaker, "Midnight")
        XCTAssertEqual(spec.beats[1].direction, "quietly")
        let md = spec.markdownFallback
        XCTAssertTrue(md.contains("**Midnight** *(quietly)*: “That lantern wasn't lit when we crossed.”"))
        XCTAssertTrue(md.contains("> **Table talk:** Roll Perception when you're ready."))
        XCTAssertTrue(spec.plainText.contains("Midnight (quietly): “That lantern wasn't lit when we crossed.”"))
    }

    func testDialogueWithoutASpeakerIsNarration() throws {
        let spec = try parsed(ChatSceneSpec.self, #"{"beats":[{"type":"dialogue","text":"Who's there?","direction":"loudly"},{"type":"monologue","text":"Odd"},{"type":"action"}]}"#)
        XCTAssertEqual(spec.beats, [ChatSceneSpec.Beat(type: .narration, text: "Who's there?"), ChatSceneSpec.Beat(type: .narration, text: "Odd")])
        XCTAssertEqual(error(ChatSceneSpec.self, #"{"beats":[]}"#), "A scene needs at least one beat with text.")
        XCTAssertEqual(error(ChatSceneSpec.self, "\n  \n"), "A scene needs at least one beat with text.")
    }

    func testSceneRawTextReadsEveryLineForm() throws {
        let raw = """
        Setting: Rain on the river stones.
        The water is louder than it should be.

        Midnight: That lantern wasn't lit when we crossed.
        Bandit Captain (softly): "Stay back, all of you."
        **Guard 2:** Halt!
        *She draws her blade.*
        _The lantern gutters._
        ((Roll Perception when you're ready.))
        OOC: back in five
        > Snacks are here
        **Bold narration** with a colon: still narration
        A long sentence that happens to contain: a colon.
        At 3:00 the bell rang.
        By 9:30 the ford was empty.
        """
        let spec = try parsed(ChatSceneSpec.self, raw)
        XCTAssertEqual(spec.setting, "Rain on the river stones.")
        XCTAssertEqual(spec.beats, [
            .init(type: .narration, text: "The water is louder than it should be."),
            .init(type: .dialogue, text: "That lantern wasn't lit when we crossed.", speaker: "Midnight"),
            .init(type: .dialogue, text: "Stay back, all of you.", speaker: "Bandit Captain", direction: "softly"),
            .init(type: .dialogue, text: "Halt!", speaker: "Guard 2"),
            .init(type: .action, text: "She draws her blade."),
            .init(type: .action, text: "The lantern gutters."),
            .init(type: .aside, text: "Roll Perception when you're ready."),
            .init(type: .aside, text: "back in five"),
            .init(type: .aside, text: "Snacks are here"),
            .init(type: .narration, text: "**Bold narration** with a colon: still narration"),
            .init(type: .narration, text: "A long sentence that happens to contain: a colon."),
            .init(type: .narration, text: "At 3:00 the bell rang."),
            .init(type: .narration, text: "By 9:30 the ford was empty."),
        ])
    }

    func testSpeakerColorsAreStable() {
        let a = TabScene.colorIndex(for: "Midnight", count: 8)
        XCTAssertEqual(a, TabScene.colorIndex(for: "midnight", count: 8))
        XCTAssertTrue((0..<8).contains(a))
        XCTAssertEqual(TabScene.colorIndex(for: "x", count: 0), 0)
    }

    // MARK: Dispatch

    func testEveryPlaybookExampleParsesThroughTheDispatcher() {
        let examples: [(ChatRichBlockKind, String)] = [
            (.statblock, creatureJSON), (.statblock, spellJSON), (.statblock, itemJSON),
            (.initiative, initiativeJSON), (.handout, handoutJSON), (.scene, sceneJSON),
            (.scene, "Midnight: Over here.\n*She waves.*"),
        ]
        for (kind, source) in examples {
            switch ChatRichBlock.parse(kind: kind, source: source) {
            case .success(let block):
                XCTAssertEqual(block.kind, kind)
                XCTAssertFalse(block.markdownFallback.isEmpty)
            case .failure(let e):
                XCTFail("\(kind.rawValue): \(e.message)")
            }
        }
    }
}

/// Dice that land on the faces given, in order, wrapping around.
private struct ScriptedDice: TabDieSource {
    var faces: [Int]
    var next = 0

    init(_ faces: [Int]) { self.faces = faces }

    mutating func roll(sides: Int) -> Int {
        defer { next += 1 }
        return faces[next % faces.count]
    }
}
