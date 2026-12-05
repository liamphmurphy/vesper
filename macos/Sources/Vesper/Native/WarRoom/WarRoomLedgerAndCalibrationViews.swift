import SwiftUI
import VesperCore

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
