import Foundation
import VesperClient

// MARK: - Tabletop rules
//
// The pure D&D 2024 arithmetic, dice and turn logic behind the tabletop cards, kept out of the
// views so it can be tested without drawing anything.

/// The six abilities, in stat block order.
public enum TabAbility: String, CaseIterable, Sendable, Codable, Hashable {
    case str, dex, con, int, wis, cha

    /// The column header: "STR".
    public var label: String { rawValue.uppercased() }

    public var name: String {
        switch self {
        case .str: "Strength"
        case .dex: "Dexterity"
        case .con: "Constitution"
        case .int: "Intelligence"
        case .wis: "Wisdom"
        case .cha: "Charisma"
        }
    }
}

public enum TabRules {
    /// An ability score's modifier: floor((score − 10) / 2).
    public static func modifier(score: Int) -> Int {
        Int(ccChatTabModifier(score: Int64(score)))
    }

    /// A modifier as a stat block prints it: "+2", "-1", "+0".
    public static func signed(_ n: Int) -> String {
        ccChatTabSigned(n: Int64(n))
    }

    // MARK: Limits

    /// The ranges numbers from a block are clamped to when parsed, so the card's arithmetic on them
    /// (modifiers, 10 + initiative, healing) can't overflow on a persona's typo or a hostile block.
    /// The Rust parser (`rich_blocks/tabletop/rules.rs`) clamps to the same; the tracker uses
    /// them for what the card adds itself.
    public static let scoreRange = 0...99
    public static let bonusRange = -99...99
    public static let armorClassRange = 0...99
    public static let hitPointRange = 0...1_000_000

    /// `n` pulled into `range`.
    public static func clamp(_ n: Int, to range: ClosedRange<Int>) -> Int {
        min(max(n, range.lowerBound), range.upperBound)
    }

    /// A Challenge Rating's value: "1/2" → 0.5, "3" → 3.
    public static func crValue(_ cr: String) -> Double? {
        ccChatTabCrValue(cr: cr)
    }

    /// The Proficiency Bonus a Challenge Rating implies, nil for one outside 0–30.
    public static func proficiencyBonus(cr: String) -> Int? {
        ccChatTabProficiencyBonus(cr: cr).map(Int.init)
    }

    /// The XP a Challenge Rating is worth, nil for one not on the table.
    public static func experience(cr: String) -> Int? {
        ccChatTabExperience(cr: cr).map(Int.init)
    }

    /// The leading signed whole number of text like "+5", "-1", "+2 (12)" or "45 (6d8 + 18)".
    public static func leadingInt(_ text: String) -> Int? {
        ccChatTabLeadingInt(text: text).map(Int.init)
    }

    /// Typographic minus and en dash read as "-", as printed stat blocks use them.
    public static func normalizeMinus(_ text: String) -> String {
        ccChatTabNormalizeMinus(text: text)
    }

    // MARK: Weapons

    /// The eight 2024 weapon mastery properties with a short paraphrase of each.
    public static let masteries: [String: String] = [
        "Cleave": "Hit a creature with a melee attack: make one more attack against a second creature within 5 feet of it. Once per turn; the extra hit adds no ability modifier unless it's negative.",
        "Graze": "Miss with an attack: the target still takes damage equal to the attack's ability modifier.",
        "Nick": "The extra attack from the Light property is part of the Attack action instead of a Bonus Action. Once per turn.",
        "Push": "Hit: push a Large or smaller creature up to 10 feet straight away from you.",
        "Sap": "Hit: the target has Disadvantage on its next attack roll before your next turn starts.",
        "Slow": "Hit and deal damage: the target's Speed drops by 10 feet until your next turn starts. Doesn't stack.",
        "Topple": "Hit: the target makes a Constitution save (DC 8 + the attack's ability modifier + your Proficiency Bonus) or falls Prone.",
        "Vex": "Hit and deal damage: you have Advantage on your next attack roll against that creature before your next turn ends.",
    ]

    /// Short paraphrases of the weapon properties, keyed by their first word.
    public static let weaponProperties: [String: String] = [
        "Ammunition": "Needs ammunition to make a ranged attack; you can recover half of what you spent after a fight.",
        "Finesse": "Use Strength or Dexterity for the attack and damage rolls.",
        "Heavy": "Disadvantage on attacks if your Strength (melee) or Dexterity (ranged) is below 13.",
        "Light": "After attacking with it, you can make one extra attack with a different Light weapon as a Bonus Action; that attack adds no ability modifier to its damage unless the modifier is negative.",
        "Loading": "Fires only one piece of ammunition per action, bonus action or reaction.",
        "Range": "Ranged attacks: normal range, then long range at Disadvantage.",
        "Reach": "Adds 5 feet to your reach when you attack with it.",
        "Thrown": "Throw it to make a ranged attack, using the same ability as a melee attack.",
        "Two-Handed": "Needs two hands to attack with.",
        "Versatile": "Can be used one- or two-handed; two-handed uses the larger damage die.",
    ]

    /// The tooltip for a property chip like "Versatile (1d10)" or "Thrown (Range 20/60)".
    public static func weaponPropertyHelp(_ property: String) -> String? {
        ccChatTabWeaponPropertyHelp(property: property)
    }

    /// The mastery's canonical name and paraphrase, nil for an unknown one.
    public static func mastery(_ name: String) -> (name: String, help: String)? {
        ccChatTabMastery(name: name).map { ($0.name, $0.help) }
    }

    // MARK: Conditions

    /// The 2024 conditions, in the rules' order.
    public static let conditions = [
        "Blinded", "Charmed", "Deafened", "Exhaustion", "Frightened", "Grappled", "Incapacitated", "Invisible",
        "Paralyzed", "Petrified", "Poisoned", "Prone", "Restrained", "Stunned", "Unconscious",
    ]

    /// A condition in its canonical spelling, or the text as written for anything else ("Exhaustion 2").
    public static func condition(_ name: String) -> String {
        ccChatTabCondition(name: name)
    }
}

// MARK: - Dice

/// Where dice get their faces, so tests can script rolls.
public protocol TabDieSource {
    /// A face from 1 through `sides`.
    mutating func roll(sides: Int) -> Int
}

/// The system's random number generator.
public struct TabSystemDice: TabDieSource {
    public init() {}
    public mutating func roll(sides: Int) -> Int { Int.random(in: 1...max(1, sides)) }
}

public enum TabRollMode: String, Sendable, Codable, Hashable {
    case normal, advantage, disadvantage
}

/// One group of dice in an expression: "2d6", or "-1d4" subtracted.
public struct TabDiceTerm: Sendable, Equatable, Hashable, Codable {
    public var count: Int
    public var sides: Int
    public var negative: Bool

    public init(count: Int, sides: Int, negative: Bool = false) {
        self.count = count
        self.sides = sides
        self.negative = negative
    }
}

/// A dice expression: "1d10 + 3", "2d6-1", "d20", or a bare bonus "+5" (a d20 test, 1d20+5).
public struct TabDiceExpression: Sendable, Equatable, Hashable, Codable {
    public var terms: [TabDiceTerm]
    public var modifier: Int

    public init(terms: [TabDiceTerm], modifier: Int = 0) {
        self.terms = terms
        self.modifier = modifier
    }

    /// A d20 test with this bonus.
    public static func d20(_ bonus: Int) -> TabDiceExpression {
        TabDiceExpression(terms: [TabDiceTerm(count: 1, sides: 20)], modifier: bonus)
    }

    fileprivate var rust: CcChatTabDiceExpression {
        CcChatTabDiceExpression(
            terms: terms.map { CcChatTabDiceTerm(count: Int64($0.count), sides: Int64($0.sides), negative: $0.negative) },
            modifier: Int64(modifier)
        )
    }

    fileprivate init(_ rust: CcChatTabDiceExpression) {
        self.terms = rust.terms.map { TabDiceTerm(count: Int($0.count), sides: Int($0.sides), negative: $0.negative) }
        self.modifier = Int(rust.modifier)
    }

    public static func parse(_ raw: String) -> TabDiceExpression? {
        ccChatTabParseDice(raw: raw).map(TabDiceExpression.init)
    }

    /// Whether this is a single d20 test, the only roll Advantage and Disadvantage apply to.
    public var isD20Test: Bool {
        terms == [TabDiceTerm(count: 1, sides: 20)]
    }

    /// Compact notation: "1d10+3", "1d20-1".
    public var notation: String {
        ccChatTabDiceNotation(expr: rust)
    }

    /// The average result, rounded down as stat blocks print it.
    public var average: Int {
        Int(ccChatTabDiceAverage(expr: rust))
    }

    /// Rolls the expression. Advantage and Disadvantage roll a d20 test twice and keep one.
    public func roll<S: TabDieSource>(mode: TabRollMode = .normal, label: String? = nil, using source: inout S) -> TabRollResult {
        let mode = isD20Test ? mode : .normal
        var dice: [TabDieRoll] = []
        var natural: Int?
        if mode != .normal {
            let a = source.roll(sides: 20)
            let b = source.roll(sides: 20)
            let keepFirst = mode == .advantage ? a >= b : a <= b
            dice = [
                TabDieRoll(sides: 20, value: a, dropped: !keepFirst),
                TabDieRoll(sides: 20, value: b, dropped: keepFirst),
            ]
            natural = keepFirst ? a : b
        } else {
            for term in terms {
                for _ in 0..<term.count {
                    dice.append(TabDieRoll(sides: term.sides, value: source.roll(sides: term.sides), negative: term.negative))
                }
            }
            if isD20Test { natural = dice.first?.value }
        }
        let sum = dice.filter { !$0.dropped }.reduce(0) { $0 + ($1.negative ? -$1.value : $1.value) }
        return TabRollResult(label: label, notation: notation, mode: mode, dice: dice, modifier: modifier, total: sum + modifier, natural: natural)
    }
}

/// One die thrown in a roll.
public struct TabDieRoll: Sendable, Equatable, Hashable, Codable {
    public var sides: Int
    public var value: Int
    /// The lower (or higher) d20 that Advantage (or Disadvantage) set aside.
    public var dropped: Bool
    public var negative: Bool

    public init(sides: Int, value: Int, dropped: Bool = false, negative: Bool = false) {
        self.sides = sides
        self.value = value
        self.dropped = dropped
        self.negative = negative
    }
}

/// A finished roll, as the card's recent-rolls strip shows it.
public struct TabRollResult: Sendable, Equatable, Hashable, Codable {
    public var label: String?
    public var notation: String
    public var mode: TabRollMode
    public var dice: [TabDieRoll]
    public var modifier: Int
    public var total: Int
    /// The kept d20 of a d20 test, for spotting a natural 20 or 1.
    public var natural: Int?

    public var isNatural20: Bool { natural == 20 }
    public var isNatural1: Bool { natural == 1 }
}

// MARK: - Rollable text

/// A run of stat block text: markdown to show as written, or a roll the person can click.
public enum TabRollSegment: Sendable, Equatable, Hashable {
    case text(String)
    case roll(display: String, expression: TabDiceExpression)
}

public enum TabRollText {
    /// The link scheme rolls use inside the markdown built by `markdown(_:)`.
    public static let linkScheme = "tabroll"

    /// Splits text into markdown and rolls.
    public static func segments(_ text: String, bareBonuses: Bool = false) -> [TabRollSegment] {
        ccChatTabRollSegments(text: text, bareBonuses: bareBonuses).map { seg in
            switch seg {
            case .text(let s): .text(s)
            case .roll(let display, let expr): .roll(display: display, expression: TabDiceExpression(expr))
            }
        }
    }

    /// The segments as one markdown string, each roll a `tabroll:<index>` link around its text as
    /// written and every "DC 13" in bold, so emphasis around and across rolls still renders.
    public static func markdown(_ segments: [TabRollSegment]) -> String {
        segments.enumerated().map { i, segment in
            switch segment {
            case .text(let s): boldDCs(s)
            case .roll(let display, _): "[\(display)](\(linkScheme):\(i))"
            }
        }.joined()
    }

    /// What names the roll at `index` on a line of bare bonuses: the words since the last comma,
    /// semicolon or bold label before it, so "**Skills** Perception +4, Stealth +6" names its rolls
    /// "Perception" and "Stealth" rather than both "Skills". Nil when nothing precedes it.
    public static func leadIn(_ segments: [TabRollSegment], before index: Int) -> String? {
        guard index > 0, segments.indices.contains(index), case .text(let prior) = segments[index - 1] else { return nil }
        let tail = prior.split(omittingEmptySubsequences: false) { ",;".contains($0) }.last ?? ""
        let words = (tail.components(separatedBy: "**").last ?? "").trimmingCharacters(in: .whitespaces.union(.punctuationCharacters))
        return words.isEmpty ? nil : words
    }

    /// The segment index a roll link points at.
    public static func rollIndex(_ url: URL) -> Int? {
        guard url.scheme == linkScheme else { return nil }
        return Int(url.absoluteString.dropFirst(linkScheme.count + 1))
    }

    /// "DC 13" in bold, unless emphasis already wraps it.
    public static func boldDCs(_ text: String) -> String {
        ccChatTabBoldDcs(text: text)
    }
}

// MARK: - Simple markdown blocks

/// A block of the small markdown subset handouts draw in their own type: they can't use the chat's
/// markdown view, whose colors follow the app theme and which doesn't render into an image.
public enum TabMarkdownBlock: Sendable, Equatable, Hashable {
    case heading(level: Int, text: String)
    case paragraph(String)
    case bullet(String)
    case quote(String)
    case rule

    public static func parse(_ markdown: String) -> [TabMarkdownBlock] {
        ccChatTabParseMarkdownBlocks(markdown: markdown).map { block in
            switch block {
            case .heading(let level, let text): .heading(level: Int(level), text: text)
            case .paragraph(let text): .paragraph(text)
            case .bullet(let text): .bullet(text)
            case .quote(let text): .quote(text)
            case .rule: .rule
            }
        }
    }
}

// MARK: - Interactive state coding

/// Converts card state to and from the `JSONValue` the rich block state store keeps.
public enum TabStateCoding {
    public static func encode<T: Encodable>(_ value: T) -> JSONValue? {
        guard let data = try? JSONEncoder().encode(value) else { return nil }
        return try? JSONDecoder().decode(JSONValue.self, from: data)
    }

    public static func decode<T: Decodable>(_ value: JSONValue?, as type: T.Type) -> T? {
        guard let value, let data = try? JSONEncoder().encode(value) else { return nil }
        return try? JSONDecoder().decode(type, from: data)
    }
}

// MARK: - Initiative tracker

/// One combatant in turn order.
public struct TabInitiativeEntry: Sendable, Equatable, Hashable {
    public var combatant: ChatInitiativeSpec.Combatant
    /// The initiative total, nil while a bonus-only combatant hasn't been rolled.
    public var total: Int?
    /// The d20 the card rolled, nil for an initiative the block gave.
    public var roll: Int?
    public var hp: Int?
    public var conditions: [String]
    /// The other d20 of a roll with Advantage or Disadvantage, the one not kept.
    public var setAside: Int? = nil
    /// Added on the card mid-fight rather than written in the block, so the person can remove it.
    public var isAdded = false

    public var id: String { combatant.id }
    public var isDown: Bool { hp == 0 }

    /// How the card got the initiative: "Rolled 14 and 7 with Advantage, kept 14; +3 bonus".
    /// Nil for an initiative the block gave.
    public var rollSummary: String? {
        guard let roll else { return nil }
        let bonus = "\(TabRules.signed(combatant.initiativeBonus ?? 0)) bonus"
        guard let setAside else { return "Rolled \(roll) on the d20; \(bonus)" }
        let mode = combatant.initiativeMode == .disadvantage ? "Disadvantage" : "Advantage"
        return "Rolled \(roll) and \(setAside) with \(mode), kept \(roll); \(bonus)"
    }
}

/// A combatant the person adds to a fight already under way, as the tracker's form fills it in.
public struct TabNewCombatant: Sendable, Equatable {
    public var name: String
    /// A total to place them at; nil rolls d20 + `bonus`.
    public var initiative: Int?
    public var bonus: Int
    public var mode: TabRollMode
    public var hp: Int?
    public var ac: Int?
    public var side: ChatInitiativeSpec.Side

    public init(
        name: String,
        initiative: Int? = nil,
        bonus: Int = 0,
        mode: TabRollMode = .normal,
        hp: Int? = nil,
        ac: Int? = nil,
        side: ChatInitiativeSpec.Side = .enemy
    ) {
        self.name = name
        self.initiative = initiative
        self.bonus = bonus
        self.mode = mode
        self.hp = hp
        self.ac = ac
        self.side = side
    }
}

/// The tracker's moving parts: rolled initiatives, hit points, conditions and whose turn it is.
/// Kept in the state store so they survive the row being recycled.
public struct TabInitiativeState: Sendable, Equatable, Hashable, Codable {
    /// The kept d20 rolled for each bonus-only combatant, by combatant id.
    public var rolls: [String: Int]
    /// The d20 each roll with Advantage or Disadvantage didn't keep, by combatant id.
    public var setAside: [String: Int]
    public var hp: [String: Int]
    public var conditions: [String: [String]]
    public var round: Int
    /// Whose turn it is, by combatant id; nil before the first turn is taken.
    public var current: String?
    /// Combatants added on the card after the block was written (summons, reinforcements), in the
    /// order they joined. Their indexes carry on after the block's own.
    public var added: [ChatInitiativeSpec.Combatant]

    /// The block as written, before anything is rolled: what a card draws until its rolls are stored.
    public init(spec: ChatInitiativeSpec) {
        rolls = [:]
        setAside = [:]
        hp = [:]
        conditions = [:]
        round = spec.round
        current = nil
        added = []
        reset(spec)
    }

    /// The block's starting state, rolling initiative for every combatant that gave only a bonus.
    public init<S: TabDieSource>(spec: ChatInitiativeSpec, dice: inout S) {
        self.init(spec: spec)
        reroll(spec, dice: &dice)
    }

    /// Everyone in the fight: the block's combatants, then those added on the card.
    public func combatants(_ spec: ChatInitiativeSpec) -> [ChatInitiativeSpec.Combatant] {
        spec.combatants + added
    }

    /// Combatants by initiative, highest first; ties go to the higher bonus, then by name.
    public func order(_ spec: ChatInitiativeSpec) -> [TabInitiativeEntry] {
        let addedIDs = Set(added.map(\.id))
        return Self.order(combatants(spec), rolls: rolls).map { entry in
            var e = entry
            e.setAside = e.roll == nil ? nil : setAside[e.id]
            e.isAdded = addedIDs.contains(e.id)
            e.hp = hp[e.id] ?? e.combatant.hp
            e.conditions = conditions[e.id] ?? e.combatant.conditions
            return e
        }
    }

    private static func order(_ combatants: [ChatInitiativeSpec.Combatant], rolls: [String: Int]) -> [TabInitiativeEntry] {
        let entries = combatants.map { c -> TabInitiativeEntry in
            let roll = c.initiative == nil ? rolls[c.id] : nil
            let total = c.initiative ?? roll.map { $0 + (c.initiativeBonus ?? 0) }
            return TabInitiativeEntry(combatant: c, total: total, roll: roll, hp: c.hp, conditions: c.conditions)
        }
        let byId = Dictionary(entries.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
        let sortedIds = ccChatTabSortInitiativeIds(entries: entries.map {
            CcChatTabInitiativeSortInput(
                id: $0.id,
                name: $0.combatant.name,
                index: Int64($0.combatant.index),
                total: $0.total.map(Int64.init),
                initiativeBonus: Int64($0.combatant.initiativeBonus ?? 0),
                isDown: $0.isDown,
                isEnemyOrNeutral: $0.combatant.side == .enemy || $0.combatant.side == .neutral
            )
        })
        return sortedIds.compactMap { byId[$0] }
    }

    /// Rolls (again) for every bonus-only combatant. The new order restarts the turns from its top
    /// in the same round: keeping the turn with whoever had it would skip or repeat others' turns
    /// once they move around it.
    public mutating func reroll<S: TabDieSource>(_ spec: ChatInitiativeSpec, dice: inout S) {
        for c in combatants(spec) where c.initiative == nil {
            roll(c, dice: &dice)
        }
        current = firstTurn(spec)
    }

    /// A d20 for `c`'s initiative, two with Advantage or Disadvantage.
    private mutating func roll<S: TabDieSource>(_ c: ChatInitiativeSpec.Combatant, dice: inout S) {
        let result = TabDiceExpression.d20(c.initiativeBonus ?? 0).roll(mode: c.initiativeMode, using: &dice)
        rolls[c.id] = result.natural
        setAside[c.id] = result.dice.first(where: \.dropped)?.value
    }

    /// Back to the block as written: its round, hit points and conditions, the first turn, and
    /// nobody added on the card. Rolls stay.
    public mutating func reset(_ spec: ChatInitiativeSpec) {
        for c in added {
            rolls[c.id] = nil
            setAside[c.id] = nil
        }
        added = []
        round = spec.round
        hp = [:]
        conditions = [:]
        for c in spec.combatants {
            if let h = c.hp { hp[c.id] = h }
            conditions[c.id] = c.conditions
        }
        current = firstTurn(spec)
    }

    /// Adds a combatant to the fight, rolling its initiative unless it comes with one, and returns
    /// its id (nil for a blank name). The turn stays where it is: a newcomer placed above the
    /// current turn acts next round, one below it acts when the order gets there.
    @discardableResult
    public mutating func add<S: TabDieSource>(_ new: TabNewCombatant, spec: ChatInitiativeSpec, dice: inout S) -> String? {
        let name = new.name.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !name.isEmpty else { return nil }
        let hitPoints = new.hp.map { TabRules.clamp($0, to: TabRules.hitPointRange) }
        let c = ChatInitiativeSpec.Combatant(
            index: (combatants(spec).map(\.index).max() ?? -1) + 1,
            name: name,
            initiative: new.initiative.map { TabRules.clamp($0, to: TabRules.bonusRange) },
            initiativeBonus: TabRules.clamp(new.bonus, to: TabRules.bonusRange),
            initiativeMode: new.mode,
            hp: hitPoints,
            maxHp: hitPoints,
            ac: new.ac.map { TabRules.clamp($0, to: TabRules.armorClassRange) },
            side: new.side,
            conditions: []
        )
        added.append(c)
        if let h = hitPoints { hp[c.id] = h }
        conditions[c.id] = []
        if c.initiative == nil { roll(c, dice: &dice) }
        if current == nil { current = firstTurn(spec) }
        return c.id
    }

    /// Takes out a combatant added on the card; the block's own can't be removed. If it was their
    /// turn, the turn passes on first.
    public mutating func remove(_ id: String, spec: ChatInitiativeSpec) {
        guard added.contains(where: { $0.id == id }) else { return }
        if current == id { next(spec) }
        added.removeAll { $0.id == id }
        rolls[id] = nil
        setAside[id] = nil
        hp[id] = nil
        conditions[id] = nil
        if current == id { current = firstTurn(spec) }
    }

    /// Who acts first: the top of the order, past enemies and neutrals already at 0 HP.
    public func firstTurn(_ spec: ChatInitiativeSpec) -> String? {
        let list = order(spec)
        return (list.first { !Self.skips($0) } ?? list.first)?.id
    }

    /// The index of the current turn in `order(spec)`.
    public func currentIndex(_ spec: ChatInitiativeSpec) -> Int? {
        order(spec).firstIndex { $0.id == current }
    }

    /// Passes the turn on, past enemies and neutrals at 0 HP (party members and allies at 0 still
    /// take their turn, for death saves), wrapping into the next round.
    public mutating func next(_ spec: ChatInitiativeSpec) {
        let list = order(spec)
        guard !list.isEmpty else { return }
        let res = ccChatTabInitiativeStepNext(
            ordered: list.map {
                CcChatTabInitiativeSortInput(
                    id: $0.id,
                    name: $0.combatant.name,
                    index: Int64($0.combatant.index),
                    total: $0.total.map(Int64.init),
                    initiativeBonus: Int64($0.combatant.initiativeBonus ?? 0),
                    isDown: $0.isDown,
                    isEnemyOrNeutral: $0.combatant.side == .enemy || $0.combatant.side == .neutral
                )
            },
            currentId: current,
            round: Int64(round)
        )
        current = res.currentId
        round = Int(res.round)
    }

    /// Takes the turn back, unwinding into the previous round (never before round 1). With no
    /// earlier turn that isn't skipped, the turn stays where it was.
    public mutating func previous(_ spec: ChatInitiativeSpec) {
        let list = order(spec)
        guard !list.isEmpty else { return }
        let res = ccChatTabInitiativeStepPrevious(
            ordered: list.map {
                CcChatTabInitiativeSortInput(
                    id: $0.id,
                    name: $0.combatant.name,
                    index: Int64($0.combatant.index),
                    total: $0.total.map(Int64.init),
                    initiativeBonus: Int64($0.combatant.initiativeBonus ?? 0),
                    isDown: $0.isDown,
                    isEnemyOrNeutral: $0.combatant.side == .enemy || $0.combatant.side == .neutral
                )
            },
            currentId: current,
            round: Int64(round)
        )
        current = res.currentId
        round = Int(res.round)
    }

    private static func skips(_ entry: TabInitiativeEntry) -> Bool {
        entry.isDown && (entry.combatant.side == .enemy || entry.combatant.side == .neutral)
    }

    /// Deals damage, never below 0. The sign of `amount` is ignored.
    public mutating func damage(_ id: String, _ amount: Int, spec: ChatInitiativeSpec) {
        adjust(id, -Self.magnitude(amount), spec: spec)
    }

    /// Restores hit points, never above the maximum. The sign of `amount` is ignored.
    public mutating func heal(_ id: String, _ amount: Int, spec: ChatInitiativeSpec) {
        adjust(id, Self.magnitude(amount), spec: spec)
    }

    /// A typed amount's size within the hit point range; clamping before `abs` keeps Int.min from
    /// trapping, and the cap keeps `now + delta` from overflowing.
    private static func magnitude(_ amount: Int) -> Int {
        let cap = TabRules.hitPointRange.upperBound
        return abs(TabRules.clamp(amount, to: -cap...cap))
    }

    private mutating func adjust(_ id: String, _ delta: Int, spec: ChatInitiativeSpec) {
        guard let c = combatants(spec).first(where: { $0.id == id }), let now = hp[id] ?? c.hp else { return }
        let top = c.maxHp ?? max(now, c.hp ?? now)
        hp[id] = min(top, max(0, now + delta))
    }

    public mutating func addCondition(_ id: String, _ condition: String) {
        var list = conditions[id] ?? []
        guard !list.contains(where: { $0.caseInsensitiveCompare(condition) == .orderedSame }) else { return }
        list.append(TabRules.condition(condition))
        conditions[id] = list
    }

    public mutating func removeCondition(_ id: String, _ condition: String) {
        conditions[id]?.removeAll { $0.caseInsensitiveCompare(condition) == .orderedSame }
    }
}

// MARK: - Scene speakers

public enum TabScene {
    /// A stable palette slot for a speaker, the same in every session (Swift's `hashValue` isn't).
    public static func colorIndex(for speaker: String, count: Int) -> Int {
        Int(ccChatTabSceneColorIndex(speaker: speaker, count: Int64(count)))
    }
}
