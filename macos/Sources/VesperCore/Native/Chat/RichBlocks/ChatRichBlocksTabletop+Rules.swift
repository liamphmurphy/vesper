import Foundation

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

    /// The ability a JSON key or a word names: "dex", "DEX", "Dexterity".
    public static func named(_ key: String) -> TabAbility? {
        let lower = key.trimmingCharacters(in: .whitespaces).lowercased()
        guard lower.count >= 3 else { return nil }
        return TabAbility(rawValue: String(lower.prefix(3)))
    }
}

public enum TabRules {
    /// An ability score's modifier: floor((score − 10) / 2).
    public static func modifier(score: Int) -> Int {
        Int((Double(score - 10) / 2).rounded(.down))
    }

    /// A modifier as a stat block prints it: "+2", "-1", "+0".
    public static func signed(_ n: Int) -> String {
        n < 0 ? "\(n)" : "+\(n)"
    }

    // MARK: Limits

    /// The ranges numbers from a block are clamped to when parsed, so the card's arithmetic on them
    /// (modifiers, 10 + initiative, healing) can't overflow on a persona's typo or a hostile block.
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
        let t = cr.trimmingCharacters(in: .whitespaces)
        let parts = t.split(separator: "/")
        if parts.count == 2, let a = Double(parts[0]), let b = Double(parts[1]), b > 0 { return a / b }
        return Double(t)
    }

    /// A Challenge Rating as a stat block writes it, from a number or text ("0.5", "½" → "1/2").
    public static func crText(_ value: JSONValue?) -> String? {
        let raw: String
        switch value {
        case .int(let n)?: raw = String(n)
        case .double(let d)?: raw = String(d)
        case .string(let s)?: raw = s.trimmingCharacters(in: .whitespaces)
        default: return nil
        }
        let lead = raw.split(whereSeparator: { $0 == " " || $0 == "(" }).first.map(String.init) ?? ""
        switch lead {
        case "": return nil
        case "⅛", "0.125": return "1/8"
        case "¼", "0.25": return "1/4"
        case "½", "0.5": return "1/2"
        default:
            if let d = Double(lead), d.rounded() == d, abs(d) < 1e15 { return String(Int(d)) }
            return lead
        }
    }

    /// The Proficiency Bonus a Challenge Rating implies, nil for one outside 0–30.
    public static func proficiencyBonus(cr: String) -> Int? {
        guard let v = crValue(cr), v >= 0, v <= 30 else { return nil }
        if v < 5 { return 2 }
        return (Int(v) - 1) / 4 + 2
    }

    /// The XP a Challenge Rating is worth, nil for one not on the table.
    public static func experience(cr: String) -> Int? {
        guard let v = crValue(cr) else { return nil }
        switch v {
        case 0.125: return 25
        case 0.25: return 50
        case 0.5: return 100
        default:
            guard v.rounded() == v, (0...30).contains(v), let row = xpTable[Int(v)] else { return nil }
            return row
        }
    }

    private static let xpTable: [Int: Int] = [
        0: 10, 1: 200, 2: 450, 3: 700, 4: 1_100, 5: 1_800, 6: 2_300, 7: 2_900, 8: 3_900, 9: 5_000,
        10: 5_900, 11: 7_200, 12: 8_400, 13: 10_000, 14: 11_500, 15: 13_000, 16: 15_000, 17: 18_000,
        18: 20_000, 19: 22_000, 20: 25_000, 21: 33_000, 22: 41_000, 23: 50_000, 24: 62_000,
        25: 75_000, 26: 90_000, 27: 105_000, 28: 120_000, 29: 135_000, 30: 155_000,
    ]

    /// The leading signed whole number of text like "+5", "-1", "+2 (12)" or "45 (6d8 + 18)".
    public static func leadingInt(_ text: String) -> Int? {
        let t = normalizeMinus(text).trimmingCharacters(in: .whitespaces)
        var digits = ""
        for (i, c) in t.enumerated() {
            if i == 0, c == "+" || c == "-" { digits.append(c); continue }
            if c.isASCII, c.isNumber { digits.append(c) } else { break }
        }
        return Int(digits.hasPrefix("+") ? String(digits.dropFirst()) : digits)
    }

    /// Typographic minus and en dash read as "-", as printed stat blocks use them.
    public static func normalizeMinus(_ text: String) -> String {
        text.replacingOccurrences(of: "−", with: "-").replacingOccurrences(of: "–", with: "-")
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
        let key = property.split(whereSeparator: { $0 == " " || $0 == "(" }).first.map(String.init) ?? property
        return weaponProperties.first { $0.key.caseInsensitiveCompare(key) == .orderedSame }?.value
    }

    /// The mastery's canonical name and paraphrase, nil for an unknown one.
    public static func mastery(_ name: String) -> (name: String, help: String)? {
        let t = name.trimmingCharacters(in: .whitespaces)
        return masteries.first { $0.key.caseInsensitiveCompare(t) == .orderedSame }.map { ($0.key, $0.value) }
    }

    // MARK: Conditions

    /// The 2024 conditions, in the rules' order.
    public static let conditions = [
        "Blinded", "Charmed", "Deafened", "Exhaustion", "Frightened", "Grappled", "Incapacitated", "Invisible",
        "Paralyzed", "Petrified", "Poisoned", "Prone", "Restrained", "Stunned", "Unconscious",
    ]

    /// A condition in its canonical spelling, or the text as written for anything else ("Exhaustion 2").
    public static func condition(_ name: String) -> String {
        let t = name.trimmingCharacters(in: .whitespaces)
        return conditions.first { $0.caseInsensitiveCompare(t) == .orderedSame } ?? t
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

    public static func parse(_ raw: String) -> TabDiceExpression? {
        let chars = Array(TabRules.normalizeMinus(raw).lowercased().filter { !$0.isWhitespace })
        guard !chars.isEmpty else { return nil }
        var terms: [TabDiceTerm] = []
        var modifier = 0
        var leadingSign = false
        var i = 0
        func digits() -> String {
            var s = ""
            while i < chars.count, chars[i].isASCII, chars[i].isNumber { s.append(chars[i]); i += 1 }
            return s
        }
        while i < chars.count {
            var negative = false
            if chars[i] == "+" || chars[i] == "-" {
                negative = chars[i] == "-"
                if i == 0 { leadingSign = true }
                i += 1
            } else if i > 0 {
                return nil
            }
            let count = digits()
            if i < chars.count, chars[i] == "d" {
                i += 1
                let sidesText: String
                if i < chars.count, chars[i] == "%" { sidesText = "100"; i += 1 } else { sidesText = digits() }
                guard let sides = Int(sidesText), (2...1000).contains(sides) else { return nil }
                let n = count.isEmpty ? 1 : Int(count) ?? 0
                guard (1...100).contains(n) else { return nil }
                terms.append(TabDiceTerm(count: n, sides: sides, negative: negative))
            } else {
                guard let n = Int(count), n <= 10_000 else { return nil }
                modifier += negative ? -n : n
            }
        }
        if terms.isEmpty {
            guard leadingSign else { return nil }
            return .d20(modifier)
        }
        return TabDiceExpression(terms: terms, modifier: modifier)
    }

    /// Whether this is a single d20 test, the only roll Advantage and Disadvantage apply to.
    public var isD20Test: Bool {
        terms == [TabDiceTerm(count: 1, sides: 20)]
    }

    /// Compact notation: "1d10+3", "1d20-1".
    public var notation: String {
        var out = ""
        for (i, t) in terms.enumerated() {
            if t.negative { out += "-" } else if i > 0 { out += "+" }
            out += "\(t.count)d\(t.sides)"
        }
        if modifier != 0 { out += TabRules.signed(modifier) }
        return out
    }

    /// The average result, rounded down as stat blocks print it.
    public var average: Int {
        let dice = terms.reduce(0.0) { $0 + Double($1.count) * Double($1.sides + 1) / 2 * ($1.negative ? -1 : 1) }
        return Int((dice + Double(modifier)).rounded(.down))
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

    private static let dice = #"\d*[dD](?:\d+|%)(?:\s*[+\-−–]\s*(?:\d*[dD]\d+|\d+)(?![\w]))*"#

    private static let rollRegex = try! NSRegularExpression(
        pattern: #"(?<avg>\d+\s*\(\s*(?<avgx>"# + dice + #")\s*\))"#
            + #"|(?<atkp>(?i:attack roll):[*_]*\s*)(?<atk>[+\-−–]\s?\d+)"#
            + #"|(?<hit>[+\-−–]\d+)(?=\s+to hit)"#
            + #"|(?<![\w+\-−–])(?<dice>"# + dice + ")"
    )

    private static let bonusRegex = try! NSRegularExpression(pattern: #"(?<![\w(])[+\-−–]\d+(?![\w)])"#)

    private static let dcRegex = try! NSRegularExpression(pattern: #"(?<![*\w])DC\s?\d+(?![*\w])"#)

    /// Splits text into markdown and rolls: "8 (1d10 + 3)" rolls 1d10+3 shown as written, a bonus
    /// after "Attack Roll:" (or before "to hit") rolls a d20 with it, and plain dice like "2d6"
    /// roll as they are. `bareBonuses` also makes every standalone "+4" a d20 test, for lines like
    /// Skills where each bonus is a check.
    public static func segments(_ text: String, bareBonuses: Bool = false) -> [TabRollSegment] {
        let ns = text as NSString
        var out: [TabRollSegment] = []
        var cursor = 0
        func appendText(_ upTo: Int) {
            guard upTo > cursor else { return }
            let chunk = ns.substring(with: NSRange(location: cursor, length: upTo - cursor))
            if case .text(let prior)? = out.last {
                out[out.count - 1] = .text(prior + chunk)
            } else {
                out.append(.text(chunk))
            }
        }
        func appendRoll(_ range: NSRange, _ expression: TabDiceExpression?) {
            guard let expression else { return }
            appendText(range.location)
            out.append(.roll(display: ns.substring(with: range), expression: expression))
            cursor = range.location + range.length
        }
        var matches: [(NSRange, TabDiceExpression?)] = []
        for m in rollRegex.matches(in: text, range: NSRange(location: 0, length: ns.length)) {
            if m.range(withName: "avg").location != NSNotFound {
                matches.append((m.range(withName: "avg"), TabDiceExpression.parse(ns.substring(with: m.range(withName: "avgx")))))
            } else if m.range(withName: "atk").location != NSNotFound {
                let r = m.range(withName: "atk")
                matches.append((r, TabDiceExpression.parse(ns.substring(with: r))))
            } else if m.range(withName: "hit").location != NSNotFound {
                let r = m.range(withName: "hit")
                matches.append((r, TabDiceExpression.parse(ns.substring(with: r))))
            } else if m.range(withName: "dice").location != NSNotFound {
                let r = m.range(withName: "dice")
                matches.append((r, TabDiceExpression.parse(ns.substring(with: r))))
            }
        }
        if bareBonuses {
            for m in bonusRegex.matches(in: text, range: NSRange(location: 0, length: ns.length))
            where !matches.contains(where: { NSIntersectionRange($0.0, m.range).length > 0 }) {
                matches.append((m.range, TabDiceExpression.parse(ns.substring(with: m.range))))
            }
            matches.sort { $0.0.location < $1.0.location }
        }
        for (range, expression) in matches {
            appendRoll(range, expression)
        }
        appendText(ns.length)
        return out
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
        dcRegex.stringByReplacingMatches(in: text, range: NSRange(location: 0, length: (text as NSString).length), withTemplate: "**$0**")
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
        var out: [TabMarkdownBlock] = []
        var paragraph: [String] = []
        func flush() {
            if !paragraph.isEmpty { out.append(.paragraph(paragraph.joined(separator: "\n"))) }
            paragraph = []
        }
        for rawLine in markdown.components(separatedBy: .newlines) {
            let line = rawLine.trimmingCharacters(in: .whitespaces)
            if line.isEmpty { flush(); continue }
            if line.hasPrefix("#") {
                let level = line.prefix { $0 == "#" }.count
                let rest = line.dropFirst(level)
                if level <= 6, rest.hasPrefix(" ") {
                    flush()
                    out.append(.heading(level: level, text: rest.trimmingCharacters(in: .whitespaces)))
                    continue
                }
            }
            if ["---", "***", "___"].contains(line) { flush(); out.append(.rule); continue }
            if line.hasPrefix("- ") || line.hasPrefix("* ") || line.hasPrefix("+ ") {
                flush()
                out.append(.bullet(String(line.dropFirst(2))))
                continue
            }
            if line.hasPrefix(">") {
                flush()
                let text = line.dropFirst().trimmingCharacters(in: .whitespaces)
                if case .quote(let prior)? = out.last {
                    out[out.count - 1] = .quote(prior + "\n" + text)
                } else {
                    out.append(.quote(text))
                }
                continue
            }
            paragraph.append(line)
        }
        flush()
        return out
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
        return entries.sorted { a, b in
            if a.total != b.total { return (a.total ?? .min) > (b.total ?? .min) }
            let ab = a.combatant.initiativeBonus ?? 0, bb = b.combatant.initiativeBonus ?? 0
            if ab != bb { return ab > bb }
            let byName = a.combatant.name.localizedCaseInsensitiveCompare(b.combatant.name)
            if byName != .orderedSame { return byName == .orderedAscending }
            return a.combatant.index < b.combatant.index
        }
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
        var i = currentIndex(spec) ?? -1
        for _ in 0..<list.count {
            i += 1
            if i >= list.count { i = 0; round += 1 }
            if !Self.skips(list[i]) { break }
        }
        current = list[i].id
    }

    /// Takes the turn back, unwinding into the previous round (never before round 1). With no
    /// earlier turn that isn't skipped, the turn stays where it was.
    public mutating func previous(_ spec: ChatInitiativeSpec) {
        let list = order(spec)
        guard !list.isEmpty else { return }
        let start = (index: currentIndex(spec) ?? 0, round: round)
        var i = start.index
        for _ in 0..<list.count {
            if i == 0 {
                guard round > 1 else { break }
                round -= 1
                i = list.count - 1
            } else {
                i -= 1
            }
            if !Self.skips(list[i]) { break }
        }
        if Self.skips(list[i]) { (i, round) = start }
        current = list[i].id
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
        guard count > 0 else { return 0 }
        var hash: UInt32 = 5381
        for byte in speaker.lowercased().utf8 { hash = (hash &* 33) &+ UInt32(byte) }
        return Int(hash % UInt32(count))
    }
}
