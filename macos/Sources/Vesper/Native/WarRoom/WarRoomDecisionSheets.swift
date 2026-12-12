import SwiftUI
import VesperCore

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
            let created = try await WarRoomAPI.commitDecision(sessionId: detail.session.id, body: body, using: client)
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
            let updated = try await WarRoomAPI.recordOutcome(decisionId: decision.id, body: body, using: client)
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
            let created = try await WarRoomAPI.createStandaloneDecision(body, using: client)
            onCreated(created)
            dismiss()
        } catch {
            errorMessage = "Could not log decision: \(error.localizedDescription)"
        }
        saving = false
    }
}
