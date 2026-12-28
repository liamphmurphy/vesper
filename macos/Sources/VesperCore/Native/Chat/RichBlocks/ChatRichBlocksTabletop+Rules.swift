import Foundation
import VesperClient

// MARK: - Tabletop rules
//
// The pure D&D 2024 arithmetic, dice and turn logic behind the tabletop cards, kept out of the
// views so it can be tested without drawing anything.

/// Where dice get their faces, so tests can script rolls.
public protocol TabDieSource {
    /// A face from 1 through `sides`.
    mutating func roll(sides: Int) -> Int
}

public typealias TabRollMode = RbInitiativeRollMode

extension RbInitiativeRollMode: Codable {
    public init(from decoder: any Decoder) throws {
        let raw = try decoder.singleValueContainer().decode(String.self)
        guard let mode = rbInitiativeRollModeFromWire(raw: raw) else {
            throw DecodingError.dataCorrupted(.init(codingPath: decoder.codingPath, debugDescription: "Unknown RbInitiativeRollMode: \(raw)"))
        }
        self = mode
    }

    public func encode(to encoder: any Encoder) throws {
        var container = encoder.singleValueContainer()
        try container.encode(wireName())
    }
}

/// One group of dice in an expression: "2d6", or "-1d4" subtracted.
public typealias TabDiceTerm = CcChatTabDiceTerm

extension CcChatTabDiceTerm {
    public init(count: Int, sides: Int, negative: Bool = false) {
        self.init(count: Int64(count), sides: Int64(sides), negative: negative)
    }
}

/// A dice expression: "1d10 + 3", "2d6-1", "d20", or a bare bonus "+5" (a d20 test, 1d20+5).
public typealias TabDiceExpression = CcChatTabDiceExpression

extension CcChatTabDiceExpression {
    public init(terms: [TabDiceTerm], modifier: Int = 0) {
        self.init(terms: terms, modifier: Int64(modifier))
    }

    /// A d20 test with this bonus.
    public static func d20(_ bonus: Int) -> TabDiceExpression {
        TabDiceExpression(terms: [TabDiceTerm(count: 1, sides: 20)], modifier: bonus)
    }

    /// Whether this is a single d20 test, the only roll Advantage and Disadvantage apply to.
    public var isD20Test: Bool {
        terms == [TabDiceTerm(count: 1, sides: 20)]
    }

    /// Compact notation: "1d10+3", "1d20-1".
    public var notation: String {
        ccChatTabDiceNotation(expr: self)
    }

    /// The average result, rounded down as stat blocks print it.
    public var average: Int {
        Int(ccChatTabDiceAverage(expr: self))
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
                let sides = Int(term.sides)
                for _ in 0..<Int(term.count) {
                    dice.append(TabDieRoll(sides: sides, value: source.roll(sides: sides), negative: term.negative))
                }
            }
            if isD20Test { natural = dice.first?.value }
        }
        let mod = Int(modifier)
        let sum = dice.filter { !$0.dropped }.reduce(0) { $0 + ($1.negative ? -$1.value : $1.value) }
        return TabRollResult(label: label, notation: notation, mode: mode, dice: dice, modifier: mod, total: sum + mod, natural: natural)
    }
}

/// One die thrown in a roll.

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
}
