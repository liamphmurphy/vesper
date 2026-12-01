import SwiftUI
import VesperCore

/// Inline modal sheet for creating or editing a recurring scheduled chat without leaving Chat.
/// Triggered by sidebar `SCHEDULED +`, `/schedule`, header/inspector `Edit schedule…`,
/// `Edit schedule prompt`, or `Make recurring…` on any user message.
struct ChatScheduleSheet: View {
    enum Mode: Equatable {
        case create(seedPrompt: String?, attachChatId: String?, defaultPersonaId: String?, defaultSpaceId: String?)
        case edit(taskId: String)
    }

    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    let mode: Mode
    let personas: [API.Persona]
    let spaces: [API.ChatSpace]
    let tasks: [API.ScheduledTask]
    let onSaved: @MainActor (API.ScheduledTask, Bool) -> Void
    let onDeleted: @MainActor (String) -> Void
    let onClose: @MainActor () -> Void

    @State private var draft: ScheduledLogic.TaskDraft
    @State private var attachToCurrentChat: Bool
    @State private var validationErrors: [String] = []
    @State private var saveError: String?
    @State private var isSaving = false
    @State private var showDeleteConfirm = false
    @State private var showLimits = false

    private var editingTask: API.ScheduledTask? {
        guard case .edit(let taskId) = mode else { return nil }
        return tasks.first(where: { $0.id == taskId })
    }

    private var attachableChatId: String? {
        guard case .create(_, let attachChatId, _, _) = mode else { return nil }
        return attachChatId
    }

    private var isCreating: Bool {
        if case .create = mode { return true }
        return false
    }

    init(
        mode: Mode,
        personas: [API.Persona],
        spaces: [API.ChatSpace],
        tasks: [API.ScheduledTask],
        onSaved: @escaping @MainActor (API.ScheduledTask, Bool) -> Void,
        onDeleted: @escaping @MainActor (String) -> Void,
        onClose: @escaping @MainActor () -> Void
    ) {
        self.mode = mode
        self.personas = personas
        self.spaces = spaces
        self.tasks = tasks
        self.onSaved = onSaved
        self.onDeleted = onDeleted
        self.onClose = onClose

        switch mode {
        case .edit(let taskId):
            if let existing = tasks.first(where: { $0.id == taskId }) {
                var d = ScheduledLogic.TaskDraft.from(existing)
                if d.spaceId == nil, let proj = d.project,
                   let matched = spaces.first(where: { $0.work?.key == proj || $0.project == proj }) {
                    d.spaceId = matched.id
                }
                _draft = State(initialValue: d)
                _showLimits = State(initialValue: existing.maxMinutes != nil || existing.maxCostMicros != nil)
            } else {
                _draft = State(initialValue: ScheduledLogic.TaskDraft.blank())
                _showLimits = State(initialValue: false)
            }
            _attachToCurrentChat = State(initialValue: false)

        case .create(let seedPrompt, let attachChatId, let defaultPersonaId, let defaultSpaceId):
            var d = ScheduledLogic.TaskDraft.blank()
            if let seed = seedPrompt?.trimmingCharacters(in: .whitespacesAndNewlines), !seed.isEmpty {
                d.instructions = seed
                let firstLine = seed.split(whereSeparator: \.isNewline).first.map(String.init) ?? seed
                d.name = String(firstLine.prefix(48)).trimmingCharacters(in: .whitespacesAndNewlines)
            }
            d.personaId = defaultPersonaId
            if let spId = defaultSpaceId, let matched = spaces.first(where: { $0.id == spId }) {
                d.spaceId = matched.id
                d.project = matched.work?.key ?? matched.project
            }
            _draft = State(initialValue: d)
            _attachToCurrentChat = State(initialValue: attachChatId != nil)
            _showLimits = State(initialValue: false)
        }
    }

    var body: some View {
        let p = theme.palette
        VStack(alignment: .leading, spacing: 0) {
            // Header
            HStack(spacing: 8) {
                Image(systemName: "clock")
                    .foregroundStyle(p.accent)
                Text(isCreating ? "New Scheduled Chat" : "Edit Schedule")
                    .font(.headline)
                Spacer()
                Toggle(draft.enabled ? "Active" : "Paused", isOn: $draft.enabled)
                    .toggleStyle(.switch)
                    .controlSize(.small)
            }
            .padding(.horizontal, 20)
            .padding(.top, 18)
            .padding(.bottom, 12)

            Divider()

            ScrollView {
                VStack(alignment: .leading, spacing: 14) {
                    if !validationErrors.isEmpty {
                        errorBanner(validationErrors.joined(separator: " "))
                    }
                    if let saveError {
                        errorBanner(saveError)
                    }

                    VStack(alignment: .leading, spacing: 4) {
                        Text("Name")
                            .font(.system(size: theme.pointSize(.small), weight: .medium))
                            .foregroundStyle(p.secondaryText)
                        TextField("Morning engineering brief", text: $draft.name)
                            .textFieldStyle(.roundedBorder)
                    }

                    HStack(spacing: 12) {
                        VStack(alignment: .leading, spacing: 4) {
                            Text("Persona")
                                .font(.system(size: theme.pointSize(.small), weight: .medium))
                                .foregroundStyle(p.secondaryText)
                            Picker("", selection: Binding(
                                get: { draft.personaId ?? "" },
                                set: { draft.personaId = $0.isEmpty ? nil : $0 }
                            )) {
                                Text("Default").tag("")
                                ForEach(personas, id: \.id) { person in
                                    Text(person.name).tag(person.id)
                                }
                            }
                            .labelsHidden()
                        }
                        .frame(maxWidth: .infinity, alignment: .leading)

                        VStack(alignment: .leading, spacing: 4) {
                            Text("Space")
                                .font(.system(size: theme.pointSize(.small), weight: .medium))
                                .foregroundStyle(p.secondaryText)
                            Picker("", selection: Binding(
                                get: { draft.spaceId ?? "" },
                                set: { next in
                                    if next.isEmpty {
                                        draft.spaceId = nil
                                        draft.project = nil
                                    } else {
                                        draft.spaceId = next
                                        let sp = spaces.first(where: { $0.id == next })
                                        draft.project = sp?.work?.key ?? sp?.project
                                    }
                                }
                            )) {
                                Text("Personal (no Space)").tag("")
                                ForEach(spaces, id: \.id) { sp in
                                    Text(sp.name).tag(sp.id)
                                }
                            }
                            .labelsHidden()
                        }
                        .frame(maxWidth: .infinity, alignment: .leading)
                    }

                    VStack(alignment: .leading, spacing: 4) {
                        Text("Scheduled prompt")
                            .font(.system(size: theme.pointSize(.small), weight: .medium))
                            .foregroundStyle(p.secondaryText)
                        TextEditor(text: $draft.instructions)
                            .font(.system(size: theme.pointSize(.body)))
                            .frame(minHeight: 96, maxHeight: 160)
                            .padding(4)
                            .background(p.surface, in: RoundedRectangle(cornerRadius: 6))
                            .overlay(RoundedRectangle(cornerRadius: 6).stroke(p.border))
                    }

                    Divider()

                    // Cadence controls
                    VStack(alignment: .leading, spacing: 10) {
                        Text("Cadence")
                            .font(.system(size: theme.pointSize(.small), weight: .semibold))
                            .foregroundStyle(p.text)

                        HStack(spacing: 10) {
                            Picker("Frequency", selection: $draft.frequency) {
                                Text("Daily").tag(API.ScheduledTaskInput.Frequency.daily)
                                Text("Weekly").tag(API.ScheduledTaskInput.Frequency.weekly)
                                Text("Monthly").tag(API.ScheduledTaskInput.Frequency.monthly)
                                Text("Cron").tag(API.ScheduledTaskInput.Frequency.cron)
                            }
                            .labelsHidden()
                            .frame(width: 120)

                            if draft.frequency != .cron {
                                TextField("HH:MM", text: $draft.atTime)
                                    .textFieldStyle(.roundedBorder)
                                    .font(.system(size: theme.pointSize(.small), design: .monospaced))
                                    .frame(width: 82)
                            }

                            TextField("Time zone", text: $draft.timezone)
                                .textFieldStyle(.roundedBorder)
                                .font(.system(size: theme.pointSize(.small)))
                        }

                        if draft.frequency == .weekly {
                            HStack(spacing: 6) {
                                ForEach(ScheduledLogic.weekdayButtons, id: \.day) { item in
                                    let selected = draft.weekdays.contains(item.day)
                                    Button(item.letter) {
                                        if selected {
                                            draft.weekdays.removeAll { $0 == item.day }
                                        } else {
                                            draft.weekdays.append(item.day)
                                            draft.weekdays.sort()
                                        }
                                    }
                                    .buttonStyle(.vesper(selected ? .primary : .outline))
                                    .controlSize(.small)
                                    .help(item.full)
                                }
                            }
                        } else if draft.frequency == .monthly {
                            Stepper("Day of month: \(draft.monthDay)", value: $draft.monthDay, in: 1...31)
                                .font(.system(size: theme.pointSize(.small)))
                        } else if draft.frequency == .cron {
                            let check = ScheduledLogic.validateCron(draft.cron)
                            VStack(alignment: .leading, spacing: 4) {
                                TextField("0 8 * * 1-5", text: $draft.cron)
                                    .font(.system(size: theme.pointSize(.mono), design: .monospaced))
                                    .textFieldStyle(.roundedBorder)
                                Text(check.summary)
                                    .font(.caption)
                                    .foregroundStyle(check.isValid ? p.secondaryText : Tone.danger.color)
                            }
                        }
                    }

                    Divider()

                    // Thread & context mode
                    VStack(alignment: .leading, spacing: 8) {
                        Text("Thread & Context")
                            .font(.system(size: theme.pointSize(.small), weight: .semibold))
                            .foregroundStyle(p.text)

                        if attachableChatId != nil && !draft.freshChatPerRun {
                            Toggle("Attach to this conversation", isOn: $attachToCurrentChat)
                                .toggleStyle(.checkbox)
                                .font(.system(size: theme.pointSize(.small)))
                        }

                        Toggle(isOn: $draft.freshContextPerRun) {
                            VStack(alignment: .leading, spacing: 1) {
                                Text("Fresh session context each run")
                                    .font(.system(size: theme.pointSize(.small), weight: .medium))
                                Text("Keeps all runs in one living chat transcript while starting a clean harness window per firing.")
                                    .font(.system(size: theme.pointSize(.micro)))
                                    .foregroundStyle(p.secondaryText)
                            }
                        }
                        .toggleStyle(.checkbox)
                        .disabled(draft.freshChatPerRun)
                        .opacity(draft.freshChatPerRun ? 0.55 : 1)

                        Toggle(isOn: $draft.freshChatPerRun) {
                            VStack(alignment: .leading, spacing: 1) {
                                Text("Start a separate hidden chat per run")
                                    .font(.system(size: theme.pointSize(.small), weight: .medium))
                                Text("Legacy mode: each firing creates its own isolated chat instead of posting into one recurring thread.")
                                    .font(.system(size: theme.pointSize(.micro)))
                                    .foregroundStyle(p.secondaryText)
                            }
                        }
                        .toggleStyle(.checkbox)
                    }

                    DisclosureGroup("Time & budget limits", isExpanded: $showLimits) {
                        HStack(spacing: 16) {
                            HStack(spacing: 8) {
                                Toggle("Time limit", isOn: Binding(
                                    get: { draft.maxMinutes != nil },
                                    set: { draft.maxMinutes = $0 ? (draft.maxMinutes ?? 15) : nil }
                                ))
                                .toggleStyle(.checkbox)
                                if let minutes = draft.maxMinutes {
                                    Stepper("\(minutes)m", value: Binding(
                                        get: { draft.maxMinutes ?? 15 },
                                        set: { draft.maxMinutes = $0 }
                                    ), in: 1...240)
                                }
                            }
                            HStack(spacing: 8) {
                                Toggle("Budget", isOn: Binding(
                                    get: { draft.maxCostMicros != nil },
                                    set: { draft.maxCostMicros = $0 ? (draft.maxCostMicros ?? 1_000_000) : nil }
                                ))
                                .toggleStyle(.checkbox)
                                if let micros = draft.maxCostMicros {
                                    let dollars = Double(micros) / 1_000_000.0
                                    Stepper(ScheduledLogic.moneyLabel(micros: micros), value: Binding(
                                        get: { dollars },
                                        set: { draft.maxCostMicros = max(10_000, Int(($0 * 1_000_000.0).rounded())) }
                                    ), in: 0.25...50.0, step: 0.25)
                                }
                            }
                        }
                        .font(.system(size: theme.pointSize(.small)))
                        .padding(.top, 6)
                    }
                    .font(.system(size: theme.pointSize(.small), weight: .medium))
                    .foregroundStyle(p.secondaryText)
                }
                .padding(20)
            }

            Divider()

            // Footer
            HStack(spacing: 10) {
                if let existing = editingTask {
                    Button("Delete", role: .destructive) {
                        showDeleteConfirm = true
                    }
                    .buttonStyle(.vesper(.danger))
                    .disabled(isSaving)
                    .alert("Delete scheduled task?", isPresented: $showDeleteConfirm) {
                        Button("Cancel", role: .cancel) {}
                        Button("Delete", role: .destructive) {
                            Task { await deleteTask(existing) }
                        }
                    } message: {
                        Text("This stops future runs. Existing messages in the chat stay intact.")
                    }
                }
                Spacer()
                Button("Cancel") {
                    onClose()
                }
                .buttonStyle(.vesper())
                .keyboardShortcut(.cancelAction)
                .disabled(isSaving)

                Button(isSaving ? "Saving…" : (isCreating ? "Create Schedule" : "Save Changes")) {
                    Task { await save() }
                }
                .buttonStyle(.vesper(.primary))
                .keyboardShortcut(.return, modifiers: [.command])
                .disabled(isSaving)
            }
            .padding(.horizontal, 20)
            .padding(.vertical, 14)
        }
        .frame(width: 540, height: 590)
    }

    private func errorBanner(_ text: String) -> some View {
        Text(text)
            .font(.system(size: theme.pointSize(.small)))
            .foregroundStyle(Tone.danger.color)
            .padding(10)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(Tone.danger.color.opacity(0.10), in: RoundedRectangle(cornerRadius: 8))
            .overlay(RoundedRectangle(cornerRadius: 8).stroke(Tone.danger.color.opacity(0.35)))
    }

    private func save() async {
        var prepared = draft
        prepared.kind = .prompt
        if isCreating {
            prepared.chatId = (attachToCurrentChat && !prepared.freshChatPerRun) ? attachableChatId : nil
        }
        let check = ScheduledLogic.validate(prepared)
        validationErrors = check.errors
        guard check.isValid else { return }

        isSaving = true
        saveError = nil
        defer { isSaving = false }

        let input = prepared.toInput(parsedArgs: check.parsedArgs)
        do {
            let saved: API.ScheduledTask
            if let existing = editingTask, !isCreating {
                saved = try await context.store.mutate(
                    API.updateScheduledTask(id: existing.id, body: input),
                    invalidating: QueryInvalidation(resources: ["scheduled-tasks", "chats"])
                )
            } else {
                saved = try await context.store.mutate(
                    API.createScheduledTask(body: input),
                    invalidating: QueryInvalidation(resources: ["scheduled-tasks", "chats"])
                )
            }
            onSaved(saved, isCreating)
            onClose()
        } catch {
            saveError = (error as? APIError)?.userMessage ?? error.localizedDescription
        }
    }

    private func deleteTask(_ task: API.ScheduledTask) async {
        isSaving = true
        saveError = nil
        defer { isSaving = false }
        do {
            _ = try await context.store.mutate(
                API.deleteScheduledTask(id: task.id),
                invalidating: QueryInvalidation(resources: ["scheduled-tasks", "chats"])
            )
            onDeleted(task.id)
            onClose()
        } catch {
            saveError = (error as? APIError)?.userMessage ?? error.localizedDescription
        }
    }
}
