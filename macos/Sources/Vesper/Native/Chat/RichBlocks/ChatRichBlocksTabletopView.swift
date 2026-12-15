import AppKit
import SwiftUI
import VesperCore

// MARK: - Tabletop and story rich block cards
//
// statblock and initiative live here; handout and scene in ChatRichBlocksTabletop+StoryViews.swift.
// The rules, dice and turn logic are in VesperCore (ChatRichBlocksTabletop+Rules.swift).

// MARK: - Stat block palette

/// The stat block's paper: warm cream in light mode, deep warm brown in dark, both with the
/// classic deep red for names and rules.
private struct TabStatblockInk {
    let paper: Color
    let strip: Color
    let text: Color
    let muted: Color
    let accent: Color
    let roll: Color

    init(isDark: Bool) {
        if isDark {
            paper = Color(red: 0.17, green: 0.13, blue: 0.10)
            strip = Color(red: 0.13, green: 0.10, blue: 0.08)
            text = Color(red: 0.93, green: 0.89, blue: 0.82)
            muted = Color(red: 0.74, green: 0.68, blue: 0.60)
            accent = Color(red: 0.89, green: 0.50, blue: 0.40)
            roll = Color(red: 0.56, green: 0.78, blue: 0.95)
        } else {
            paper = Color(red: 0.99, green: 0.95, blue: 0.87)
            strip = Color(red: 0.95, green: 0.89, blue: 0.78)
            text = Color(red: 0.13, green: 0.10, blue: 0.08)
            muted = Color(red: 0.40, green: 0.33, blue: 0.27)
            accent = Color(red: 0.48, green: 0.13, blue: 0.05)
            roll = Color(red: 0.11, green: 0.35, blue: 0.56)
        }
    }
}

/// What every roll's tooltip says about the modifier keys.
private let tabRollHelp = "Click to roll. Option-click rolls a d20 with Advantage, Shift-click with Disadvantage."

/// The roll mode the held modifier keys ask for.
@MainActor
private func tabRollMode() -> TabRollMode {
    let flags = NSEvent.modifierFlags
    if flags.contains(.option) { return .advantage }
    if flags.contains(.shift) { return .disadvantage }
    return .normal
}

// MARK: - statblock

struct ChatStatblockCardView: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    let spec: ChatStatblockSpec
    let env: ChatRichBlockEnv

    private var store: ChatRichBlockStateStore { .shared }

    private var recent: [TabRollResult] {
        TabStateCoding.decode(store.value(env, "rolls"), as: [TabRollResult].self) ?? []
    }

    private var saved: Bool {
        if case .bool(true)? = store.value(env, "saved") { return true }
        return false
    }

    /// In the store rather than `@State`, so a card rebuilt mid-save can't send a second create.
    private var saving: Bool {
        if case .bool(true)? = store.value(env, "saving") { return true }
        return false
    }

    var body: some View {
        let ink = TabStatblockInk(isDark: ChatVizPalette(theme: theme).isDark)
        ChatVizCard(icon: ChatRichBlockKind.statblock.symbol, title: spec.title ?? spec.name, subtitle: spec.subtitle()) {
            actions
        } content: {
            VStack(alignment: .leading, spacing: 0) {
                VStack(alignment: .leading, spacing: 8) {
                    heading(ink)
                    switch spec.kind {
                    case .creature: if let c = spec.creature { creatureBody(c, ink) }
                    case .spell: if let s = spec.spell { spellBody(s, ink) }
                    case .item: if let i = spec.item { itemBody(i, ink) }
                    }
                }
                .padding(14)
                .frame(maxWidth: .infinity, alignment: .leading)
                if !recent.isEmpty {
                    TabRollStrip(results: recent, ink: ink)
                }
            }
            .background(ink.paper)
        }
    }

    // MARK: Actions

    private var actions: some View {
        HStack(spacing: 10) {
            TabHeaderButton(symbol: "doc.on.doc", help: "Copy as markdown") {
                context.copyToClipboard("### \(spec.name)\n\n" + spec.markdownBody())
                context.showToast(ToastItemModel(id: "statblock.copy", title: "Copied \(spec.name)", tone: .success))
            }
            if env.allowSaveToKnowledge {
                if saving {
                    ProgressView().controlSize(.mini)
                } else {
                    TabHeaderButton(
                        symbol: saved ? "checkmark.circle" : "books.vertical",
                        help: saved ? "Saved to Knowledge" : "Save to Knowledge at \(spec.knowledgePath)"
                    ) {
                        save()
                    }
                    .disabled(saved)
                }
            }
        }
    }

    private func save() {
        guard !saving, !saved else { return }
        guard context.store.client != nil else {
            context.showToast(ToastItemModel(id: "statblock.knowledge", title: "Couldn’t save to Knowledge", tone: .error))
            return
        }
        store.set(env, "saving", .bool(true))
        let spec = spec, env = env, store = store
        Task {
            defer { store.set(env, "saving", nil) }
            do {
                let page = try await ChatRichBlockKnowledgeSaver.create(store: context.store, path: spec.knowledgePath) { spec.knowledgePage(at: $0, source: env.source) }
                store.set(env, "saved", .bool(true))
                context.showToast(ToastItemModel(id: "statblock.knowledge", title: "Saved to Knowledge", description: page.path, tone: .success))
            } catch {
                context.showToast(ToastItemModel(
                    id: "statblock.knowledge",
                    title: (error as? APIError)?.userMessage ?? "Couldn’t save to Knowledge",
                    tone: .error
                ))
            }
        }
    }

    // MARK: Rolling

    private func roll(_ expression: TabDiceExpression, _ label: String) {
        var dice = TabSystemDice()
        let result = expression.roll(mode: tabRollMode(), label: label, using: &dice)
        store.set(env, "rolls", TabStateCoding.encode(Array(([result] + recent).prefix(3))))
    }

    /// Text whose rolls are labelled `label`, except on a line of bare bonuses, where each roll is
    /// its own check and takes the words before it ("Perception").
    private func rollable(_ text: String, label: String, ink: TabStatblockInk, bareBonuses: Bool = false) -> some View {
        TabRollableText(text: text, bareBonuses: bareBonuses, size: theme.pointSize(.body), ink: ink) { expression, display, leadIn in
            roll(expression, bareBonuses ? leadIn ?? display : label.isEmpty ? display : label)
        }
    }

    // MARK: Shared pieces

    private func heading(_ ink: TabStatblockInk) -> some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(spec.name)
                .font(.system(size: theme.pointSize(.title) + 3, weight: .bold, design: .serif).smallCaps())
                .foregroundStyle(ink.accent)
                .textSelection(.enabled)
            let descriptor = switch spec.kind {
            case .creature: spec.creature?.descriptor()
            case .spell: spec.spell?.descriptor()
            case .item: spec.item?.descriptor()
            }
            if let descriptor {
                Text(descriptor)
                    .font(.system(size: theme.pointSize(.body), design: .serif).italic())
                    .foregroundStyle(ink.text)
            }
        }
    }

    private func line(_ label: String, _ value: String, _ ink: TabStatblockInk) -> some View {
        HStack(alignment: .firstTextBaseline, spacing: 5) {
            Text(label)
                .font(.system(size: theme.pointSize(.body), weight: .bold, design: .serif))
                .foregroundStyle(ink.accent)
            Text(value)
                .font(.system(size: theme.pointSize(.body), design: .serif))
                .foregroundStyle(ink.text)
                .textSelection(.enabled)
        }
    }

    private func chip(_ text: String, _ expression: TabDiceExpression, label: String, ink: TabStatblockInk) -> some View {
        TabRollChip(text: text, size: theme.pointSize(.body), ink: ink) { roll(expression, label) }
    }

    // MARK: Creature

    @ViewBuilder
    private func creatureBody(_ c: ChatStatblockSpec.Creature, _ ink: TabStatblockInk) -> some View {
        TabRedRule(ink: ink)
        VStack(alignment: .leading, spacing: 3) {
            HStack(spacing: 16) {
                if let ac = c.ac { line("AC", ac, ink) }
                if let ini = c.initiativeModifier().map(Int.init) {
                    HStack(spacing: 5) {
                        Text("Initiative")
                            .font(.system(size: theme.pointSize(.body), weight: .bold, design: .serif))
                            .foregroundStyle(ink.accent)
                        chip("\(TabRules.signed(ini)) (\(10 + ini))", .d20(ini), label: "Initiative", ink: ink)
                    }
                }
            }
            if c.hp != nil || c.hitDice != nil {
                HStack(spacing: 5) {
                    Text("HP")
                        .font(.system(size: theme.pointSize(.body), weight: .bold, design: .serif))
                        .foregroundStyle(ink.accent)
                    if let hp = c.hp {
                        Text("\(hp)")
                            .font(.system(size: theme.pointSize(.body), design: .serif))
                            .foregroundStyle(ink.text)
                    }
                    if let dice = c.hitDice {
                        if let expression = c.hitDiceExpression {
                            chip("(\(dice))", expression, label: "Hit points", ink: ink)
                        } else {
                            Text("(\(dice))")
                                .font(.system(size: theme.pointSize(.body), design: .serif))
                                .foregroundStyle(ink.text)
                        }
                    }
                }
            }
            if let speed = c.speed { line("Speed", speed, ink) }
        }
        if !c.abilities.isEmpty {
            TabRedRule(ink: ink)
            abilityTable(c, ink)
        }
        let details = c.detailLines()
        if !details.isEmpty || c.challengeLine() != nil {
            TabRedRule(ink: ink)
            VStack(alignment: .leading, spacing: 3) {
                ForEach(Array(details.enumerated()), id: \.offset) { _, detail in
                    rollable("**\(detail.label)** \(detail.text)", label: detail.label, ink: ink, bareBonuses: detail.label == "Skills")
                }
                if let cr = c.challengeLine() { line("CR", cr, ink) }
            }
        }
        ForEach(Array(c.sections().enumerated()), id: \.offset) { _, section in
            VStack(alignment: .leading, spacing: 5) {
                Text(section.title)
                    .font(.system(size: theme.pointSize(.heading) + 1, weight: .semibold, design: .serif).smallCaps())
                    .foregroundStyle(ink.accent)
                    .padding(.top, 6)
                Rectangle().fill(ink.accent.opacity(0.6)).frame(height: 1)
                ForEach(Array(section.entries.enumerated()), id: \.offset) { _, entry in
                    rollable(Self.entryMarkdown(entry), label: entry.name ?? section.title, ink: ink)
                }
            }
        }
    }

    private static func entryMarkdown(_ entry: ChatStatblockSpec.Entry) -> String {
        guard let name = entry.name else { return entry.text }
        return "***\(name)\(name.hasSuffix(".") ? "" : ".")*** \(entry.text)"
    }

    private func abilityTable(_ c: ChatStatblockSpec.Creature, _ ink: TabStatblockInk) -> some View {
        let small = theme.pointSize(.micro)
        return Grid(alignment: .center, horizontalSpacing: 4, verticalSpacing: 3) {
            GridRow {
                Color.clear.gridCellUnsizedAxes([.horizontal, .vertical])
                ForEach(TabAbility.allCases, id: \.self) { ability in
                    Text(ability.label())
                        .font(.system(size: theme.pointSize(.small), weight: .bold, design: .serif))
                        .foregroundStyle(ink.accent)
                        .help(ability.name())
                }
            }
            GridRow {
                Color.clear.gridCellUnsizedAxes([.horizontal, .vertical])
                ForEach(TabAbility.allCases, id: \.self) { ability in
                    Text(c.score(ability: ability).map(String.init) ?? "—")
                        .font(.system(size: theme.pointSize(.body), design: .serif).monospacedDigit())
                        .foregroundStyle(ink.text)
                }
            }
            GridRow {
                Text("MOD").font(.system(size: small, weight: .semibold)).foregroundStyle(ink.muted)
                ForEach(TabAbility.allCases, id: \.self) { ability in
                    if let mod = c.modifier(ability: ability).map(Int.init) {
                        chip(TabRules.signed(mod), .d20(mod), label: "\(ability.name()) check", ink: ink)
                    } else {
                        Text("—").foregroundStyle(ink.muted)
                    }
                }
            }
            GridRow {
                Text("SAVE").font(.system(size: small, weight: .semibold)).foregroundStyle(ink.muted)
                ForEach(TabAbility.allCases, id: \.self) { ability in
                    if let save = c.save(ability: ability).map(Int.init) {
                        chip(TabRules.signed(save), .d20(save), label: "\(ability.name()) save", ink: ink)
                    } else {
                        Text("—").foregroundStyle(ink.muted)
                    }
                }
            }
        }
        .frame(maxWidth: .infinity)
        .padding(.vertical, 4)
    }

    // MARK: Spell

    @ViewBuilder
    private func spellBody(_ s: ChatStatblockSpec.Spell, _ ink: TabStatblockInk) -> some View {
        if s.concentration || s.ritual {
            HStack(spacing: 6) {
                if s.concentration { TabTag(text: "Concentration", color: ink.accent) }
                if s.ritual { TabTag(text: "Ritual", color: ink.accent) }
            }
        }
        TabRedRule(ink: ink)
        if !s.detailLines().isEmpty {
            VStack(alignment: .leading, spacing: 3) {
                ForEach(Array(s.detailLines().enumerated()), id: \.offset) { _, detail in
                    line("\(detail.label):", detail.text, ink)
                }
            }
            TabRedRule(ink: ink)
        }
        if let text = s.text { rollable(text, label: spec.name, ink: ink) }
        if let higher = s.higherLevels {
            rollable("***Using a Higher-Level Spell Slot.*** \(higher)", label: "\(spec.name), higher level", ink: ink)
        }
    }

    // MARK: Item

    @ViewBuilder
    private func itemBody(_ i: ChatStatblockSpec.Item, _ ink: TabStatblockInk) -> some View {
        if i.weapon != nil || i.armor != nil { TabRedRule(ink: ink) }
        if let w = i.weapon {
            VStack(alignment: .leading, spacing: 6) {
                if let damage = w.damage { rollable("**Damage:** \(damage)", label: "\(spec.name) damage", ink: ink) }
                if !w.properties.isEmpty || w.mastery != nil {
                    TabFlowLayout(spacing: 5) {
                        ForEach(w.properties, id: \.self) { property in
                            TabTag(text: property, color: ink.muted)
                                .help(ccChatTabWeaponPropertyHelp(property: property) ?? property)
                        }
                        if let m = w.mastery {
                            let known = TabRules.mastery(m)
                            TabTag(text: "Mastery: \(known?.name ?? m)", color: ink.accent, filled: true)
                                .help(known?.help ?? "Weapon mastery")
                        }
                    }
                }
            }
        }
        if let a = i.armor {
            VStack(alignment: .leading, spacing: 3) {
                if let ac = a.ac { line("AC:", ac, ink) }
                if let s = a.strength { line("Strength:", s, ink) }
                if let s = a.stealth { line("Stealth:", s, ink) }
            }
        }
        if let text = i.text {
            TabRedRule(ink: ink)
            rollable(text, label: spec.name, ink: ink)
        }
    }
}

// MARK: - Stat block pieces

/// The tapered red rule between stat block sections.
private struct TabRedRule: View {
    let ink: TabStatblockInk

    var body: some View {
        LinearGradient(colors: [ink.accent, ink.accent.opacity(0.15)], startPoint: .leading, endPoint: .trailing)
            .frame(height: 2)
            .padding(.vertical, 2)
    }
}

/// Stat block text whose dice and attack bonuses roll when clicked. The rolls are links inside one
/// `Text`, so they wrap with the words and the markdown emphasis around them still renders.
private struct TabRollableText: View {
    let text: String
    var bareBonuses = false
    let size: Double
    let ink: TabStatblockInk
    /// The roll, its text as written, and the words before it.
    let onRoll: (TabDiceExpression, String, String?) -> Void

    var body: some View {
        let segments = ccChatTabRollSegments(text: text, bareBonuses: bareBonuses)
        Text(attributed(segments))
            .font(.system(size: size, design: .serif))
            .foregroundStyle(ink.text)
            .tint(ink.roll)
            .fixedSize(horizontal: false, vertical: true)
            .frame(maxWidth: .infinity, alignment: .leading)
            .environment(\.openURL, OpenURLAction { url in
                guard let index = TabRollText.rollIndex(url), segments.indices.contains(index),
                      case .roll(let display, let expression) = segments[index] else { return .systemAction }
                onRoll(expression, display, TabRollText.leadIn(segments, before: index))
                return .handled
            })
            .help(segments.contains { if case .roll = $0 { true } else { false } } ? tabRollHelp : "")
    }

    private func attributed(_ segments: [TabRollSegment]) -> AttributedString {
        let markdown = TabRollText.markdown(segments)
        var out = (try? AttributedString(markdown: markdown, options: .init(interpretedSyntax: .inlineOnlyPreservingWhitespace)))
            ?? AttributedString(text)
        let rolls = out.runs
            .filter { $0.link.flatMap(TabRollText.rollIndex) != nil }
            .map { ($0.range, $0.inlinePresentationIntent ?? []) }
        for (range, intent) in rolls {
            out[range][AttributeScopes.SwiftUIAttributes.UnderlineStyleAttribute.self] = Text.LineStyle(pattern: .dot)
            out[range].inlinePresentationIntent = intent.union(.stronglyEmphasized)
        }
        return out
    }
}

/// A standalone roll: an initiative, a hit dice total, an ability's MOD or SAVE.
private struct TabRollChip: View {
    let text: String
    let size: Double
    let ink: TabStatblockInk
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            Text(text)
                .font(.system(size: size, weight: .semibold, design: .serif).monospacedDigit())
                .foregroundStyle(ink.roll)
                .padding(.horizontal, 4)
                .padding(.vertical, 1)
                .background(ink.roll.opacity(0.12), in: RoundedRectangle(cornerRadius: 4))
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .help(tabRollHelp)
        .accessibilityLabel("Roll \(text)")
    }
}

/// The last three rolls along the bottom of the stat block, newest first.
private struct TabRollStrip: View {
    @Environment(\.vesperTheme) private var theme
    let results: [TabRollResult]
    let ink: TabStatblockInk

    var body: some View {
        HStack(alignment: .top, spacing: 14) {
            Image(systemName: "dice")
                .foregroundStyle(ink.muted)
            ForEach(Array(results.enumerated()), id: \.offset) { i, result in
                pill(result)
                    .opacity(i == 0 ? 1 : 0.7)
            }
            Spacer(minLength: 0)
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 8)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(ink.strip)
        .overlay(alignment: .top) { Rectangle().fill(ink.accent.opacity(0.35)).frame(height: 1) }
        .accessibilityElement(children: .combine)
        .accessibilityLabel("Recent rolls")
    }

    private func pill(_ r: TabRollResult) -> some View {
        let micro = theme.pointSize(.micro)
        let tone: Color? = r.isNatural20 ? ChatVizPalette.toneTextColor("positive", theme: theme)
            : r.isNatural1 ? ChatVizPalette.toneTextColor("negative", theme: theme) : nil
        return VStack(alignment: .leading, spacing: 2) {
            HStack(spacing: 4) {
                Text(r.label ?? r.notation)
                    .font(.system(size: theme.pointSize(.small), weight: .semibold))
                    .foregroundStyle(ink.text)
                    .lineLimit(1)
                if r.mode != .normal {
                    Text(r.mode == .advantage ? "ADV" : "DIS")
                        .font(.system(size: micro, weight: .bold))
                        .foregroundStyle(ink.accent)
                }
            }
            HStack(spacing: 4) {
                Text(r.notation)
                    .font(.system(size: micro, design: .monospaced))
                    .foregroundStyle(ink.muted)
                HStack(spacing: 2) {
                    ForEach(Array(r.dice.enumerated()), id: \.offset) { _, die in
                        Text(die.negative ? "-\(die.value)" : "\(die.value)")
                            .font(.system(size: micro, design: .monospaced))
                            .strikethrough(die.dropped)
                            .foregroundStyle(die.dropped ? ink.muted : ink.text)
                    }
                }
                Text("= \(r.total)")
                    .font(.system(size: theme.pointSize(.body), weight: .bold, design: .monospaced))
                    .foregroundStyle(tone ?? ink.text)
                if r.isNatural20 || r.isNatural1 {
                    Text(r.isNatural20 ? "NAT 20" : "NAT 1")
                        .font(.system(size: micro, weight: .bold))
                        .foregroundStyle(tone ?? ink.text)
                }
            }
        }
    }
}

/// A small outlined label: a weapon property, a spell tag, a condition.
struct TabTag: View {
    @Environment(\.vesperTheme) private var theme
    let text: String
    let color: Color
    var filled = false

    var body: some View {
        Text(text)
            .font(.system(size: theme.pointSize(.small), weight: .medium))
            .foregroundStyle(color)
            .padding(.horizontal, 6)
            .padding(.vertical, 2)
            .background(color.opacity(filled ? 0.16 : 0.06), in: RoundedRectangle(cornerRadius: 4))
            .overlay(RoundedRectangle(cornerRadius: 4).stroke(color.opacity(0.45)))
    }
}

/// An icon button for a card header, styled like the other cards' header actions.
struct TabHeaderButton: View {
    @Environment(\.vesperTheme) private var theme
    let symbol: String
    let help: String
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            Image(systemName: symbol)
                .imageScale(.small)
                .foregroundStyle(theme.palette.tertiaryText)
        }
        .buttonStyle(.plain)
        .help(help)
        .accessibilityLabel(help)
    }
}

/// Lays chips out in rows, wrapping when a row is full.
struct TabFlowLayout: Layout {
    var spacing: CGFloat = 6

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        let rows = arrange(width: proposal.width ?? .infinity, subviews: subviews)
        let height = rows.last.map { $0.y + $0.height } ?? 0
        let width = rows.map(\.width).max() ?? 0
        return CGSize(width: proposal.width.map { min($0, width) } ?? width, height: height)
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        for row in arrange(width: bounds.width, subviews: subviews) {
            var x = bounds.minX
            for index in row.indices {
                let size = subviews[index].sizeThatFits(.unspecified)
                subviews[index].place(at: CGPoint(x: x, y: bounds.minY + row.y), proposal: ProposedViewSize(size))
                x += size.width + spacing
            }
        }
    }

    private struct Row {
        var indices: [Int] = []
        var y: CGFloat = 0
        var width: CGFloat = 0
        var height: CGFloat = 0
    }

    private func arrange(width: CGFloat, subviews: Subviews) -> [Row] {
        var rows: [Row] = []
        var row = Row()
        for (index, subview) in subviews.enumerated() {
            let size = subview.sizeThatFits(.unspecified)
            if !row.indices.isEmpty, row.width + spacing + size.width > width {
                rows.append(row)
                row = Row(y: row.y + row.height + spacing)
            }
            row.width += (row.indices.isEmpty ? 0 : spacing) + size.width
            row.height = max(row.height, size.height)
            row.indices.append(index)
        }
        if !row.indices.isEmpty { rows.append(row) }
        return rows
    }
}

// MARK: - initiative

struct ChatInitiativeCardView: View {
    @Environment(\.vesperTheme) private var theme

    let spec: ChatInitiativeSpec
    let env: ChatRichBlockEnv

    private var store: ChatRichBlockStateStore { .shared }

    @State private var isAdding = false

    /// The stored tracker, nil until the card first appears and rolls.
    private var stored: TabInitiativeState? {
        TabStateCoding.decode(store.value(env, "tracker"), as: TabInitiativeState.self)
    }

    private func update(_ change: (inout TabInitiativeState) -> Void) {
        var state = stored ?? TabInitiativeState(spec: spec)
        change(&state)
        store.set(env, "tracker", TabStateCoding.encode(state))
    }

    var body: some View {
        let state = stored ?? TabInitiativeState(spec: spec)
        let order = state.order(spec)
        ChatVizCard(icon: ChatRichBlockKind.initiative.symbol, title: spec.title ?? ChatRichBlockKind.initiative.displayName, subtitle: "\(order.count) combatants") {
            HStack(spacing: 10) {
                TabHeaderButton(symbol: "person.badge.plus", help: "Add a combatant to the fight") {
                    isAdding = true
                }
                .popover(isPresented: $isAdding, arrowEdge: .bottom) {
                    TabAddCombatantForm { new in
                        update { s in
                            var dice = TabSystemDice()
                            s.add(new, spec: spec, dice: &dice)
                        }
                    }
                }
                if order.contains(where: { $0.combatant.initiative == nil }) {
                    TabHeaderButton(symbol: "dice", help: "Reroll initiative for everyone the card rolled") {
                        update { s in
                            var dice = TabSystemDice()
                            s.reroll(spec, dice: &dice)
                        }
                    }
                }
                TabHeaderButton(symbol: "arrow.counterclockwise", help: "Reset to the block as written: round, hit points and conditions, without anyone added") {
                    update { $0.reset(spec) }
                }
            }
        } content: {
            VStack(alignment: .leading, spacing: 0) {
                toolbar(state, order)
                Rectangle().fill(theme.palette.rowBorder).frame(height: 1)
                ForEach(order, id: \.id) { entry in
                    TabCombatantRow(
                        entry: entry,
                        isCurrent: entry.id == state.current,
                        sideColor: sideColor(entry.combatant.side),
                        sideTextColor: sideColor(entry.combatant.side, forText: true),
                        onDamage: { amount in update { $0.damage(entry.id, amount, spec: spec) } },
                        onHeal: { amount in update { $0.heal(entry.id, amount, spec: spec) } },
                        onAddCondition: { name in update { $0.addCondition(entry.id, name) } },
                        onRemoveCondition: { name in update { $0.removeCondition(entry.id, name) } },
                        onRemove: entry.isAdded ? { update { $0.remove(entry.id, spec: spec) } } : nil
                    )
                    if entry.id != order.last?.id {
                        Rectangle().fill(theme.palette.rowBorder).frame(height: 1)
                    }
                }
            }
        }
        .onAppear {
            guard stored == nil else { return }
            var dice = TabSystemDice()
            store.set(env, "tracker", TabStateCoding.encode(TabInitiativeState(spec: spec, dice: &dice)))
        }
    }

    private func toolbar(_ state: TabInitiativeState, _ order: [TabInitiativeEntry]) -> some View {
        let p = theme.palette
        let current = order.first { $0.id == state.current }
        return HStack(spacing: 8) {
            Text("Round \(state.round)")
                .font(.system(size: theme.pointSize(.heading), weight: .semibold).monospacedDigit())
                .foregroundStyle(p.text)
            if let current {
                Text("· \(current.combatant.name)’s turn")
                    .font(.system(size: theme.pointSize(.small)))
                    .foregroundStyle(p.secondaryText)
                    .lineLimit(1)
            }
            Spacer(minLength: 8)
            Button {
                update { $0.previous(spec) }
            } label: {
                Label("Previous turn", systemImage: "chevron.left")
                    .labelStyle(.iconOnly)
            }
            .buttonStyle(.vesper(.outline))
            .help("Previous turn")
            .disabled(state.round <= 1 && state.current == state.firstTurn(spec))
            Button {
                update { $0.next(spec) }
            } label: {
                Label("Next turn", systemImage: "chevron.right")
            }
            .buttonStyle(.vesper(.primary))
            .help("Next turn (wraps to the next round)")
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 8)
    }

    /// The side's stripe color, or with `forText` its label's, darkened where the stripe is too faint to read.
    private func sideColor(_ side: ChatInitiativeSpec.Side, forText: Bool = false) -> Color {
        let tone: String
        switch side {
        case .party: return theme.palette.accent
        case .neutral: return theme.palette.tertiaryText
        case .ally: tone = "done"
        case .enemy: tone = "negative"
        }
        return forText ? ChatVizPalette.toneTextColor(tone, theme: theme) : ChatVizPalette.toneColor(tone, theme: theme)
    }
}

/// One combatant: initiative, name and side, AC, hit points with damage and healing, conditions.
private struct TabCombatantRow: View {
    @Environment(\.vesperTheme) private var theme

    let entry: TabInitiativeEntry
    let isCurrent: Bool
    let sideColor: Color
    let sideTextColor: Color
    let onDamage: (Int) -> Void
    let onHeal: (Int) -> Void
    let onAddCondition: (String) -> Void
    let onRemoveCondition: (String) -> Void
    /// Set for a combatant added on the card, the only kind that can be taken out.
    let onRemove: (() -> Void)?

    @State private var amount = ""

    private var c: ChatInitiativeSpec.Combatant { entry.combatant }

    var body: some View {
        let p = theme.palette
        HStack(spacing: 0) {
            Rectangle().fill(sideColor).frame(width: 4)
            VStack(alignment: .leading, spacing: 6) {
                topLine
                controls
                    .padding(.leading, 57)
            }
            .padding(.horizontal, 10)
            .padding(.vertical, 8)
            .opacity(entry.isDown ? 0.55 : 1)
        }
        .background(isCurrent ? p.accent.opacity(0.09) : .clear)
        .accessibilityElement(children: .contain)
        .accessibilityLabel("\(c.name), \(c.side.label())\(isCurrent ? ", current turn" : "")")
    }

    private var topLine: some View {
        let p = theme.palette
        return HStack(spacing: 8) {
            Image(systemName: "arrowtriangle.right.fill")
                .font(.system(size: 9))
                .foregroundStyle(p.accent)
                .opacity(isCurrent ? 1 : 0)
                .accessibilityHidden(!isCurrent)
            HStack(spacing: 2) {
                Text(entry.total.map(String.init) ?? "–")
                    .font(.system(size: theme.pointSize(.heading), weight: .bold).monospacedDigit())
                    .foregroundStyle(p.text)
                    .frame(minWidth: 22, alignment: .trailing)
                if let summary = entry.rollSummary {
                    Image(systemName: "dice")
                        .font(.system(size: 10))
                        .foregroundStyle(p.tertiaryText)
                        .help(summary)
                        .accessibilityLabel(summary)
                }
            }
            .frame(minWidth: 40, alignment: .trailing)
            if entry.roll != nil, c.initiativeMode != .normal {
                Text(c.initiativeMode == .advantage ? "ADV" : "DIS")
                    .font(.system(size: theme.pointSize(.micro), weight: .bold))
                    .foregroundStyle(p.accent)
                    .help(c.initiativeMode == .advantage ? "Rolls initiative with Advantage" : "Rolls initiative with Disadvantage")
            }
            VStack(alignment: .leading, spacing: 0) {
                Text(c.name)
                    .font(.system(size: theme.pointSize(.body), weight: .semibold))
                    .foregroundStyle(p.text)
                    .lineLimit(1)
                Text(c.side.label())
                    .font(.system(size: theme.pointSize(.micro), weight: .medium))
                    .foregroundStyle(sideTextColor)
            }
            if entry.isDown {
                HStack(spacing: 3) {
                    Image(systemName: "heart.slash.fill")
                    Text("Down")
                }
                .font(.system(size: theme.pointSize(.micro), weight: .bold))
                .foregroundStyle(ChatVizPalette.toneTextColor("negative", theme: theme))
            }
            Spacer(minLength: 8)
            if let ac = c.ac {
                HStack(spacing: 3) {
                    Image(systemName: "shield.fill")
                        .font(.system(size: 11))
                        .foregroundStyle(p.tertiaryText)
                    Text("\(ac)")
                        .font(.system(size: theme.pointSize(.body), weight: .semibold).monospacedDigit())
                        .foregroundStyle(p.text)
                }
                .help("Armor Class \(ac)")
            }
            if let hp = entry.hp {
                hpBar(hp, c.maxHp ?? hp)
            }
            if let onRemove {
                Button(action: onRemove) {
                    Image(systemName: "xmark")
                        .font(.system(size: 9, weight: .bold))
                        .foregroundStyle(p.tertiaryText)
                }
                .buttonStyle(.plain)
                .help("Remove \(c.name) from the fight")
                .accessibilityLabel("Remove \(c.name) from the fight")
            }
        }
    }

    private func hpBar(_ hp: Int, _ maxHp: Int) -> some View {
        let p = theme.palette
        let fraction = maxHp > 0 ? Double(hp) / Double(maxHp) : 0
        let tone = fraction > 0.5 ? "done" : fraction > 0.25 ? "warning" : "negative"
        return HStack(spacing: 6) {
            ZStack(alignment: .leading) {
                Capsule().fill(p.rowBorder)
                Capsule().fill(ChatVizPalette.toneColor(tone, theme: theme)).frame(width: 72 * fraction)
            }
            .frame(width: 72, height: 6)
            Text("\(hp)/\(maxHp)")
                .font(.system(size: theme.pointSize(.small), design: .monospaced))
                .foregroundStyle(p.text)
                .frame(minWidth: 48, alignment: .trailing)
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("Hit points \(hp) of \(maxHp)")
    }

    private var controls: some View {
        let p = theme.palette
        let present = Set(entry.conditions.map { $0.lowercased() })
        return HStack(alignment: .center, spacing: 6) {
            if entry.hp != nil {
                TextField("HP", text: $amount)
                    .textFieldStyle(.roundedBorder)
                    .controlSize(.small)
                    .frame(width: 44)
                    .accessibilityLabel("Amount of damage or healing for \(c.name)")
                Button("Damage") { apply(onDamage) }
                    .controlSize(.small)
                    .disabled(Int(amount.trimmingCharacters(in: .whitespaces)) == nil)
                Button("Heal") { apply(onHeal) }
                    .controlSize(.small)
                    .disabled(Int(amount.trimmingCharacters(in: .whitespaces)) == nil)
            }
            TabFlowLayout(spacing: 4) {
                ForEach(entry.conditions, id: \.self) { condition in
                    Button {
                        onRemoveCondition(condition)
                    } label: {
                        HStack(spacing: 3) {
                            Text(condition)
                            Image(systemName: "xmark").font(.system(size: 8, weight: .bold))
                        }
                        .font(.system(size: theme.pointSize(.small), weight: .medium))
                        .foregroundStyle(p.text)
                        .padding(.horizontal, 6)
                        .padding(.vertical, 2)
                        .background(theme.swiftUIColor("state-progress", fallback: .orange).opacity(0.16), in: Capsule())
                    }
                    .buttonStyle(.plain)
                    .help("Remove \(condition)")
                }
                Menu {
                    ForEach(TabRules.conditions.filter { !present.contains($0.lowercased()) }, id: \.self) { condition in
                        Button(condition) { onAddCondition(condition) }
                    }
                } label: {
                    Label("Condition", systemImage: "plus")
                        .font(.system(size: theme.pointSize(.small)))
                }
                .menuStyle(.borderlessButton)
                .menuIndicator(.hidden)
                .fixedSize()
                .help("Add a condition")
            }
        }
    }

    private func apply(_ action: (Int) -> Void) {
        // The tracker takes the size of the amount and clamps it, so even Int.min is safe here.
        guard let n = Int(amount.trimmingCharacters(in: .whitespaces)) else { return }
        action(n)
        amount = ""
    }
}

/// The form behind the tracker's "Add a combatant" button. It stays open after adding, with its
/// fields kept, so a handful of the same summoned creature goes in one after another.
private struct TabAddCombatantForm: View {
    @Environment(\.vesperTheme) private var theme

    let onAdd: (TabNewCombatant) -> Void

    @State private var name = ""
    @State private var side: ChatInitiativeSpec.Side = .enemy
    @State private var rollsInitiative = true
    /// The bonus when the card rolls, the total otherwise.
    @State private var initiative = ""
    @State private var mode: TabRollMode = .normal
    @State private var hp = ""
    @State private var ac = ""
    @State private var lastAdded: String?
    @FocusState private var nameFocused: Bool

    private func number(_ text: String) -> Int? {
        TabRules.leadingInt(text.trimmingCharacters(in: .whitespaces))
    }

    /// Blank or a number in each numeric field; a fixed total needs its number.
    private var canAdd: Bool {
        let trimmedInitiative = initiative.trimmingCharacters(in: .whitespaces)
        let initiativeOK = trimmedInitiative.isEmpty ? rollsInitiative : number(trimmedInitiative) != nil
        let optionalOK = [hp, ac].allSatisfy { $0.trimmingCharacters(in: .whitespaces).isEmpty || number($0) != nil }
        return !name.trimmingCharacters(in: .whitespaces).isEmpty && initiativeOK && optionalOK
    }

    var body: some View {
        let p = theme.palette
        VStack(alignment: .leading, spacing: 10) {
            Text("Add a combatant")
                .font(.system(size: theme.pointSize(.body), weight: .semibold))
                .foregroundStyle(p.text)
            TextField("Name", text: $name)
                .textFieldStyle(.roundedBorder)
                .focused($nameFocused)
            Picker("Side", selection: $side) {
                ForEach(ChatInitiativeSpec.Side.allCases, id: \.self) { Text($0.label()).tag($0) }
            }
            .pickerStyle(.segmented)
            .labelsHidden()
            Picker("Initiative", selection: $rollsInitiative) {
                Text("Roll").tag(true)
                Text("Set total").tag(false)
            }
            .pickerStyle(.segmented)
            .labelsHidden()
            HStack(spacing: 6) {
                TextField(rollsInitiative ? "Bonus, e.g. +2" : "Initiative total", text: $initiative)
                    .textFieldStyle(.roundedBorder)
                if rollsInitiative {
                    Picker("Roll", selection: $mode) {
                        Text("Normal").tag(TabRollMode.normal)
                        Text("Advantage").tag(TabRollMode.advantage)
                        Text("Disadvantage").tag(TabRollMode.disadvantage)
                    }
                    .labelsHidden()
                    .fixedSize()
                }
            }
            HStack(spacing: 6) {
                TextField("HP", text: $hp)
                    .textFieldStyle(.roundedBorder)
                TextField("AC", text: $ac)
                    .textFieldStyle(.roundedBorder)
            }
            HStack {
                if let lastAdded {
                    Text("Added \(lastAdded)")
                        .font(.system(size: theme.pointSize(.small)))
                        .foregroundStyle(p.secondaryText)
                        .lineLimit(1)
                }
                Spacer(minLength: 8)
                Button("Add", action: submit)
                    .buttonStyle(.vesper(.primary))
                    .keyboardShortcut(.defaultAction)
                    .disabled(!canAdd)
            }
        }
        .padding(14)
        .frame(width: 300)
        .onAppear { nameFocused = true }
    }

    private func submit() {
        guard canAdd else { return }
        let value = number(initiative)
        let trimmedName = name.trimmingCharacters(in: .whitespacesAndNewlines)
        onAdd(TabNewCombatant(
            name: trimmedName,
            initiative: rollsInitiative ? nil : value,
            bonus: rollsInitiative ? value ?? 0 : 0,
            mode: rollsInitiative ? mode : .normal,
            hp: number(hp),
            ac: number(ac),
            side: side
        ))
        lastAdded = trimmedName
        nameFocused = true
    }
}
