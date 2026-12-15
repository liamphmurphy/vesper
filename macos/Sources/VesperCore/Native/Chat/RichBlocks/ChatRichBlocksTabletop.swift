import Foundation
import VesperClient

// MARK: - Tabletop and story rich blocks
//
// statblock, initiative, handout and scene: the specs personas write for a D&D 2024 table or a
// story. The Rust core parses them (`rust/vesper-client/src/rich_blocks/tabletop`); the rules
// arithmetic, dice and turn logic the cards use live in ChatRichBlocksTabletop+Rules.swift.

// MARK: - statblock

/// A D&D 2024 creature, spell or magic item.
public typealias ChatStatblockSpec = RbStatblock

extension RbStatblock {
    public typealias Kind = RbStatblockKind
    public typealias Entry = RbStatblockEntry
    public typealias Creature = RbStatblockCreature
    public typealias Spell = RbStatblockSpell
    public typealias Weapon = RbStatblockWeapon
    public typealias Armor = RbStatblockArmor
    public typealias Item = RbStatblockItem

    // MARK: Knowledge

    /// The Knowledge page path: the block's own (a trailing "/" names the folder), else "NPCs/",
    /// "Spells/" or "Items/" plus the name, every segment made safe for the server.
    public var knowledgePath: String {
        let folder = switch kind {
        case .creature: "NPCs"
        case .spell: "Spells"
        case .item: "Items"
        }
        return ccChatRichBlockKnowledgePath(explicit: path, defaultFolder: folder, name: name)
    }

    /// The page "Save to Knowledge" creates at `knowledgePath`.
    public var knowledgePage: KnowledgePageInput { knowledgePage(at: knowledgePath) }

    /// The page "Save to Knowledge" creates, at `path` (the saver moves on to "Name 2" when the
    /// first is taken). Preserves the fenced `statblock` block so Knowledge renders the full native
    /// stat sheet (falling back to `markdownBody()` when no source is available), while keeping the
    /// structured frontmatter properties for Bases and filtering.
    public func knowledgePage(at path: String, source: String? = nil) -> KnowledgePageInput {
        var body = "# \(name)\n\n"
        var properties: [String: JSONValue] = ["source": .string("statblock")]
        let fenceSource = (source ?? rawSource).trimmingCharacters(in: .whitespacesAndNewlines)
        let blockContent: String
        if !fenceSource.isEmpty {
            blockContent = KnowledgeRichBlockModel.fencedMarkdown(tag: "statblock", body: fenceSource)
        } else {
            blockContent = markdownBody()
        }
        switch kind {
        case .creature:
            properties["type"] = .string("NPC")
            if let c = creature {
                if let cr = c.cr { properties["cr"] = .string(cr) }
                if let t = c.creatureType { properties["creature_type"] = .string(t) }
            }
            body += "## Role\n\n## Motivation\n\n## Connections\n\n## Stat block\n\n" + blockContent + "\n"
        case .spell:
            properties["type"] = .string("Spell")
            if let s = spell {
                if let level = s.level { properties["level"] = .int(Int(level)) }
                if let school = s.school { properties["school"] = .string(school) }
                if !s.classes.isEmpty { properties["classes"] = .array(s.classes.map(JSONValue.string)) }
            }
            body += blockContent + "\n"
        case .item:
            properties["type"] = .string("Item")
            if let i = item {
                if let r = i.rarity { properties["rarity"] = .string(r) }
                if let c = i.category { properties["category"] = .string(c) }
            }
            body += blockContent + "\n"
        }
        return KnowledgePageInput(title: name, path: path, bodyMd: body, properties: properties)
    }
}

// MARK: - initiative

extension RbInitiativeSide: Codable {
    public init(from decoder: any Decoder) throws {
        let raw = try decoder.singleValueContainer().decode(String.self)
        guard let side = rbInitiativeSideFromWire(raw: raw) else {
            throw DecodingError.dataCorrupted(.init(codingPath: decoder.codingPath, debugDescription: "Unknown RbInitiativeSide: \(raw)"))
        }
        self = side
    }

    public func encode(to encoder: any Encoder) throws {
        var container = encoder.singleValueContainer()
        try container.encode(wireName())
    }
}

/// A combat tracker's starting state.
public struct ChatInitiativeSpec: Sendable, Equatable, Hashable {
    public typealias Side = RbInitiativeSide

    public struct Combatant: Sendable, Equatable, Hashable, Codable {
        /// The combatant's position in the block, which keeps two "Bandit"s apart.
        public var index: Int
        public var name: String
        /// The rolled total, when the block gave one.
        public var initiative: Int?
        public var initiativeBonus: Int?
        /// Advantage or Disadvantage on the initiative roll (Feral Instinct, the Invisible condition…).
        public var initiativeMode: TabRollMode
        public var hp: Int?
        public var maxHp: Int?
        public var ac: Int?
        public var side: Side
        public var conditions: [String]

        public var id: String { "c\(index)" }
    }

    public var title: String?
    public var round: Int
    public var combatants: [Combatant]

    /// The tracker's starting state from the block the Rust core parsed
    /// (`rich_blocks/tabletop/initiative.rs`). Combatants are `Codable` because the tracker saves
    /// them, so they keep their own shape.
    public init(_ r: RbInitiative) {
        title = r.title
        round = Int(r.round)
        combatants = r.combatants.map { c in
            Combatant(
                index: Int(c.index),
                name: c.name,
                initiative: c.initiative.map(Int.init),
                initiativeBonus: c.initiativeBonus.map(Int.init),
                initiativeMode: c.initiativeMode,
                hp: c.hp.map(Int.init),
                maxHp: c.maxHp.map(Int.init),
                ac: c.ac.map(Int.init),
                side: c.side,
                conditions: c.conditions
            )
        }
    }
}

// MARK: - handout

/// An in-world document the characters could hold.
public typealias ChatHandoutSpec = RbHandout

extension RbHandout {
    public typealias Style = RbHandoutStyle
}

// MARK: - scene

/// Role-play beats: narration, dialogue, action and table talk kept apart.
public typealias ChatSceneSpec = RbScene

extension RbScene {
    public typealias BeatType = RbSceneBeatKind
    public typealias Beat = RbSceneBeat
}
