import SwiftUI
import VesperCore

// MARK: - View 1: Active War Room Deliberation

struct WarRoomDeliberationView: View {
    @Environment(\.vesperTheme) private var theme

    let detail: WarRoomSessionDetail
    @Binding var activePhase: WarRoomPhase
    let running: Bool
    let onRerun: (String) -> Void
    let onCommit: () -> Void
    let onOpenKnowledge: (WarRoomDecisionEntry) -> Void
    let onRecordOutcome: (WarRoomDecisionEntry) -> Void

    @State private var expandedEntryIds: Set<String> = []

    private var personas: [WarRoomPersonaProfile] {
        detail.personas.isEmpty ? detail.session.personas : detail.personas
    }

    private var blindByPersonaId: [String: WarRoomEntry] {
        var map: [String: WarRoomEntry] = [:]
        for entry in detail.blindEntries {
            if let pid = entry.personaId { map[pid] = entry }
            map[entry.personaName.lowercased()] = entry
        }
        return map
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            deliberationHeader
            Divider().overlay(theme.palette.border)

            ScrollView {
                VStack(alignment: .leading, spacing: 20) {
                    if !detail.session.errorMessage.isEmpty {
                        HStack(spacing: 10) {
                            Image(systemName: "exclamationmark.octagon.fill")
                                .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
                            Text(detail.session.errorMessage)
                                .vesperText(.small, theme)
                                .foregroundStyle(theme.palette.text)
                            Spacer()
                        }
                        .padding(12)
                        .background(
                            theme.swiftUIColor("pill-blocked-bg", fallback: Color.red.opacity(0.12)),
                            in: RoundedRectangle(cornerRadius: 8)
                        )
                    }

                    if !detail.session.prompt.isEmpty {
                        promptBanner
                    }

                    switch activePhase {
                    case .blind:
                        blindPapersSection
                    case .redTeam:
                        redTeamSection
                    case .synthesis:
                        synthesisSection
                    }
                }
                .padding(24)
                .frame(maxWidth: .infinity, alignment: .leading)
            }
        }
    }

    private var deliberationHeader: some View {
        VStack(alignment: .leading, spacing: 14) {
            HStack(alignment: .top, spacing: 14) {
                VStack(alignment: .leading, spacing: 6) {
                    HStack(spacing: 8) {
                        Text(detail.session.title.isEmpty ? "Untitled War Room" : detail.session.title)
                            .vesperText(.heading, theme)
                        TonePill(
                            label: WarRoomLogic.statusLabel(for: detail.session.status),
                            tone: WarRoomLogic.statusPillTone(for: detail.session.status)
                        )
                        if running {
                            ProgressView()
                                .controlSize(.small)
                        }
                    }

                    HStack(spacing: 10) {
                        if !personas.isEmpty {
                            HStack(spacing: -6) {
                                ForEach(personas.prefix(6)) { persona in
                                    WorkPersonaAvatarView(
                                        id: persona.id,
                                        handle: nil,
                                        name: persona.name,
                                        size: 22,
                                        preferCharacter: true
                                    )
                                    .overlay(Circle().stroke(theme.palette.background, lineWidth: 1.5))
                                }
                            }
                            Text(personas.map(\.name).joined(separator: " \u{00B7} "))
                                .vesperText(.small, theme)
                                .foregroundStyle(theme.palette.secondaryText)
                                .lineLimit(1)
                        }
                        if !detail.session.updatedAt.isEmpty {
                            Text("\u{00B7} Updated \(APIDate.timeline(detail.session.updatedAt))")
                                .vesperText(.small, theme)
                                .foregroundStyle(theme.palette.tertiaryText)
                        }
                    }
                }

                Spacer()

                HStack(spacing: 8) {
                    Button {
                        onRerun("all")
                    } label: {
                        Label(running ? "Running\u{2026}" : "Re-run", systemImage: "play.fill")
                    }
                    .buttonStyle(.vesper())
                    .disabled(running)

                    if detail.session.status == "ready" || detail.session.synthesis != nil {
                        Button {
                            onCommit()
                        } label: {
                            Label("Commit Decision", systemImage: "checkmark.seal.fill")
                        }
                        .buttonStyle(.vesper(.primary))
                        .disabled(running)
                    }
                }
            }

            // 3-step interactive phase stepper pill
            HStack(spacing: 6) {
                ForEach(WarRoomPhase.allCases, id: \.self) { phase in
                    let isSelected = activePhase == phase
                    let badgeCount: Int = switch phase {
                    case .blind: detail.blindEntries.count
                    case .redTeam: detail.redTeamEntries.count
                    case .synthesis: detail.session.synthesis == nil ? 0 : 1
                    }
                    Button {
                        activePhase = phase
                    } label: {
                        HStack(spacing: 6) {
                            Text("\(phase.stepNumber)")
                                .font(.system(size: 10, weight: .bold, design: .rounded))
                                .foregroundStyle(isSelected ? theme.swiftUIColor("text-on-accent", fallback: .white) : theme.palette.secondaryText)
                                .frame(width: 18, height: 18)
                                .background(
                                    isSelected ? theme.palette.accent : theme.palette.border.opacity(0.6),
                                    in: Circle()
                                )
                            Text(phase.shortLabel)
                                .font(.system(size: theme.pointSize(.small), weight: isSelected ? .semibold : .medium))
                                .foregroundStyle(isSelected ? theme.palette.text : theme.palette.secondaryText)
                            if badgeCount > 0 && phase != .synthesis {
                                Text("\(badgeCount)")
                                    .font(.system(size: 10, weight: .semibold, design: .monospaced))
                                    .foregroundStyle(isSelected ? theme.palette.accent : theme.palette.tertiaryText)
                                    .padding(.horizontal, 5)
                                    .padding(.vertical, 1)
                                    .background(theme.palette.surface, in: Capsule())
                            }
                        }
                        .padding(.horizontal, 11)
                        .padding(.vertical, 6)
                        .background(
                            isSelected ? theme.swiftUIColor("accent-soft", fallback: theme.palette.selected) : theme.palette.surface,
                            in: Capsule()
                        )
                        .overlay(
                            Capsule().stroke(isSelected ? theme.palette.accent.opacity(0.45) : theme.palette.border, lineWidth: 1)
                        )
                    }
                    .buttonStyle(.plain)

                    if phase != .synthesis {
                        Image(systemName: "chevron.right")
                            .font(.system(size: 10, weight: .semibold))
                            .foregroundStyle(theme.palette.tertiaryText)
                    }
                }
                Spacer()
            }
        }
        .padding(.horizontal, 24)
        .padding(.vertical, 16)
        .background(theme.palette.background)
    }

    private var promptBanner: some View {
        VStack(alignment: .leading, spacing: 6) {
            Text("DECISION PROMPT")
                .font(.system(size: 10, weight: .semibold))
                .tracking(0.6)
                .foregroundStyle(theme.palette.tertiaryText)
            Text(detail.session.prompt)
                .vesperText(.body, theme)
                .foregroundStyle(theme.palette.text)
            if !detail.session.contextSummary.isEmpty {
                Text(detail.session.contextSummary)
                    .vesperText(.small, theme)
                    .foregroundStyle(theme.palette.secondaryText)
                    .padding(.top, 2)
            }
        }
        .padding(14)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(theme.palette.surface, in: RoundedRectangle(cornerRadius: 10))
        .overlay(RoundedRectangle(cornerRadius: 10).stroke(theme.palette.border))
    }

    // MARK: Phase 1 — Blind Position Papers

    @ViewBuilder
    private var blindPapersSection: some View {
        VStack(alignment: .leading, spacing: 14) {
            HStack {
                VStack(alignment: .leading, spacing: 2) {
                    Text("Phase 1 \u{2014} Blind Position Papers")
                        .vesperText(.heading, theme)
                    Text(WarRoomPhase.blind.subtitle)
                        .vesperText(.small, theme)
                        .foregroundStyle(theme.palette.secondaryText)
                }
                Spacer()
                HStack(spacing: 5) {
                    Image(systemName: "lock.shield.fill")
                        .font(.system(size: 11))
                    Text("Isolated \u{00B7} Zero Sibling Context")
                        .font(.system(size: theme.pointSize(.small), weight: .medium))
                }
                .foregroundStyle(theme.palette.secondaryText)
                .padding(.horizontal, 10)
                .padding(.vertical, 5)
                .background(theme.palette.surface, in: Capsule())
                .overlay(Capsule().stroke(theme.palette.border))
            }

            if detail.blindEntries.isEmpty {
                phaseEmptyCard(
                    icon: "lock.doc",
                    title: "No blind position papers yet",
                    message: "Run deliberation to collect independent position papers from each selected persona in strict isolation.",
                    actionTitle: "Run Blind Deliberation",
                    action: { onRerun("all") }
                )
            } else {
                LazyVGrid(
                    columns: [GridItem(.adaptive(minimum: 320, maximum: 520), spacing: 16, alignment: .top)],
                    alignment: .leading,
                    spacing: 16
                ) {
                    ForEach(detail.blindEntries) { entry in
                        blindPaperCard(entry)
                    }
                }
            }
        }
    }

    private func blindPaperCard(_ entry: WarRoomEntry) -> some View {
        let accentColor = Color(cssHex: entry.personaColor) ?? theme.palette.accent
        let isExpanded = expandedEntryIds.contains(entry.id)

        return VStack(alignment: .leading, spacing: 0) {
            // 3pt persona color top accent bar
            Rectangle()
                .fill(accentColor)
                .frame(height: 3)

            VStack(alignment: .leading, spacing: 12) {
                // Header: Avatar, name/role, lock pill
                HStack(alignment: .center, spacing: 10) {
                    WorkPersonaAvatarView(
                        id: entry.personaId,
                        handle: nil,
                        name: entry.personaName,
                        size: 28,
                        preferCharacter: true
                    )
                    VStack(alignment: .leading, spacing: 1) {
                        Text(entry.personaName)
                            .font(.system(size: theme.pointSize(.body), weight: .semibold))
                            .foregroundStyle(theme.palette.text)
                        if !entry.personaRole.isEmpty {
                            Text(entry.personaRole)
                                .vesperText(.small, theme)
                                .foregroundStyle(theme.palette.secondaryText)
                                .lineLimit(1)
                        }
                    }
                    Spacer()
                    HStack(spacing: 4) {
                        Image(systemName: "lock.fill")
                            .font(.system(size: 9))
                        Text("Blind")
                            .font(.system(size: 10, weight: .medium))
                    }
                    .foregroundStyle(theme.palette.tertiaryText)
                    .padding(.horizontal, 7)
                    .padding(.vertical, 3)
                    .background(theme.palette.background, in: Capsule())
                    .overlay(Capsule().stroke(theme.palette.border))
                }

                // Stance + Confidence gauge
                VStack(alignment: .leading, spacing: 6) {
                    HStack(spacing: 8) {
                        if !entry.stance.isEmpty {
                            Text(entry.stance)
                                .font(.system(size: theme.pointSize(.small), weight: .semibold))
                                .foregroundStyle(accentColor)
                                .padding(.horizontal, 8)
                                .padding(.vertical, 3)
                                .background(accentColor.opacity(0.14), in: Capsule())
                        }
                        Spacer()
                        Text("\(entry.confidencePct)% confidence")
                            .font(.system(size: theme.pointSize(.small), weight: .semibold, design: .monospaced))
                            .foregroundStyle(theme.palette.text)
                    }

                    GeometryReader { geo in
                        ZStack(alignment: .leading) {
                            Capsule()
                                .fill(theme.swiftUIColor("track", fallback: Color.secondary.opacity(0.15)))
                            Capsule()
                                .fill(accentColor)
                                .frame(width: max(4, geo.size.width * CGFloat(max(0, min(100, entry.confidencePct))) / 100.0))
                        }
                    }
                    .frame(height: 5)
                }

                if !entry.summary.isEmpty {
                    Text(entry.summary)
                        .vesperText(.body, theme)
                        .foregroundStyle(theme.palette.text)
                }

                if !entry.assumptions.isEmpty {
                    bulletSection(
                        title: "KEY ASSUMPTIONS",
                        items: entry.assumptions,
                        bulletIcon: "checkmark.circle",
                        bulletColor: theme.palette.accent
                    )
                }

                if !entry.risks.isEmpty {
                    bulletSection(
                        title: "KEY RISKS",
                        items: entry.risks,
                        bulletIcon: "exclamationmark.triangle",
                        bulletColor: theme.swiftUIColor("state-human", fallback: .orange)
                    )
                }

                if !entry.bodyMarkdown.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                    Divider().overlay(theme.palette.rowBorder)
                    Button {
                        if isExpanded {
                            expandedEntryIds.remove(entry.id)
                        } else {
                            expandedEntryIds.insert(entry.id)
                        }
                    } label: {
                        HStack(spacing: 5) {
                            Image(systemName: isExpanded ? "chevron.down" : "chevron.right")
                                .font(.system(size: 10, weight: .semibold))
                            Text(isExpanded ? "Hide full position paper" : "Read full position paper")
                                .font(.system(size: theme.pointSize(.small), weight: .medium))
                            Spacer()
                            if !entry.modelUsed.isEmpty {
                                Text(entry.modelUsed)
                                    .font(.system(size: 10, design: .monospaced))
                                    .foregroundStyle(theme.palette.tertiaryText)
                            }
                        }
                        .foregroundStyle(theme.palette.secondaryText)
                    }
                    .buttonStyle(.plain)

                    if isExpanded {
                        MarkdownView(markdown: entry.bodyMarkdown, textStyle: .small)
                            .padding(.top, 4)
                    }
                }
            }
            .padding(16)
        }
        .background(theme.palette.surface, in: RoundedRectangle(cornerRadius: 10))
        .clipShape(RoundedRectangle(cornerRadius: 10))
        .overlay(RoundedRectangle(cornerRadius: 10).stroke(theme.palette.border))
    }

    // MARK: Phase 2 — Adversarial Red-Team / Pre-Mortem

    @ViewBuilder
    private var redTeamSection: some View {
        VStack(alignment: .leading, spacing: 14) {
            VStack(alignment: .leading, spacing: 2) {
                Text("Phase 2 \u{2014} Adversarial Red-Team & Pre-Mortem")
                    .vesperText(.heading, theme)
                Text(WarRoomPhase.redTeam.subtitle)
                    .vesperText(.small, theme)
                    .foregroundStyle(theme.palette.secondaryText)
            }

            if detail.redTeamEntries.isEmpty {
                phaseEmptyCard(
                    icon: "shield.lefthalf.filled",
                    title: "No red-team cross-examination yet",
                    message: "Once blind papers are written, each persona critiques a sibling's sharpest assumption and failure modes.",
                    actionTitle: "Run Red-Team Phase",
                    action: { onRerun("red_team") }
                )
            } else {
                VStack(alignment: .leading, spacing: 14) {
                    ForEach(detail.redTeamEntries) { entry in
                        redTeamCard(entry)
                    }
                }
            }
        }
    }

    private func redTeamCard(_ entry: WarRoomEntry) -> some View {
        let challengerColor = Color(cssHex: entry.personaColor) ?? theme.palette.accent
        let priorBlind = entry.personaId.flatMap { blindByPersonaId[$0] } ?? blindByPersonaId[entry.personaName.lowercased()]
        let shiftText = WarRoomLogic.confidenceAdjustmentText(
            blindConfidence: priorBlind?.confidencePct,
            redTeamConfidence: entry.confidencePct
        )
        let isExpanded = expandedEntryIds.contains(entry.id)

        return VStack(alignment: .leading, spacing: 12) {
            // [Challenger Avatar + Name] -> targets -> [Target Persona Badge]
            HStack(spacing: 10) {
                WorkPersonaAvatarView(
                    id: entry.personaId,
                    handle: nil,
                    name: entry.personaName,
                    size: 26,
                    preferCharacter: true
                )
                VStack(alignment: .leading, spacing: 1) {
                    Text(entry.personaName)
                        .font(.system(size: theme.pointSize(.body), weight: .semibold))
                        .foregroundStyle(theme.palette.text)
                    if !entry.personaRole.isEmpty {
                        Text(entry.personaRole)
                            .vesperText(.small, theme)
                            .foregroundStyle(theme.palette.tertiaryText)
                    }
                }

                HStack(spacing: 4) {
                    Image(systemName: "arrow.right")
                        .font(.system(size: 10, weight: .bold))
                    Text("targets")
                        .font(.system(size: 10, weight: .semibold))
                        .textCase(.uppercase)
                    Image(systemName: "arrow.right")
                        .font(.system(size: 10, weight: .bold))
                }
                .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))

                Text(entry.targetPersona.isEmpty ? "Sibling Consensus" : entry.targetPersona)
                    .font(.system(size: theme.pointSize(.small), weight: .semibold))
                    .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
                    .padding(.horizontal, 9)
                    .padding(.vertical, 4)
                    .background(
                        theme.swiftUIColor("pill-blocked-bg", fallback: Color.red.opacity(0.12)),
                        in: Capsule()
                    )

                Spacer()

                HStack(spacing: 6) {
                    Text("\(entry.confidencePct)%")
                        .font(.system(size: theme.pointSize(.small), weight: .semibold, design: .monospaced))
                        .foregroundStyle(theme.palette.text)
                    if let shiftText {
                        TonePill(
                            label: shiftText,
                            tone: shiftText.hasPrefix("-") ? "blocked" : (shiftText.hasPrefix("+") ? "done" : "neutral")
                        )
                    }
                }
            }

            if !entry.stance.isEmpty {
                Text(entry.stance)
                    .font(.system(size: theme.pointSize(.small), weight: .semibold))
                    .foregroundStyle(challengerColor)
            }

            if !entry.summary.isEmpty {
                Text(entry.summary)
                    .vesperText(.body, theme)
                    .foregroundStyle(theme.palette.text)
            }

            HStack(alignment: .top, spacing: 18) {
                if !entry.assumptions.isEmpty {
                    bulletSection(
                        title: "SHARPEST ASSUMPTION ATTACKS",
                        items: entry.assumptions,
                        bulletIcon: "bolt.fill",
                        bulletColor: theme.swiftUIColor("pill-blocked-fg", fallback: .red)
                    )
                    .frame(maxWidth: .infinity, alignment: .leading)
                }
                if !entry.risks.isEmpty {
                    bulletSection(
                        title: "PRE-MORTEM FAILURE MODES",
                        items: entry.risks,
                        bulletIcon: "flame.fill",
                        bulletColor: theme.swiftUIColor("state-human", fallback: .orange)
                    )
                    .frame(maxWidth: .infinity, alignment: .leading)
                }
            }

            if !entry.bodyMarkdown.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                Divider().overlay(theme.palette.rowBorder)
                Button {
                    if isExpanded { expandedEntryIds.remove(entry.id) } else { expandedEntryIds.insert(entry.id) }
                } label: {
                    HStack(spacing: 5) {
                        Image(systemName: isExpanded ? "chevron.down" : "chevron.right")
                            .font(.system(size: 10, weight: .semibold))
                        Text(isExpanded ? "Hide full critique" : "Read full red-team critique")
                            .font(.system(size: theme.pointSize(.small), weight: .medium))
                        Spacer()
                    }
                    .foregroundStyle(theme.palette.secondaryText)
                }
                .buttonStyle(.plain)

                if isExpanded {
                    MarkdownView(markdown: entry.bodyMarkdown, textStyle: .small)
                }
            }
        }
        .padding(16)
        .background(theme.palette.surface, in: RoundedRectangle(cornerRadius: 10))
        .overlay(
            RoundedRectangle(cornerRadius: 10)
                .stroke(theme.palette.border)
        )
    }

    // MARK: Phase 3 — Synthesis & Trade-Off Matrix

    @ViewBuilder
    private var synthesisSection: some View {
        VStack(alignment: .leading, spacing: 18) {
            if let synthesis = detail.session.synthesis {
                // Recommended Bet Hero Card
                VStack(alignment: .leading, spacing: 12) {
                    HStack(alignment: .top, spacing: 12) {
                        VStack(alignment: .leading, spacing: 6) {
                            HStack(spacing: 6) {
                                Image(systemName: "sparkles")
                                    .font(.system(size: 12, weight: .semibold))
                                    .foregroundStyle(theme.palette.accent)
                                Text("RECOMMENDED BET")
                                    .font(.system(size: 11, weight: .bold))
                                    .tracking(0.6)
                                    .foregroundStyle(theme.palette.accent)
                            }
                            Text(synthesis.recommendedBet.isEmpty ? "See synthesis summary below" : synthesis.recommendedBet)
                                .vesperText(.heading, theme)
                                .foregroundStyle(theme.palette.text)
                        }
                        Spacer()
                        VStack(alignment: .trailing, spacing: 2) {
                            Text("\(synthesis.recommendedConfidencePct)%")
                                .font(.system(size: 26, weight: .bold, design: .rounded))
                                .foregroundStyle(theme.palette.accent)
                            Text("Suggested Confidence")
                                .font(.system(size: 10, weight: .medium))
                                .foregroundStyle(theme.palette.secondaryText)
                        }
                        .padding(.horizontal, 14)
                        .padding(.vertical, 8)
                        .background(theme.palette.background, in: RoundedRectangle(cornerRadius: 8))
                        .overlay(RoundedRectangle(cornerRadius: 8).stroke(theme.palette.accent.opacity(0.35)))
                    }

                    if !synthesis.summaryMarkdown.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                        MarkdownView(markdown: synthesis.summaryMarkdown, textStyle: .body)
                    }

                    HStack {
                        Spacer()
                        Button {
                            onCommit()
                        } label: {
                            Label("Commit to Decision Ledger", systemImage: "checkmark.seal.fill")
                        }
                        .buttonStyle(.vesper(.primary))
                    }
                }
                .padding(18)
                .background(
                    theme.swiftUIColor("accent-soft", fallback: theme.palette.selected).opacity(0.45),
                    in: RoundedRectangle(cornerRadius: 12)
                )
                .overlay(
                    RoundedRectangle(cornerRadius: 12)
                        .stroke(theme.palette.accent.opacity(0.45), lineWidth: 1.2)
                )

                // Consensus Points + Suggested Kill Criteria side by side
                if !synthesis.consensusPoints.isEmpty || !synthesis.suggestedKillCriteria.isEmpty {
                    HStack(alignment: .top, spacing: 16) {
                        if !synthesis.consensusPoints.isEmpty {
                            VStack(alignment: .leading, spacing: 10) {
                                Text("Consensus Points")
                                    .vesperText(.heading, theme)
                                bulletSection(
                                    title: nil,
                                    items: synthesis.consensusPoints,
                                    bulletIcon: "checkmark.circle.fill",
                                    bulletColor: theme.swiftUIColor("pill-done-fg", fallback: .green)
                                )
                            }
                            .padding(16)
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .background(theme.palette.surface, in: RoundedRectangle(cornerRadius: 10))
                            .overlay(RoundedRectangle(cornerRadius: 10).stroke(theme.palette.border))
                        }

                        if !synthesis.suggestedKillCriteria.isEmpty {
                            VStack(alignment: .leading, spacing: 10) {
                                Text("Suggested Kill Criteria")
                                    .vesperText(.heading, theme)
                                bulletSection(
                                    title: nil,
                                    items: synthesis.suggestedKillCriteria,
                                    bulletIcon: "xmark.octagon.fill",
                                    bulletColor: theme.swiftUIColor("pill-blocked-fg", fallback: .red)
                                )
                            }
                            .padding(16)
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .background(theme.palette.surface, in: RoundedRectangle(cornerRadius: 10))
                            .overlay(RoundedRectangle(cornerRadius: 10).stroke(theme.palette.border))
                        }
                    }
                }

                // Trade-Off Matrix Table
                if !synthesis.tradeoffMatrix.isEmpty {
                    VStack(alignment: .leading, spacing: 10) {
                        Text("Trade-Off Matrix")
                            .vesperText(.heading, theme)
                        tradeoffMatrixTable(synthesis.tradeoffMatrix)
                    }
                }

                // Dissent Register
                if !synthesis.dissentRegister.isEmpty {
                    VStack(alignment: .leading, spacing: 10) {
                        HStack(spacing: 6) {
                            Image(systemName: "exclamationmark.bubble.fill")
                                .foregroundStyle(theme.swiftUIColor("state-human", fallback: .orange))
                            Text("Dissent Register")
                                .vesperText(.heading, theme)
                            TonePill(label: "\(synthesis.dissentRegister.count) minority warning\(synthesis.dissentRegister.count == 1 ? "" : "s")", tone: "human")
                        }
                        VStack(alignment: .leading, spacing: 10) {
                            ForEach(Array(synthesis.dissentRegister.enumerated()), id: \.offset) { _, item in
                                dissentCard(item)
                            }
                        }
                    }
                }
            } else {
                phaseEmptyCard(
                    icon: "sparkles",
                    title: "Synthesis not generated yet",
                    message: "Run the synthesis phase to produce a trade-off matrix, dissent register, and recommended bet.",
                    actionTitle: "Run Synthesis",
                    action: { onRerun("synthesize") }
                )
            }

            // Linked Decisions
            if !detail.linkedDecisions.isEmpty {
                VStack(alignment: .leading, spacing: 10) {
                    Text("Committed Decisions")
                        .vesperText(.heading, theme)
                    ForEach(detail.linkedDecisions) { decision in
                        HStack(spacing: 12) {
                            VStack(alignment: .leading, spacing: 4) {
                                HStack(spacing: 8) {
                                    Text(decision.title)
                                        .font(.system(size: theme.pointSize(.body), weight: .semibold))
                                        .foregroundStyle(theme.palette.text)
                                    TonePill(
                                        label: "\(decision.confidencePct)%",
                                        tone: "review"
                                    )
                                    TonePill(
                                        label: WarRoomLogic.decisionStatusLabel(for: decision),
                                        tone: WarRoomLogic.decisionPillTone(for: decision)
                                    )
                                }
                                if !decision.chosenOption.isEmpty {
                                    Text("Chosen: \(decision.chosenOption)")
                                        .vesperText(.small, theme)
                                        .foregroundStyle(theme.palette.secondaryText)
                                }
                            }
                            Spacer()
                            if WarRoomLogic.knowledgeRoute(for: decision.knowledgePath) != nil {
                                Button {
                                    onOpenKnowledge(decision)
                                } label: {
                                    Label("Open Knowledge Note", systemImage: "book.pages")
                                }
                                .buttonStyle(.vesper())
                            }
                            if decision.status != "reviewed" {
                                Button {
                                    onRecordOutcome(decision)
                                } label: {
                                    Text("Record Outcome")
                                }
                                .buttonStyle(.vesper(.approveOutline))
                            }
                        }
                        .padding(14)
                        .background(theme.palette.surface, in: RoundedRectangle(cornerRadius: 10))
                        .overlay(RoundedRectangle(cornerRadius: 10).stroke(theme.palette.border))
                    }
                }
            }
        }
    }

    private func tradeoffMatrixTable(_ rows: [WarRoomTradeoffRow]) -> some View {
        VStack(spacing: 0) {
            HStack(spacing: 12) {
                Text("OPTION").frame(maxWidth: .infinity, alignment: .leading)
                Text("UPSIDE").frame(maxWidth: .infinity, alignment: .leading)
                Text("DOWNSIDE").frame(maxWidth: .infinity, alignment: .leading)
                Text("REVERSIBLE").frame(width: 86, alignment: .center)
                Text("TIME TO SIGNAL").frame(width: 112, alignment: .leading)
            }
            .font(.system(size: 10, weight: .bold))
            .tracking(0.5)
            .foregroundStyle(theme.palette.tertiaryText)
            .padding(.horizontal, 14)
            .padding(.vertical, 10)
            .background(theme.palette.background.opacity(0.6))

            ForEach(Array(rows.enumerated()), id: \.offset) { idx, row in
                Divider().overlay(theme.palette.rowBorder)
                HStack(alignment: .top, spacing: 12) {
                    Text(row.option)
                        .font(.system(size: theme.pointSize(.small), weight: .semibold))
                        .foregroundStyle(theme.palette.text)
                        .frame(maxWidth: .infinity, alignment: .leading)
                    Text(row.upside)
                        .vesperText(.small, theme)
                        .foregroundStyle(theme.palette.text)
                        .frame(maxWidth: .infinity, alignment: .leading)
                    Text(row.downside)
                        .vesperText(.small, theme)
                        .foregroundStyle(theme.palette.secondaryText)
                        .frame(maxWidth: .infinity, alignment: .leading)
                    TonePill(
                        label: row.reversible ? "Yes" : "One-way",
                        tone: row.reversible ? "done" : "blocked"
                    )
                    .frame(width: 86, alignment: .center)
                    Text(row.timeToSignal.isEmpty ? "\u{2014}" : row.timeToSignal)
                        .vesperText(.small, theme)
                        .foregroundStyle(theme.palette.secondaryText)
                        .frame(width: 112, alignment: .leading)
                }
                .padding(.horizontal, 14)
                .padding(.vertical, 11)
                .background(idx.isMultiple(of: 2) ? theme.palette.surface : theme.palette.surface.opacity(0.7))
            }
        }
        .clipShape(RoundedRectangle(cornerRadius: 10))
        .overlay(RoundedRectangle(cornerRadius: 10).stroke(theme.palette.border))
    }

    private func dissentCard(_ item: WarRoomDissentItem) -> some View {
        let color = Color(cssHex: item.personaColor) ?? theme.swiftUIColor("state-human", fallback: .orange)
        return HStack(alignment: .top, spacing: 0) {
            Rectangle()
                .fill(color)
                .frame(width: 3)
            VStack(alignment: .leading, spacing: 6) {
                HStack(spacing: 8) {
                    WorkPersonaAvatarView(
                        id: item.personaId,
                        handle: nil,
                        name: item.personaName,
                        size: 22,
                        preferCharacter: true
                    )
                    Text(item.personaName)
                        .font(.system(size: theme.pointSize(.small), weight: .semibold))
                        .foregroundStyle(theme.palette.text)
                    if !item.stance.isEmpty {
                        TonePill(label: item.stance, tone: "human")
                    }
                    Spacer()
                    Text("\(item.confidencePct)% confidence")
                        .font(.system(size: theme.pointSize(.small), weight: .medium, design: .monospaced))
                        .foregroundStyle(theme.palette.secondaryText)
                }
                if !item.objection.isEmpty {
                    Text(item.objection)
                        .vesperText(.body, theme)
                        .foregroundStyle(theme.palette.text)
                }
                if !item.keyRisk.isEmpty {
                    HStack(spacing: 5) {
                        Image(systemName: "exclamationmark.triangle.fill")
                            .font(.system(size: 10))
                            .foregroundStyle(theme.swiftUIColor("state-human", fallback: .orange))
                        Text("Key risk: \(item.keyRisk)")
                            .vesperText(.small, theme)
                            .foregroundStyle(theme.palette.secondaryText)
                    }
                }
            }
            .padding(13)
        }
        .background(theme.palette.surface, in: RoundedRectangle(cornerRadius: 9))
        .clipShape(RoundedRectangle(cornerRadius: 9))
        .overlay(RoundedRectangle(cornerRadius: 9).stroke(theme.palette.border))
    }

    private func bulletSection(title: String?, items: [String], bulletIcon: String, bulletColor: Color) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            if let title {
                Text(title)
                    .font(.system(size: 10, weight: .bold))
                    .tracking(0.5)
                    .foregroundStyle(theme.palette.tertiaryText)
            }
            ForEach(Array(items.enumerated()), id: \.offset) { _, text in
                HStack(alignment: .top, spacing: 7) {
                    Image(systemName: bulletIcon)
                        .font(.system(size: 11))
                        .foregroundStyle(bulletColor)
                        .padding(.top, 2)
                    Text(text)
                        .vesperText(.small, theme)
                        .foregroundStyle(theme.palette.text)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
        }
    }

    private func phaseEmptyCard(
        icon: String,
        title: String,
        message: String,
        actionTitle: String,
        action: @escaping () -> Void
    ) -> some View {
        VStack(spacing: 10) {
            Image(systemName: icon)
                .font(.system(size: 28))
                .foregroundStyle(theme.palette.tertiaryText)
            Text(title)
                .vesperText(.heading, theme)
            Text(message)
                .vesperText(.small, theme)
                .foregroundStyle(theme.palette.secondaryText)
                .multilineTextAlignment(.center)
                .frame(maxWidth: 420)
            Button(actionTitle, action: action)
                .buttonStyle(.vesper(.primary))
                .disabled(running)
                .padding(.top, 4)
        }
        .padding(32)
        .frame(maxWidth: .infinity)
        .background(theme.palette.surface, in: RoundedRectangle(cornerRadius: 12))
        .overlay(RoundedRectangle(cornerRadius: 12).stroke(theme.palette.border))
    }
}
