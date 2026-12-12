import SwiftUI
import VesperCore

// MARK: - Edit Last Message

/// Rewrites the chat's last user message and reruns the turn (desktop inline edit, which calls
/// `editLastChatMessage`).
struct ChatEditMessageSheet: View {
    let connection: CompanionConnectionManager
    let chatId: String
    let message: API.ChatMessage
    let onDone: () -> Void

    @Environment(\.dismiss) private var dismiss
    @State private var text: String
    @State private var saving = false
    @State private var errorMessage: String?

    init(connection: CompanionConnectionManager, chatId: String, message: API.ChatMessage, onDone: @escaping () -> Void) {
        self.connection = connection
        self.chatId = chatId
        self.message = message
        self.onDone = onDone
        _text = State(initialValue: message.bodyMd)
    }

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    TextEditor(text: $text)
                        .frame(minHeight: 160)
                } footer: {
                    Text("Saving replaces this message and the reply after it, then asks again.")
                }
                if let errorMessage {
                    Section {
                        Text(errorMessage).foregroundStyle(.red)
                    }
                }
            }
            .navigationTitle("Edit Message")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button(saving ? "Saving…" : "Save") {
                        Task { await save() }
                    }
                    .disabled(saving || CompanionChatActionsLogic.editedBody(draft: text, original: message.bodyMd) == nil)
                }
            }
        }
    }

    private func save() async {
        guard let body = CompanionChatActionsLogic.editedBody(draft: text, original: message.bodyMd) else { return }
        guard let client = connection.apiClient else {
            errorMessage = APIError.unreachable.userMessage
            return
        }
        saving = true
        defer { saving = false }
        do {
            let response = try await client.send(API.editLastChatMessage(id: chatId, body: API.ChatMessageEdit(body: body)))
            let store = connection.queryStore
            CompanionChatStreamTap.shared.store.beginNewTurn(chatId: chatId)
            store.setData(response.chat, for: CompanionChatQueries.chat(chatId))
            let listRequest = CompanionChatQueries.messages(chatId)
            if var existing = store.entry(listRequest).data {
                existing.messages = CompanionChatActionsLogic.messagesAfterEdit(existing.messages, edited: response.message)
                store.setData(existing, for: listRequest)
            }
            store.invalidate(QueryInvalidation(resources: ["chats"]))
            onDone()
            dismiss()
        } catch {
            errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
        }
    }
}

// MARK: - Fork From Message

/// Starts a new chat seeded with every message up to this one (desktop `ChatForkSheetView`).
/// From an aside, `chatId` is the aside, `session` its parent and `asideTitle` the aside's title:
/// the fork is a full chat seeded with the parent's conversation and the aside's exchange.
struct ChatForkSheet: View {
    let connection: CompanionConnectionManager
    let chatId: String
    let session: API.ChatSession?
    let message: API.ChatMessage
    let asideTitle: String?
    let onForked: (API.ChatSession) -> Void

    /// Opens a chat a fork created.
    static func open(_ created: API.ChatSession) {
        AppRouter.shared.pendingChat = CompanionChatFilterLogic.NavigationTarget(
            chatId: created.id,
            initialTitle: created.title.isEmpty ? "Chat" : created.title
        )
    }

    @Environment(\.dismiss) private var dismiss
    @State private var title: String
    @State private var branchRepo: Bool
    @State private var branchName = ""
    @State private var submitting = false
    @State private var errorMessage: String?

    private let branchOffered: Bool

    init(
        connection: CompanionConnectionManager,
        chatId: String,
        session: API.ChatSession?,
        message: API.ChatMessage,
        asideTitle: String? = nil,
        onForked: @escaping (API.ChatSession) -> Void
    ) {
        self.connection = connection
        self.chatId = chatId
        self.session = session
        self.message = message
        self.asideTitle = asideTitle
        self.onForked = onForked
        let option = CompanionChatActionsLogic.forkBranchOption(session: session, message: message)
        branchOffered = option.offered
        _branchRepo = State(initialValue: option.defaultOn)
        if let asideTitle {
            _title = State(initialValue: CompanionChatActionsLogic.asideForkDefaultTitle(asideTitle: asideTitle))
        } else {
            _title = State(initialValue: CompanionChatActionsLogic.forkDefaultTitle(chatTitle: session?.title ?? ""))
        }
    }

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    TextField("Forked chat", text: $title)
                } header: {
                    Text("Title")
                } footer: {
                    Text(asideTitle == nil
                        ? "Starts a new independent conversation seeded with every message up to this point."
                        : "Starts a new chat with full tools, seeded with the conversation up to this aside and the aside’s exchange.")
                }
                if branchOffered {
                    Section {
                        Toggle(asideTitle == nil ? "Branch repository from this turn" : "Branch repository from before the aside", isOn: $branchRepo)
                        if branchRepo {
                            TextField("Branch name (optional)", text: $branchName)
                                .textInputAutocapitalization(.never)
                                .autocorrectionDisabled()
                        }
                    }
                }
                if let errorMessage {
                    Section {
                        Text(errorMessage).foregroundStyle(.red)
                    }
                }
            }
            .navigationTitle(asideTitle == nil ? "Fork from Here" : "Fork into New Chat")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }
                        .disabled(submitting)
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button(submitting ? "Forking…" : "Fork") {
                        Task { await submit() }
                    }
                    .disabled(submitting)
                }
            }
        }
    }

    private func submit() async {
        guard let client = connection.apiClient else {
            errorMessage = APIError.unreachable.userMessage
            return
        }
        submitting = true
        errorMessage = nil
        defer { submitting = false }
        do {
            let created = try await client.send(API.forkChat(
                id: chatId,
                body: CompanionChatActionsLogic.forkRequest(
                    message: message,
                    title: title,
                    branchOffered: branchOffered,
                    branchRepo: branchRepo,
                    branchName: branchName
                )
            ))
            connection.queryStore.invalidate(QueryInvalidation(resources: ["chats"]))
            dismiss()
            onForked(created)
        } catch {
            errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
        }
    }
}
