import SwiftUI
import VesperCore

/// One-click "Promote to Eval Lab" sheet for saving a finished chat/coding turn
/// as a repeatable `run_eval` regression case in an existing or new Eval Suite.
struct ChatPromoteEvalSheet: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme
    @Environment(\.dismiss) private var dismiss

    let chatId: String
    let defaultCaseName: String
    let messageSeq: Int

    @State private var suites: [EvalSuite] = []
    @State private var selectedSuiteId: String = ""
    @State private var createNewSuite = false
    @State private var newSuiteName = ""
    @State private var caseName: String
    @State private var mustContain = ""
    @State private var mustNotContain = ""
    @State private var loading = true
    @State private var saving = false
    @State private var savedSuiteName: String?
    @State private var errorMessage: String?

    init(chatId: String, defaultCaseName: String, messageSeq: Int = 0) {
        self.chatId = chatId
        self.defaultCaseName = defaultCaseName
        self.messageSeq = messageSeq
        _caseName = State(initialValue: defaultCaseName)
    }

    var body: some View {
        let p = theme.palette
        VStack(alignment: .leading, spacing: 14) {
            HStack {
                Label("Promote Run to Eval Lab", systemImage: "flask")
                    .font(.system(size: theme.pointSize(.body), weight: .semibold))
                    .foregroundStyle(p.text)
                Spacer()
                Button("Close") { dismiss() }
                    .buttonStyle(.plain)
                    .foregroundStyle(p.secondaryText)
            }

            Text("Save this chat turn as a repeatable regression test case so you can compare models, harnesses, or prompts in Eval Lab.")
                .font(.system(size: theme.pointSize(.small)))
                .foregroundStyle(p.secondaryText)

            if loading {
                HStack(spacing: 8) {
                    ProgressView().controlSize(.small)
                    Text("Loading eval suites…")
                        .font(.system(size: theme.pointSize(.small)))
                        .foregroundStyle(p.secondaryText)
                }
                .padding(.vertical, 12)
            } else {
                VStack(alignment: .leading, spacing: 10) {
                    HStack {
                        Text("Target Suite")
                            .font(.system(size: theme.pointSize(.small), weight: .medium))
                            .foregroundStyle(p.text)
                        Spacer()
                        Toggle("New suite", isOn: $createNewSuite)
                            .toggleStyle(.checkbox)
                            .font(.system(size: theme.pointSize(.small)))
                    }

                    if createNewSuite || suites.isEmpty {
                        TextField("Suite name (e.g. Coding Regressions)", text: $newSuiteName)
                            .textFieldStyle(.roundedBorder)
                    } else {
                        Picker("Suite", selection: $selectedSuiteId) {
                            ForEach(suites) { suite in
                                Text("\(suite.name) (\(suite.cases.count) cases)").tag(suite.id)
                            }
                        }
                        .labelsHidden()
                    }

                    VStack(alignment: .leading, spacing: 4) {
                        Text("Case Name")
                            .font(.system(size: theme.pointSize(.small), weight: .medium))
                            .foregroundStyle(p.text)
                        TextField("Case name", text: $caseName)
                            .textFieldStyle(.roundedBorder)
                    }

                    VStack(alignment: .leading, spacing: 4) {
                        Text("Optional Assertions")
                            .font(.system(size: theme.pointSize(.small), weight: .medium))
                            .foregroundStyle(p.text)
                        TextField("Output must contain (optional substring)", text: $mustContain)
                            .textFieldStyle(.roundedBorder)
                        TextField("Output must NOT contain (optional substring)", text: $mustNotContain)
                            .textFieldStyle(.roundedBorder)
                    }
                }
            }

            if let errorMessage {
                Text(errorMessage)
                    .font(.system(size: theme.pointSize(.small)))
                    .foregroundStyle(Color.red)
            }

            if let savedSuiteName {
                HStack(spacing: 8) {
                    Image(systemName: "checkmark.circle.fill")
                        .foregroundStyle(Color.green)
                    Text("Saved to \"\(savedSuiteName)\"")
                        .font(.system(size: theme.pointSize(.small), weight: .medium))
                        .foregroundStyle(p.text)
                    Spacer()
                    Button("Open Eval Lab →") {
                        dismiss()
                        context.navigate("/evals")
                    }
                    .buttonStyle(.borderedProminent)
                    .controlSize(.small)
                }
                .padding(10)
                .background(p.surface, in: RoundedRectangle(cornerRadius: 8))
            } else {
                HStack {
                    Spacer()
                    Button("Cancel") { dismiss() }
                        .keyboardShortcut(.cancelAction)
                    Button {
                        Task { await promote() }
                    } label: {
                        if saving {
                            ProgressView().controlSize(.small)
                        } else {
                            Text("Save Eval Case")
                        }
                    }
                    .buttonStyle(.borderedProminent)
                    .disabled(loading || saving || !canSave)
                }
            }
        }
        .padding(18)
        .frame(width: 460)
        .background(p.background)
        .task {
            await loadSuites()
        }
    }

    private var canSave: Bool {
        if createNewSuite || suites.isEmpty {
            return !newSuiteName.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        }
        return !selectedSuiteId.isEmpty
    }

    private func loadSuites() async {
        loading = true
        defer { loading = false }
        guard let client = context.store.client else {
            errorMessage = "Local server client unavailable."
            return
        }
        do {
            let res = try await EvalsAPI.listSuites(using: client)
            suites = res.suites
            if let first = suites.first {
                selectedSuiteId = first.id
            } else {
                createNewSuite = true
                newSuiteName = "Chat Regressions"
            }
        } catch {
            errorMessage = "Could not load eval suites: \(error.localizedDescription)"
        }
    }

    private func promote() async {
        saving = true
        errorMessage = nil
        defer { saving = false }
        guard let client = context.store.client else {
            errorMessage = "Local server client unavailable."
            return
        }
        do {
            var targetSuiteId = selectedSuiteId
            var targetSuiteName = suites.first(where: { $0.id == selectedSuiteId })?.name ?? "Eval Suite"
            if createNewSuite || suites.isEmpty {
                let trimmed = newSuiteName.trimmingCharacters(in: .whitespacesAndNewlines)
                let created = try await EvalsAPI.createSuite(
                    name: trimmed.isEmpty ? "Chat Regressions" : trimmed,
                    description: "Promoted from Chat turns",
                    using: client
                )
                targetSuiteId = created.id
                targetSuiteName = created.name
            }

            var assertions: [EvalAssertion] = []
            let contains = mustContain.trimmingCharacters(in: .whitespacesAndNewlines)
            if !contains.isEmpty {
                assertions.append(EvalAssertion(kind: "contains", value: contains, weight: 1.0))
            }
            let notContains = mustNotContain.trimmingCharacters(in: .whitespacesAndNewlines)
            if !notContains.isEmpty {
                assertions.append(EvalAssertion(kind: "not_contains", value: notContains, weight: 1.0))
            }

            let trimmedName = caseName.trimmingCharacters(in: .whitespacesAndNewlines)
            _ = try await EvalsAPI.captureFromChat(
                suiteId: targetSuiteId,
                chatId: chatId,
                messageSeq: messageSeq,
                name: trimmedName.isEmpty ? defaultCaseName : trimmedName,
                assertions: assertions,
                using: client
            )
            savedSuiteName = targetSuiteName
        } catch {
            errorMessage = "Failed to save eval case: \(error.localizedDescription)"
        }
    }
}
