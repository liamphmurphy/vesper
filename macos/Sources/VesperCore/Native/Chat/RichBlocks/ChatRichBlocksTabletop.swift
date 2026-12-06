import Foundation

// MARK: - Tabletop and story rich blocks
//
// statblock, initiative, handout and scene: the specs personas write for a D&D 2024 table or a
// story. The rules arithmetic, dice and turn logic live in ChatRichBlocksTabletop+Rules.swift.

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

    public static func parse(_ code: String) -> Result<ChatStatblockSpec, ChatVisualizationError> {
        ChatRichBlockJSON.object(code, kind: .statblock).flatMap { obj in
            guard let name = ChatRichBlockJSON.string(obj, "name") else {
                return .failure(ChatVisualizationError("A statblock needs a name."))
            }
            let kind = Self.kind(of: obj)
            var spec = ChatStatblockSpec(
                title: ChatRichBlockJSON.string(obj, "title") ?? name,
                kind: kind,
                name: name,
                path: ChatRichBlockJSON.string(obj, "path"),
                rawSource: code.trimmingCharacters(in: .whitespacesAndNewlines)
            )
            switch kind {
            case .creature: spec.creature = parseCreature(obj)
            case .spell: spec.spell = parseSpell(obj)
            case .item: spec.item = parseItem(obj)
            }
            return .success(spec)
        }
    }

    /// The `type`, or a guess from the fields when it's missing or unknown.
    private static func kind(of obj: [String: JSONValue]) -> Kind {
        if let raw = ChatRichBlockJSON.string(obj, "type", "kind")?.lowercased(), let k = Kind(rawValue: raw) { return k }
        if obj["school"] != nil || obj["castingTime"] != nil || obj["higherLevels"] != nil { return .spell }
        if obj["rarity"] != nil || obj["weapon"] != nil || obj["armor"] != nil || obj["attunement"] != nil { return .item }
        return .creature
    }

    private static func parseCreature(_ obj: [String: JSONValue]) -> Creature {
        let hpText = TabJSON.text(obj["hp"] ?? obj["hitPoints"])
        var hitDice = ChatRichBlockJSON.string(obj, "hitDice")
        if hitDice == nil, let hpText, let open = hpText.firstIndex(of: "("), let close = hpText.lastIndex(of: ")"), open < close {
            hitDice = String(hpText[hpText.index(after: open)..<close]).trimmingCharacters(in: .whitespaces)
        }
        var hp = hpText.flatMap(TabRules.leadingInt)
        if hp == nil { hp = hitDice.flatMap(TabDiceExpression.parse)?.average }
        let bonus = { (n: Int) in TabRules.clamp(n, to: TabRules.bonusRange) }
        let cr = TabRules.crText(obj["cr"] ?? obj["challenge"])
        return Creature(
            size: ChatRichBlockJSON.string(obj, "size"),
            creatureType: ChatRichBlockJSON.string(obj, "creatureType"),
            alignment: ChatRichBlockJSON.string(obj, "alignment"),
            ac: TabJSON.text(obj["ac"] ?? obj["armorClass"]),
            initiative: TabJSON.text(obj["initiative"]).flatMap(TabRules.leadingInt).map(bonus),
            hp: hp.map { TabRules.clamp($0, to: TabRules.hitPointRange) },
            hitDice: hitDice,
            speed: TabJSON.speed(obj["speed"]),
            abilities: TabJSON.abilities(obj["abilities"]),
            saves: TabJSON.saves(obj["saves"] ?? obj["savingThrows"]),
            skills: TabJSON.text(obj["skills"], signedNumbers: true),
            resistances: TabJSON.text(obj["resistances"]),
            vulnerabilities: TabJSON.text(obj["vulnerabilities"]),
            immunities: TabJSON.text(obj["immunities"]),
            senses: TabJSON.text(obj["senses"]),
            languages: TabJSON.text(obj["languages"]),
            cr: cr,
            xp: ChatRichBlockJSON.int(obj, "xp"),
            pb: TabJSON.text(obj["pb"]).flatMap(TabRules.leadingInt).map(bonus),
            traits: TabJSON.entries(obj["traits"]),
            actions: TabJSON.entries(obj["actions"]),
            bonusActions: TabJSON.entries(obj["bonusActions"]),
            reactions: TabJSON.entries(obj["reactions"]),
            legendaryActions: TabJSON.entries(obj["legendaryActions"])
        )
    }

    private static func parseSpell(_ obj: [String: JSONValue]) -> Spell {
        var level = ChatRichBlockJSON.int(obj, "level")
        if level == nil, let raw = ChatRichBlockJSON.string(obj, "level")?.lowercased() {
            level = raw.hasPrefix("cantrip") ? 0 : TabRules.leadingInt(raw)
        }
        let duration = ChatRichBlockJSON.string(obj, "duration")
        var classes = ChatRichBlockJSON.strings(obj, "classes")
        if classes.isEmpty, let line = ChatRichBlockJSON.string(obj, "classes") {
            classes = line.split(separator: ",").map { $0.trimmingCharacters(in: .whitespaces) }.filter { !$0.isEmpty }
        }
        return Spell(
            level: level,
            school: ChatRichBlockJSON.string(obj, "school"),
            castingTime: ChatRichBlockJSON.string(obj, "castingTime"),
            range: ChatRichBlockJSON.string(obj, "range"),
            components: ChatRichBlockJSON.string(obj, "components"),
            duration: duration,
            concentration: ChatRichBlockJSON.bool(obj, "concentration") ?? (duration?.lowercased().hasPrefix("concentration") ?? false),
            ritual: ChatRichBlockJSON.bool(obj, "ritual") ?? false,
            classes: classes,
            text: ChatRichBlockJSON.string(obj, "text", "description"),
            higherLevels: ChatRichBlockJSON.string(obj, "higherLevels")
        )
    }

    private static func parseItem(_ obj: [String: JSONValue]) -> Item {
        var attunement = ChatRichBlockJSON.string(obj, "attunement")
        if attunement == nil, ChatRichBlockJSON.bool(obj, "attunement") == true { attunement = "Requires attunement" }
        var weapon: Weapon?
        if let w = obj["weapon"]?.objectVal {
            var properties = ChatRichBlockJSON.strings(w, "properties")
            if properties.isEmpty, let line = ChatRichBlockJSON.string(w, "properties") {
                properties = line.split(separator: ",").map { $0.trimmingCharacters(in: .whitespaces) }.filter { !$0.isEmpty }
            }
            weapon = Weapon(damage: ChatRichBlockJSON.string(w, "damage"), properties: TabJSON.unique(properties), mastery: ChatRichBlockJSON.string(w, "mastery"))
        }
        var armor: Armor?
        if let a = obj["armor"]?.objectVal {
            var stealth = ChatRichBlockJSON.string(a, "stealth")
            if stealth == nil, ChatRichBlockJSON.bool(a, "stealth") == true { stealth = "Disadvantage" }
            var strength = TabJSON.text(a["strength"])
            if let s = strength, Int(s) != nil { strength = "Str \(s)" }
            armor = Armor(ac: TabJSON.text(a["ac"]), strength: strength, stealth: stealth)
        }
        return Item(
            category: ChatRichBlockJSON.string(obj, "category"),
            rarity: ChatRichBlockJSON.string(obj, "rarity"),
            attunement: attunement,
            weapon: weapon,
            armor: armor,
            text: ChatRichBlockJSON.string(obj, "text", "description")
        )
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

    public static func parse(_ code: String) -> Result<ChatInitiativeSpec, ChatVisualizationError> {
        ChatRichBlockJSON.object(code, kind: .initiative).flatMap { obj in
            let rows = ChatRichBlockJSON.objects(obj, "combatants")
            guard !rows.isEmpty else {
                return .failure(ChatVisualizationError("An initiative block needs at least one combatant."))
            }
            var combatants: [Combatant] = []
            for row in rows {
                guard let name = ChatRichBlockJSON.string(row, "name") else { continue }
                let initiative = TabJSON.text(row["initiative"]).flatMap(TabRules.leadingInt).map { TabRules.clamp($0, to: TabRules.bonusRange) }
                var bonus = TabJSON.text(row["initiativeBonus"] ?? row["bonus"]).flatMap(TabRules.leadingInt).map { TabRules.clamp($0, to: TabRules.bonusRange) }
                // A combatant with neither gets rolled with no bonus rather than dropped.
                if initiative == nil, bonus == nil { bonus = 0 }
                var hp = ChatRichBlockJSON.int(row, "hp").map { TabRules.clamp($0, to: TabRules.hitPointRange) }
                var maxHp = ChatRichBlockJSON.int(row, "maxHp").map { TabRules.clamp($0, to: TabRules.hitPointRange) }
                if hp == nil { hp = maxHp }
                if let h = hp { maxHp = max(maxHp ?? h, h) }
                combatants.append(Combatant(
                    index: combatants.count,
                    name: name,
                    initiative: initiative,
                    initiativeBonus: bonus,
                    initiativeMode: Self.rollMode(
                        advantage: ChatRichBlockJSON.bool(row, "advantage") == true,
                        disadvantage: ChatRichBlockJSON.bool(row, "disadvantage") == true
                    ),
                    hp: hp,
                    maxHp: maxHp,
                    ac: ChatRichBlockJSON.int(row, "ac").map { TabRules.clamp($0, to: TabRules.armorClassRange) },
                    side: ChatRichBlockJSON.string(row, "side").flatMap { Side(rawValue: $0.lowercased()) } ?? .neutral,
                    conditions: TabJSON.unique(ChatRichBlockJSON.strings(row, "conditions").map(TabRules.condition))
                ))
            }
            guard !combatants.isEmpty else {
                return .failure(ChatVisualizationError("Every initiative combatant needs a name."))
            }
            return .success(ChatInitiativeSpec(
                title: ChatRichBlockJSON.string(obj, "title"),
                round: TabRules.clamp(ChatRichBlockJSON.int(obj, "round") ?? 1, to: 1...TabRules.hitPointRange.upperBound),
                combatants: combatants
            ))
        }
    }

    /// Advantage and Disadvantage cancel out, as the 2024 rules have it.
    static func rollMode(advantage: Bool, disadvantage: Bool) -> TabRollMode {
        switch (advantage, disadvantage) {
        case (true, false): .advantage
        case (false, true): .disadvantage
        default: .normal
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

    public static func parse(_ code: String) -> Result<ChatHandoutSpec, ChatVisualizationError> {
        ChatRichBlockJSON.object(code, kind: .handout).flatMap { obj in
            guard let body = ChatRichBlockJSON.string(obj, "body", "text") else {
                return .failure(ChatVisualizationError("A handout needs a body."))
            }
            return .success(ChatHandoutSpec(
                title: ChatRichBlockJSON.string(obj, "title"),
                style: ChatRichBlockJSON.string(obj, "style").flatMap { Style(rawValue: $0.lowercased()) } ?? .parchment,
                heading: ChatRichBlockJSON.string(obj, "heading"),
                subheading: ChatRichBlockJSON.string(obj, "subheading"),
                body: body,
                signature: ChatRichBlockJSON.string(obj, "signature"),
                footer: ChatRichBlockJSON.string(obj, "footer"),
                reward: TabJSON.text(obj["reward"]),
                image: ChatRichBlockJSON.string(obj, "image")
            ))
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

    public static func parse(_ code: String) -> Result<ChatSceneSpec, ChatVisualizationError> {
        guard ChatRichBlockJSON.looksLikeJSON(code) else { return parseRaw(code) }
        return ChatRichBlockJSON.object(code, kind: .scene).flatMap { obj in
            let beats = ChatRichBlockJSON.objects(obj, "beats").compactMap { row -> Beat? in
                guard let text = ChatRichBlockJSON.string(row, "text", "line") else { return nil }
                let raw = ChatRichBlockJSON.string(row, "type")?.lowercased() ?? ""
                let type: BeatType = switch raw {
                case "dialog", "speech", "line": .dialogue
                default: BeatType(rawValue: raw) ?? .narration
                }
                return Beat(type: type, text: text, speaker: ChatRichBlockJSON.string(row, "speaker"), direction: ChatRichBlockJSON.string(row, "direction"))
            }
            guard !beats.isEmpty else {
                return .failure(ChatVisualizationError("A scene needs at least one beat with text."))
            }
            return .success(ChatSceneSpec(title: ChatRichBlockJSON.string(obj, "title"), setting: ChatRichBlockJSON.string(obj, "setting"), beats: beats))
        }
    }

    private static let speakerRegex = try! NSRegularExpression(
        pattern: #"^(?:\*\*)?([A-Z][\w'’.\-]*(?:\s+[A-Z0-9][\w'’.\-]*){0,2})\s*(?:\(([^)]*)\))?\s*(?::\*\*|\*\*:|:(?!\d))\s*(.+)$"#
    )

    /// The raw text form: one beat per line. "Name: line" (up to three capitalized words, with an
    /// optional "(direction)") is dialogue, a line in single *asterisks* or _underscores_ is action,
    /// "((…))", "OOC:" and "> " are asides, a first "Setting:" line sets the scene, and anything
    /// else is narration.
    public static func parseRaw(_ code: String) -> Result<ChatSceneSpec, ChatVisualizationError> {
        var setting: String?
        var beats: [Beat] = []
        for (i, rawLine) in code.components(separatedBy: .newlines).map({ $0.trimmingCharacters(in: .whitespaces) }).filter({ !$0.isEmpty }).enumerated() {
            if i == 0, rawLine.lowercased().hasPrefix("setting:") {
                let rest = rawLine.dropFirst("setting:".count).trimmingCharacters(in: .whitespaces)
                if !rest.isEmpty { setting = rest }
                continue
            }
            if let beat = rawBeat(rawLine) { beats.append(beat) }
        }
        guard !beats.isEmpty else {
            return .failure(ChatVisualizationError("A scene needs at least one beat with text."))
        }
        return .success(ChatSceneSpec(title: nil, setting: setting, beats: beats))
    }

    private static func rawBeat(_ line: String) -> Beat? {
        func clean(_ s: some StringProtocol) -> String? {
            let t = s.trimmingCharacters(in: .whitespaces)
            return t.isEmpty ? nil : t
        }
        if line.hasPrefix("(("), line.hasSuffix("))"), line.count > 4 {
            return clean(line.dropFirst(2).dropLast(2)).map { Beat(type: .aside, text: $0) }
        }
        if line.uppercased().hasPrefix("OOC:") {
            return clean(line.dropFirst(4)).map { Beat(type: .aside, text: $0) }
        }
        if line.hasPrefix(">") {
            return clean(line.dropFirst()).map { Beat(type: .aside, text: $0) }
        }
        for mark in ["*", "_"] where line.count > 2 && line.hasPrefix(mark) && line.hasSuffix(mark) && !line.hasPrefix(mark + mark) {
            return clean(line.dropFirst().dropLast()).map { Beat(type: .action, text: $0) }
        }
        let ns = line as NSString
        if let m = speakerRegex.firstMatch(in: line, range: NSRange(location: 0, length: ns.length)) {
            let speaker = ns.substring(with: m.range(at: 1))
            let direction = m.range(at: 2).location == NSNotFound ? nil : clean(ns.substring(with: m.range(at: 2)))
            let spoken = unquote(ns.substring(with: m.range(at: 3)))
            if !spoken.isEmpty {
                return Beat(type: .dialogue, text: spoken, speaker: speaker, direction: direction)
            }
        }
        return Beat(type: .narration, text: line)
    }

    /// A line without the quotes around it; the card adds its own.
    private static func unquote(_ s: String) -> String {
        let t = s.trimmingCharacters(in: .whitespaces)
        let pairs: [(Character, Character)] = [("\"", "\""), ("“", "”"), ("'", "'"), ("‘", "’")]
        for (open, close) in pairs where t.count >= 2 && t.first == open && t.last == close {
            return String(t.dropFirst().dropLast()).trimmingCharacters(in: .whitespaces)
        }
        return t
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

// MARK: - Loose JSON readers

/// Readers for the loose shapes personas write: a number where text is expected, a list or an
/// object where a line is.
private enum TabJSON {
    /// Text from a string, a number, a list ("a, b") or an object ("Perception +4, Stealth +6").
    static func text(_ value: JSONValue?, signedNumbers: Bool = false) -> String? {
        switch value {
        case .string(let s)?:
            let t = s.trimmingCharacters(in: .whitespacesAndNewlines)
            return t.isEmpty ? nil : t
        case .int(let n)?: return String(n)
        case .double(let d)?: return d.rounded() == d && abs(d) < 1e15 ? String(Int(d)) : String(d)
        case .array(let items)?:
            let parts = items.compactMap { text($0, signedNumbers: signedNumbers) }
            return parts.isEmpty ? nil : parts.joined(separator: ", ")
        case .object(let obj)?:
            let parts = obj.keys.sorted().compactMap { key -> String? in
                guard let v = obj[key] else { return nil }
                let label = key.prefix(1).uppercased() + key.dropFirst()
                if signedNumbers, let n = ChatRichBlockJSON.int(obj, key) { return "\(label) \(TabRules.signed(TabRules.clamp(n, to: TabRules.bonusRange)))" }
                return text(v).map { "\(label) \($0)" }
            }
            return parts.isEmpty ? nil : parts.joined(separator: ", ")
        default: return nil
        }
    }

    /// Speed from "30 ft.", a bare 30, or {"walk": 30, "fly": 60}.
    static func speed(_ value: JSONValue?) -> String? {
        switch value {
        case .int(let n)?: return "\(n) ft."
        case .object(let obj)?:
            var parts: [String] = []
            if let walk = obj["walk"].flatMap({ text($0) }) { parts.append(Int(walk) != nil ? "\(walk) ft." : walk) }
            for key in obj.keys.sorted() where key != "walk" {
                guard let v = text(obj[key]) else { continue }
                parts.append("\(key.capitalized) " + (Int(v) != nil ? "\(v) ft." : v))
            }
            return parts.isEmpty ? nil : parts.joined(separator: ", ")
        default: return text(value)
        }
    }

    /// Ability scores from {"str": 14, …} (any key spelling) or six numbers in order.
    static func abilities(_ value: JSONValue?) -> [TabAbility: Int] {
        var out: [TabAbility: Int] = [:]
        switch value {
        case .object(let obj)?:
            for key in obj.keys {
                if let ability = TabAbility.named(key), let score = text(obj[key]).flatMap(TabRules.leadingInt) {
                    out[ability] = TabRules.clamp(score, to: TabRules.scoreRange)
                }
            }
        case .array(let items)? where items.count == 6:
            for (ability, item) in zip(TabAbility.allCases, items) {
                if let score = text(item).flatMap(TabRules.leadingInt) { out[ability] = TabRules.clamp(score, to: TabRules.scoreRange) }
            }
        default: break
        }
        return out
    }

    private static let saveRegex = try! NSRegularExpression(pattern: #"([A-Za-z]{3,})\s*([+\-−–]\s?\d+)"#)

    /// Save bonuses from {"con": 5} or {"con": "+5"}, or a line like "Con +5, Wis +2".
    static func saves(_ value: JSONValue?) -> [TabAbility: Int] {
        var out: [TabAbility: Int] = [:]
        switch value {
        case .object(let obj)?:
            for key in obj.keys {
                if let ability = TabAbility.named(key), let bonus = text(obj[key]).flatMap(TabRules.leadingInt) {
                    out[ability] = TabRules.clamp(bonus, to: TabRules.bonusRange)
                }
            }
        case .string(let line)?:
            let ns = line as NSString
            for m in saveRegex.matches(in: line, range: NSRange(location: 0, length: ns.length)) {
                if let ability = TabAbility.named(ns.substring(with: m.range(at: 1))),
                   let bonus = TabRules.leadingInt(ns.substring(with: m.range(at: 2)).replacingOccurrences(of: " ", with: "")) {
                    out[ability] = TabRules.clamp(bonus, to: TabRules.bonusRange)
                }
            }
        default: break
        }
        return out
    }

    /// The items without case-insensitive repeats, first spelling kept: the cards key chips by
    /// their text, and removing one condition removes every spelling of it.
    static func unique(_ items: [String]) -> [String] {
        var seen: Set<String> = []
        return items.filter { seen.insert($0.lowercased()).inserted }
    }

    /// {name, text} entries (or bare strings), skipping any with no text.
    static func entries(_ value: JSONValue?) -> [ChatStatblockSpec.Entry] {
        guard let items = value?.arrayVal else { return [] }
        return items.compactMap { item in
            if let s = item.trimmedString { return ChatStatblockSpec.Entry(name: nil, text: s) }
            guard let obj = item.objectVal else { return nil }
            let name = ChatRichBlockJSON.string(obj, "name")
            guard let text = ChatRichBlockJSON.string(obj, "text", "desc", "description") ?? name.map({ _ in "" }) else { return nil }
            return ChatStatblockSpec.Entry(name: name, text: text)
        }
    }
}
