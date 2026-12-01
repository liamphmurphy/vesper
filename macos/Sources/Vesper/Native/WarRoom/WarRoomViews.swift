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

// MARK: - Launcher Form & Sheet (New Blind War Room)

struct WarRoomLauncherForm: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    let personas: [API.Persona]
    let isSheet: Bool
    let onCancel: (() -> Void)?
    let onCreated: (WarRoomSessionDetail) -> Void

    @State private var title = ""
    @State private var prompt = ""
    @State private var contextSummary = ""
    @State private var defaultModel = ""
    @State private var personaModels: [String: String] = [:]
    @State private var selectedPersonaIds: [String] = []
    @State private var ephemeralPersonas: [WarRoomEphemeralPersonaInput] = []
    @State private var panelPreset = "auto"
    @State private var panelCount = 4
    @State private var generatingPanel = false
    @State private var launching = false
    @State private var errorMessage: String?

    private static let modelsRequest = API.listChatModels()

    private var modelGroups: [API.ChatHarnessModels] {
        context.store.entry(Self.modelsRequest).data ?? []
    }

    private var defaultSessionModelLabel: String {
        if let resolved = WarRoomLogic.defaultModelSpec(from: modelGroups) {
            let label = WarRoomLogic.modelDisplayLabel(spec: resolved, groups: modelGroups)
            return "Default (\(label))"
        }
        return "Default"
    }

    private static let ephemeralPalette = [
        "#6366f1", "#ec4899", "#14b8a6", "#f59e0b", "#8b5cf6", "#0ea5e9",
    ]

    private var totalSelectedCount: Int {
        selectedPersonaIds.count + ephemeralPersonas.count
    }

    private var hasValidEphemerals: Bool {
        ephemeralPersonas.allSatisfy { !$0.name.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty }
    }

    private var canGeneratePanel: Bool {
        (!title.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
            || !prompt.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
            && !generatingPanel
            && !launching
    }

    private var canLaunch: Bool {
        !title.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
            && !prompt.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
            && totalSelectedCount >= WarRoomLogic.minPersonas
            && totalSelectedCount <= WarRoomLogic.maxPersonas
            && hasValidEphemerals
            && !launching
            && !generatingPanel
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            VStack(alignment: .leading, spacing: 6) {
                Text("Decision Title")
                    .vesperText(.small, theme)
                    .foregroundStyle(theme.palette.secondaryText)
                TextField("e.g., Migrate job queue from Postgres to NATS JetStream?", text: $title)
                    .textFieldStyle(.roundedBorder)
            }

            VStack(alignment: .leading, spacing: 6) {
                Text("Decision Prompt")
                    .vesperText(.small, theme)
                    .foregroundStyle(theme.palette.secondaryText)
                TextEditor(text: $prompt)
                    .font(theme.font(.body))
                    .frame(minHeight: 84, maxHeight: 140)
                    .padding(6)
                    .background(theme.palette.surface, in: RoundedRectangle(cornerRadius: 8))
                    .overlay(RoundedRectangle(cornerRadius: 8).stroke(theme.palette.border))
            }

            VStack(alignment: .leading, spacing: 6) {
                Text("Context & Constraints (optional)")
                    .vesperText(.small, theme)
                    .foregroundStyle(theme.palette.secondaryText)
                TextEditor(text: $contextSummary)
                    .font(theme.font(.small))
                    .frame(minHeight: 56, maxHeight: 100)
                    .padding(6)
                    .background(theme.palette.surface, in: RoundedRectangle(cornerRadius: 8))
                    .overlay(RoundedRectangle(cornerRadius: 8).stroke(theme.palette.border))
            }

            VStack(alignment: .leading, spacing: 6) {
                HStack {
                    VStack(alignment: .leading, spacing: 2) {
                        Text("Default Model")
                            .vesperText(.small, theme)
                            .foregroundStyle(theme.palette.secondaryText)
                        Text("Used for personas left on Default and for Phase 3 synthesis.")
                            .font(.system(size: 10))
                            .foregroundStyle(theme.palette.tertiaryText)
                    }
                    Spacer()
                    modelPickerMenu(selection: $defaultModel, defaultLabel: defaultSessionModelLabel, compact: false)
                }
            }

            VStack(alignment: .leading, spacing: 10) {
                HStack {
                    Text("Panel (\(totalSelectedCount)/\(WarRoomLogic.maxPersonas) \u{00B7} min \(WarRoomLogic.minPersonas))")
                        .vesperText(.small, theme)
                        .foregroundStyle(theme.palette.secondaryText)
                    Spacer()
                    if totalSelectedCount < WarRoomLogic.minPersonas {
                        Text("Pick or generate at least \(WarRoomLogic.minPersonas)")
                            .vesperText(.small, theme)
                            .foregroundStyle(theme.swiftUIColor("state-human", fallback: .orange))
                    } else if totalSelectedCount > WarRoomLogic.maxPersonas {
                        Text("Max \(WarRoomLogic.maxPersonas) panelists")
                            .vesperText(.small, theme)
                            .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
                    }
                }

                // Temporary persona generator bar
                VStack(alignment: .leading, spacing: 8) {
                    HStack(spacing: 8) {
                        Label("Temporary Panel", systemImage: "sparkles")
                            .font(.system(size: theme.pointSize(.small), weight: .semibold))
                            .foregroundStyle(theme.palette.text)
                        Spacer()
                        Picker("Preset", selection: $panelPreset) {
                            Text("Auto").tag("auto")
                            Text("Architecture").tag("architecture")
                            Text("Product").tag("product")
                            Text("Red-Team").tag("red_team")
                        }
                        .labelsHidden()
                        .pickerStyle(.menu)
                        .controlSize(.small)

                        Picker("Count", selection: $panelCount) {
                            ForEach(WarRoomLogic.minPersonas...WarRoomLogic.maxPersonas, id: \.self) { n in
                                Text("\(n) personas").tag(n)
                            }
                        }
                        .labelsHidden()
                        .pickerStyle(.menu)
                        .controlSize(.small)

                        Button {
                            Task { await generateTemporaryPanel() }
                        } label: {
                            HStack(spacing: 4) {
                                if generatingPanel {
                                    ProgressView().controlSize(.mini)
                                } else {
                                    Image(systemName: "wand.and.stars")
                                }
                                Text(generatingPanel ? "Generating\u{2026}" : "Generate")
                            }
                        }
                        .buttonStyle(.vesper())
                        .controlSize(.small)
                        .disabled(!canGeneratePanel)

                        Button {
                            addBlankEphemeralPersona()
                        } label: {
                            Image(systemName: "plus")
                        }
                        .buttonStyle(.vesper())
                        .controlSize(.small)
                        .help("Add a custom temporary persona")
                        .disabled(totalSelectedCount >= WarRoomLogic.maxPersonas)
                    }

                    if !ephemeralPersonas.isEmpty {
                        VStack(spacing: 8) {
                            ForEach($ephemeralPersonas) { $ep in
                                let epColor = Color(cssHex: ep.color) ?? theme.palette.accent
                                VStack(alignment: .leading, spacing: 6) {
                                    HStack(spacing: 8) {
                                        Circle()
                                            .fill(epColor)
                                            .frame(width: 8, height: 8)
                                        TextField("Persona name", text: $ep.name)
                                            .textFieldStyle(.roundedBorder)
                                            .font(.system(size: theme.pointSize(.small), weight: .semibold))
                                        TextField("Role / lens", text: $ep.role)
                                            .textFieldStyle(.roundedBorder)
                                            .frame(width: 120)
                                            .font(.system(size: 11))
                                        Text("TEMP")
                                            .font(.system(size: 9, weight: .bold))
                                            .padding(.horizontal, 5)
                                            .padding(.vertical, 2)
                                            .background(epColor.opacity(0.16), in: Capsule())
                                            .foregroundStyle(epColor)
                                        Button {
                                            ephemeralPersonas.removeAll { $0.id == ep.id }
                                        } label: {
                                            Image(systemName: "xmark")
                                                .font(.system(size: 10, weight: .semibold))
                                                .foregroundStyle(theme.palette.tertiaryText)
                                        }
                                        .buttonStyle(.plain)
                                    }
                                    HStack(spacing: 8) {
                                        TextField("Perspective & instructions (optional)", text: $ep.instructions)
                                            .textFieldStyle(.roundedBorder)
                                            .font(.system(size: 11))
                                        modelPickerMenu(selection: $ep.model, defaultLabel: "Default", compact: true)
                                    }
                                }
                                .padding(10)
                                .background(epColor.opacity(0.06), in: RoundedRectangle(cornerRadius: 8))
                                .overlay(
                                    RoundedRectangle(cornerRadius: 8)
                                        .stroke(epColor.opacity(0.35), lineWidth: 1)
                                )
                            }
                        }
                    } else {
                        Text("Generate a tailored set of one-off personas for this decision, or mix them with your saved personas below.")
                            .vesperText(.small, theme)
                            .foregroundStyle(theme.palette.tertiaryText)
                    }
                }
                .padding(10)
                .background(theme.palette.surface, in: RoundedRectangle(cornerRadius: 8))
                .overlay(RoundedRectangle(cornerRadius: 8).stroke(theme.palette.border))

                if !personas.isEmpty {
                    Text("Saved Personas (optional)")
                        .font(.system(size: 11, weight: .medium))
                        .foregroundStyle(theme.palette.tertiaryText)
                    LazyVGrid(
                        columns: [GridItem(.adaptive(minimum: 168, maximum: 260), spacing: 8)],
                        alignment: .leading,
                        spacing: 8
                    ) {
                        ForEach(personas, id: \.id) { persona in
                            let isSelected = selectedPersonaIds.contains(persona.id)
                            let pColor = Color(cssHex: persona.color) ?? theme.palette.accent
                            VStack(alignment: .leading, spacing: 6) {
                                Button {
                                    togglePersona(persona.id)
                                } label: {
                                    HStack(spacing: 8) {
                                        WorkPersonaAvatarView(
                                            id: persona.id,
                                            handle: persona.handle,
                                            name: persona.name,
                                            size: 24,
                                            preferCharacter: true
                                        )
                                        VStack(alignment: .leading, spacing: 1) {
                                            Text(persona.name)
                                                .font(.system(size: theme.pointSize(.small), weight: .semibold))
                                                .foregroundStyle(theme.palette.text)
                                                .lineLimit(1)
                                            Text(persona.tone.rawValue)
                                                .font(.system(size: 10))
                                                .foregroundStyle(theme.palette.tertiaryText)
                                                .lineLimit(1)
                                        }
                                        Spacer()
                                        Image(systemName: isSelected ? "checkmark.circle.fill" : "circle")
                                            .foregroundStyle(isSelected ? pColor : theme.palette.tertiaryText)
                                    }
                                    .contentShape(Rectangle())
                                }
                                .buttonStyle(.plain)

                                if isSelected {
                                    HStack(spacing: 6) {
                                        Text("Model")
                                            .font(.system(size: 10, weight: .medium))
                                            .foregroundStyle(theme.palette.tertiaryText)
                                        Spacer()
                                        modelPickerMenu(
                                            selection: personaModelBinding(for: persona.id),
                                            defaultLabel: "Default",
                                            compact: true
                                        )
                                    }
                                }
                            }
                            .padding(.horizontal, 10)
                            .padding(.vertical, 8)
                            .background(
                                isSelected ? pColor.opacity(0.14) : theme.palette.surface,
                                in: RoundedRectangle(cornerRadius: 8)
                            )
                            .overlay(
                                RoundedRectangle(cornerRadius: 8)
                                    .stroke(isSelected ? pColor : theme.palette.border, lineWidth: isSelected ? 1.5 : 1)
                            )
                        }
                    }
                }
            }

            if let errorMessage {
                Text(errorMessage)
                    .vesperText(.small, theme)
                    .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
            }

            HStack(spacing: 10) {
                if isSheet, let onCancel {
                    Button("Cancel", action: onCancel)
                        .buttonStyle(.vesper())
                }
                Spacer()
                Button {
                    Task { await launch() }
                } label: {
                    HStack(spacing: 6) {
                        if launching {
                            ProgressView().controlSize(.small)
                        } else {
                            Image(systemName: "bolt.shield.fill")
                        }
                        Text(launching ? "Running Blind Deliberation\u{2026}" : "Launch Blind War Room")
                    }
                }
                .buttonStyle(.vesper(.primary))
                .disabled(!canLaunch)
            }
            .padding(.top, 4)
        }
        .padding(isSheet ? 0 : 18)
        .background(isSheet ? Color.clear : theme.palette.surface, in: RoundedRectangle(cornerRadius: 12))
        .overlay(
            Group {
                if !isSheet {
                    RoundedRectangle(cornerRadius: 12).stroke(theme.palette.border)
                }
            }
        )
        .onAppear {
            context.store.load(Self.modelsRequest)
            preselectIfEmpty()
        }
        .onChange(of: personas.count) { _, _ in
            preselectIfEmpty()
        }
    }

    private func personaModelBinding(for personaId: String) -> Binding<String> {
        Binding(
            get: { personaModels[personaId] ?? "" },
            set: { next in
                let trimmed = next.trimmingCharacters(in: .whitespacesAndNewlines)
                if trimmed.isEmpty {
                    personaModels.removeValue(forKey: personaId)
                } else {
                    personaModels[personaId] = trimmed
                }
            }
        )
    }

    @ViewBuilder
    private func modelPickerMenu(selection: Binding<String>, defaultLabel: String, compact: Bool) -> some View {
        let current = selection.wrappedValue.trimmingCharacters(in: .whitespacesAndNewlines)
        let labelText = WarRoomLogic.modelDisplayLabel(
            spec: current,
            groups: modelGroups,
            defaultLabel: defaultLabel
        )
        Menu {
            Button {
                selection.wrappedValue = ""
            } label: {
                if current.isEmpty {
                    Label(defaultLabel, systemImage: "checkmark")
                } else {
                    Text(defaultLabel)
                }
            }
            if !modelGroups.isEmpty {
                Divider()
                ForEach(modelGroups, id: \.harness.rawValue) { group in
                    Section(group.label) {
                        if !group.available {
                            let msg = group.checking == true
                                ? "Checking available models\u{2026}"
                                : (group.unavailableReason ?? "Unavailable")
                            Text(msg)
                        }
                        ForEach(group.models, id: \.id) { model in
                            let spec = WarRoomLogic.formatModelSpec(harness: group.harness.rawValue, model: model.id)
                            Button {
                                selection.wrappedValue = spec
                            } label: {
                                if current == spec {
                                    Label(model.label, systemImage: "checkmark")
                                } else {
                                    Text(model.label)
                                }
                            }
                            .disabled(!group.available)
                        }
                    }
                }
            }
        } label: {
            Text(labelText)
                .font(.system(size: compact ? 10 : theme.pointSize(.small)))
                .lineLimit(1)
        }
        .menuStyle(.borderedButton)
        .controlSize(compact ? .mini : .small)
        .fixedSize()
    }

    private func preselectIfEmpty() {
        guard selectedPersonaIds.isEmpty, ephemeralPersonas.isEmpty, personas.count >= WarRoomLogic.minPersonas else { return }
        selectedPersonaIds = Array(personas.prefix(min(3, personas.count)).map(\.id))
    }

    private func togglePersona(_ id: String) {
        if let idx = selectedPersonaIds.firstIndex(of: id) {
            selectedPersonaIds.remove(at: idx)
        } else if totalSelectedCount < WarRoomLogic.maxPersonas {
            selectedPersonaIds.append(id)
        }
    }

    private func addBlankEphemeralPersona() {
        guard totalSelectedCount < WarRoomLogic.maxPersonas else { return }
        let idx = ephemeralPersonas.count
        ephemeralPersonas.append(
            WarRoomEphemeralPersonaInput(
                name: "Panelist \(idx + 1)",
                role: "analyst",
                instructions: "",
                color: Self.ephemeralPalette[idx % Self.ephemeralPalette.count]
            )
        )
    }

    private func generateTemporaryPanel() async {
        guard let client = context.store.client, canGeneratePanel else { return }
        generatingPanel = true
        errorMessage = nil
        do {
            let trimmedContext = contextSummary.trimmingCharacters(in: .whitespacesAndNewlines)
            let req = SuggestWarRoomPanelRequest(
                title: title.trimmingCharacters(in: .whitespacesAndNewlines),
                prompt: prompt.trimmingCharacters(in: .whitespacesAndNewlines),
                contextSummary: trimmedContext.isEmpty ? nil : trimmedContext,
                count: panelCount,
                preset: panelPreset == "auto" ? nil : panelPreset
            )
            let resp = try await client.send(WarRoomAPI.suggestPanel(req))
            // Replace temporary panel and trim saved selections if needed so total <= maxPersonas.
            ephemeralPersonas = resp.personas.map { WarRoomEphemeralPersonaInput(from: $0) }
            let remainingSlots = max(0, WarRoomLogic.maxPersonas - ephemeralPersonas.count)
            if selectedPersonaIds.count > remainingSlots {
                selectedPersonaIds = Array(selectedPersonaIds.prefix(remainingSlots))
            }
        } catch {
            errorMessage = "Could not generate temporary panel: \(error.localizedDescription)"
        }
        generatingPanel = false
    }

    private func launch() async {
        guard let client = context.store.client, canLaunch else { return }
        launching = true
        errorMessage = nil
        do {
            let trimmedContext = contextSummary.trimmingCharacters(in: .whitespacesAndNewlines)
            let trimmedDefaultModel = defaultModel.trimmingCharacters(in: .whitespacesAndNewlines)
            var overrides: [String: String] = [:]
            for id in selectedPersonaIds {
                if let spec = personaModels[id]?.trimmingCharacters(in: .whitespacesAndNewlines), !spec.isEmpty {
                    overrides[id] = spec
                }
            }
            let req = CreateWarRoomSessionRequest(
                title: title.trimmingCharacters(in: .whitespacesAndNewlines),
                prompt: prompt.trimmingCharacters(in: .whitespacesAndNewlines),
                contextSummary: trimmedContext.isEmpty ? nil : trimmedContext,
                defaultModel: trimmedDefaultModel.isEmpty ? nil : trimmedDefaultModel,
                personaModels: overrides.isEmpty ? nil : overrides,
                personaIds: selectedPersonaIds,
                ephemeralPersonas: ephemeralPersonas.isEmpty ? nil : ephemeralPersonas,
                autoRun: true
            )
            let detail = try await client.send(WarRoomAPI.createSession(req))
            onCreated(detail)
        } catch {
            errorMessage = "Could not launch War Room: \(error.localizedDescription)"
        }
        launching = false
    }
}

struct WarRoomNewSessionSheet: View {
    @Environment(\.dismiss) private var dismiss
    @Environment(\.vesperTheme) private var theme

    let personas: [API.Persona]
    let onCreated: (WarRoomSessionDetail) -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            VStack(alignment: .leading, spacing: 4) {
                Text("New Blind War Room")
                    .vesperText(.heading, theme)
                Text("Each selected persona writes an isolated position paper before seeing any sibling's stance.")
                    .vesperText(.small, theme)
                    .foregroundStyle(theme.palette.secondaryText)
            }
            ScrollView {
                WarRoomLauncherForm(
                    personas: personas,
                    isSheet: true,
                    onCancel: { dismiss() },
                    onCreated: { detail in
                        onCreated(detail)
                        dismiss()
                    }
                )
            }
        }
        .padding(22)
        .frame(width: 660)
        .frame(maxHeight: 720)
        .background(theme.palette.background)
    }
}

// MARK: - View 2: Calibrated Decision Ledger

struct WarRoomDecisionLedgerView: View {
    @Environment(\.vesperTheme) private var theme

    let decisions: [WarRoomDecisionEntry]
    let calibration: WarRoomCalibrationStats?
    @Binding var filter: WarRoomDecisionFilter
    let searchQuery: String
    let selectedDecisionId: String?
    let loading: Bool
    let onLogStandalone: () -> Void
    let onRecordOutcome: (WarRoomDecisionEntry) -> Void
    let onOpenKnowledge: (WarRoomDecisionEntry) -> Void
    let onOpenSession: (String) -> Void
    let onOpenCalibration: () -> Void

    private var filteredDecisions: [WarRoomDecisionEntry] {
        WarRoomLogic.filterDecisions(decisions, filter: filter, query: searchQuery)
    }

    private var dueCount: Int {
        decisions.filter { WarRoomLogic.isDecisionDue($0) }.count
    }

    private var reviewedCount: Int {
        decisions.filter { $0.status == "reviewed" }.count
    }

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 20) {
                // Header
                HStack(alignment: .center, spacing: 12) {
                    VStack(alignment: .leading, spacing: 3) {
                        Text("Calibrated Decision Ledger")
                            .vesperText(.heading, theme)
                        Text("Track every bet, its stated confidence, kill criteria, minority dissent, and actual outcome.")
                            .vesperText(.small, theme)
                            .foregroundStyle(theme.palette.secondaryText)
                    }
                    Spacer()
                    Button {
                        onLogStandalone()
                    } label: {
                        Label("Log Standalone Decision", systemImage: "plus")
                    }
                    .buttonStyle(.vesper(.primary))
                }

                // KPI Summary Strip
                HStack(spacing: 12) {
                    kpiCard(
                        title: "Total Decisions",
                        value: "\(max(decisions.count, calibration?.totalDecisions ?? 0))",
                        detail: "Logged bets",
                        accent: theme.palette.text
                    )
                    kpiCard(
                        title: "Due for Review",
                        value: "\(max(dueCount, calibration?.dueCount ?? 0))",
                        detail: dueCount > 0 ? "Needs outcome grading" : "All caught up",
                        accent: dueCount > 0 ? theme.swiftUIColor("pill-blocked-fg", fallback: .red) : theme.palette.text
                    )
                    kpiCard(
                        title: "Reviewed",
                        value: "\(max(reviewedCount, calibration?.reviewedCount ?? 0))",
                        detail: "Graded outcomes",
                        accent: theme.swiftUIColor("pill-done-fg", fallback: .green)
                    )
                    Button(action: onOpenCalibration) {
                        HStack {
                            VStack(alignment: .leading, spacing: 4) {
                                Text("BRIER SCORE")
                                    .font(.system(size: 10, weight: .bold))
                                    .tracking(0.5)
                                    .foregroundStyle(theme.palette.tertiaryText)
                                HStack(spacing: 8) {
                                    Text(WarRoomLogic.brierScoreText(calibration?.brierScore))
                                        .font(.system(size: 22, weight: .bold, design: .rounded))
                                        .foregroundStyle(theme.palette.accent)
                                    if let stats = calibration {
                                        TonePill(
                                            label: WarRoomLogic.calibrationGrade(for: stats),
                                            tone: WarRoomLogic.calibrationGradePillTone(for: stats.brierScore, reviewedCount: stats.reviewedCount)
                                        )
                                    }
                                }
                                Text("View calibration curve \u{2192}")
                                    .font(.system(size: 10, weight: .medium))
                                    .foregroundStyle(theme.palette.secondaryText)
                            }
                            Spacer()
                        }
                        .padding(14)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .background(theme.palette.surface, in: RoundedRectangle(cornerRadius: 10))
                        .overlay(RoundedRectangle(cornerRadius: 10).stroke(theme.palette.border))
                    }
                    .buttonStyle(.plain)
                }

                // Filter Pills
                HStack(spacing: 8) {
                    ForEach(WarRoomDecisionFilter.allCases, id: \.self) { option in
                        let isSelected = filter == option
                        Button {
                            filter = option
                        } label: {
                            HStack(spacing: 5) {
                                Text(option.shortLabel)
                                    .font(.system(size: theme.pointSize(.small), weight: isSelected ? .semibold : .medium))
                                if option == .due && dueCount > 0 {
                                    Text("\(dueCount)")
                                        .font(.system(size: 10, weight: .bold, design: .monospaced))
                                        .padding(.horizontal, 5)
                                        .padding(.vertical, 1)
                                        .background(theme.swiftUIColor("pill-blocked-bg", fallback: Color.red.opacity(0.15)), in: Capsule())
                                        .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
                                }
                            }
                            .foregroundStyle(isSelected ? theme.palette.accent : theme.palette.secondaryText)
                            .padding(.horizontal, 12)
                            .padding(.vertical, 6)
                            .background(
                                isSelected ? theme.swiftUIColor("accent-soft", fallback: theme.palette.selected) : theme.palette.surface,
                                in: Capsule()
                            )
                            .overlay(
                                Capsule().stroke(isSelected ? theme.palette.accent.opacity(0.45) : theme.palette.border)
                            )
                        }
                        .buttonStyle(.plain)
                    }
                    Spacer()
                }

                // Decision Cards
                if loading && decisions.isEmpty {
                    VStack(spacing: 12) {
                        SkeletonBar(height: 110)
                        SkeletonBar(height: 110)
                    }
                } else if filteredDecisions.isEmpty {
                    VStack(spacing: 10) {
                        Image(systemName: "checklist")
                            .font(.system(size: 28))
                            .foregroundStyle(theme.palette.tertiaryText)
                        Text("No decisions in this filter")
                            .vesperText(.heading, theme)
                        Text("Commit a War Room deliberation or log a standalone decision with confidence and kill criteria.")
                            .vesperText(.small, theme)
                            .foregroundStyle(theme.palette.secondaryText)
                        Button("Log Standalone Decision", action: onLogStandalone)
                            .buttonStyle(.vesper(.primary))
                            .padding(.top, 4)
                    }
                    .padding(32)
                    .frame(maxWidth: .infinity)
                    .background(theme.palette.surface, in: RoundedRectangle(cornerRadius: 12))
                    .overlay(RoundedRectangle(cornerRadius: 12).stroke(theme.palette.border))
                } else {
                    VStack(alignment: .leading, spacing: 14) {
                        ForEach(filteredDecisions) { decision in
                            decisionCard(decision)
                        }
                    }
                }
            }
            .padding(24)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
    }

    private func kpiCard(title: String, value: String, detail: String, accent: Color) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            Text(title.uppercased())
                .font(.system(size: 10, weight: .bold))
                .tracking(0.5)
                .foregroundStyle(theme.palette.tertiaryText)
            Text(value)
                .font(.system(size: 22, weight: .bold, design: .rounded))
                .foregroundStyle(accent)
            Text(detail)
                .font(.system(size: 10, weight: .medium))
                .foregroundStyle(theme.palette.secondaryText)
        }
        .padding(14)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(theme.palette.surface, in: RoundedRectangle(cornerRadius: 10))
        .overlay(RoundedRectangle(cornerRadius: 10).stroke(theme.palette.border))
    }

    private func decisionCard(_ decision: WarRoomDecisionEntry) -> some View {
        let isDue = WarRoomLogic.isDecisionDue(decision)
        let isHighlighted = selectedDecisionId == decision.id
        let countdown = WarRoomLogic.reviewCountdownText(for: decision)

        return VStack(alignment: .leading, spacing: 12) {
            HStack(alignment: .top, spacing: 12) {
                VStack(alignment: .leading, spacing: 4) {
                    HStack(spacing: 8) {
                        Text(decision.title)
                            .font(.system(size: theme.pointSize(.heading), weight: .semibold))
                            .foregroundStyle(theme.palette.text)
                        TonePill(label: "\(decision.confidencePct)%", tone: "review")
                        TonePill(
                            label: countdown,
                            tone: isDue ? "blocked" : WarRoomLogic.decisionPillTone(for: decision)
                        )
                    }
                    if !decision.chosenOption.isEmpty {
                        Text("Chosen bet: \(decision.chosenOption)")
                            .font(.system(size: theme.pointSize(.body), weight: .medium))
                            .foregroundStyle(theme.palette.text)
                    }
                }

                Spacer()

                HStack(spacing: 8) {
                    if let sid = decision.warRoomSessionId, !sid.isEmpty {
                        Button {
                            onOpenSession(sid)
                        } label: {
                            Label("War Room", systemImage: "scale.3d")
                        }
                        .buttonStyle(.vesper())
                    }
                    if WarRoomLogic.knowledgeRoute(for: decision.knowledgePath) != nil {
                        Button {
                            onOpenKnowledge(decision)
                        } label: {
                            Label("Open in Knowledge", systemImage: "book.pages")
                        }
                        .buttonStyle(.vesper())
                    }
                    Button {
                        onRecordOutcome(decision)
                    } label: {
                        Label(
                            decision.status == "reviewed" ? "Update Outcome" : "Record Outcome",
                            systemImage: decision.status == "reviewed" ? "pencil" : "checkmark.circle.fill"
                        )
                    }
                    .buttonStyle(.vesper(isDue ? .approve : .outline))
                }
            }

            if !decision.decisionSummary.isEmpty {
                Text(decision.decisionSummary)
                    .vesperText(.small, theme)
                    .foregroundStyle(theme.palette.secondaryText)
                    .lineLimit(3)
            }

            HStack(alignment: .top, spacing: 14) {
                if !decision.killCriteria.isEmpty {
                    VStack(alignment: .leading, spacing: 4) {
                        Text("KILL CRITERIA")
                            .font(.system(size: 10, weight: .bold))
                            .tracking(0.5)
                            .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
                        Text(decision.killCriteria)
                            .vesperText(.small, theme)
                            .foregroundStyle(theme.palette.text)
                    }
                    .padding(10)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(theme.palette.background, in: RoundedRectangle(cornerRadius: 8))
                }

                if !decision.dissentSummary.isEmpty {
                    VStack(alignment: .leading, spacing: 4) {
                        Text("RECORDED DISSENT")
                            .font(.system(size: 10, weight: .bold))
                            .tracking(0.5)
                            .foregroundStyle(theme.swiftUIColor("state-human", fallback: .orange))
                        Text(decision.dissentSummary)
                            .vesperText(.small, theme)
                            .foregroundStyle(theme.palette.text)
                    }
                    .padding(10)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(theme.palette.background, in: RoundedRectangle(cornerRadius: 8))
                }
            }

            if decision.status == "reviewed" && !decision.outcomeNotes.isEmpty {
                HStack(alignment: .top, spacing: 8) {
                    TonePill(
                        label: WarRoomLogic.decisionStatusLabel(for: decision),
                        tone: WarRoomLogic.decisionPillTone(for: decision)
                    )
                    Text(decision.outcomeNotes)
                        .vesperText(.small, theme)
                        .foregroundStyle(theme.palette.secondaryText)
                }
            }
        }
        .padding(16)
        .background(theme.palette.surface, in: RoundedRectangle(cornerRadius: 11))
        .overlay(
            RoundedRectangle(cornerRadius: 11)
                .stroke(
                    isHighlighted ? theme.palette.accent : (isDue ? theme.swiftUIColor("pill-blocked-fg", fallback: .red).opacity(0.45) : theme.palette.border),
                    lineWidth: isHighlighted ? 1.5 : 1
                )
        )
    }
}

// MARK: - View 3: Calibration Curve & Persona Prescience Dashboard

struct WarRoomCalibrationView: View {
    @Environment(\.vesperTheme) private var theme

    let stats: WarRoomCalibrationStats?
    let dueDecisions: [WarRoomDecisionEntry]
    let loading: Bool
    let onRecordOutcome: (WarRoomDecisionEntry) -> Void
    let onOpenLedger: (WarRoomDecisionFilter) -> Void

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 20) {
                HStack {
                    VStack(alignment: .leading, spacing: 3) {
                        Text("Calibration Curve & Persona Prescience")
                            .vesperText(.heading, theme)
                        Text(stats.map { WarRoomLogic.calibrationHeadline(for: $0) } ?? "Measure how accurately stated confidence predicts real outcomes.")
                            .vesperText(.small, theme)
                            .foregroundStyle(theme.palette.secondaryText)
                    }
                    Spacer()
                    if !dueDecisions.isEmpty {
                        Button {
                            onOpenLedger(.due)
                        } label: {
                            Label("\(dueDecisions.count) Due Review\(dueDecisions.count == 1 ? "" : "s")", systemImage: "clock.badge.exclamationmark")
                        }
                        .buttonStyle(.vesper(.approve))
                    }
                }

                if loading {
                    SkeletonBar(height: 110)
                    SkeletonBar(height: 260)
                } else {
                    let s = stats ?? WarRoomCalibrationStats()

                    // Hero Brier Score & Comparison Strip
                    HStack(spacing: 14) {
                        VStack(alignment: .leading, spacing: 6) {
                            Text("BRIER SCORE (LOWER IS BETTER)")
                                .font(.system(size: 10, weight: .bold))
                                .tracking(0.5)
                                .foregroundStyle(theme.palette.tertiaryText)
                            HStack(alignment: .firstTextBaseline, spacing: 10) {
                                Text(WarRoomLogic.brierScoreText(s.brierScore))
                                    .font(.system(size: 34, weight: .bold, design: .rounded))
                                    .foregroundStyle(theme.palette.accent)
                                TonePill(
                                    label: WarRoomLogic.calibrationGrade(for: s),
                                    tone: WarRoomLogic.calibrationGradePillTone(for: s.brierScore, reviewedCount: s.reviewedCount)
                                )
                            }
                            Text("0.00 = perfect forecasting \u{00B7} 0.25 = coin-flip baseline")
                                .font(.system(size: 11))
                                .foregroundStyle(theme.palette.secondaryText)
                        }
                        .padding(18)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .background(theme.palette.surface, in: RoundedRectangle(cornerRadius: 12))
                        .overlay(RoundedRectangle(cornerRadius: 12).stroke(theme.palette.border))

                        VStack(alignment: .leading, spacing: 10) {
                            Text("AVG CONFIDENCE VS ACTUAL SUCCESS")
                                .font(.system(size: 10, weight: .bold))
                                .tracking(0.5)
                                .foregroundStyle(theme.palette.tertiaryText)
                            HStack(spacing: 24) {
                                VStack(alignment: .leading, spacing: 2) {
                                    Text(s.reviewedCount > 0 ? WarRoomLogic.percentText(s.avgConfidencePct) : "\u{2014}")
                                        .font(.system(size: 26, weight: .bold, design: .rounded))
                                        .foregroundStyle(theme.palette.text)
                                    Text("Avg Stated Confidence")
                                        .vesperText(.small, theme)
                                        .foregroundStyle(theme.palette.secondaryText)
                                }
                                VStack(alignment: .leading, spacing: 2) {
                                    Text(s.reviewedCount > 0 ? WarRoomLogic.percentText(s.avgOutcomeRate) : "\u{2014}")
                                        .font(.system(size: 26, weight: .bold, design: .rounded))
                                        .foregroundStyle(theme.swiftUIColor("pill-done-fg", fallback: .green))
                                    Text("Actual Outcome Rate")
                                        .vesperText(.small, theme)
                                        .foregroundStyle(theme.palette.secondaryText)
                                }
                                VStack(alignment: .leading, spacing: 2) {
                                    Text("\(s.reviewedCount)/\(s.totalDecisions)")
                                        .font(.system(size: 26, weight: .bold, design: .rounded))
                                        .foregroundStyle(theme.palette.text)
                                    Text("Reviewed / Total")
                                        .vesperText(.small, theme)
                                        .foregroundStyle(theme.palette.secondaryText)
                                }
                            }
                        }
                        .padding(18)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .background(theme.palette.surface, in: RoundedRectangle(cornerRadius: 12))
                        .overlay(RoundedRectangle(cornerRadius: 12).stroke(theme.palette.border))
                    }

                    // Calibration Curve Canvas + Bucket Legend Table
                    HStack(alignment: .top, spacing: 16) {
                        VStack(alignment: .leading, spacing: 12) {
                            HStack {
                                Text("Empirical Calibration Curve")
                                    .vesperText(.heading, theme)
                                Spacer()
                                HStack(spacing: 12) {
                                    legendDot(color: theme.palette.tertiaryText, label: "Perfect (45\u{00B0})", dashed: true)
                                    legendDot(color: theme.palette.accent, label: "Actual", dashed: false)
                                }
                            }

                            CalibrationCurveCanvas(buckets: s.buckets)
                                .frame(height: 260)

                            HStack {
                                Text("X: Stated Confidence %")
                                Spacer()
                                Text("Y: Actual Success Rate % \u{00B7} Dot size = sample count")
                            }
                            .font(.system(size: 10))
                            .foregroundStyle(theme.palette.tertiaryText)
                        }
                        .padding(18)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .background(theme.palette.surface, in: RoundedRectangle(cornerRadius: 12))
                        .overlay(RoundedRectangle(cornerRadius: 12).stroke(theme.palette.border))

                        // Bucket Legend Table
                        VStack(alignment: .leading, spacing: 10) {
                            Text("Confidence Buckets")
                                .vesperText(.heading, theme)
                            if s.buckets.isEmpty {
                                Text("No reviewed buckets yet.")
                                    .vesperText(.small, theme)
                                    .foregroundStyle(theme.palette.secondaryText)
                            } else {
                                VStack(spacing: 0) {
                                    HStack {
                                        Text("BAND").frame(width: 72, alignment: .leading)
                                        Text("N").frame(width: 28, alignment: .trailing)
                                        Text("CONF").frame(maxWidth: .infinity, alignment: .trailing)
                                        Text("ACTUAL").frame(maxWidth: .infinity, alignment: .trailing)
                                    }
                                    .font(.system(size: 10, weight: .bold))
                                    .foregroundStyle(theme.palette.tertiaryText)
                                    .padding(.vertical, 6)

                                    ForEach(s.buckets) { bucket in
                                        Divider().overlay(theme.palette.rowBorder)
                                        HStack {
                                            Text(bucket.label)
                                                .font(.system(size: theme.pointSize(.small), weight: .medium, design: .monospaced))
                                                .frame(width: 72, alignment: .leading)
                                            Text("\(bucket.count)")
                                                .font(.system(size: theme.pointSize(.small), design: .monospaced))
                                                .foregroundStyle(theme.palette.secondaryText)
                                                .frame(width: 28, alignment: .trailing)
                                            Text(bucket.count > 0 ? WarRoomLogic.percentText(bucket.avgConfidencePct) : "\u{2014}")
                                                .font(.system(size: theme.pointSize(.small), design: .monospaced))
                                                .frame(maxWidth: .infinity, alignment: .trailing)
                                            Text(bucket.count > 0 ? WarRoomLogic.percentText(bucket.actualSuccessPct) : "\u{2014}")
                                                .font(.system(size: theme.pointSize(.small), weight: .semibold, design: .monospaced))
                                                .foregroundStyle(bucket.count > 0 ? theme.palette.accent : theme.palette.tertiaryText)
                                                .frame(maxWidth: .infinity, alignment: .trailing)
                                        }
                                        .padding(.vertical, 7)
                                    }
                                }
                            }
                        }
                        .padding(18)
                        .frame(width: 290, alignment: .leading)
                        .background(theme.palette.surface, in: RoundedRectangle(cornerRadius: 12))
                        .overlay(RoundedRectangle(cornerRadius: 12).stroke(theme.palette.border))
                    }

                    // Persona Prescience Leaderboard
                    VStack(alignment: .leading, spacing: 12) {
                        HStack {
                            VStack(alignment: .leading, spacing: 2) {
                                Text("Persona Prescience Leaderboard")
                                    .vesperText(.heading, theme)
                                Text("Ranked by how often each persona's warning or bet was credited as prescient on outcome review.")
                                    .vesperText(.small, theme)
                                    .foregroundStyle(theme.palette.secondaryText)
                            }
                            Spacer()
                        }

                        let ranked = WarRoomLogic.personaPrescienceSorted(s.personaPrescience)
                        if ranked.isEmpty {
                            Text("Credit prescient personas when grading outcomes to build the leaderboard.")
                                .vesperText(.small, theme)
                                .foregroundStyle(theme.palette.tertiaryText)
                                .padding(.vertical, 12)
                        } else {
                            VStack(spacing: 10) {
                                ForEach(Array(ranked.enumerated()), id: \.element.id) { idx, row in
                                    let pColor = Color(cssHex: row.personaColor) ?? theme.palette.accent
                                    let rate = max(0, min(1, row.prescienceRate))
                                    HStack(spacing: 12) {
                                        Text("#\(idx + 1)")
                                            .font(.system(size: theme.pointSize(.small), weight: .bold, design: .monospaced))
                                            .foregroundStyle(idx == 0 ? theme.palette.accent : theme.palette.tertiaryText)
                                            .frame(width: 26, alignment: .leading)

                                        WorkPersonaAvatarView(
                                            id: row.personaId,
                                            handle: nil,
                                            name: row.personaName,
                                            size: 28,
                                            preferCharacter: true
                                        )

                                        Text(row.personaName)
                                            .font(.system(size: theme.pointSize(.body), weight: .semibold))
                                            .foregroundStyle(theme.palette.text)
                                            .frame(width: 150, alignment: .leading)
                                            .lineLimit(1)

                                        GeometryReader { geo in
                                            ZStack(alignment: .leading) {
                                                Capsule()
                                                    .fill(theme.swiftUIColor("track", fallback: Color.secondary.opacity(0.15)))
                                                Capsule()
                                                    .fill(pColor)
                                                    .frame(width: max(4, geo.size.width * CGFloat(rate)))
                                            }
                                        }
                                        .frame(height: 8)

                                        Text("\(Int(round(rate * 100)))%")
                                            .font(.system(size: theme.pointSize(.small), weight: .bold, design: .monospaced))
                                            .foregroundStyle(theme.palette.text)
                                            .frame(width: 44, alignment: .trailing)

                                        Text("\(row.prescientCount) / \(row.participatedCount)")
                                            .font(.system(size: theme.pointSize(.small), design: .monospaced))
                                            .foregroundStyle(theme.palette.secondaryText)
                                            .frame(width: 58, alignment: .trailing)
                                    }
                                    .padding(.vertical, 4)
                                }
                            }
                        }
                    }
                    .padding(18)
                    .background(theme.palette.surface, in: RoundedRectangle(cornerRadius: 12))
                    .overlay(RoundedRectangle(cornerRadius: 12).stroke(theme.palette.border))

                    // Due Reviews Quick Action Strip
                    if !dueDecisions.isEmpty {
                        VStack(alignment: .leading, spacing: 10) {
                            Text("Due Outcome Reviews")
                                .vesperText(.heading, theme)
                            ForEach(dueDecisions) { decision in
                                HStack {
                                    VStack(alignment: .leading, spacing: 2) {
                                        Text(decision.title)
                                            .font(.system(size: theme.pointSize(.body), weight: .semibold))
                                        Text("\(decision.confidencePct)% confidence \u{00B7} \(WarRoomLogic.reviewCountdownText(for: decision))")
                                            .vesperText(.small, theme)
                                            .foregroundStyle(theme.palette.secondaryText)
                                    }
                                    Spacer()
                                    Button("Record Outcome") {
                                        onRecordOutcome(decision)
                                    }
                                    .buttonStyle(.vesper(.approve))
                                }
                                .padding(12)
                                .background(theme.palette.background, in: RoundedRectangle(cornerRadius: 8))
                            }
                        }
                        .padding(18)
                        .background(theme.palette.surface, in: RoundedRectangle(cornerRadius: 12))
                        .overlay(RoundedRectangle(cornerRadius: 12).stroke(theme.palette.border))
                    }
                }
            }
            .padding(24)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
    }

    private func legendDot(color: Color, label: String, dashed: Bool) -> some View {
        HStack(spacing: 5) {
            if dashed {
                Rectangle()
                    .stroke(color, style: StrokeStyle(lineWidth: 1.5, dash: [3, 2]))
                    .frame(width: 14, height: 1)
            } else {
                Circle().fill(color).frame(width: 7, height: 7)
            }
            Text(label)
                .font(.system(size: 10, weight: .medium))
                .foregroundStyle(theme.palette.secondaryText)
        }
    }
}

/// Interactive `Canvas` plotting the empirical calibration curve against the 45° perfect-calibration diagonal.
private struct CalibrationCurveCanvas: View {
    @Environment(\.vesperTheme) private var theme
    let buckets: [WarRoomCalibrationBucket]

    var body: some View {
        let gridColor = theme.palette.border.opacity(0.65)
        let axisLabelColor = theme.palette.tertiaryText
        let diagonalColor = theme.palette.tertiaryText.opacity(0.8)
        let accentColor = theme.palette.accent
        let dotStroke = theme.palette.surface

        Canvas { ctx, size in
            let leftPad: CGFloat = 34
            let rightPad: CGFloat = 14
            let topPad: CGFloat = 12
            let bottomPad: CGFloat = 24
            let plotW = max(1, size.width - leftPad - rightPad)
            let plotH = max(1, size.height - topPad - bottomPad)

            func pt(_ xPct: Double, _ yPct: Double) -> CGPoint {
                let clampedX = max(0, min(100, xPct)) / 100.0
                let clampedY = max(0, min(100, yPct)) / 100.0
                return CGPoint(
                    x: leftPad + CGFloat(clampedX) * plotW,
                    y: topPad + CGFloat(1.0 - clampedY) * plotH
                )
            }

            // Grid lines at 0, 25, 50, 75, 100
            for pct in stride(from: 0, through: 100, by: 25) {
                let pLeft = pt(0, Double(pct))
                let pRight = pt(100, Double(pct))
                var hLine = Path()
                hLine.move(to: pLeft)
                hLine.addLine(to: pRight)
                ctx.stroke(hLine, with: .color(gridColor), lineWidth: 0.75)

                let yText = Text("\(pct)%")
                    .font(.system(size: 9, design: .monospaced))
                    .foregroundStyle(axisLabelColor)
                ctx.draw(yText, at: CGPoint(x: leftPad - 6, y: pLeft.y), anchor: .trailing)

                let pBottom = pt(Double(pct), 0)
                let pTop = pt(Double(pct), 100)
                var vLine = Path()
                vLine.move(to: pBottom)
                vLine.addLine(to: pTop)
                ctx.stroke(vLine, with: .color(gridColor), lineWidth: 0.75)

                let xText = Text("\(pct)%")
                    .font(.system(size: 9, design: .monospaced))
                    .foregroundStyle(axisLabelColor)
                ctx.draw(xText, at: CGPoint(x: pBottom.x, y: size.height - 6), anchor: .center)
            }

            // 45° dashed "Perfect Calibration" diagonal
            var diag = Path()
            diag.move(to: pt(0, 0))
            diag.addLine(to: pt(100, 100))
            ctx.stroke(
                diag,
                with: .color(diagonalColor),
                style: StrokeStyle(lineWidth: 1.5, dash: [5, 4])
            )

            // Empirical polyline & sample-sized dots
            let populated = buckets
                .filter { $0.count > 0 }
                .sorted { $0.avgConfidencePct < $1.avgConfidencePct }

            if populated.count >= 2 {
                var curve = Path()
                for (index, bucket) in populated.enumerated() {
                    let point = pt(bucket.avgConfidencePct, bucket.actualSuccessPct)
                    if index == 0 {
                        curve.move(to: point)
                    } else {
                        curve.addLine(to: point)
                    }
                }
                ctx.stroke(
                    curve,
                    with: .color(accentColor),
                    style: StrokeStyle(lineWidth: 2.25, lineCap: .round, lineJoin: .round)
                )
            }

            for bucket in populated {
                let center = pt(bucket.avgConfidencePct, bucket.actualSuccessPct)
                let radius = min(13, max(4.5, 4.0 + sqrt(Double(bucket.count)) * 2.2))
                let circleRect = CGRect(
                    x: center.x - radius,
                    y: center.y - radius,
                    width: radius * 2,
                    height: radius * 2
                )
                ctx.fill(Path(ellipseIn: circleRect), with: .color(accentColor))
                ctx.stroke(Path(ellipseIn: circleRect), with: .color(dotStroke), lineWidth: 1.5)
            }
        }
    }
}

// MARK: - Sheets (Commit Decision, Record Outcome, Standalone Decision)

struct WarRoomCommitDecisionSheet: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.dismiss) private var dismiss
    @Environment(\.vesperTheme) private var theme

    let detail: WarRoomSessionDetail
    let onCommitted: (WarRoomDecisionEntry) -> Void

    @State private var title: String
    @State private var chosenOption: String
    @State private var decisionSummary: String
    @State private var confidencePct: Double
    @State private var killCriteria: String
    @State private var dissentSummary: String
    @State private var reviewIntervalDays: Int
    @State private var alternatives: [WarRoomDecisionAlternative]
    @State private var saving = false
    @State private var errorMessage: String?

    init(detail: WarRoomSessionDetail, onCommitted: @escaping (WarRoomDecisionEntry) -> Void) {
        self.detail = detail
        self.onCommitted = onCommitted
        let draft = WarRoomLogic.defaultCommitDraft(from: detail)
        _title = State(initialValue: draft.title)
        _chosenOption = State(initialValue: draft.chosenOption)
        _decisionSummary = State(initialValue: draft.decisionSummary)
        _confidencePct = State(initialValue: Double(draft.confidencePct))
        _killCriteria = State(initialValue: draft.killCriteria)
        _dissentSummary = State(initialValue: draft.dissentSummary)
        _reviewIntervalDays = State(initialValue: draft.reviewIntervalDays)
        _alternatives = State(initialValue: draft.alternatives)
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            VStack(alignment: .leading, spacing: 3) {
                Text("Commit Calibrated Decision")
                    .vesperText(.heading, theme)
                Text("Logs this bet to your Decision Ledger, creates a permanent Knowledge note, and schedules an outcome review reminder.")
                    .vesperText(.small, theme)
                    .foregroundStyle(theme.palette.secondaryText)
            }

            ScrollView {
                VStack(alignment: .leading, spacing: 12) {
                    labeledField("Decision Title") {
                        TextField("Decision title", text: $title)
                            .textFieldStyle(.roundedBorder)
                    }
                    labeledField("Chosen Bet / Option") {
                        TextField("What we are committing to", text: $chosenOption)
                            .textFieldStyle(.roundedBorder)
                    }
                    labeledField("Decision Summary") {
                        TextEditor(text: $decisionSummary)
                            .font(theme.font(.small))
                            .frame(height: 76)
                            .padding(4)
                            .background(theme.palette.surface, in: RoundedRectangle(cornerRadius: 6))
                            .overlay(RoundedRectangle(cornerRadius: 6).stroke(theme.palette.border))
                    }

                    HStack(spacing: 16) {
                        VStack(alignment: .leading, spacing: 4) {
                            HStack {
                                Text("Confidence")
                                    .vesperText(.small, theme)
                                    .foregroundStyle(theme.palette.secondaryText)
                                Spacer()
                                Text("\(Int(round(confidencePct)))%")
                                    .font(.system(size: theme.pointSize(.body), weight: .bold, design: .monospaced))
                                    .foregroundStyle(theme.palette.accent)
                            }
                            Slider(value: $confidencePct, in: 1...99, step: 1)
                        }
                        .frame(maxWidth: .infinity)

                        VStack(alignment: .leading, spacing: 4) {
                            Text("Review In (days)")
                                .vesperText(.small, theme)
                                .foregroundStyle(theme.palette.secondaryText)
                            Stepper("\(reviewIntervalDays) days", value: $reviewIntervalDays, in: 1...3650, step: 15)
                        }
                        .frame(width: 180)
                    }

                    labeledField("Kill Criteria") {
                        TextEditor(text: $killCriteria)
                            .font(theme.font(.small))
                            .frame(height: 58)
                            .padding(4)
                            .background(theme.palette.surface, in: RoundedRectangle(cornerRadius: 6))
                            .overlay(RoundedRectangle(cornerRadius: 6).stroke(theme.palette.border))
                    }

                    labeledField("Dissent Summary") {
                        TextEditor(text: $dissentSummary)
                            .font(theme.font(.small))
                            .frame(height: 58)
                            .padding(4)
                            .background(theme.palette.surface, in: RoundedRectangle(cornerRadius: 6))
                            .overlay(RoundedRectangle(cornerRadius: 6).stroke(theme.palette.border))
                    }
                }
            }
            .frame(maxHeight: 420)

            if let errorMessage {
                Text(errorMessage)
                    .vesperText(.small, theme)
                    .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
            }

            HStack {
                Button("Cancel") { dismiss() }
                    .buttonStyle(.vesper())
                Spacer()
                Button {
                    Task { await commit() }
                } label: {
                    Text(saving ? "Committing\u{2026}" : "Commit Decision")
                }
                .buttonStyle(.vesper(.primary))
                .disabled(saving || title.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
            }
        }
        .padding(22)
        .frame(width: 580)
        .background(theme.palette.background)
    }

    private func labeledField<Content: View>(_ label: String, @ViewBuilder content: () -> Content) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            Text(label)
                .vesperText(.small, theme)
                .foregroundStyle(theme.palette.secondaryText)
            content()
        }
    }

    private func commit() async {
        guard let client = context.store.client, !saving else { return }
        saving = true
        errorMessage = nil
        do {
            let body = CommitWarRoomDecisionRequest(
                spaceId: detail.session.spaceId,
                title: title.trimmingCharacters(in: .whitespacesAndNewlines),
                decisionSummary: decisionSummary.trimmingCharacters(in: .whitespacesAndNewlines),
                chosenOption: chosenOption.trimmingCharacters(in: .whitespacesAndNewlines),
                alternatives: alternatives.isEmpty ? nil : alternatives,
                confidencePct: Int(round(confidencePct)),
                killCriteria: killCriteria.trimmingCharacters(in: .whitespacesAndNewlines),
                dissentSummary: dissentSummary.trimmingCharacters(in: .whitespacesAndNewlines),
                reviewIntervalDays: reviewIntervalDays
            )
            let created = try await client.send(WarRoomAPI.commitDecision(sessionId: detail.session.id, body: body))
            onCommitted(created)
            dismiss()
        } catch {
            errorMessage = "Could not commit decision: \(error.localizedDescription)"
        }
        saving = false
    }
}

struct WarRoomRecordOutcomeSheet: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.dismiss) private var dismiss
    @Environment(\.vesperTheme) private var theme

    let decision: WarRoomDecisionEntry
    let candidatePersonas: [WarRoomPersonaProfile]
    let onSaved: (WarRoomDecisionEntry) -> Void

    @State private var outcome: WarRoomOutcome
    @State private var outcomeNotes: String
    @State private var prescientIds: Set<String>
    @State private var saving = false
    @State private var errorMessage: String?

    init(
        decision: WarRoomDecisionEntry,
        candidatePersonas: [WarRoomPersonaProfile],
        onSaved: @escaping (WarRoomDecisionEntry) -> Void
    ) {
        self.decision = decision
        self.candidatePersonas = candidatePersonas
        self.onSaved = onSaved
        _outcome = State(initialValue: WarRoomOutcome(rawValue: decision.outcome) ?? .succeeded)
        _outcomeNotes = State(initialValue: decision.outcomeNotes)
        _prescientIds = State(initialValue: Set(decision.prescientPersonaIds))
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            VStack(alignment: .leading, spacing: 4) {
                Text("Record Decision Outcome")
                    .vesperText(.heading, theme)
                HStack(spacing: 8) {
                    Text(decision.title)
                        .vesperText(.body, theme)
                        .foregroundStyle(theme.palette.secondaryText)
                    TonePill(label: "Stated \(decision.confidencePct)%", tone: "review")
                }
            }

            VStack(alignment: .leading, spacing: 6) {
                Text("Actual Outcome")
                    .vesperText(.small, theme)
                    .foregroundStyle(theme.palette.secondaryText)
                Picker("Outcome", selection: $outcome) {
                    ForEach(WarRoomOutcome.allCases, id: \.self) { opt in
                        Text(opt.label).tag(opt)
                    }
                }
                .pickerStyle(.segmented)
                .labelsHidden()
            }

            VStack(alignment: .leading, spacing: 6) {
                Text("Outcome Notes & Lessons Learned")
                    .vesperText(.small, theme)
                    .foregroundStyle(theme.palette.secondaryText)
                TextEditor(text: $outcomeNotes)
                    .font(theme.font(.small))
                    .frame(height: 84)
                    .padding(4)
                    .background(theme.palette.surface, in: RoundedRectangle(cornerRadius: 6))
                    .overlay(RoundedRectangle(cornerRadius: 6).stroke(theme.palette.border))
            }

            if !candidatePersonas.isEmpty {
                VStack(alignment: .leading, spacing: 8) {
                    Text("Credit Prescient Personas (whose warnings or bet proved right)")
                        .vesperText(.small, theme)
                        .foregroundStyle(theme.palette.secondaryText)
                    VStack(alignment: .leading, spacing: 6) {
                        ForEach(candidatePersonas) { persona in
                            let checked = prescientIds.contains(persona.id)
                            Button {
                                if checked { prescientIds.remove(persona.id) } else { prescientIds.insert(persona.id) }
                            } label: {
                                HStack(spacing: 8) {
                                    Image(systemName: checked ? "checkmark.square.fill" : "square")
                                        .foregroundStyle(checked ? theme.palette.accent : theme.palette.tertiaryText)
                                    WorkPersonaAvatarView(
                                        id: persona.id,
                                        handle: nil,
                                        name: persona.name,
                                        size: 20,
                                        preferCharacter: true
                                    )
                                    Text(persona.name)
                                        .vesperText(.small, theme)
                                        .foregroundStyle(theme.palette.text)
                                    Spacer()
                                }
                                .padding(.vertical, 3)
                            }
                            .buttonStyle(.plain)
                        }
                    }
                    .padding(10)
                    .background(theme.palette.surface, in: RoundedRectangle(cornerRadius: 8))
                    .overlay(RoundedRectangle(cornerRadius: 8).stroke(theme.palette.border))
                }
            }

            if let errorMessage {
                Text(errorMessage)
                    .vesperText(.small, theme)
                    .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
            }

            HStack {
                Button("Cancel") { dismiss() }
                    .buttonStyle(.vesper())
                Spacer()
                Button {
                    Task { await save() }
                } label: {
                    Text(saving ? "Saving\u{2026}" : "Save Outcome")
                }
                .buttonStyle(.vesper(.primary))
                .disabled(saving)
            }
        }
        .padding(22)
        .frame(width: 500)
        .background(theme.palette.background)
    }

    private func save() async {
        guard let client = context.store.client, !saving else { return }
        saving = true
        errorMessage = nil
        do {
            let body = RecordWarRoomOutcomeRequest(
                outcome: outcome.rawValue,
                outcomeNotes: outcomeNotes.trimmingCharacters(in: .whitespacesAndNewlines),
                prescientPersonaIds: Array(prescientIds).sorted()
            )
            let updated = try await client.send(WarRoomAPI.recordOutcome(decisionId: decision.id, body: body))
            onSaved(updated)
            dismiss()
        } catch {
            errorMessage = "Could not record outcome: \(error.localizedDescription)"
        }
        saving = false
    }
}

struct WarRoomStandaloneDecisionSheet: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.dismiss) private var dismiss
    @Environment(\.vesperTheme) private var theme

    let onCreated: (WarRoomDecisionEntry) -> Void

    @State private var title = ""
    @State private var chosenOption = ""
    @State private var decisionSummary = ""
    @State private var confidencePct: Double = 75
    @State private var killCriteria = ""
    @State private var dissentSummary = ""
    @State private var reviewIntervalDays = WarRoomLogic.defaultReviewIntervalDays
    @State private var saving = false
    @State private var errorMessage: String?

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            VStack(alignment: .leading, spacing: 3) {
                Text("Log Standalone Decision")
                    .vesperText(.heading, theme)
                Text("Record a calibrated decision directly in the ledger with a scheduled outcome review.")
                    .vesperText(.small, theme)
                    .foregroundStyle(theme.palette.secondaryText)
            }

            VStack(alignment: .leading, spacing: 10) {
                TextField("Decision title", text: $title)
                    .textFieldStyle(.roundedBorder)
                TextField("Chosen option / bet", text: $chosenOption)
                    .textFieldStyle(.roundedBorder)
                TextEditor(text: $decisionSummary)
                    .font(theme.font(.small))
                    .frame(height: 70)
                    .padding(4)
                    .background(theme.palette.surface, in: RoundedRectangle(cornerRadius: 6))
                    .overlay(RoundedRectangle(cornerRadius: 6).stroke(theme.palette.border))

                HStack(spacing: 16) {
                    VStack(alignment: .leading, spacing: 4) {
                        HStack {
                            Text("Confidence")
                                .vesperText(.small, theme)
                                .foregroundStyle(theme.palette.secondaryText)
                            Spacer()
                            Text("\(Int(round(confidencePct)))%")
                                .font(.system(size: theme.pointSize(.body), weight: .bold, design: .monospaced))
                                .foregroundStyle(theme.palette.accent)
                        }
                        Slider(value: $confidencePct, in: 1...99, step: 1)
                    }
                    Stepper("\(reviewIntervalDays)d review", value: $reviewIntervalDays, in: 1...3650, step: 15)
                        .frame(width: 170)
                }

                TextField("Kill criteria (what would make us reverse?)", text: $killCriteria)
                    .textFieldStyle(.roundedBorder)
                TextField("Dissent / strongest counter-argument (optional)", text: $dissentSummary)
                    .textFieldStyle(.roundedBorder)
            }

            if let errorMessage {
                Text(errorMessage)
                    .vesperText(.small, theme)
                    .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
            }

            HStack {
                Button("Cancel") { dismiss() }
                    .buttonStyle(.vesper())
                Spacer()
                Button {
                    Task { await save() }
                } label: {
                    Text(saving ? "Logging\u{2026}" : "Log Decision")
                }
                .buttonStyle(.vesper(.primary))
                .disabled(saving || title.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
            }
        }
        .padding(22)
        .frame(width: 540)
        .background(theme.palette.background)
    }

    private func save() async {
        guard let client = context.store.client, !saving else { return }
        saving = true
        errorMessage = nil
        do {
            let trimmedSummary = decisionSummary.trimmingCharacters(in: .whitespacesAndNewlines)
            let trimmedTitle = title.trimmingCharacters(in: .whitespacesAndNewlines)
            let body = CommitWarRoomDecisionRequest(
                title: trimmedTitle,
                decisionSummary: trimmedSummary.isEmpty ? trimmedTitle : trimmedSummary,
                chosenOption: chosenOption.trimmingCharacters(in: .whitespacesAndNewlines),
                confidencePct: Int(round(confidencePct)),
                killCriteria: killCriteria.trimmingCharacters(in: .whitespacesAndNewlines),
                dissentSummary: dissentSummary.trimmingCharacters(in: .whitespacesAndNewlines),
                reviewIntervalDays: reviewIntervalDays
            )
            let created = try await client.send(WarRoomAPI.createStandaloneDecision(body))
            onCreated(created)
            dismiss()
        } catch {
            errorMessage = "Could not log decision: \(error.localizedDescription)"
        }
        saving = false
    }
}
