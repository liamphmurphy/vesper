import Foundation
import VesperClient

// MARK: - Tabletop and story rich blocks
//
// statblock, initiative, handout and scene: the specs personas write for a D&D 2024 table or a
// story. The Rust core parses them (`rust/vesper-client/src/rich_blocks/tabletop`); the rules
// arithmetic, dice and turn logic the cards use live in ChatRichBlocksTabletop+Rules.swift.

// MARK: - statblock

/// A D&D 2024 creature, spell or magic item.
public struct ChatStatblockSpec: ChatRichBlockSpec {
    public enum Kind: String, Sendable, Hashable { case creature, spell, item }

    /// A named block of text: a trait, an action, a legendary action.
    public struct Entry: Sendable, Equatable, Hashable {
        public var name: String?
        public var text: String
    }

    public struct Creature: Sendable, Equatable, Hashable {
        public var size: String?
        public var creatureType: String?
        public var alignment: String?
        public var ac: String?
        /// The initiative modifier as given; `initiativeModifier` falls back to DEX's.
        public var initiative: Int?
        public var hp: Int?
        public var hitDice: String?
        public var speed: String?
        public var abilities: [TabAbility: Int]
        /// Saving throw bonuses that differ from the ability modifier.
        public var saves: [TabAbility: Int]
        public var skills: String?
        public var resistances: String?
        public var vulnerabilities: String?
        public var immunities: String?
        public var senses: String?
        public var languages: String?
        public var cr: String?
        public var xp: Int?
        public var pb: Int?
        public var traits: [Entry]
        public var actions: [Entry]
        public var bonusActions: [Entry]
        public var reactions: [Entry]
        public var legendaryActions: [Entry]

        /// The ability's modifier, nil when the block gave no score.
        public func modifier(_ ability: TabAbility) -> Int? {
            abilities[ability].map(TabRules.modifier(score:))
        }

        /// The saving throw bonus: the block's own, else the ability modifier.
        public func save(_ ability: TabAbility) -> Int? {
            saves[ability] ?? modifier(ability)
        }

        /// The initiative modifier: as given, else DEX's.
        public var initiativeModifier: Int? { initiative ?? modifier(.dex) }

        /// The Proficiency Bonus: as given, else from the CR.
        public var proficiencyBonus: Int? { pb ?? cr.flatMap(TabRules.proficiencyBonus(cr:)) }

        /// The XP: as given, else from the CR.
        public var experience: Int? { xp ?? cr.flatMap(TabRules.experience(cr:)) }

        /// The hit dice as an expression, for rolling hit points.
        public var hitDiceExpression: TabDiceExpression? { hitDice.flatMap(TabDiceExpression.parse) }

        /// "Medium Undead, Neutral Evil".
        public var descriptor: String? {
            let kind = [size, creatureType].compactMap { $0 }.joined(separator: " ")
            let parts = [kind.isEmpty ? nil : kind, alignment].compactMap { $0 }
            return parts.isEmpty ? nil : parts.joined(separator: ", ")
        }

        /// "3 (XP 700; PB +2)".
        public var challengeLine: String? {
            guard let cr else { return nil }
            var extras: [String] = []
            if let xp = experience { extras.append("XP \(xp.formatted())") }
            if let pb = proficiencyBonus { extras.append("PB \(TabRules.signed(pb))") }
            return extras.isEmpty ? cr : "\(cr) (\(extras.joined(separator: "; ")))"
        }

        /// The named sections in stat block order, skipping empty ones.
        public var sections: [(title: String, entries: [Entry])] {
            let all: [(title: String, entries: [Entry])] = [
                ("Traits", traits), ("Actions", actions), ("Bonus Actions", bonusActions), ("Reactions", reactions), ("Legendary Actions", legendaryActions),
            ]
            return all.filter { !$0.entries.isEmpty }
        }

        /// The detail lines after the abilities, in stat block order, skipping missing ones.
        public var detailLines: [(label: String, text: String)] {
            let all: [(String, String?)] = [
                ("Skills", skills), ("Resistances", resistances), ("Vulnerabilities", vulnerabilities), ("Immunities", immunities),
                ("Senses", senses), ("Languages", languages),
            ]
            return all.compactMap { label, text in text.map { (label: label, text: $0) } }
        }
    }

    public struct Spell: Sendable, Equatable, Hashable {
        /// 0 for a cantrip.
        public var level: Int?
        public var school: String?
        public var castingTime: String?
        public var range: String?
        public var components: String?
        public var duration: String?
        public var concentration: Bool
        public var ritual: Bool
        public var classes: [String]
        public var text: String?
        public var higherLevels: String?

        /// "Level 2 Evocation (Cleric, Wizard)" or "Evocation Cantrip (Wizard)".
        public var descriptor: String? {
            let school = self.school ?? ""
            var line: String
            switch level {
            case 0?: line = school.isEmpty ? "Cantrip" : "\(school) Cantrip"
            case let n?: line = school.isEmpty ? "Level \(n)" : "Level \(n) \(school)"
            case nil: line = school
            }
            if !classes.isEmpty { line += line.isEmpty ? classes.joined(separator: ", ") : " (\(classes.joined(separator: ", ")))" }
            return line.isEmpty ? nil : line
        }

        public var detailLines: [(label: String, text: String)] {
            let all: [(String, String?)] = [("Casting Time", castingTime), ("Range", range), ("Components", components), ("Duration", duration)]
            return all.compactMap { label, text in text.map { (label: label, text: $0) } }
        }
    }

    public struct Weapon: Sendable, Equatable, Hashable {
        public var damage: String?
        public var properties: [String]
        public var mastery: String?
    }

    public struct Armor: Sendable, Equatable, Hashable {
        public var ac: String?
        public var strength: String?
        public var stealth: String?
    }

    public struct Item: Sendable, Equatable, Hashable {
        public var category: String?
        public var rarity: String?
        public var attunement: String?
        public var weapon: Weapon?
        public var armor: Armor?
        public var text: String?

        /// "Weapon (Glaive), Rare (Requires attunement)".
        public var descriptor: String? {
            var parts = [category, rarity].compactMap { $0 }.joined(separator: ", ")
            if let attunement { parts += parts.isEmpty ? attunement : " (\(attunement))" }
            return parts.isEmpty ? nil : parts
        }
    }

    public var title: String?
    public var kind: Kind
    public var name: String
    /// Where "Save to Knowledge" puts the page; `knowledgePath` falls back to a folder per kind.
    public var path: String?
    public var creature: Creature?
    public var spell: Spell?
    public var item: Item?
    /// Trimmed fence body captured by `parse(_:)`, so "Save to Knowledge" preserves the rich block.
    public var rawSource: String?

    /// Parses the fence body with the Rust core (`rich_blocks/tabletop/statblock.rs`).
    public static func parse(_ code: String) -> Result<ChatStatblockSpec, ChatVisualizationError> {
        RustRichBlock.parse({ try parseRbStatblock(source: code) }) { r in
            ChatStatblockSpec(
                title: r.title,
                kind: Kind(r.kind),
                name: r.name,
                path: r.path,
                creature: r.creature.map { Creature($0) },
                spell: r.spell.map { Spell($0) },
                item: r.item.map { Item($0) },
                rawSource: r.rawSource
            )
        }
    }

    /// The header subtitle: "Creature · CR 3", "Level 2 spell", "Rare item".
    public var subtitle: String {
        switch kind {
        case .creature:
            let cr = creature?.cr.map { "CR \($0)" }
            return ["Creature", cr].compactMap { $0 }.joined(separator: " · ")
        case .spell:
            switch spell?.level {
            case 0?: return "Cantrip"
            case let n?: return "Level \(n) spell"
            case nil: return "Spell"
            }
        case .item:
            return [item?.rarity, "item"].compactMap { $0 }.joined(separator: " ")
        }
    }

    // MARK: Markdown

    public var markdownFallback: String {
        "### \(name)\n\n" + markdownBody
    }

    /// Everything but the name, for the fallback and the Knowledge page.
    public var markdownBody: String {
        var blocks: [String] = []
        switch kind {
        case .creature:
            guard let c = creature else { break }
            if let d = c.descriptor { blocks.append("*\(d)*") }
            var vitals: [String] = []
            if let ac = c.ac { vitals.append("**AC** \(ac)") }
            if let ini = c.initiativeModifier { vitals.append("**Initiative** \(TabRules.signed(ini)) (\(10 + ini))") }
            if let hp = c.hp { vitals.append("**HP** \(hp)" + (c.hitDice.map { " (\($0))" } ?? "")) }
            if let speed = c.speed { vitals.append("**Speed** \(speed)") }
            if !vitals.isEmpty { blocks.append(vitals.joined(separator: "  \n")) }
            if !c.abilities.isEmpty {
                func row(_ label: String, _ cell: (TabAbility) -> String) -> String {
                    let cells: [String] = TabAbility.allCases.map(cell)
                    return "| \(label) | " + cells.joined(separator: " | ") + " |"
                }
                let signed: (Int?) -> String = { n in n.map(TabRules.signed) ?? "—" }
                let rows: [String] = [
                    row("", { $0.label }),
                    "|---|" + String(repeating: "---:|", count: TabAbility.allCases.count),
                    row("Score", { a in c.abilities[a].map(String.init) ?? "—" }),
                    row("Mod", { a in signed(c.modifier(a)) }),
                    row("Save", { a in signed(c.save(a)) }),
                ]
                blocks.append(rows.joined(separator: "\n"))
            }
            var details = c.detailLines.map { "**\($0.label)** \($0.text)" }
            if let cr = c.challengeLine { details.append("**CR** \(cr)") }
            if !details.isEmpty { blocks.append(details.joined(separator: "  \n")) }
            for section in c.sections {
                blocks.append("#### \(section.title)")
                blocks.append(contentsOf: section.entries.map(Self.entryMarkdown))
            }
        case .spell:
            guard let s = spell else { break }
            var head = s.descriptor.map { "*\($0)*" } ?? ""
            let tags = [s.concentration ? "Concentration" : nil, s.ritual ? "Ritual" : nil].compactMap { $0 }
            if !tags.isEmpty { head += (head.isEmpty ? "" : " · ") + tags.joined(separator: ", ") }
            if !head.isEmpty { blocks.append(head) }
            let lines = s.detailLines.map { "**\($0.label):** \($0.text)" }
            if !lines.isEmpty { blocks.append(lines.joined(separator: "  \n")) }
            if let text = s.text { blocks.append(text) }
            if let higher = s.higherLevels { blocks.append("***Using a Higher-Level Spell Slot.*** \(higher)") }
        case .item:
            guard let i = item else { break }
            if let d = i.descriptor { blocks.append("*\(d)*") }
            var lines: [String] = []
            if let w = i.weapon {
                if let damage = w.damage { lines.append("**Damage:** \(damage)") }
                if !w.properties.isEmpty { lines.append("**Properties:** \(w.properties.joined(separator: ", "))") }
                if let m = w.mastery { lines.append("**Mastery:** \(m)") }
            }
            if let a = i.armor {
                if let ac = a.ac { lines.append("**AC:** \(ac)") }
                if let s = a.strength { lines.append("**Strength:** \(s)") }
                if let s = a.stealth { lines.append("**Stealth:** \(s)") }
            }
            if !lines.isEmpty { blocks.append(lines.joined(separator: "  \n")) }
            if let text = i.text { blocks.append(text) }
        }
        return blocks.joined(separator: "\n\n")
    }

    private static func entryMarkdown(_ e: Entry) -> String {
        guard let name = e.name else { return e.text }
        let stop = name.hasSuffix(".") ? "" : "."
        return "***\(name)\(stop)*** \(e.text)"
    }

    // MARK: Knowledge

    /// The Knowledge page path: the block's own (a trailing "/" names the folder), else "NPCs/",
    /// "Spells/" or "Items/" plus the name, every segment made safe for the server.
    public var knowledgePath: String {
        let folder = switch kind {
        case .creature: "NPCs"
        case .spell: "Spells"
        case .item: "Items"
        }
        return ChatRichBlockKnowledgePath.path(explicit: path, defaultFolder: folder, name: name)
    }

    /// The page "Save to Knowledge" creates at `knowledgePath`.
    public var knowledgePage: KnowledgePageInput { knowledgePage(at: knowledgePath) }

    /// The page "Save to Knowledge" creates, at `path` (the saver moves on to "Name 2" when the
    /// first is taken). Preserves the fenced `statblock` block so Knowledge renders the full native
    /// stat sheet (falling back to `markdownBody` when no source is available), while keeping the
    /// structured frontmatter properties for Bases and filtering.
    public func knowledgePage(at path: String, source: String? = nil) -> KnowledgePageInput {
        var body = "# \(name)\n\n"
        var properties: [String: JSONValue] = ["source": .string("statblock")]
        let fenceSource = (source ?? rawSource)?.trimmingCharacters(in: .whitespacesAndNewlines)
        let blockContent: String
        if let fenceSource, !fenceSource.isEmpty {
            blockContent = KnowledgeRichBlockModel.fencedMarkdown(tag: "statblock", body: fenceSource)
        } else {
            blockContent = markdownBody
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
                if let level = s.level { properties["level"] = .int(level) }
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

/// A combat tracker's starting state.
public struct ChatInitiativeSpec: ChatRichBlockSpec {
    public enum Side: String, Sendable, Hashable, Codable, CaseIterable {
        case party, ally, enemy, neutral

        public var label: String { rawValue.capitalized }
    }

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

    /// Parses the fence body with the Rust core (`rich_blocks/tabletop/initiative.rs`).
    public static func parse(_ code: String) -> Result<ChatInitiativeSpec, ChatVisualizationError> {
        RustRichBlock.parse({ try parseRbInitiative(source: code) }) { r in
            ChatInitiativeSpec(title: r.title, round: Int(r.round), combatants: r.combatants.map { Combatant($0) })
        }
    }

    public var markdownFallback: String {
        var lines = ["**Round \(round)**", "", "| Init | Name | Side | AC | HP | Conditions |", "|---:|---|---|---:|---|---|"]
        let order = combatants.sorted { a, b in
            let at = a.initiative ?? (a.initiativeBonus ?? 0) + 10, bt = b.initiative ?? (b.initiativeBonus ?? 0) + 10
            return at != bt ? at > bt : a.index < b.index
        }
        for c in order {
            let roll = switch c.initiativeMode {
            case .normal: "roll"
            case .advantage: "roll with Advantage"
            case .disadvantage: "roll with Disadvantage"
            }
            let initiative = c.initiative.map(String.init) ?? "\(TabRules.signed(c.initiativeBonus ?? 0)) (\(roll))"
            let hp = c.hp.map { h in c.maxHp.map { "\(h)/\($0)" } ?? "\(h)" } ?? ""
            let cells = [initiative, c.name, c.side.label, c.ac.map(String.init) ?? "", hp, c.conditions.joined(separator: ", ")]
            lines.append("| " + cells.map { $0.replacingOccurrences(of: "|", with: "\\|") }.joined(separator: " | ") + " |")
        }
        return lines.joined(separator: "\n")
    }
}

// MARK: - handout

/// An in-world document the characters could hold.
public struct ChatHandoutSpec: ChatRichBlockSpec {
    public enum Style: String, Sendable, Hashable, CaseIterable {
        case parchment, letter, wanted, newspaper, shard, note, telegram
    }

    public var title: String?
    public var style: Style
    public var heading: String?
    public var subheading: String?
    public var body: String
    public var signature: String?
    public var footer: String?
    public var reward: String?
    /// A Library (or chat attachment) id.
    public var image: String?

    /// Parses the fence body with the Rust core (`rich_blocks/tabletop/handout.rs`).
    public static func parse(_ code: String) -> Result<ChatHandoutSpec, ChatVisualizationError> {
        RustRichBlock.parse({ try parseRbHandout(source: code) }) { r in
            ChatHandoutSpec(
                title: r.title,
                style: Style(r.style),
                heading: r.heading,
                subheading: r.subheading,
                body: r.body,
                signature: r.signature,
                footer: r.footer,
                reward: r.reward,
                image: r.image
            )
        }
    }

    /// The handout's words, for Copy text.
    public var plainText: String {
        let parts: [String?] = [heading, subheading, body, reward.map { "Reward: \($0)" }, signature, footer]
        return parts.compactMap { $0 }.joined(separator: "\n\n")
    }

    public var markdownFallback: String {
        var blocks: [String] = []
        if let heading { blocks.append("**\(heading)**") }
        if let subheading { blocks.append("*\(subheading)*") }
        blocks.append(body)
        if let reward { blocks.append("**Reward:** \(reward)") }
        if let signature { blocks.append("*\(signature)*") }
        if let footer { blocks.append("*\(footer)*") }
        return blocks.joined(separator: "\n\n")
            .components(separatedBy: "\n")
            .map { $0.isEmpty ? ">" : "> \($0)" }
            .joined(separator: "\n")
    }
}

// MARK: - scene

/// Role-play beats: narration, dialogue, action and table talk kept apart.
public struct ChatSceneSpec: ChatRichBlockSpec {
    public enum BeatType: String, Sendable, Hashable {
        case narration, dialogue, action, aside
    }

    public struct Beat: Sendable, Equatable, Hashable {
        public var type: BeatType
        public var text: String
        public var speaker: String?
        public var direction: String?

        public init(type: BeatType, text: String, speaker: String? = nil, direction: String? = nil) {
            // Dialogue nobody says is narration.
            self.type = type == .dialogue && speaker == nil ? .narration : type
            self.text = text
            self.speaker = self.type == .dialogue ? speaker : nil
            self.direction = self.type == .dialogue ? direction : nil
        }
    }

    public var title: String?
    public var setting: String?
    public var beats: [Beat]

    /// Parses the fence body with the Rust core (`rich_blocks/tabletop/scene.rs`): JSON, or raw
    /// text with one beat per line. "Name: line" (up to three capitalized words, with an optional
    /// "(direction)") is dialogue, a line in single *asterisks* or _underscores_ is action, "((…))",
    /// "OOC:" and "> " are asides, a first "Setting:" line sets the scene, and anything else is
    /// narration.
    public static func parse(_ code: String) -> Result<ChatSceneSpec, ChatVisualizationError> {
        RustRichBlock.parse({ try parseRbScene(source: code) }) { r in
            ChatSceneSpec(
                title: r.title,
                setting: r.setting,
                beats: r.beats.map { Beat(type: BeatType($0.kind), text: $0.text, speaker: $0.speaker, direction: $0.direction) }
            )
        }
    }

    /// The scene as plain text, for Copy text.
    public var plainText: String {
        var lines: [String] = []
        if let setting { lines.append("[\(setting)]") }
        for beat in beats {
            switch beat.type {
            case .narration: lines.append(beat.text)
            case .dialogue:
                let who = beat.speaker ?? ""
                let how = beat.direction.map { " (\($0))" } ?? ""
                lines.append("\(who)\(how): “\(beat.text)”")
            case .action: lines.append("*\(beat.text)*")
            case .aside: lines.append("((\(beat.text)))")
            }
        }
        return lines.joined(separator: "\n\n")
    }

    public var markdownFallback: String {
        var blocks: [String] = []
        if let setting { blocks.append("*\(setting)*") }
        for beat in beats {
            switch beat.type {
            case .narration: blocks.append(beat.text)
            case .dialogue:
                let how = beat.direction.map { " *(\($0))*" } ?? ""
                blocks.append("**\(beat.speaker ?? "")**\(how): “\(beat.text)”")
            case .action: blocks.append("*\(beat.text)*")
            case .aside: blocks.append("> **Table talk:** \(beat.text)")
            }
        }
        return blocks.joined(separator: "\n\n")
    }
}

// MARK: - Rust records to the specs

extension ChatStatblockSpec.Kind {
    fileprivate init(_ kind: RbStatblockKind) {
        switch kind {
        case .creature: self = .creature
        case .spell: self = .spell
        case .item: self = .item
        }
    }
}

extension TabAbility {
    fileprivate init(_ ability: RbStatblockAbility) {
        switch ability {
        case .str: self = .str
        case .dex: self = .dex
        case .con: self = .con
        case .int: self = .int
        case .wis: self = .wis
        case .cha: self = .cha
        }
    }

    /// The Rust record's list (one value per ability) as the spec's dictionary.
    fileprivate static func values(_ list: [RbStatblockAbilityValue]) -> [TabAbility: Int] {
        Dictionary(list.map { (TabAbility($0.ability), Int($0.value)) }, uniquingKeysWith: { _, last in last })
    }
}

extension ChatStatblockSpec.Entry {
    fileprivate init(_ e: RbStatblockEntry) {
        self.init(name: e.name, text: e.text)
    }
}

extension ChatStatblockSpec.Creature {
    fileprivate init(_ c: RbStatblockCreature) {
        let entries = { (list: [RbStatblockEntry]) in list.map { ChatStatblockSpec.Entry($0) } }
        self.init(
            size: c.size,
            creatureType: c.creatureType,
            alignment: c.alignment,
            ac: c.ac,
            initiative: c.initiative.map { Int($0) },
            hp: c.hp.map { Int($0) },
            hitDice: c.hitDice,
            speed: c.speed,
            abilities: TabAbility.values(c.abilities),
            saves: TabAbility.values(c.saves),
            skills: c.skills,
            resistances: c.resistances,
            vulnerabilities: c.vulnerabilities,
            immunities: c.immunities,
            senses: c.senses,
            languages: c.languages,
            cr: c.cr,
            xp: c.xp.map { Int($0) },
            pb: c.pb.map { Int($0) },
            traits: entries(c.traits),
            actions: entries(c.actions),
            bonusActions: entries(c.bonusActions),
            reactions: entries(c.reactions),
            legendaryActions: entries(c.legendaryActions)
        )
    }
}

extension ChatStatblockSpec.Spell {
    fileprivate init(_ s: RbStatblockSpell) {
        self.init(
            level: s.level.map { Int($0) },
            school: s.school,
            castingTime: s.castingTime,
            range: s.range,
            components: s.components,
            duration: s.duration,
            concentration: s.concentration,
            ritual: s.ritual,
            classes: s.classes,
            text: s.text,
            higherLevels: s.higherLevels
        )
    }
}

extension ChatStatblockSpec.Item {
    fileprivate init(_ i: RbStatblockItem) {
        self.init(
            category: i.category,
            rarity: i.rarity,
            attunement: i.attunement,
            weapon: i.weapon.map { ChatStatblockSpec.Weapon(damage: $0.damage, properties: $0.properties, mastery: $0.mastery) },
            armor: i.armor.map { ChatStatblockSpec.Armor(ac: $0.ac, strength: $0.strength, stealth: $0.stealth) },
            text: i.text
        )
    }
}

extension TabRollMode {
    fileprivate init(_ mode: RbInitiativeRollMode) {
        switch mode {
        case .normal: self = .normal
        case .advantage: self = .advantage
        case .disadvantage: self = .disadvantage
        }
    }
}

extension ChatInitiativeSpec.Side {
    fileprivate init(_ side: RbInitiativeSide) {
        switch side {
        case .party: self = .party
        case .ally: self = .ally
        case .enemy: self = .enemy
        case .neutral: self = .neutral
        }
    }
}

extension ChatInitiativeSpec.Combatant {
    fileprivate init(_ c: RbInitiativeCombatant) {
        self.init(
            index: Int(c.index),
            name: c.name,
            initiative: c.initiative.map { Int($0) },
            initiativeBonus: c.initiativeBonus.map { Int($0) },
            initiativeMode: TabRollMode(c.initiativeMode),
            hp: c.hp.map { Int($0) },
            maxHp: c.maxHp.map { Int($0) },
            ac: c.ac.map { Int($0) },
            side: ChatInitiativeSpec.Side(c.side),
            conditions: c.conditions
        )
    }
}

extension ChatHandoutSpec.Style {
    fileprivate init(_ style: RbHandoutStyle) {
        switch style {
        case .parchment: self = .parchment
        case .letter: self = .letter
        case .wanted: self = .wanted
        case .newspaper: self = .newspaper
        case .shard: self = .shard
        case .note: self = .note
        case .telegram: self = .telegram
        }
    }
}

extension ChatSceneSpec.BeatType {
    fileprivate init(_ kind: RbSceneBeatKind) {
        switch kind {
        case .narration: self = .narration
        case .dialogue: self = .dialogue
        case .action: self = .action
        case .aside: self = .aside
        }
    }
}
