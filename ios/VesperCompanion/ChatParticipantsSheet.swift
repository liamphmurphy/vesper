import SwiftUI
import VesperCore

/// Manages a multi-persona chat: who's in it, who answers next, and adding or removing personas
/// (desktop `ChatParticipantsPopoverView`).
struct ChatParticipantsSheet: View {
    let connection: CompanionConnectionManager
    let chatId: String

    @Environment(\.dismiss) private var dismiss
    @State private var busyPersonaId: String?
    @State private var errorMessage: String?

    var body: some View {
        let session = connection.queryStore.entry(CompanionChatQueries.chat(chatId)).data
        let personas = connection.queryStore.entry(CompanionChatQueries.personas).data?.personas ?? []
        let participants = CompanionChatActionsLogic.participants(session)
        let speakerId = CompanionChatActionsLogic.nextSpeaker(session)?.id
        let addable = CompanionChatActionsLogic.addablePersonas(personas, session: session)

        NavigationStack {
            List {
                Section {
                    ForEach(participants, id: \.id) { part in
                        let isHost = part.id == session?.persona?.id
                        let isSpeaker = part.id == speakerId
                        HStack(spacing: 10) {
                            Circle()
                                .fill(personaColor(part.color))
                                .frame(width: 10, height: 10)
                            Text(part.name)
                                .fontWeight(isSpeaker ? .semibold : .regular)
                            if isHost {
                                tag("Host", tint: .secondary)
                            }
                            if isSpeaker {
                                tag("Next", tint: Dusk.accent)
                            }
                            Spacer()
                            if busyPersonaId == part.id {
                                ProgressView()
                            } else if !isSpeaker {
                                Button("Speak Next") {
                                    Task { await setSpeaker(part.id) }
                                }
                                .buttonStyle(.borderless)
                                .font(.caption)
                            }
                        }
                        .swipeActions {
                            if !isHost {
                                Button(role: .destructive) {
                                    Task { await remove(part.id) }
                                } label: {
                                    Label("Remove", systemImage: "person.badge.minus")
                                }
                            }
                        }
                    }
                } header: {
                    Text("In this chat")
                } footer: {
                    Text("Swipe to remove a persona. You can also @mention one in a message to ask it directly.")
                }

                if !addable.isEmpty {
                    Section("Add to conversation") {
                        ForEach(addable, id: \.id) { persona in
                            Button {
                                Task { await add(persona.id) }
                            } label: {
                                HStack {
                                    Label(persona.name, systemImage: "plus.circle")
                                    Spacer()
                                    if busyPersonaId == persona.id {
                                        ProgressView()
                                    }
                                }
                            }
                            .disabled(busyPersonaId != nil)
                        }
                    }
                }

                if let errorMessage {
                    Section {
                        Text(errorMessage).foregroundStyle(.red)
                    }
                }
            }
            .duskScreen()
            .navigationTitle("Personas")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .confirmationAction) {
                    Button("Done") { dismiss() }
                }
            }
            .task { connection.queryStore.load(CompanionChatQueries.personas) }
        }
    }

    private func personaColor(_ hex: String) -> Color {
        guard let rgba = RGBA(hex: hex) else { return Dusk.accent }
        return Color(red: rgba.red, green: rgba.green, blue: rgba.blue, opacity: rgba.alpha)
    }

    private func tag(_ label: String, tint: Color) -> some View {
        Text(label)
            .font(.caption2.weight(.semibold))
            .padding(.horizontal, 6)
            .padding(.vertical, 2)
            .foregroundStyle(tint)
            .background(tint.opacity(0.12), in: Capsule())
    }

    private func add(_ personaId: String) async {
        await update(personaId) { client in
            try await client.send(API.addChatParticipant(id: chatId, body: API.ChatParticipantAdd(personaId: personaId)))
        }
    }

    private func remove(_ personaId: String) async {
        await update(personaId) { client in
            try await client.send(API.removeChatParticipant(id: chatId, personaId: personaId))
        }
    }

    private func setSpeaker(_ personaId: String) async {
        await update(personaId) { client in
            try await client.send(API.setChatSpeaker(id: chatId, body: API.ChatSpeakerUpdate(personaId: .value(personaId))))
        }
    }

    private func update(_ personaId: String, _ call: (APIClient) async throws -> API.ChatSession) async {
        guard let client = connection.apiClient else {
            errorMessage = APIError.unreachable.userMessage
            return
        }
        busyPersonaId = personaId
        errorMessage = nil
        defer { busyPersonaId = nil }
        do {
            let updated = try await call(client)
            connection.queryStore.setData(updated, for: CompanionChatQueries.chat(chatId))
            connection.queryStore.invalidate(QueryInvalidation(resources: ["chats"]))
        } catch {
            errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
        }
    }
}
