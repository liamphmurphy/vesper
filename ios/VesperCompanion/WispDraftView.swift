import SwiftUI
import VesperCore

struct WispDraftRequest: Identifiable {
    let id = UUID()
    var prompt = ""
    var persona: PersonaEntity?
    var submitOnOpen = false
}

struct WispDraftView: View {
    let connection: CompanionConnectionManager
    let request: WispDraftRequest
    @Environment(\.dismiss) private var dismiss
    @State private var oneShot = false
    @State private var prompt: String
    @State private var personaID: UUID?
    @State private var personas: [PersonaEntity]
    @State private var personaError: String?
    @State private var input: API.DraftPersonaTaskBody?
    @State private var proposal: API.GoalProposal?
    @State private var draft: API.PersonaTaskDraft?
    @State private var busy = false
    @State private var error: String?
    @State private var showRelease = false
    @State private var showDiscard = false
    @State private var restored = false
    @State private var released = false
    @State private var pairing: String?
    @State private var submittedOnOpen = false
    @SceneStorage("wispDraftProgress") private var savedProgress: Data?

    private struct SavedProgress: Codable {
        let pairing: String
        let prompt: String
        let personaID: UUID?
        let oneShot: Bool
        let input: API.DraftPersonaTaskBody?
        let draft: API.PersonaTaskDraft?
    }

    init(connection: CompanionConnectionManager, request: WispDraftRequest) {
        self.connection = connection
        self.request = request
        _prompt = State(initialValue: request.prompt)
        _personaID = State(initialValue: request.persona.flatMap { UUID(uuidString: $0.id) })
        _personas = State(initialValue: request.persona.map { [$0] } ?? [])
    }

    var body: some View {
        NavigationStack {
            Form {
                if let proposal {
                    review(proposal)
                } else {
                    Section {
                        TextField("Task instructions", text: $prompt, axis: .vertical)
                            .lineLimit(3...8)
                        Picker("Duration", selection: $oneShot) {
                            Text("Keep watching").tag(false)
                            Text("Once").tag(true)
                        }
                        Picker("Persona", selection: $personaID) {
                            Text("Default persona").tag(nil as UUID?)
                            ForEach(personas) { persona in
                                if let id = UUID(uuidString: persona.id) {
                                    Text(persona.name).tag(Optional(id))
                                }
                            }
                        }
                        if let personaError {
                            Text(personaError).foregroundStyle(.secondary)
                            Button("Retry Loading Personas") { Task { await loadPersonas() } }
                        }
                    } footer: {
                        Text("Drafting uses one model call. Release starts the first check.")
                    }
                    .disabled(busy)
                    Button(error == nil ? "Draft Task" : "Retry Draft") { Task { await generate() } }
                        .disabled(busy || prompt.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                }
                if !released, !prompt.isEmpty {
                    Button("Discard Draft", role: .destructive) { showDiscard = true }
                        .disabled(busy)
                }
                if busy { ProgressView(proposal == nil ? "Drafting…" : "Checking release…") }
                if let error { Text(error).foregroundStyle(.secondary) }
            }
            .duskScreen()
            .navigationTitle(proposal == nil ? "Delegate a Task" : "Review Contract")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button(released ? "Done" : "Close") {
                        saveProgress()
                        dismiss()
                    }
                    .disabled(busy || (!canSaveProgress && !released && !prompt.isEmpty))
                }
            }
            .confirmationDialog("Release this task?", isPresented: $showRelease, titleVisibility: .visible) {
                Button("Release Task") { Task { await release() } }
            } message: {
                Text("The first check starts immediately. External changes still need separate approval.")
            }
            .confirmationDialog("Discard this draft?", isPresented: $showDiscard) {
                Button("Discard Draft", role: .destructive) {
                    if canSaveProgress { savedProgress = nil }
                    dismiss()
                }
            }
            .task {
                pairing = connection.pairedHost?.deviceId
                restoreProgress()
                async let load: () = loadPersonas()
                if request.submitOnOpen && !submittedOnOpen {
                    submittedOnOpen = true
                    await generate()
                }
                await load
            }
            .onChange(of: prompt) { _, _ in saveProgress() }
            .onChange(of: personaID) { _, _ in saveProgress() }
            .onChange(of: oneShot) { _, _ in saveProgress() }
            .interactiveDismissDisabled(busy || (!canSaveProgress && !released && !prompt.isEmpty))
        }
    }

    @ViewBuilder
    private func review(_ proposal: API.GoalProposal) -> some View {
        Section {
            Label(proposal.title, systemImage: "sparkles").font(.headline)
            Text(released ? "Released" : "Preview · \(proposal.isOneShot ? "One-shot" : "Standing")")
                .foregroundStyle(.secondary)
            if let persona = personas.first(where: { UUID(uuidString: $0.id) == personaID }) {
                LabeledContent("Persona", value: persona.name)
            } else if personaID == nil {
                LabeledContent("Persona", value: "Default persona")
            }
            let instructions = proposal.text("original_prompt")
            if !instructions.isEmpty && instructions != proposal.title { Text(instructions) }
        }
        if !proposal.policy.isEmpty {
            Section("Notify Me") { Text(proposal.policy) }
        }
        if !proposal.isOneShot {
            Section("Wake Rules") {
                let rules = proposal.values("wake_sources")
                if rules.isEmpty { Text("Manually after the first check") }
                ForEach(rules.indices, id: \.self) { index in Text(wakeRule(rules[index])) }
            }
        }
        notes("Success Criteria", proposal.values("criteria").compactMap { $0["text"]?.stringValue })
        notes("Needs Setup", proposal.values("needs_setup").compactMap(\.stringValue))
        notes("Assumptions", proposal.values("ambiguities").compactMap(\.stringValue))
        notes("Ask First", proposal.values("side_effects").compactMap(\.stringValue))
        Section("Check Settings") {
            if let amount = proposal.draftContract["max_spend_usd"]?.doubleValue {
                let budget = amount.formatted(.currency(code: "USD"))
                let period = proposal.text("budget_period")
                LabeledContent("Budget", value: period == "total" ? "\(budget) total" : "\(budget) per \(period)")
            }
            let speed = proposal.text("worker_speed")
            if !speed.isEmpty { LabeledContent("Worker speed", value: speed.capitalized) }
            let verifier = ["persona_name", "model", "effort"].compactMap { proposal.draftContract["verifier"]?[$0]?.stringValue }
                .filter { !$0.isEmpty }
            if !verifier.isEmpty { LabeledContent("Verifier", value: verifier.joined(separator: " · ")) }
        }
        if !released {
            Button("Release Task") { showRelease = true }
                .disabled(busy || (try? proposal.releaseBody()) == nil)
            Button("Edit Task") {
                self.proposal = nil
                input = nil
                draft = nil
                error = nil
                saveProgress()
            }
            .disabled(busy)
        }
    }

    @ViewBuilder
    private func notes(_ title: String, _ values: [String]) -> some View {
        if !values.isEmpty {
            Section(title) {
                ForEach(values.indices, id: \.self) { index in Text(values[index]) }
            }
        }
    }

    private func wakeRule(_ rule: JSONValue) -> String {
        let text: (String) -> String = { rule[$0]?.stringValue ?? "" }
        switch text("kind") {
        case "interval":
            guard let seconds = rule["interval_sec"]?.doubleValue, seconds > 0 else { return "Interval unavailable" }
            return "Every \(Duration.seconds(seconds).formatted(.units(allowed: [.hours, .minutes, .seconds], width: .wide)))"
        case "schedule":
            let timing: String
            switch text("frequency") {
            case "weekly":
                let names = Calendar.current.shortWeekdaySymbols
                if case .array(let days) = rule["weekdays"] {
                    timing = days.compactMap { day -> String? in
                        guard case .int(let n) = day, names.indices.contains(n) else { return nil }
                        return names[n]
                    }.joined(separator: ", ")
                } else { timing = "Weekly" }
            case "monthly":
                if case .int(let day) = rule["month_day"] { timing = "Monthly on day \(day)" }
                else { timing = "Monthly" }
            case "cron": return "\(text("cron")) · \(text("timezone"))"
            default: timing = text("frequency").capitalized
            }
            return "\(timing) at \(text("at_time")) \(text("timezone"))"
        case "trigger":
            var parts = [text("trigger_kind").replacingOccurrences(of: "_", with: " ").capitalized]
            if case .object(let filter) = rule["filter"] {
                parts += filter.keys.sorted().compactMap { key in
                    filter[key]?.stringValue.map { "\(key.replacingOccurrences(of: "_", with: " ")) = \($0)" }
                }
            }
            return parts.joined(separator: " · ")
        default: return "Wake source unavailable"
        }
    }

    private var canSaveProgress: Bool {
        !request.submitOnOpen || savedProgress == nil || restored
    }

    private func restoreProgress() {
        guard !restored else { return }
        guard let savedProgress, let saved = try? JSONDecoder().decode(SavedProgress.self, from: savedProgress),
              saved.pairing == pairing else {
            savedProgress = nil
            restored = true
            return
        }
        guard !request.submitOnOpen else { return }
        prompt = saved.prompt
        oneShot = saved.oneShot
        personaID = saved.personaID
        input = saved.input
        draft = saved.draft
        restored = true
    }

    private func saveProgress() {
        guard canSaveProgress, !released, let pairing, pairing == connection.pairedHost?.deviceId else { return }
        restored = true
        guard !prompt.isEmpty else {
            savedProgress = nil
            return
        }
        savedProgress = try? JSONEncoder().encode(SavedProgress(pairing: pairing, prompt: prompt,
                                                                 personaID: personaID, oneShot: oneShot, input: input, draft: draft))
    }

    private func loadPersonas() async {
        do {
            personas = try await PersonaEntityQuery().suggestedEntities()
            if let selected = request.persona, !personas.contains(where: { $0.id == selected.id }) {
                personas.append(selected)
            }
            personaError = nil
        } catch {
            if !Task.isCancelled { personaError = CompanionIntentError.from(error).message }
        }
    }

    private func checkPairing() throws {
        guard let pairing, connection.pairedHost?.deviceId == pairing else { throw WispError.disconnected }
    }

    private func generate() async {
        guard !busy else { return }
        busy = true
        error = nil
        defer { busy = false }

        do {
            try checkPairing()
            let next = try API.DraftPersonaTaskBody.make(prompt: prompt, personaID: personaID,
                                                         timezone: TimeZone.current.identifier, retry: input, oneShot: oneShot)
            if next != input { draft = nil }
            input = next
            saveProgress()
            let client = try await CompanionIntentSupport.client()
            try checkPairing()
            if draft == nil {
                draft = try await client.send(WispAPI.draft(next))
                saveProgress()
            }
            let deadline = ContinuousClock.now + .seconds(35)
            while let current = draft {
                try checkPairing()
                switch current.status {
                case .ready:
                    let state = try await client.send(WispAPI.chatGoal(current.chatId))
                    try checkPairing()
                    guard let match = state.proposals.first(where: {
                        $0.id == current.proposalId?.value && $0.chatId == current.chatId
                    }) else { throw WispError.invalidProposal }
                    if state.hasAccepted(match) {
                        if canSaveProgress { savedProgress = nil }
                        released = true
                    } else {
                        guard match.status == "pending" else { throw WispError.invalidProposal }
                    }
                    proposal = match
                    return
                case .pending:
                    guard ContinuousClock.now < deadline else { throw WispError.draftPending }
                    try await Task.sleep(for: .seconds(1))
                    draft = try await client.send(WispAPI.draftStatus(current.id))
                    saveProgress()
                case .expired, .failed:
                    input = nil
                    draft = nil
                    saveProgress()
                    throw WispError.draftFailed
                default:
                    throw WispError.draftPending
                }
            }
        } catch {
            if !Task.isCancelled { self.error = CompanionIntentError.from(error).message }
        }
    }

    private func release() async {
        guard !busy, !released, let proposal else { return }
        busy = true
        error = nil
        defer { busy = false }
        do {
            try checkPairing()
            let client = try await CompanionIntentSupport.client()
            try checkPairing()
            let latest = try await client.send(WispAPI.chatGoal(proposal.chatId))
            try checkPairing()
            if !latest.hasAccepted(proposal) {
                guard latest.proposals.contains(proposal) else { throw WispError.invalidProposal }
                _ = try await client.send(WispAPI.release(proposal))
                try checkPairing()
            }
            if canSaveProgress { savedProgress = nil }
            released = true
            await WispsStore.shared.refresh(connection)
        } catch {
            self.error = CompanionIntentError.from(error).message
        }
    }
}
