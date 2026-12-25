import SwiftUI
import VesperCore

// MARK: - New Chat Sheet

struct NewChatSheet: View {
    let connection: CompanionConnectionManager
    var spaceId: String? = nil
    var defaultPersonaId: String? = nil
    let onCreated: (API.ChatSession) -> Void

    @Environment(\.dismiss) private var dismiss
    @State private var selectedPersonaId: String = ""
    @State private var temporaryMode = false
    @State private var messageText = ""
    @State private var creating = false
    @State private var errorMessage: String?

    init(
        connection: CompanionConnectionManager,
        spaceId: String? = nil,
        defaultPersonaId: String? = nil,
        onCreated: @escaping (API.ChatSession) -> Void
    ) {
        self.connection = connection
        self.spaceId = spaceId
        self.defaultPersonaId = defaultPersonaId
        self.onCreated = onCreated
        _selectedPersonaId = State(initialValue: defaultPersonaId ?? "")
    }

    private var personas: [API.Persona] {
        connection.queryStore.entry(CompanionChatQueries.personas).data?.personas ?? []
    }

    var body: some View {
        NavigationStack {
            Form {
                if !personas.isEmpty {
                    Section("Persona") {
                        Picker("Persona", selection: $selectedPersonaId) {
                            Text("Default").tag("")
                            ForEach(personas, id: \.id) { p in
                                Text(p.name).tag(p.id)
                            }
                        }
                    }
                }
                Section {
                    Toggle(isOn: $temporaryMode) {
                        Label("Temporary chat", systemImage: "eye.slash")
                    }
                } footer: {
                    Text("No memory reads or writes, excluded from search, auto-deleted after 24h idle.")
                }
                Section("First Message") {
                    TextEditor(text: $messageText)
                        .frame(minHeight: 120)
                }
                if let errorMessage {
                    Section {
                        Text(errorMessage).foregroundStyle(.red)
                    }
                }
            }
            .duskScreen()
            .navigationTitle("New Chat")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button(creating ? "Sending…" : "Send") {
                        Task { await create() }
                    }
                    .disabled(creating || messageText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                }
            }
            .task { connection.queryStore.load(CompanionChatQueries.personas) }
        }
    }

    private func create() async {
        guard let client = connection.apiClient else {
            errorMessage = APIError.unreachable.userMessage
            return
        }
        let text = messageText.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !text.isEmpty else { return }
        creating = true
        defer { creating = false }
        do {
            let payload = API.NewChat(
                message: API.NewChatMessage(body: text),
                personaId: selectedPersonaId.isEmpty ? nil : selectedPersonaId,
                spaceId: spaceId,
                temporary: temporaryMode ? true : nil
            )
            let created = try await client.send(API.createChat(body: payload))
            connection.queryStore.setData(created, for: CompanionChatQueries.chat(created.id))
            onCreated(created)
        } catch {
            errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
        }
    }
}
