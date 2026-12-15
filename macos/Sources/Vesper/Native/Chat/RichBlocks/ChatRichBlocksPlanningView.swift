import SwiftUI
import VesperCore

// MARK: - Planning and design rich block cards
//
// estimate, decision and positions here; palette, gauge and annotate in
// ChatRichBlocksPlanningView+Design.swift. The specs compute everything; these only draw.

// MARK: - Shared pieces

/// A small capsule that always carries its words, so meaning never rests on color alone.
struct PlanPill: View {
    @Environment(\.vesperTheme) private var theme
    let text: String
    let color: Color
    var icon: String? = nil

    var body: some View {
        HStack(spacing: 3) {
            if let icon {
                Image(systemName: icon).font(.system(size: theme.pointSize(.micro), weight: .semibold))
            }
            Text(text)
                .font(.system(size: theme.pointSize(.micro), weight: .semibold))
                .lineLimit(1)
        }
        .foregroundStyle(color)
        .padding(.horizontal, 6)
        .padding(.vertical, 2)
        .background(color.opacity(0.14), in: Capsule())
        .overlay(Capsule().stroke(color.opacity(0.35), lineWidth: 0.5))
        .fixedSize()
    }
}

/// A thin horizontal bar filled to a 0–1 fraction.
struct PlanMeter: View {
    @Environment(\.vesperTheme) private var theme
    let fraction: Double
    let color: Color
    var height: CGFloat = 6

    var body: some View {
        GeometryReader { geo in
            ZStack(alignment: .leading) {
                Capsule().fill(theme.palette.rowBorder)
                Capsule()
                    .fill(color)
                    .frame(width: geo.size.width * min(1, max(0, fraction)))
            }
        }
        .frame(height: height)
        .accessibilityHidden(true)
    }
}

/// An action's progress, held in the rich block state store so it survives row recycling and a
/// second click can't submit it twice.
enum PlanActionPhase: String {
    case idle
    case working
    case done

    @MainActor
    static func read(_ env: ChatRichBlockEnv, _ field: String) -> PlanActionPhase {
        if case .string(let raw)? = ChatRichBlockStateStore.shared.value(env, field) {
            return PlanActionPhase(rawValue: raw) ?? .idle
        }
        return .idle
    }

    @MainActor
    static func write(_ env: ChatRichBlockEnv, _ field: String, _ phase: PlanActionPhase) {
        ChatRichBlockStateStore.shared.set(env, field, phase == .idle ? nil : .string(phase.rawValue))
    }
}

/// A header icon button with a tooltip and an accessibility label.
struct PlanHeaderButton: View {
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

// MARK: - estimate

struct ChatEstimateCardView: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    let spec: ChatEstimateSpec
    let env: ChatRichBlockEnv

    var body: some View {
        ChatVizCard(
            icon: ChatRichBlockKind.estimate.symbol,
            title: spec.title ?? ChatRichBlockKind.estimate.displayName,
            subtitle: subtitle
        ) {
            PlanHeaderButton(symbol: "doc.on.doc", help: "Copy as markdown") {
                context.copyToClipboard(spec.markdownFallback())
                context.showToast(ToastItemModel(id: "estimate.copy", title: "Copied estimate", tone: .success))
            }
        } content: {
            VStack(alignment: .leading, spacing: 0) {
                table
                if let notes = spec.notes {
                    Rectangle().fill(theme.palette.rowBorder).frame(height: 1)
                    MarkdownView(markdown: notes, textStyle: .chat, chat: true)
                        .padding(.horizontal, 12)
                        .padding(.vertical, 8)
                        .frame(maxWidth: .infinity, alignment: .leading)
                }
            }
        }
    }

    /// "2 tasks · 23–37 min agent time".
    private var subtitle: String {
        var parts = ["\(spec.items.count) \(spec.items.count == 1 ? "task" : "tasks")"]
        let totals = spec.totals()
        if let agent = ChatEstimateTotals.text(totals.agentMinutes.map(ChatEstimateSpec.formatMinutes), partial: totals.partial.agentTime) {
            parts.append("\(agent) agent time")
        }
        return parts.joined(separator: " · ")
    }

    private var table: some View {
        let p = theme.palette
        let cols = spec.columns()
        let totals = spec.totals()
        return Grid(alignment: .leading, horizontalSpacing: 14, verticalSpacing: 0) {
            GridRow {
                header("Task")
                if cols.agentTime { header("Agent time").gridColumnAlignment(.trailing) }
                if cols.tokens { header("Tokens").gridColumnAlignment(.trailing) }
                if cols.cost { header("Cost").gridColumnAlignment(.trailing) }
                if cols.risk { header("Risk") }
                if cols.review { header("Your review").gridColumnAlignment(.trailing) }
            }
            .padding(.vertical, 6)
            Rectangle().fill(p.rowBorder).frame(height: 1).gridCellUnsizedAxes(.horizontal)
            ForEach(Array(spec.items.enumerated()), id: \.offset) { _, item in
                GridRow(alignment: .firstTextBaseline) {
                    VStack(alignment: .leading, spacing: 2) {
                        Text(item.task)
                            .font(.system(size: theme.pointSize(.small)))
                            .foregroundStyle(p.text)
                            .fixedSize(horizontal: false, vertical: true)
                        if let note = item.note {
                            Text(note)
                                .font(.system(size: theme.pointSize(.micro)))
                                .foregroundStyle(p.secondaryText)
                                .fixedSize(horizontal: false, vertical: true)
                        }
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                    if cols.agentTime { figure(item.agentMinutes.map(ChatEstimateSpec.formatMinutes)) }
                    if cols.tokens { figure(item.tokens.map(ChatEstimateSpec.formatTokens)) }
                    if cols.cost { figure(item.costUsd.map(ChatEstimateSpec.formatCost)) }
                    if cols.risk { riskPill(item.risk) }
                    if cols.review { figure(item.reviewMinutes.map(ChatEstimateSpec.formatMinutes)) }
                }
                .padding(.vertical, 6)
            }
            Rectangle().fill(p.rowBorder).frame(height: 1).gridCellUnsizedAxes(.horizontal)
            GridRow(alignment: .firstTextBaseline) {
                Text("Total")
                    .font(.system(size: theme.pointSize(.small), weight: .bold))
                    .foregroundStyle(p.text)
                if cols.agentTime { total(totals.agentMinutes.map(ChatEstimateSpec.formatMinutes), partial: totals.partial.agentTime) }
                if cols.tokens { total(totals.tokens.map(ChatEstimateSpec.formatTokens), partial: totals.partial.tokens) }
                if cols.cost { total(totals.costUsd.map(ChatEstimateSpec.formatCost), partial: totals.partial.cost) }
                if cols.risk { riskPill(totals.risk) }
                if cols.review { total(totals.reviewMinutes.map(ChatEstimateSpec.formatMinutes), partial: totals.partial.review) }
            }
            .padding(.vertical, 6)
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 2)
    }

    private func header(_ text: String) -> some View {
        Text(text)
            .font(.system(size: theme.pointSize(.micro), weight: .semibold))
            .foregroundStyle(theme.palette.secondaryText)
            .lineLimit(1)
            .fixedSize()
    }

    private func figure(_ text: String?, bold: Bool = false) -> some View {
        Text(text ?? "—")
            .font(.system(size: theme.pointSize(.small), weight: bold ? .bold : .regular).monospacedDigit())
            .foregroundStyle(text == nil ? theme.palette.tertiaryText : theme.palette.text)
            .lineLimit(1)
            .fixedSize()
            .accessibilityLabel(text ?? "none")
    }

    /// A footer figure; "≥" when some rows gave none, with a tooltip saying so.
    private func total(_ text: String?, partial: Bool) -> some View {
        figure(ChatEstimateTotals.text(text, partial: partial), bold: true)
            .help(partial ? "Some tasks don't give this figure, so the total is at least this" : "")
    }

    @ViewBuilder
    private func riskPill(_ risk: ChatEstimateRisk?) -> some View {
        if let risk {
            PlanPill(text: risk.label, color: ChatVizPalette.toneTextColor(risk.tone, theme: theme))
                .accessibilityLabel("\(risk.label) risk")
        } else {
            Text("—")
                .font(.system(size: theme.pointSize(.small)))
                .foregroundStyle(theme.palette.tertiaryText)
        }
    }
}

// MARK: - decision

struct ChatDecisionCardView: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    let spec: ChatDecisionSpec
    let env: ChatRichBlockEnv

    private static let knowledgeField = "knowledge"
    private static let ledgerField = "ledger"
    /// Where the page or the ledger's note landed, for the other button's help once it's disabled.
    private static let savedPathField = "savedPath"

    var body: some View {
        ChatVizCard(
            icon: ChatRichBlockKind.decision.symbol,
            title: spec.title ?? ChatRichBlockKind.decision.displayName,
            subtitle: spec.question
        ) {
            VStack(alignment: .leading, spacing: 12) {
                options
                if let rationale = spec.rationale {
                    section("Rationale") {
                        MarkdownView(markdown: rationale, textStyle: .chat, chat: true)
                    }
                }
                facts
                if let kill = spec.killCriteria { killCriteria(kill) }
                if env.allowSaveToKnowledge { actions }
            }
            .padding(12)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
    }

    // MARK: Options

    @ViewBuilder
    private var options: some View {
        let chosen = spec.chosenIndex().map(Int.init)
        if (2...3).contains(spec.options.count) {
            HStack(alignment: .top, spacing: 8) {
                ForEach(Array(spec.options.enumerated()), id: \.offset) { i, option in
                    optionCard(option, chosen: i == chosen)
                }
            }
        } else {
            VStack(alignment: .leading, spacing: 8) {
                ForEach(Array(spec.options.enumerated()), id: \.offset) { i, option in
                    optionCard(option, chosen: i == chosen)
                }
            }
        }
        if chosen == nil {
            PlanPill(text: "Undecided", color: theme.palette.secondaryText, icon: "questionmark.circle")
        }
    }

    private func optionCard(_ option: ChatDecisionOption, chosen: Bool) -> some View {
        let p = theme.palette
        let done = theme.swiftUIColor("state-done", fallback: .green)
        let error = theme.swiftUIColor("pill-blocked-fg", fallback: .red)
        return VStack(alignment: .leading, spacing: 6) {
            HStack(alignment: .firstTextBaseline, spacing: 6) {
                Text(option.name)
                    .font(.system(size: theme.pointSize(.small), weight: .semibold))
                    .foregroundStyle(p.text)
                    .fixedSize(horizontal: false, vertical: true)
                Spacer(minLength: 4)
                if chosen {
                    PlanPill(text: "Chosen", color: p.accent, icon: "checkmark.seal.fill")
                }
            }
            ForEach(Array(option.pros.enumerated()), id: \.offset) { _, pro in
                bullet("+", pro, color: done)
            }
            ForEach(Array(option.cons.enumerated()), id: \.offset) { _, con in
                bullet("−", con, color: error)
            }
        }
        .padding(10)
        .frame(maxWidth: .infinity, alignment: .topLeading)
        .background(chosen ? p.accent.opacity(0.07) : p.surface.opacity(0.5), in: RoundedRectangle(cornerRadius: 8))
        .overlay(RoundedRectangle(cornerRadius: 8).stroke(chosen ? p.accent : p.border, lineWidth: chosen ? 1.5 : 1))
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(chosen ? .isSelected : [])
    }

    private func bullet(_ sign: String, _ text: String, color: Color) -> some View {
        HStack(alignment: .firstTextBaseline, spacing: 5) {
            Text(sign)
                .font(.system(size: theme.pointSize(.small), weight: .bold, design: .monospaced))
                .foregroundStyle(color)
                .accessibilityLabel(sign == "+" ? "Pro:" : "Con:")
            Text(text)
                .font(.system(size: theme.pointSize(.small)))
                .foregroundStyle(theme.palette.secondaryText)
                .fixedSize(horizontal: false, vertical: true)
        }
    }

    // MARK: Facts

    private var facts: some View {
        HStack(alignment: .center, spacing: 16) {
            if let confidence = spec.confidence {
                HStack(spacing: 8) {
                    Text("Confidence")
                        .font(.system(size: theme.pointSize(.small)))
                        .foregroundStyle(theme.palette.secondaryText)
                    PlanMeter(fraction: Double(confidence) / 100, color: theme.palette.accent)
                        .frame(maxWidth: 160)
                    Text("\(confidence)%")
                        .font(.system(size: theme.pointSize(.small), weight: .semibold).monospacedDigit())
                        .foregroundStyle(theme.palette.text)
                }
                .accessibilityElement(children: .ignore)
                .accessibilityLabel("Confidence \(confidence) percent")
            }
            Label(spec.reviewLabel(), systemImage: "calendar.badge.clock")
                .font(.system(size: theme.pointSize(.small)))
                .foregroundStyle(theme.palette.secondaryText)
        }
    }

    private func killCriteria(_ text: String) -> some View {
        let warning = ChatVizPalette.toneTextColor("warning", theme: theme)
        return HStack(alignment: .top, spacing: 8) {
            Image(systemName: "exclamationmark.triangle.fill")
                .foregroundStyle(warning)
                .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 2) {
                Text("Kill criteria")
                    .font(.system(size: theme.pointSize(.micro), weight: .semibold))
                    .foregroundStyle(warning)
                Text(text)
                    .font(.system(size: theme.pointSize(.small)))
                    .foregroundStyle(theme.palette.text)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
        .padding(10)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(warning.opacity(0.1), in: RoundedRectangle(cornerRadius: 8))
        .overlay(RoundedRectangle(cornerRadius: 8).stroke(warning.opacity(0.4)))
    }

    private func section<Content: View>(_ label: String, @ViewBuilder content: () -> Content) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            Text(label)
                .font(.system(size: theme.pointSize(.micro), weight: .semibold))
                .foregroundStyle(theme.palette.secondaryText)
            content()
        }
    }

    // MARK: Actions

    /// Tracking also saves a note under Decisions/, so once either action has run (or while it
    /// runs) the other is off: one decision, one Knowledge record.
    private var actions: some View {
        let knowledge = PlanActionPhase.read(env, Self.knowledgeField)
        let ledger = PlanActionPhase.read(env, Self.ledgerField)
        let savedPath = savedPath
        let canTrack = spec.ledgerRequest != nil
        let trackHelp: String = switch (ledger, knowledge) {
        case (.done, _): savedPath.map { "Tracked in the Decision Ledger, with its note at \($0)" } ?? "Tracked in the Decision Ledger"
        case (_, .done): "Already saved as a page at \(savedPath ?? spec.knowledgePath); tracking would save a second note"
        case (_, .working): "Saving the page…"
        default: canTrack
            ? "Log it in the Decision Ledger with a review reminder in \(spec.reviewDays() == 1 ? "1 day" : "\(spec.reviewDays()) days"); this also saves a note under Decisions/ in Knowledge"
            : "Mark an option as chosen to track it in the Decision Ledger"
        }
        let saveHelp: String = switch (knowledge, ledger) {
        case (.done, _): "Saved at \(savedPath ?? spec.knowledgePath)"
        case (_, .done): savedPath.map { "The Decision Ledger already saved this decision to Knowledge at \($0)" }
            ?? "The Decision Ledger already saved this decision to Knowledge under Decisions/"
        case (_, .working): "Tracking in the Decision Ledger…"
        default: "Save only a Knowledge page at \(spec.knowledgePath), without tracking it in the ledger"
        }
        return HStack(spacing: 8) {
            Button {
                trackInLedger()
            } label: {
                Label(
                    ledger == .done ? "Tracked" : ledger == .working ? "Tracking…" : "Track in Decision Ledger",
                    systemImage: ledger == .done ? "checkmark" : "scalemass"
                )
            }
            .buttonStyle(.vesper(.primary))
            .disabled(ledger != .idle || knowledge != .idle || !canTrack)
            .help(trackHelp)

            Button {
                saveToKnowledge()
            } label: {
                Label(
                    knowledge == .done ? "Saved" : knowledge == .working ? "Saving…" : "Save as page only",
                    systemImage: knowledge == .done ? "checkmark" : "book.closed"
                )
            }
            .buttonStyle(.vesper())
            .disabled(knowledge != .idle || ledger != .idle)
            .help(saveHelp)

            if !canTrack {
                Text("No option is chosen yet, so there's nothing to track.")
                    .font(.system(size: theme.pointSize(.micro)))
                    .foregroundStyle(theme.palette.tertiaryText)
            }
        }
    }

    private var savedPath: String? {
        if case .string(let path)? = ChatRichBlockStateStore.shared.value(env, Self.savedPathField), !path.isEmpty {
            return path
        }
        return nil
    }

    /// Whether neither action has started, read from the state store so a rebuilt card can't
    /// submit twice.
    private var bothIdle: Bool {
        PlanActionPhase.read(env, Self.knowledgeField) == .idle && PlanActionPhase.read(env, Self.ledgerField) == .idle
    }

    private func saveToKnowledge() {
        guard bothIdle, context.store.client != nil else { return }
        PlanActionPhase.write(env, Self.knowledgeField, .working)
        let savedOn = Date()
        Task {
            do {
                let page = try await ChatRichBlockKnowledgeSaver.create(store: context.store, path: spec.knowledgePath) {
                    spec.knowledgePageInput(path: $0, savedOn: savedOn, source: env.source)
                }
                let path = page.path ?? spec.knowledgePath
                ChatRichBlockStateStore.shared.set(env, Self.savedPathField, .string(path))
                PlanActionPhase.write(env, Self.knowledgeField, .done)
                context.showToast(ToastItemModel(id: "decision.knowledge", title: "Saved to \(path)", tone: .success))
            } catch {
                PlanActionPhase.write(env, Self.knowledgeField, .idle)
                context.showToast(ToastItemModel(
                    id: "decision.knowledge.err",
                    title: (error as? APIError)?.userMessage ?? "Couldn’t save the decision to Knowledge",
                    tone: .error
                ))
            }
        }
    }

    private func trackInLedger() {
        guard bothIdle, let body = spec.ledgerRequest, context.store.client != nil else { return }
        PlanActionPhase.write(env, Self.ledgerField, .working)
        Task {
            do {
                let entry = try await context.store.mutate(WarRoomAPI.createStandaloneDecision(body), invalidating: WarRoomAPI.decisionsInvalidation)
                let path = entry.knowledgePath.trimmingCharacters(in: .whitespacesAndNewlines)
                ChatRichBlockStateStore.shared.set(env, Self.savedPathField, path.isEmpty ? nil : .string(path))
                PlanActionPhase.write(env, Self.ledgerField, .done)
                context.showToast(ToastItemModel(id: "decision.ledger", title: "Tracked in the Decision Ledger", tone: .success))
            } catch {
                PlanActionPhase.write(env, Self.ledgerField, .idle)
                context.showToast(ToastItemModel(
                    id: "decision.ledger.err",
                    title: (error as? APIError)?.userMessage ?? "Couldn’t track the decision",
                    tone: .error
                ))
            }
        }
    }
}

// MARK: - positions

struct ChatPositionsCardView: View {
    @Environment(\.vesperTheme) private var theme

    let spec: ChatPositionsSpec
    let env: ChatRichBlockEnv

    var body: some View {
        ChatVizCard(
            icon: ChatRichBlockKind.positions.symbol,
            title: spec.title ?? ChatRichBlockKind.positions.displayName,
            subtitle: spec.question
        ) {
            VStack(alignment: .leading, spacing: 10) {
                tallyStrip
                ForEach(Array(spec.positions.enumerated()), id: \.offset) { _, position in
                    row(position)
                }
                if let verdict = spec.verdict { verdictCallout(verdict) }
            }
            .padding(12)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
    }

    private func color(_ side: ChatStanceSide) -> Color {
        ChatVizPalette.toneColor(side.tone, theme: theme)
    }

    private func textColor(_ side: ChatStanceSide) -> Color {
        ChatVizPalette.toneTextColor(side.tone, theme: theme)
    }

    private var tallyStrip: some View {
        let tally = spec.tally()
        let total = max(1, tally.reduce(0) { $0 + Int($1.count) })
        return VStack(alignment: .leading, spacing: 4) {
            GeometryReader { geo in
                let gaps = CGFloat(max(0, tally.count - 1)) * 2
                HStack(spacing: 2) {
                    ForEach(Array(tally.enumerated()), id: \.offset) { _, entry in
                        Rectangle()
                            .fill(color(entry.side))
                            .frame(width: max(0, geo.size.width - gaps) * CGFloat(entry.count) / CGFloat(total))
                    }
                }
            }
            .frame(height: 6)
            .clipShape(Capsule())
            .accessibilityHidden(true)
            Text(spec.tallyText())
                .font(.system(size: theme.pointSize(.micro)).monospacedDigit())
                .foregroundStyle(theme.palette.secondaryText)
        }
    }

    private func row(_ position: ChatPosition) -> some View {
        let p = theme.palette
        let tint = textColor(position.stance.side)
        return HStack(alignment: .top, spacing: 10) {
            Text(position.initials())
                .font(.system(size: theme.pointSize(.micro), weight: .bold))
                .foregroundStyle(tint)
                .frame(width: 28, height: 28)
                .background(tint.opacity(0.15), in: Circle())
                .overlay(Circle().stroke(tint.opacity(0.4)))
                .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 4) {
                HStack(alignment: .center, spacing: 8) {
                    Text(position.who)
                        .font(.system(size: theme.pointSize(.small), weight: .semibold))
                        .foregroundStyle(p.text)
                    PlanPill(text: position.stance.label, color: tint)
                    Spacer(minLength: 8)
                    if let confidence = position.confidence {
                        PlanMeter(fraction: Double(confidence) / 100, color: color(position.stance.side), height: 4)
                            .frame(width: 60)
                        Text("\(confidence)%")
                            .font(.system(size: theme.pointSize(.micro)).monospacedDigit())
                            .foregroundStyle(p.secondaryText)
                            .accessibilityLabel("Confidence \(confidence) percent")
                    }
                }
                if let summary = position.summary {
                    Text(summary)
                        .font(.system(size: theme.pointSize(.small)))
                        .foregroundStyle(p.secondaryText)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
        }
        .accessibilityElement(children: .combine)
    }

    private func verdictCallout(_ verdict: String) -> some View {
        let accent = theme.palette.accent
        return HStack(alignment: .top, spacing: 8) {
            Image(systemName: "checkmark.circle.fill")
                .foregroundStyle(accent)
                .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 2) {
                Text("Verdict")
                    .font(.system(size: theme.pointSize(.micro), weight: .semibold))
                    .foregroundStyle(accent)
                MarkdownView(markdown: verdict, textStyle: .chat, chat: true)
            }
        }
        .padding(10)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(accent.opacity(0.08), in: RoundedRectangle(cornerRadius: 8))
        .overlay(RoundedRectangle(cornerRadius: 8).stroke(accent.opacity(0.35)))
    }
}
