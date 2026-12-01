import PhotosUI
import SwiftUI
import UIKit
import VesperCore

// MARK: - New Chat Sheet

struct NewChatSheet: View {
    let connection: CompanionConnectionManager
    var spaceId: String? = nil
    var defaultPersonaId: String? = nil
    let onCreated: (API.ChatSession) -> Void

    @Environment(\.dismiss) private var dismiss
    @State private var personas: [API.Persona] = []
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
            .task { await loadPersonas() }
        }
    }

    private func loadPersonas() async {
        guard let client = connection.apiClient else { return }
        if let list = try? await client.get("/api/v1/personas", as: API.PersonaList.self) {
            personas = list.personas
        }
    }

    private func create() async {
        guard let client = connection.apiClient else { return }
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
            let data = try await client.request("POST", "/api/v1/chats", body: try JSONEncoder().encode(payload))
            let created = try JSONDecoder().decode(API.ChatSession.self, from: data)
            onCreated(created)
        } catch {
            errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
        }
    }
}
