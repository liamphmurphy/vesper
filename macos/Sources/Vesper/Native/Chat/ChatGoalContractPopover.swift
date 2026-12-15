import SwiftUI
import VesperClient
import VesperCore

// MARK: - Shared Goal State Plumbing

private struct ChatGoalObserver: ViewModifier {
    @Environment(NativeScreenContext.self) private var context
    let chatId: String
    @State private var watched: QueryKey?

    func body(content: Content) -> some View {
        content
            .task(id: chatId) {
                if let watched { context.store.stopObserving(watched) }
                let req = API.getChatGoalState(id: chatId)
                context.store.observe(req)
                context.store.load(req)
                watched = req.key
            }
            .onDisappear {
                if let watched { context.store.stopObserving(watched) }
                watched = nil
            }
    }
}

extension View {
    func observingChatGoal(chatId: String) -> some View {
        modifier(ChatGoalObserver(chatId: chatId))
    }
}

extension NativeScreenContext {
    func chatGoalState(_ chatId: String) -> API.GoalStateBundle? {
        store.entry(API.getChatGoalState(id: chatId)).data
    }
}

enum ChatGoalActions {
    static let invalidation = QueryInvalidation(resources: ["chats", "goal", "goals", "goal-proposals", "inbox"])

    @MainActor
    static func apply<T: Sendable>(
        _ context: NativeScreenContext,
        chatId: String,
        request: APIRequest<T>
    ) async -> String? {
        do {
            let updated = try await context.store.mutate(request, invalidating: invalidation)
            if let bundle = updated as? API.GoalStateBundle {
                context.store.setData(bundle, for: API.getChatGoalState(id: chatId))
            } else {
                context.store.load(API.getChatGoalState(id: chatId))
            }
            return nil
        } catch {
            return (error as? APIError)?.userMessage ?? error.localizedDescription
        }
    }

    @MainActor
    static func draft(
        _ context: NativeScreenContext,
        chatId: String,
        message: String
    ) async -> Result<API.GoalDraftResult, Error> {
        do {
            let result = try await context.store.mutate(
                API.draftChatGoal(id: chatId, body: API.GoalDraftRequest(message: message)),
                invalidating: QueryInvalidation(resources: [])
            )
            return .success(result)
        } catch {
            return .failure(error)
        }
    }
}

// MARK: - Proposal Contract Extraction Helper

struct EditableGoalCriterion: Identifiable, Equatable {
    let id: String
    var text: String
    var source: String
}

struct GoalContractDraftSeed: Equatable {
    var title: String = ""
    var originalPrompt: String = ""
    var criteria: [EditableGoalCriterion] = []
    var verifierPersonaId: String? = nil
    var verifierHarness: String = ""
    var verifierModel: String = ""
    var verifierEffort: String = "high"
    var maxIterations: Int = 8
    var maxTokensMillions: Double = 4.0
    var maxSpendUsd: Double = 25.0
    var maxWallClockHours: Double = 6.0
    var autoContinueSec: Int = 30
    var protectedPaths: [String] = ["tests/**", ".vesper/gates.yaml"]
    var proposalId: String? = nil

    static func fromProposal(_ proposal: API.GoalProposal, defaultVerifier: API.GoalVerifierChoice) -> GoalContractDraftSeed {
        var seed = GoalContractDraftSeed()
        seed.proposalId = proposal.id
        seed.verifierPersonaId = defaultVerifier.personaId?.value
        seed.verifierHarness = defaultVerifier.harness
        seed.verifierModel = defaultVerifier.model
        seed.verifierEffort = defaultVerifier.effort.isEmpty ? "high" : defaultVerifier.effort

        func num(_ v: JSONValue?) -> Double? {
            switch v {
            case .int(let n): Double(n)
            case .double(let d): d
            default: nil
            }
        }
        let map = proposal.draftContract
        if case .string(let t) = map["title"] { seed.title = t }
        if case .string(let p) = map["original_prompt"] { seed.originalPrompt = p }
        if let n = num(map["max_iterations"]) { seed.maxIterations = max(1, Int(n)) }
        if let n = num(map["max_tokens"]) { seed.maxTokensMillions = max(0.5, n / 1_000_000.0) }
        if let n = num(map["max_spend_usd"]) { seed.maxSpendUsd = max(1.0, n) }
        if let n = num(map["max_wall_clock_sec"]) { seed.maxWallClockHours = max(0.5, n / 3600.0) }
        if let n = num(map["auto_continue_sec"]) { seed.autoContinueSec = max(0, Int(n)) }
        if case .array(let arr) = map["criteria"] {
            seed.criteria = arr.enumerated().compactMap { idx, item in
                guard case .object(let obj) = item, case .string(let text) = obj["text"] else { return nil }
                let id: String = if case .string(let raw) = obj["id"], !raw.isEmpty { raw } else { "c\(idx + 1)" }
                let source: String = if case .string(let raw) = obj["source"], !raw.isEmpty { raw } else { "drafted" }
                return EditableGoalCriterion(id: id, text: text, source: source)
            }
        }
        if case .array(let arr) = map["protected_paths"] {
            let paths = arr.compactMap { item -> String? in
                if case .string(let s) = item { return s }
                return nil
            }
            if !paths.isEmpty { seed.protectedPaths = paths }
        }
        return seed
    }
}

// MARK: - Composer Goal Pill (Screen 1)

struct ChatGoalComposerPill: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    let chatId: String
    let personas: [API.Persona]
    let harnessModels: [API.ChatHarnessModels]
    let repoName: String?
    let draftText: String
    let onGoalStarted: @MainActor () -> Void

    @State private var showingPopover = false

    var body: some View {
        let p = theme.palette
        let state = context.chatGoalState(chatId)
        let goal = state?.goal
        let isActive = goal.map { glIsActiveStatus(status: $0.status) } ?? false
        let met = goal?.criteria.filter { $0.status == "met" }.count ?? 0
        let total = goal?.criteria.count ?? 0
        let hasPendingProposal = state?.proposals.contains(where: { $0.status == "pending" }) ?? false

        let pill = glComposerPillState(input: GlComposerPillInput(
            hasActiveGoal: isActive,
            goalStatus: goal?.status ?? "",
            criteriaMet: Int32(met),
            criteriaTotal: Int32(total),
            hasPendingProposal: hasPendingProposal
        ))
        let fgColor: Color = switch pill.tone {
        case "warning": theme.swiftUIColor("state-human", fallback: .orange)
        case "accent": theme.swiftUIColor("pill-human-fg", fallback: p.accent)
        default: p.secondaryText
        }

        Button {
            showingPopover.toggle()
        } label: {
            HStack(spacing: 5) {
                ZStack(alignment: .topTrailing) {
                    Image(systemName: "scope")
                        .font(.system(size: 11.5, weight: .medium))
                        .foregroundStyle(fgColor)
                    if pill.hasSuggestionDot {
                        Circle()
                            .fill(theme.swiftUIColor("pill-human-fg", fallback: .purple))
                            .frame(width: 5, height: 5)
                            .offset(x: 2, y: -2)
                    }
                }
                Text(pill.label)
                    .font(.system(size: theme.pointSize(.micro), weight: .medium))
                    .foregroundStyle(fgColor)
                    .lineLimit(1)
            }
            .padding(.horizontal, 7)
            .padding(.vertical, 3.5)
            .modifier(ChatComposerGhostPill(active: pill.active || showingPopover))
        }
        .buttonStyle(.plain)
        .fixedSize(horizontal: false, vertical: true)
        .help(isActive ? "View or manage active Goal run" : "Set a bounded Goal with an independent verifier")
        .popover(isPresented: $showingPopover, arrowEdge: .top) {
            ChatGoalContractPopover(
                chatId: chatId,
                personas: personas,
                harnessModels: harnessModels,
                repoName: repoName,
                initialDraftText: draftText,
                initialSeed: nil,
                onDismiss: { showingPopover = false },
                onStarted: {
                    showingPopover = false
                    onGoalStarted()
                }
            )
            .environment(context)
            .environment(\.vesperTheme, theme)
        }
        .observingChatGoal(chatId: chatId)
    }
}

// MARK: - Goal Contract Editor Popover / Sheet (Screen 1 & 1b/1c Edit)

struct ChatGoalContractPopover: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    let chatId: String
    let personas: [API.Persona]
    let harnessModels: [API.ChatHarnessModels]
    let repoName: String?
    let initialDraftText: String
    let initialSeed: GoalContractDraftSeed?
    let onDismiss: () -> Void
    let onStarted: () -> Void

    @State private var title: String = ""
    @State private var originalPrompt: String = ""
    @State private var criteria: [EditableGoalCriterion] = []
    @State private var verifierPersonaId: String = ""
    @State private var verifierHarness: String = ""
    @State private var verifierModel: String = ""
    @State private var verifierEffort: String = "high"
    @State private var maxIterations: Int = 8
    @State private var maxTokensMillions: Double = 4.0
    @State private var maxSpendUsd: Double = 25.0
    @State private var maxWallClockHours: Double = 6.0
    @State private var autoContinueSec: Int = 30
    @State private var protectedPaths: [String] = ["tests/**", ".vesper/gates.yaml"]
    @State private var proposalId: String? = nil
    @State private var isDrafting = false
    @State private var isStarting = false
    @State private var errorMessage: String? = nil
    @State private var seeded = false

    private var availableHarnesses: [API.ChatHarnessModels] {
        harnessModels.filter { !$0.harness.rawValue.isEmpty }
    }

    private var selectedHarnessModels: [API.ChatModel] {
        availableHarnesses.first(where: { $0.harness.rawValue == verifierHarness })?.models ?? []
    }

    var body: some View {
        let p = theme.palette
        let state = context.chatGoalState(chatId)
        let activeGoal = state?.goal.flatMap { glIsActiveStatus(status: $0.status) ? $0 : nil }

        VStack(alignment: .leading, spacing: 0) {
            // Header
            HStack(spacing: 8) {
                Image(systemName: "scope")
                    .font(.system(size: 13, weight: .semibold))
                    .foregroundStyle(theme.swiftUIColor("pill-human-fg", fallback: .purple))
                Text(activeGoal == nil ? "Set a goal" : "Active goal")
                    .font(.system(size: 13, weight: .semibold))
                    .foregroundStyle(p.text)
                if let repoName, !repoName.isEmpty {
                    Text(repoName)
                        .font(.system(size: 10.5, weight: .medium))
                        .foregroundStyle(p.secondaryText)
                        .padding(.horizontal, 6)
                        .padding(.vertical, 2)
                        .background(p.hover, in: Capsule())
                }
                Spacer()
                Button {
                    onDismiss()
                } label: {
                    Image(systemName: "xmark")
                        .font(.system(size: 11, weight: .semibold))
                        .foregroundStyle(p.tertiaryText)
                }
                .buttonStyle(.plain)
            }
            .padding(.horizontal, 14)
            .padding(.vertical, 10)

            Divider()

            if let activeGoal {
                activeGoalSummary(activeGoal, palette: p)
            } else {
                ScrollView {
                    VStack(alignment: .leading, spacing: 12) {
                        // Title + Prompt + Draft button
                        VStack(alignment: .leading, spacing: 6) {
                            HStack {
                                Text("Goal")
                                    .font(.system(size: 11, weight: .semibold))
                                    .foregroundStyle(p.secondaryText)
                                Spacer()
                                Button {
                                    Task { await draftCriteriaFromMessage() }
                                } label: {
                                    HStack(spacing: 4) {
                                        if isDrafting {
                                            ProgressView().controlSize(.mini)
                                        } else {
                                            Image(systemName: "arrow.right")
                                                .font(.system(size: 9.5, weight: .semibold))
                                        }
                                        Text("Draft criteria from my message")
                                            .font(.system(size: 11, weight: .medium))
                                    }
                                    .foregroundStyle(theme.swiftUIColor("pill-human-fg", fallback: p.accent))
                                }
                                .buttonStyle(.plain)
                                .disabled(isDrafting || (originalPrompt.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty && initialDraftText.isEmpty))
                            }
                            TextField("Short goal title (e.g. Port sync engine to Rust)", text: $title)
                                .textFieldStyle(.roundedBorder)
                                .font(.system(size: 12))
                            TextField("What should the worker accomplish?", text: $originalPrompt, axis: .vertical)
                                .lineLimit(2...4)
                                .textFieldStyle(.roundedBorder)
                                .font(.system(size: 11.5))
                        }

                        // Criteria list
                        VStack(alignment: .leading, spacing: 6) {
                            HStack {
                                Text("Acceptance criteria")
                                    .font(.system(size: 11, weight: .semibold))
                                    .foregroundStyle(p.secondaryText)
                                Spacer()
                                Button {
                                    let nextNum = criteria.count + 1
                                    criteria.append(EditableGoalCriterion(id: "c\(nextNum)", text: "", source: "custom"))
                                } label: {
                                    Label("Add criterion", systemImage: "plus")
                                        .font(.system(size: 11, weight: .medium))
                                        .foregroundStyle(p.accent)
                                }
                                .buttonStyle(.plain)
                            }
                            if criteria.isEmpty {
                                Text("Add criteria or click “Draft criteria from my message”. Space PR quality gates are included automatically.")
                                    .font(.system(size: 11))
                                    .foregroundStyle(p.tertiaryText)
                            } else {
                                ForEach($criteria) { $crit in
                                    HStack(spacing: 6) {
                                        TextField("Criterion", text: $crit.text)
                                            .textFieldStyle(.roundedBorder)
                                            .font(.system(size: 11.5))
                                        if !crit.source.isEmpty {
                                            Text(crit.source)
                                                .font(.system(size: 9.5, weight: .medium))
                                                .foregroundStyle(p.tertiaryText)
                                                .padding(.horizontal, 5)
                                                .padding(.vertical, 2)
                                                .background(p.hover, in: Capsule())
                                                .lineLimit(1)
                                        }
                                        Button {
                                            criteria.removeAll { $0.id == crit.id }
                                        } label: {
                                            Image(systemName: "xmark")
                                                .font(.system(size: 9.5, weight: .semibold))
                                                .foregroundStyle(p.tertiaryText)
                                        }
                                        .buttonStyle(.plain)
                                    }
                                }
                            }
                        }

                        Divider()

                        // Verifier picker (harness-agnostic, populated from harnessModels)
                        VStack(alignment: .leading, spacing: 6) {
                            HStack(spacing: 6) {
                                Text("Independent verifier")
                                    .font(.system(size: 11, weight: .semibold))
                                    .foregroundStyle(p.secondaryText)
                                if state?.defaultVerifier.crossHarness == true {
                                    Text("Cross-harness")
                                        .font(.system(size: 9.5, weight: .semibold))
                                        .foregroundStyle(theme.swiftUIColor("pill-human-fg", fallback: .purple))
                                        .padding(.horizontal, 6)
                                        .padding(.vertical, 1.5)
                                        .background(theme.swiftUIColor("pill-human-bg", fallback: Color.purple.opacity(0.14)), in: Capsule())
                                }
                            }
                            HStack(spacing: 8) {
                                Picker("Persona", selection: $verifierPersonaId) {
                                    Text("Auto").tag("")
                                    ForEach(personas, id: \.id) { persona in
                                        Text(persona.name).tag(persona.id)
                                    }
                                }
                                .labelsHidden()
                                .controlSize(.small)

                                Picker("Harness", selection: $verifierHarness) {
                                    if verifierHarness.isEmpty {
                                        Text("Auto").tag("")
                                    }
                                    ForEach(availableHarnesses, id: \.harness.rawValue) { group in
                                        Text(group.label).tag(group.harness.rawValue)
                                    }
                                }
                                .labelsHidden()
                                .controlSize(.small)

                                Picker("Effort", selection: $verifierEffort) {
                                    Text("Medium").tag("medium")
                                    Text("High").tag("high")
                                    Text("Max").tag("max")
                                }
                                .labelsHidden()
                                .controlSize(.small)
                            }
                            if !selectedHarnessModels.isEmpty {
                                Picker("Model", selection: $verifierModel) {
                                    Text("Default model").tag("")
                                    ForEach(selectedHarnessModels, id: \.id) { model in
                                        Text(model.label).tag(model.id)
                                    }
                                }
                                .labelsHidden()
                                .controlSize(.small)
                            }
                        }

                        Divider()

                        // 4 Budget tiles
                        VStack(alignment: .leading, spacing: 6) {
                            Text("Hard budgets")
                                .font(.system(size: 11, weight: .semibold))
                                .foregroundStyle(p.secondaryText)
                            LazyVGrid(columns: [GridItem(.flexible()), GridItem(.flexible())], spacing: 8) {
                                budgetTile(label: "Max iterations", value: "\(maxIterations)", palette: p) {
                                    Stepper("", value: $maxIterations, in: 1...40)
                                        .labelsHidden()
                                        .controlSize(.mini)
                                }
                                budgetTile(label: "Max tokens", value: glFormatTokens(tokens: Int64(maxTokensMillions * 1_000_000)), palette: p) {
                                    Stepper("", value: $maxTokensMillions, in: 0.5...20.0, step: 0.5)
                                        .labelsHidden()
                                        .controlSize(.mini)
                                }
                                budgetTile(label: "Max spend", value: glFormatSpend(usd: maxSpendUsd), palette: p) {
                                    Stepper("", value: $maxSpendUsd, in: 1.0...200.0, step: 5.0)
                                        .labelsHidden()
                                        .controlSize(.mini)
                                }
                                budgetTile(label: "Wall clock", value: glFormatDuration(secs: Int64(maxWallClockHours * 3600)), palette: p) {
                                    Stepper("", value: $maxWallClockHours, in: 0.5...24.0, step: 0.5)
                                        .labelsHidden()
                                        .controlSize(.mini)
                                }
                            }
                        }

                        // Auto-continue + safety bullets
                        HStack {
                            Text("Between iterations")
                                .font(.system(size: 11, weight: .semibold))
                                .foregroundStyle(p.secondaryText)
                            Spacer()
                            Picker("Auto-continue", selection: $autoContinueSec) {
                                Text("Auto-continue in 30s").tag(30)
                                Text("Auto-continue in 60s").tag(60)
                                Text("Wait for my approval").tag(0)
                            }
                            .labelsHidden()
                            .controlSize(.small)
                        }

                        VStack(alignment: .leading, spacing: 3) {
                            safetyBullet("Fresh worker turn per iteration — clean context every pass", palette: p)
                            safetyBullet("Protected paths guarded: \(protectedPaths.joined(separator: ", "))", palette: p)
                            safetyBullet("Git checkpoint before each pass so any iteration can rewind", palette: p)
                        }
                        .padding(8)
                        .background(p.surface, in: RoundedRectangle(cornerRadius: 7))
                        .overlay(RoundedRectangle(cornerRadius: 7).stroke(p.border, lineWidth: 1))

                        if let errorMessage {
                            Text(errorMessage)
                                .font(.system(size: 11))
                                .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
                        }
                    }
                    .padding(14)
                }
                .frame(maxHeight: 460)

                Divider()

                // Footer
                HStack {
                    Button("Cancel") { onDismiss() }
                        .buttonStyle(.bordered)
                        .controlSize(.small)
                    Spacer()
                    Button {
                        Task { await startGoal() }
                    } label: {
                        HStack(spacing: 5) {
                            if isStarting {
                                ProgressView().controlSize(.mini)
                            }
                            Text("Start goal")
                            Text("⌘↵")
                                .font(.system(size: 10, weight: .medium))
                                .opacity(0.75)
                        }
                    }
                    .buttonStyle(.borderedProminent)
                    .controlSize(.small)
                    .keyboardShortcut(.return, modifiers: .command)
                    .disabled(isStarting || title.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                }
                .padding(.horizontal, 14)
                .padding(.vertical, 10)
            }
        }
        .frame(width: 440)
        .onAppear { seedIfNeeded(state: state) }
    }

    private func activeGoalSummary(_ goal: API.GoalRun, palette p: NativePalette) -> some View {
        let met = goal.criteria.filter { $0.status == "met" }.count
        let model = glBuildBanner(input: GlBannerInput(
            status: goal.status,
            title: goal.title,
            currentIteration: Int32(goal.currentIteration),
            maxIterations: Int32(goal.maxIterations),
            criteriaMet: Int32(met),
            criteriaTotal: Int32(goal.criteria.count),
            tokensUsed: Int64(goal.tokensUsedWorker + goal.tokensUsedVerifier),
            maxTokens: Int64(goal.maxTokens),
            spendUsd: goal.spendUsdWorker + goal.spendUsdVerifier,
            maxSpendUsd: goal.maxSpendUsd,
            elapsedWallSec: Int32(goal.elapsedWallSec),
            maxWallClockSec: Int32(goal.maxWallClockSec)
        ))
        return VStack(alignment: .leading, spacing: 10) {
            Text(goal.title)
                .font(.system(size: 13, weight: .semibold))
                .foregroundStyle(p.text)
            HStack(spacing: 8) {
                Text(model.statusLabel)
                    .font(.system(size: 11, weight: .semibold))
                    .foregroundStyle(theme.swiftUIColor("pill-human-fg", fallback: p.accent))
                Text("· \(model.criteriaLabel)")
                    .font(.system(size: 11))
                    .foregroundStyle(p.secondaryText)
                Text("· \(model.tokensLabel)")
                    .font(.system(size: 11).monospacedDigit())
                    .foregroundStyle(p.tertiaryText)
            }
            HStack(spacing: 8) {
                if model.canPause {
                    Button("Pause") {
                        Task { _ = await ChatGoalActions.apply(context, chatId: chatId, request: API.pauseGoal(goalId: goal.id)) }
                    }
                    .buttonStyle(.bordered)
                    .controlSize(.small)
                }
                if model.canResume {
                    Button("Continue") {
                        Task { _ = await ChatGoalActions.apply(context, chatId: chatId, request: API.continueGoal(goalId: goal.id, body: API.GoalContinueRequest())) }
                    }
                    .buttonStyle(.borderedProminent)
                    .controlSize(.small)
                }
                Button("Accept as done") {
                    Task {
                        _ = await ChatGoalActions.apply(context, chatId: chatId, request: API.acceptGoalDone(goalId: goal.id))
                        onDismiss()
                    }
                }
                .buttonStyle(.bordered)
                .controlSize(.small)
                Spacer()
                Button("Stop", role: .destructive) {
                    Task {
                        _ = await ChatGoalActions.apply(context, chatId: chatId, request: API.stopGoal(goalId: goal.id))
                        onDismiss()
                    }
                }
                .buttonStyle(.bordered)
                .controlSize(.small)
            }
        }
        .padding(14)
    }

    private func budgetTile<Control: View>(
        label: String,
        value: String,
        palette p: NativePalette,
        @ViewBuilder control: () -> Control
    ) -> some View {
        HStack {
            VStack(alignment: .leading, spacing: 2) {
                Text(label)
                    .font(.system(size: 10, weight: .medium))
                    .foregroundStyle(p.tertiaryText)
                Text(value)
                    .font(.system(size: 12, weight: .semibold).monospacedDigit())
                    .foregroundStyle(p.text)
            }
            Spacer()
            control()
        }
        .padding(.horizontal, 9)
        .padding(.vertical, 6)
        .background(p.surface, in: RoundedRectangle(cornerRadius: 7))
        .overlay(RoundedRectangle(cornerRadius: 7).stroke(p.border, lineWidth: 1))
    }

    private func safetyBullet(_ text: String, palette p: NativePalette) -> some View {
        HStack(alignment: .top, spacing: 6) {
            Image(systemName: "shield.checkered")
                .font(.system(size: 10))
                .foregroundStyle(p.tertiaryText)
                .padding(.top, 2)
            Text(text)
                .font(.system(size: 10.5))
                .foregroundStyle(p.secondaryText)
        }
    }

    private func seedIfNeeded(state: API.GoalStateBundle?) {
        guard !seeded else { return }
        seeded = true
        if let seed = initialSeed {
            title = seed.title
            originalPrompt = seed.originalPrompt.isEmpty ? seed.title : seed.originalPrompt
            criteria = seed.criteria
            verifierPersonaId = seed.verifierPersonaId ?? ""
            verifierHarness = seed.verifierHarness
            verifierModel = seed.verifierModel
            verifierEffort = seed.verifierEffort
            maxIterations = seed.maxIterations
            maxTokensMillions = seed.maxTokensMillions
            maxSpendUsd = seed.maxSpendUsd
            maxWallClockHours = seed.maxWallClockHours
            autoContinueSec = seed.autoContinueSec
            protectedPaths = seed.protectedPaths
            proposalId = seed.proposalId
            return
        }
        if let def = state?.defaultVerifier {
            verifierPersonaId = def.personaId?.value ?? ""
            verifierHarness = def.harness
            verifierModel = def.model
            verifierEffort = def.effort.isEmpty ? "high" : def.effort
        }
        let trimmed = initialDraftText.trimmingCharacters(in: .whitespacesAndNewlines)
        if !trimmed.isEmpty {
            originalPrompt = trimmed
            title = String(trimmed.split(separator: "\n").first ?? Substring(trimmed)).prefix(68).description
        }
    }

    @MainActor
    private func draftCriteriaFromMessage() async {
        let source = originalPrompt.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
            ? initialDraftText.trimmingCharacters(in: .whitespacesAndNewlines)
            : originalPrompt.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !source.isEmpty else { return }
        isDrafting = true
        errorMessage = nil
        defer { isDrafting = false }
        switch await ChatGoalActions.draft(context, chatId: chatId, message: source) {
        case .success(let draft):
            if title.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                title = draft.title
            }
            criteria = draft.criteria.map {
                EditableGoalCriterion(id: $0.id, text: $0.text, source: $0.source)
            }
            protectedPaths = draft.protectedPaths
            maxIterations = draft.maxIterations
            maxTokensMillions = max(0.5, Double(draft.maxTokens) / 1_000_000.0)
            maxSpendUsd = draft.maxSpendUsd
            maxWallClockHours = max(0.5, Double(draft.maxWallClockSec) / 3600.0)
            autoContinueSec = draft.autoContinueSec
            if verifierHarness.isEmpty {
                verifierHarness = draft.defaultVerifier.harness
            }
        case .failure(let err):
            errorMessage = (err as? APIError)?.userMessage ?? err.localizedDescription
        }
    }

    @MainActor
    private func startGoal() async {
        let trimmedTitle = title.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmedTitle.isEmpty else { return }
        let prompt = originalPrompt.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
            ? trimmedTitle
            : originalPrompt.trimmingCharacters(in: .whitespacesAndNewlines)
        let cleanedCriteria = criteria
            .filter { !$0.text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty }
            .enumerated()
            .map { idx, item in
                API.GoalCriterion(
                    evidence: "",
                    id: item.id.isEmpty ? "c\(idx + 1)" : item.id,
                    source: item.source.isEmpty ? "custom" : item.source,
                    status: "pending",
                    text: item.text.trimmingCharacters(in: .whitespacesAndNewlines)
                )
            }
        isStarting = true
        errorMessage = nil
        defer { isStarting = false }

        let body = API.GoalRunCreateRequest(
            autoContinueSec: .value(autoContinueSec),
            criteria: cleanedCriteria.isEmpty ? nil : cleanedCriteria,
            maxIterations: .value(maxIterations),
            maxSpendUsd: .value(maxSpendUsd),
            maxTokens: .value(Int(maxTokensMillions * 1_000_000)),
            maxWallClockSec: .value(Int(maxWallClockHours * 3600)),
            originalPrompt: prompt,
            proposalId: proposalId.map { .value($0) },
            protectedPaths: .value(protectedPaths),
            stallThreshold: nil,
            title: trimmedTitle,
            verifierEffort: verifierEffort.isEmpty ? nil : .value(verifierEffort),
            verifierHarness: verifierHarness.isEmpty ? nil : .value(verifierHarness),
            verifierModel: verifierModel.isEmpty ? nil : .value(verifierModel),
            verifierPersonaId: verifierPersonaId.isEmpty ? nil : .value(verifierPersonaId)
        )
        if let err = await ChatGoalActions.apply(
            context,
            chatId: chatId,
            request: API.createChatGoal(id: chatId, body: body)
        ) {
            errorMessage = err
        } else {
            onStarted()
        }
    }
}
